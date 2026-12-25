//! Structured concurrency scheduler (lazy multi-threaded Tokio runtime),
//! bounded `BmChannel`, and HTTP client/server runtime hooks for Bitmunk.

use std::collections::VecDeque;
use std::os::raw::c_void;
use std::sync::{Arc, Condvar, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::runtime::{Builder, Handle, Runtime};
use tokio::task::JoinSet;

use bm_core::{
    bm_list_get, bm_list_len, bm_request_arena_enter, bm_request_arena_exit, bm_str_release,
    list_elem_size, map_extract_str_headers, write_err, BmBytes, BmDuration, BmList, BmMap, BmStr,
};

// ============================================================================
// Lazy Global Tokio Runtime & Pooled HTTP/1.1 + HTTP/2 Clients
// ============================================================================

static RUNTIME: OnceLock<Runtime> = OnceLock::new();
static HTTP_CLIENT: OnceLock<reqwest::blocking::Client> = OnceLock::new();
static ASYNC_HTTP_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
static METADATA_HTTP_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
static GCP_METADATA_PROJECT_ID: OnceLock<String> = OnceLock::new();
static GCP_METADATA_PROJECT_OVERRIDE_CACHE: OnceLock<RwLock<Option<(String, String)>>> =
    OnceLock::new();

#[derive(Clone, Default)]
struct CachedGcpToken {
    base_key: String,
    access_token: String,
    refresh_after: Option<Instant>,
}

static GCP_TOKEN_CACHE: OnceLock<RwLock<CachedGcpToken>> = OnceLock::new();
static GCP_TOKEN_SINGLEFLIGHT: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();

pub(crate) fn runtime() -> &'static Runtime {
    RUNTIME.get_or_init(|| {
        let threads = std::thread::available_parallelism()
            .map(|n| n.get().clamp(2, 16))
            .unwrap_or(4);
        Builder::new_multi_thread()
            .worker_threads(threads)
            .max_blocking_threads(64)
            .thread_keep_alive(Duration::from_secs(60))
            .thread_name("bm-rt")
            .enable_all()
            .build()
            .expect("failed to initialize bitmunk tokio runtime")
    })
}

pub(crate) fn block_on<F>(fut: F) -> F::Output
where
    F: std::future::Future + Send,
    F::Output: Send,
{
    if Handle::try_current().is_ok() {
        std::thread::scope(|s| {
            s.spawn(|| runtime().block_on(fut))
                .join()
                .expect("bitmunk runtime helper thread panicked")
        })
    } else {
        runtime().block_on(fut)
    }
}

fn http_client() -> Result<&'static reqwest::blocking::Client, String> {
    if let Some(client) = HTTP_CLIENT.get() {
        return Ok(client);
    }
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|e| format!("failed to build HTTP client: {}", e))?;
    Ok(HTTP_CLIENT.get_or_init(|| client))
}

fn async_http_client() -> Result<&'static reqwest::Client, String> {
    if let Some(client) = ASYNC_HTTP_CLIENT.get() {
        return Ok(client);
    }
    let client = reqwest::Client::builder()
        .tcp_nodelay(true)
        .pool_idle_timeout(Duration::from_secs(90))
        .pool_max_idle_per_host(32)
        .tcp_keepalive(Duration::from_secs(30))
        .http2_keep_alive_interval(Some(Duration::from_secs(30)))
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| format!("failed to build async HTTP client: {}", e))?;
    Ok(ASYNC_HTTP_CLIENT.get_or_init(|| client))
}

fn metadata_http_client() -> Result<&'static reqwest::Client, String> {
    if let Some(client) = METADATA_HTTP_CLIENT.get() {
        return Ok(client);
    }
    let client = reqwest::Client::builder()
        .tcp_nodelay(true)
        .no_proxy()
        .pool_idle_timeout(Duration::from_secs(90))
        .pool_max_idle_per_host(8)
        .connect_timeout(Duration::from_millis(500))
        .timeout(Duration::from_millis(1500))
        .build()
        .map_err(|e| format!("failed to build metadata HTTP client: {}", e))?;
    Ok(METADATA_HTTP_CLIENT.get_or_init(|| client))
}

// ============================================================================
// Structured Concurrency Types
// ============================================================================

pub type BmTaskFn = Option<unsafe extern "C" fn(env: *mut c_void, out_result: *mut c_void)>;

#[repr(C)]
#[derive(Copy, Clone)]
pub struct BmParTask {
    pub r#fn: BmTaskFn,
    pub env: *mut c_void,
    pub out_result: *mut c_void,
}

#[derive(Copy, Clone)]
struct SendMutPtr(*mut c_void);
unsafe impl Send for SendMutPtr {}
unsafe impl Sync for SendMutPtr {}

impl SendMutPtr {
    fn as_ptr(self) -> *mut c_void {
        self.0
    }
}

#[derive(Copy, Clone)]
struct SendConstPtr(*const c_void);
unsafe impl Send for SendConstPtr {}
unsafe impl Sync for SendConstPtr {}

impl SendConstPtr {
    fn as_ptr(self) -> *const c_void {
        self.0
    }
}

#[derive(Copy, Clone)]
struct SendTask {
    fn_ptr: BmTaskFn,
    env: SendMutPtr,
    out_result: SendMutPtr,
}

unsafe impl Send for SendTask {}
unsafe impl Sync for SendTask {}

impl SendTask {
    fn run(self) {
        if let Some(f) = self.fn_ptr {
            unsafe { f(self.env.as_ptr(), self.out_result.as_ptr()) };
        }
    }
}

fn opt_timeout(timeout: BmDuration) -> Option<Duration> {
    if timeout.nanos > 0 {
        Some(Duration::from_nanos(timeout.nanos as u64))
    } else {
        None
    }
}

// ============================================================================
// par / par_map / race
// ============================================================================

#[no_mangle]
pub unsafe extern "C" fn bm_par_run(
    tasks: *mut BmParTask,
    count: u64,
    timeout: BmDuration,
    out_err: *mut BmStr,
) -> bool {
    if count == 0 {
        return true;
    }
    if tasks.is_null() {
        unsafe { write_err(out_err, "bm_par_run called with null tasks") };
        return false;
    }
    let slice = unsafe { std::slice::from_raw_parts(tasks, count as usize) };
    let owned_tasks: Vec<SendTask> = slice
        .iter()
        .map(|t| SendTask {
            fn_ptr: t.r#fn,
            env: SendMutPtr(t.env),
            out_result: SendMutPtr(t.out_result),
        })
        .collect();
    let deadline = opt_timeout(timeout);

    let res: Result<(), String> = block_on(async move {
        let mut join_set = JoinSet::new();
        for task in owned_tasks {
            join_set.spawn_blocking(move || {
                task.run();
            });
        }
        let wait_all = async {
            while let Some(res) = join_set.join_next().await {
                if let Err(e) = res {
                    join_set.abort_all();
                    return Err(format!("par task failed: {}", e));
                }
            }
            Ok(())
        };
        match deadline {
            Some(dur) => match tokio::time::timeout(dur, wait_all).await {
                Ok(inner) => inner,
                Err(_) => {
                    join_set.abort_all();
                    Err("par timed out".to_string())
                }
            },
            None => wait_all.await,
        }
    });

    match res {
        Ok(()) => true,
        Err(msg) => {
            unsafe { write_err(out_err, &msg) };
            false
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_par_map_run(
    items: *const c_void,
    count: u64,
    item_size: usize,
    out_results: *mut c_void,
    result_size: usize,
    limit: u64,
    timeout: BmDuration,
    map_fn: Option<unsafe extern "C" fn(*const c_void, *mut c_void, *mut c_void)>,
    env: *mut c_void,
    out_err: *mut BmStr,
) -> bool {
    if count == 0 {
        return true;
    }
    let Some(func) = map_fn else {
        unsafe { write_err(out_err, "bm_par_map_run called with null map_fn") };
        return false;
    };
    if item_size > 0 && items.is_null() {
        unsafe { write_err(out_err, "bm_par_map_run called with null items") };
        return false;
    }
    if result_size > 0 && out_results.is_null() {
        unsafe { write_err(out_err, "bm_par_map_run called with null out_results") };
        return false;
    }

    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    let n = count as usize;
    let n_workers = (limit.max(1) as usize).min(n);
    let items_base = SendConstPtr(items);
    let results_base = SendMutPtr(out_results);
    let env_ptr = SendMutPtr(env);
    let deadline = opt_timeout(timeout);

    if n_workers == 1 && deadline.is_none() {
        for i in 0..n {
            let item_ptr = if item_size > 0 {
                unsafe { (items_base.as_ptr() as *const u8).add(i * item_size) as *const c_void }
            } else {
                items_base.as_ptr()
            };
            let out_ptr = if result_size > 0 {
                unsafe { (results_base.as_ptr() as *mut u8).add(i * result_size) as *mut c_void }
            } else {
                results_base.as_ptr()
            };
            unsafe { func(item_ptr, env_ptr.as_ptr(), out_ptr) };
        }
        return true;
    }

    let res: Result<(), String> = block_on(async move {
        let next_idx = Arc::new(AtomicUsize::new(0));
        let canceled = Arc::new(AtomicBool::new(false));
        let mut join_set = JoinSet::new();

        for _ in 0..n_workers {
            let next_c = Arc::clone(&next_idx);
            let cancel_c = Arc::clone(&canceled);
            join_set.spawn(async move {
                let join_res = tokio::task::spawn_blocking(move || {
                    loop {
                        if cancel_c.load(Ordering::Relaxed) {
                            break;
                        }
                        let i = next_c.fetch_add(1, Ordering::Relaxed);
                        if i >= n {
                            break;
                        }
                        let item_ptr = if item_size > 0 {
                            unsafe {
                                (items_base.as_ptr() as *const u8).add(i * item_size)
                                    as *const c_void
                            }
                        } else {
                            items_base.as_ptr()
                        };
                        let out_ptr = if result_size > 0 {
                            unsafe {
                                (results_base.as_ptr() as *mut u8).add(i * result_size)
                                    as *mut c_void
                            }
                        } else {
                            results_base.as_ptr()
                        };
                        unsafe { func(item_ptr, env_ptr.as_ptr(), out_ptr) };
                    }
                })
                .await;
                join_res.map_err(|e| format!("par_map task failed: {}", e))
            });
        }

        let cancel_on_err = Arc::clone(&canceled);
        let wait_all = async {
            while let Some(res) = join_set.join_next().await {
                match res {
                    Ok(Ok(())) => {}
                    Ok(Err(msg)) => {
                        cancel_on_err.store(true, Ordering::Relaxed);
                        join_set.abort_all();
                        return Err(msg);
                    }
                    Err(e) => {
                        cancel_on_err.store(true, Ordering::Relaxed);
                        join_set.abort_all();
                        return Err(format!("par_map join error: {}", e));
                    }
                }
            }
            Ok(())
        };

        match deadline {
            Some(dur) => match tokio::time::timeout(dur, wait_all).await {
                Ok(inner) => inner,
                Err(_) => {
                    canceled.store(true, Ordering::Relaxed);
                    join_set.abort_all();
                    Err("par_map timed out".to_string())
                }
            },
            None => wait_all.await,
        }
    });

    match res {
        Ok(()) => true,
        Err(msg) => {
            unsafe { write_err(out_err, &msg) };
            false
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_race_run(
    tasks: *mut BmParTask,
    count: u64,
    timeout: BmDuration,
    out_winner_idx: *mut u64,
    out_err: *mut BmStr,
) -> bool {
    if count == 0 {
        unsafe { write_err(out_err, "race requires at least one task") };
        return false;
    }
    if tasks.is_null() {
        unsafe { write_err(out_err, "bm_race_run called with null tasks") };
        return false;
    }
    let slice = unsafe { std::slice::from_raw_parts(tasks, count as usize) };
    let owned_tasks: Vec<(u64, SendTask)> = slice
        .iter()
        .enumerate()
        .map(|(idx, t)| {
            (
                idx as u64,
                SendTask {
                    fn_ptr: t.r#fn,
                    env: SendMutPtr(t.env),
                    out_result: SendMutPtr(t.out_result),
                },
            )
        })
        .collect();
    let deadline = opt_timeout(timeout);

    let res: Result<u64, String> = block_on(async move {
        let mut join_set = JoinSet::new();
        for (idx, task) in owned_tasks {
            join_set.spawn_blocking(move || {
                task.run();
                idx
            });
        }
        let wait_first = async {
            while let Some(res) = join_set.join_next().await {
                if let Ok(winner) = res {
                    join_set.abort_all();
                    return Ok(winner);
                }
            }
            Err("all race tasks failed".to_string())
        };
        match deadline {
            Some(dur) => match tokio::time::timeout(dur, wait_first).await {
                Ok(inner) => inner,
                Err(_) => {
                    join_set.abort_all();
                    Err("race timed out".to_string())
                }
            },
            None => wait_first.await,
        }
    });

    match res {
        Ok(winner) => {
            if !out_winner_idx.is_null() {
                unsafe { *out_winner_idx = winner };
            }
            true
        }
        Err(msg) => {
            unsafe { write_err(out_err, &msg) };
            false
        }
    }
}

// ============================================================================
// Bounded Channel (BmChannel)
// ============================================================================

struct ChannelState {
    elem_size: usize,
    capacity: usize,
    buf: VecDeque<Vec<u8>>,
    closed: bool,
}

pub struct BmChannel {
    state: Mutex<ChannelState>,
    not_full: Condvar,
    not_empty: Condvar,
}

#[no_mangle]
pub extern "C" fn bm_channel_new(elem_size: usize, capacity: u64) -> *mut BmChannel {
    let cap = (capacity as usize).max(1);
    let arc = Arc::new(BmChannel {
        state: Mutex::new(ChannelState {
            elem_size,
            capacity: cap,
            buf: VecDeque::with_capacity(cap.min(64)),
            closed: false,
        }),
        not_full: Condvar::new(),
        not_empty: Condvar::new(),
    });
    Arc::into_raw(arc) as *mut BmChannel
}

#[no_mangle]
pub unsafe extern "C" fn bm_channel_send(ch: *mut BmChannel, elem: *const c_void) -> bool {
    if ch.is_null() {
        return false;
    }
    let ch = unsafe { &*ch };
    let mut guard = match ch.state.lock() {
        Ok(g) => g,
        Err(e) => e.into_inner(),
    };
    while guard.buf.len() >= guard.capacity && !guard.closed {
        guard = match ch.not_full.wait(guard) {
            Ok(g) => g,
            Err(e) => e.into_inner(),
        };
    }
    if guard.closed {
        return false;
    }
    let sz = guard.elem_size;
    let mut item = vec![0u8; sz];
    if sz > 0 && !elem.is_null() {
        unsafe {
            std::ptr::copy_nonoverlapping(elem as *const u8, item.as_mut_ptr(), sz);
        }
    }
    guard.buf.push_back(item);
    drop(guard);
    ch.not_empty.notify_one();
    true
}

#[no_mangle]
pub unsafe extern "C" fn bm_channel_recv(ch: *mut BmChannel, out_elem: *mut c_void) -> bool {
    if ch.is_null() {
        return false;
    }
    let ch = unsafe { &*ch };
    let mut guard = match ch.state.lock() {
        Ok(g) => g,
        Err(e) => e.into_inner(),
    };
    while guard.buf.is_empty() && !guard.closed {
        guard = match ch.not_empty.wait(guard) {
            Ok(g) => g,
            Err(e) => e.into_inner(),
        };
    }
    let Some(item) = guard.buf.pop_front() else {
        return false;
    };
    let sz = guard.elem_size;
    drop(guard);
    if sz > 0 && !out_elem.is_null() {
        unsafe {
            std::ptr::copy_nonoverlapping(item.as_ptr(), out_elem as *mut u8, sz);
        }
    }
    ch.not_full.notify_one();
    true
}

#[no_mangle]
pub unsafe extern "C" fn bm_channel_close(ch: *mut BmChannel) {
    if ch.is_null() {
        return;
    }
    let ch = unsafe { &*ch };
    let mut guard = match ch.state.lock() {
        Ok(g) => g,
        Err(e) => e.into_inner(),
    };
    guard.closed = true;
    drop(guard);
    ch.not_empty.notify_all();
    ch.not_full.notify_all();
}

#[no_mangle]
pub unsafe extern "C" fn bm_channel_retain(ch: *mut BmChannel) -> *mut BmChannel {
    if ch.is_null() {
        return std::ptr::null_mut();
    }
    unsafe { Arc::increment_strong_count(ch) };
    ch
}

#[no_mangle]
pub unsafe extern "C" fn bm_channel_release(ch: *mut BmChannel) {
    if !ch.is_null() {
        unsafe { drop(Arc::from_raw(ch)) };
    }
}

// ============================================================================
// HTTP Client & Server
// ============================================================================

#[no_mangle]
pub unsafe extern "C" fn bm_http_get(
    url: BmStr,
    out_status: *mut i32,
    out_body: *mut BmStr,
    out_err: *mut BmStr,
) -> bool {
    let client = match http_client() {
        Ok(c) => c,
        Err(e) => {
            unsafe { write_err(out_err, &e) };
            return false;
        }
    };
    let url_str = url.to_owned_string();
    match client.get(&url_str).send() {
        Ok(resp) => {
            let status = resp.status().as_u16() as i32;
            match resp.text() {
                Ok(text) => {
                    if !out_status.is_null() {
                        unsafe { *out_status = status };
                    }
                    if !out_body.is_null() {
                        unsafe { *out_body = BmStr::from_rust_str(&text) };
                    }
                    true
                }
                Err(e) => {
                    unsafe { write_err(out_err, &e.to_string()) };
                    false
                }
            }
        }
        Err(e) => {
            unsafe { write_err(out_err, &e.to_string()) };
            false
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_http_post_json(
    url: BmStr,
    body: BmStr,
    headers: *const BmMap,
    out_status: *mut i32,
    out_body: *mut BmStr,
    out_err: *mut BmStr,
) -> bool {
    let client = match http_client() {
        Ok(c) => c,
        Err(e) => {
            unsafe { write_err(out_err, &e) };
            return false;
        }
    };
    let url_str = url.to_owned_string();
    let body_bytes = body.as_bytes().to_vec();
    let mut req = client
        .post(&url_str)
        .header("Content-Type", "application/json")
        .body(body_bytes);

    let extra_headers = unsafe { map_extract_str_headers(headers) };
    for (k, v) in extra_headers {
        req = req.header(&k, &v);
    }

    match req.send() {
        Ok(resp) => {
            let status = resp.status().as_u16() as i32;
            match resp.text() {
                Ok(text) => {
                    if !out_status.is_null() {
                        unsafe { *out_status = status };
                    }
                    if !out_body.is_null() {
                        unsafe { *out_body = BmStr::from_rust_str(&text) };
                    }
                    true
                }
                Err(e) => {
                    unsafe { write_err(out_err, &e.to_string()) };
                    false
                }
            }
        }
        Err(e) => {
            unsafe { write_err(out_err, &e.to_string()) };
            false
        }
    }
}

unsafe fn extract_list_header_pairs(headers: *const BmList) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    if !headers.is_null() && unsafe { list_elem_size(headers) } == std::mem::size_of::<BmStr>() {
        let n = unsafe { bm_list_len(headers) };
        for i in 0..n {
            let mut s = BmStr::empty();
            if unsafe { bm_list_get(headers, i, (&mut s as *mut BmStr) as *mut c_void) } {
                let line = s.to_owned_string();
                if let Some((k, v)) = line.split_once(':') {
                    let kt = k.trim();
                    if !kt.is_empty() {
                        pairs.push((kt.to_string(), v.trim().to_string()));
                    }
                }
            }
        }
    }
    pairs
}

fn sanitize_token_from_err(mut msg: String, secrets: &[&str]) -> String {
    for &sec in secrets {
        if !sec.is_empty() && msg.contains(sec) {
            msg = msg.replace(sec, "[REDACTED]");
        }
    }
    msg
}

fn resolve_gcp_metadata_bases() -> (String, Vec<String>) {
    if let Ok(raw) = std::env::var("BM_GCP_METADATA_URL") {
        let trimmed = raw.trim().trim_end_matches('/').to_string();
        if !trimmed.is_empty() {
            return (trimmed.clone(), vec![trimmed]);
        }
    }
    (
        String::new(),
        vec![
            "http://metadata.google.internal".to_string(),
            "http://169.254.169.254".to_string(),
        ],
    )
}

fn gcp_token_cache() -> &'static RwLock<CachedGcpToken> {
    GCP_TOKEN_CACHE.get_or_init(|| RwLock::new(CachedGcpToken::default()))
}

fn gcp_token_singleflight() -> &'static tokio::sync::Mutex<()> {
    GCP_TOKEN_SINGLEFLIGHT.get_or_init(|| tokio::sync::Mutex::new(()))
}

async fn get_gcp_metadata_token(invalidate_token: Option<&str>) -> Result<String, String> {
    let (base_key, bases) = resolve_gcp_metadata_bases();

    if invalidate_token.is_none() {
        let guard = gcp_token_cache()
            .read()
            .unwrap_or_else(|e| e.into_inner());
        if guard.base_key == base_key && !guard.access_token.is_empty() {
            if let Some(deadline) = guard.refresh_after {
                if Instant::now() < deadline {
                    return Ok(guard.access_token.clone());
                }
            }
        }
    }

    let _sf = gcp_token_singleflight().lock().await;

    {
        let guard = gcp_token_cache()
            .read()
            .unwrap_or_else(|e| e.into_inner());
        if guard.base_key == base_key && !guard.access_token.is_empty() {
            if let Some(deadline) = guard.refresh_after {
                let not_stale = match invalidate_token {
                    Some(bad) => guard.access_token != bad,
                    None => true,
                };
                if not_stale && Instant::now() < deadline {
                    return Ok(guard.access_token.clone());
                }
            }
        }
    }

    if let Some(bad) = invalidate_token {
        let mut w = gcp_token_cache()
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if w.base_key == base_key && w.access_token == bad {
            w.access_token.clear();
            w.refresh_after = None;
        }
    }

    let client = metadata_http_client()?;
    let mut last_err = "GCP metadata token endpoint unreachable".to_string();

    for base in &bases {
        let url = format!(
            "{}/computeMetadata/v1/instance/service-accounts/default/token?scopes=https://www.googleapis.com/auth/datastore",
            base
        );
        match client
            .get(&url)
            .header("Metadata-Flavor", "Google")
            .send()
            .await
        {
            Ok(resp) => {
                let status = resp.status().as_u16();
                if status != 200 {
                    last_err = format!("GCP metadata token endpoint returned HTTP {}", status);
                    continue;
                }
                let bytes = match resp.bytes().await {
                    Ok(b) => b,
                    Err(_) => {
                        last_err = "failed reading GCP metadata token response".to_string();
                        continue;
                    }
                };
                let parsed: serde_json::Value = match serde_json::from_slice(&bytes) {
                    Ok(v) => v,
                    Err(_) => {
                        last_err = "invalid JSON from GCP metadata token endpoint".to_string();
                        continue;
                    }
                };
                let Some(tok) = parsed
                    .get("access_token")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                else {
                    last_err = "GCP metadata token response missing access_token".to_string();
                    continue;
                };
                let expires_in = parsed
                    .get("expires_in")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(3600);
                let margin = (expires_in / 4).min(120);
                let valid_secs = expires_in.saturating_sub(margin);
                let refresh_after = if valid_secs > 0 {
                    Some(Instant::now() + Duration::from_secs(valid_secs))
                } else {
                    None
                };
                let owned_tok = tok.to_string();
                {
                    let mut w = gcp_token_cache()
                        .write()
                        .unwrap_or_else(|e| e.into_inner());
                    *w = CachedGcpToken {
                        base_key: base_key.clone(),
                        access_token: owned_tok.clone(),
                        refresh_after,
                    };
                }
                return Ok(owned_tok);
            }
            Err(e) => {
                last_err = format!("GCP metadata token fetch failed ({})", e.without_url());
            }
        }
    }

    Err(last_err)
}

#[no_mangle]
pub unsafe extern "C" fn bm_http_request(
    method: BmStr,
    url: BmStr,
    headers: *const BmList,
    body: BmBytes,
    out_resp_json: *mut BmStr,
    out_err: *mut BmStr,
) -> bool {
    let client = match async_http_client() {
        Ok(c) => c,
        Err(e) => {
            unsafe { write_err(out_err, &e) };
            return false;
        }
    };
    let method_str = method.to_owned_string();
    let req_method = match reqwest::Method::from_bytes(method_str.trim().as_bytes()) {
        Ok(m) => m,
        Err(e) => {
            unsafe { write_err(out_err, &format!("invalid HTTP method '{}': {}", method_str, e)) };
            return false;
        }
    };
    let url_str = url.to_owned_string();
    let header_pairs = unsafe { extract_list_header_pairs(headers) };
    let body_vec = body.as_bytes().to_vec();

    let res: Result<String, String> = block_on(async move {
        let mut req = client
            .request(req_method, &url_str)
            .timeout(Duration::from_secs(120));
        for (k, v) in &header_pairs {
            req = req.header(k.as_str(), v.as_str());
        }
        if !body_vec.is_empty() {
            req = req.body(body_vec);
        }
        let resp = req.send().await.map_err(|e| e.to_string())?;
        let status = resp.status().as_u16() as i64;
        let header_str = |name: &str| -> String {
            resp.headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string()
        };
        let location = header_str("location");
        let www_authenticate = header_str("www-authenticate");
        let docker_content_digest = header_str("docker-content-digest");
        let content_type = header_str("content-type");
        let resp_body = resp.text().await.map_err(|e| e.to_string())?;
        let payload = serde_json::json!({
            "status": status,
            "location": location,
            "www_authenticate": www_authenticate,
            "docker_content_digest": docker_content_digest,
            "content_type": content_type,
            "body": resp_body,
        });
        Ok(payload.to_string())
    });

    match res {
        Ok(json_str) => {
            if !out_resp_json.is_null() {
                unsafe { *out_resp_json = BmStr::from_rust_str(&json_str) };
            }
            true
        }
        Err(msg) => {
            unsafe { write_err(out_err, &msg) };
            false
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_http_call_raw(
    method: BmStr,
    url: BmStr,
    headers: *const BmList,
    body: BmStr,
    out_status: *mut i32,
    out_body: *mut BmStr,
    out_err: *mut BmStr,
) -> bool {
    let client = match async_http_client() {
        Ok(c) => c,
        Err(e) => {
            unsafe { write_err(out_err, &e) };
            return false;
        }
    };
    let method_str = method.to_owned_string();
    let req_method = match reqwest::Method::from_bytes(method_str.trim().as_bytes()) {
        Ok(m) => m,
        Err(e) => {
            unsafe { write_err(out_err, &format!("invalid HTTP method '{}': {}", method_str, e)) };
            return false;
        }
    };
    let url_str = url.to_owned_string();
    let header_pairs = unsafe { extract_list_header_pairs(headers) };
    let body_vec = body.as_bytes().to_vec();

    let res = block_on(async move {
        let mut req = client.request(req_method, &url_str);
        for (k, v) in &header_pairs {
            req = req.header(k.as_str(), v.as_str());
        }
        if !body_vec.is_empty() {
            req = req.body(body_vec);
        }
        let resp = req.send().await.map_err(|e| e.to_string())?;
        let status = resp.status().as_u16() as i32;
        let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
        Ok::<(i32, _), String>((status, bytes))
    });

    match res {
        Ok((status, bytes)) => {
            if !out_status.is_null() {
                unsafe { *out_status = status };
            }
            if !out_body.is_null() {
                unsafe { *out_body = BmStr::from_rust_bytes(&bytes) };
            }
            true
        }
        Err(msg) => {
            unsafe { write_err(out_err, &msg) };
            false
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_gcp_metadata_project_id(
    out_proj: *mut BmStr,
    out_err: *mut BmStr,
) -> bool {
    let (base_key, bases) = resolve_gcp_metadata_bases();

    if base_key.is_empty() {
        if let Some(cached) = GCP_METADATA_PROJECT_ID.get() {
            if !out_proj.is_null() {
                unsafe { *out_proj = BmStr::from_rust_str(cached) };
            }
            return true;
        }
    } else {
        let lock = GCP_METADATA_PROJECT_OVERRIDE_CACHE.get_or_init(|| RwLock::new(None));
        let r = lock.read().unwrap_or_else(|e| e.into_inner());
        if let Some((ref k, ref proj)) = *r {
            if k == &base_key {
                if !out_proj.is_null() {
                    unsafe { *out_proj = BmStr::from_rust_str(proj) };
                }
                return true;
            }
        }
    }

    let client = match metadata_http_client() {
        Ok(c) => c,
        Err(e) => {
            unsafe { write_err(out_err, &e) };
            return false;
        }
    };

    let res: Result<String, String> = block_on(async move {
        let mut last_err = "GCP metadata project-id endpoint unreachable".to_string();
        for base in &bases {
            let url = format!("{}/computeMetadata/v1/project/project-id", base);
            match client
                .get(&url)
                .header("Metadata-Flavor", "Google")
                .send()
                .await
            {
                Ok(resp) => {
                    let status = resp.status().as_u16();
                    if status != 200 {
                        last_err =
                            format!("GCP metadata project-id endpoint returned HTTP {}", status);
                        continue;
                    }
                    match resp.text().await {
                        Ok(txt) => {
                            let proj = txt.trim();
                            if proj.is_empty() {
                                last_err =
                                    "GCP metadata project-id endpoint returned empty project ID"
                                        .to_string();
                                continue;
                            }
                            return Ok(proj.to_string());
                        }
                        Err(_) => {
                            last_err = "failed reading GCP metadata project-id response".to_string();
                        }
                    }
                }
                Err(e) => {
                    last_err = format!("GCP metadata project-id fetch failed ({})", e.without_url());
                }
            }
        }
        Err(last_err)
    });

    match res {
        Ok(proj) => {
            if base_key.is_empty() {
                let _ = GCP_METADATA_PROJECT_ID.set(proj.clone());
            } else {
                let lock = GCP_METADATA_PROJECT_OVERRIDE_CACHE.get_or_init(|| RwLock::new(None));
                let mut w = lock.write().unwrap_or_else(|e| e.into_inner());
                *w = Some((base_key, proj.clone()));
            }
            if !out_proj.is_null() {
                unsafe { *out_proj = BmStr::from_rust_str(&proj) };
            }
            true
        }
        Err(msg) => {
            unsafe { write_err(out_err, &msg) };
            false
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_gcp_firestore_request(
    method: BmStr,
    url: BmStr,
    project_id: BmStr,
    database_id: BmStr,
    auth_mode: BmStr,
    explicit_bearer: BmStr,
    body: BmStr,
    out_status: *mut i32,
    out_body: *mut BmStr,
    out_err: *mut BmStr,
) -> bool {
    let client = match async_http_client() {
        Ok(c) => c,
        Err(e) => {
            unsafe { write_err(out_err, &e) };
            return false;
        }
    };
    let method_str = method.to_owned_string();
    let req_method = match reqwest::Method::from_bytes(method_str.trim().as_bytes()) {
        Ok(m) => m,
        Err(e) => {
            unsafe { write_err(out_err, &format!("invalid HTTP method '{}': {}", method_str, e)) };
            return false;
        }
    };

    let url_str = url.to_owned_string();
    let proj_str = project_id.to_owned_string();
    let db_str = database_id.to_owned_string();
    let mode_raw = auth_mode.to_owned_string();
    let mode = mode_raw.trim().to_string();
    let explicit_tok = explicit_bearer.to_owned_string();
    let body_vec = body.as_bytes().to_vec();

    if mode == "bearer" && explicit_tok.trim().is_empty() {
        unsafe { write_err(out_err, "explicit bearer token is empty") };
        return false;
    }
    if !matches!(mode.as_str(), "emulator" | "bearer" | "metadata" | "none") {
        unsafe { write_err(out_err, &format!("unsupported Firestore auth_mode '{}'", mode)) };
        return false;
    }

    let x_goog_params = format!("project_id={}&database_id={}", proj_str.trim(), db_str.trim());
    let explicit_for_sanitize = explicit_tok.clone();

    let res = block_on(async move {
        let mut active_secret = String::new();
        let bearer_opt: Option<String> = match mode.as_str() {
            "emulator" => {
                let t = if explicit_tok.trim().is_empty() {
                    "owner".to_string()
                } else {
                    explicit_tok.trim().to_string()
                };
                active_secret.clone_from(&t);
                Some(t)
            }
            "bearer" => {
                let t = explicit_tok.trim().to_string();
                active_secret.clone_from(&t);
                Some(t)
            }
            "metadata" => {
                let t = get_gcp_metadata_token(None).await?;
                active_secret.clone_from(&t);
                Some(t)
            }
            "none" => None,
            _ => unreachable!(),
        };

        let send_once = |tok_opt: Option<&str>| {
            let mut req = client
                .request(req_method.clone(), &url_str)
                .header("x-goog-request-params", &x_goog_params);
            if let Some(tok) = tok_opt {
                req = req.header("Authorization", format!("Bearer {}", tok));
            }
            if !body_vec.is_empty() {
                req = req
                    .header("Content-Type", "application/json")
                    .body(body_vec.clone());
            }
            req.send()
        };

        let resp = send_once(bearer_opt.as_deref())
            .await
            .map_err(|e| sanitize_token_from_err(e.to_string(), &[&active_secret]))?;

        let status = resp.status().as_u16() as i32;
        if status == 401 && mode == "metadata" {
            let stale_tok = bearer_opt.unwrap_or_default();
            drop(resp);
            let refreshed = get_gcp_metadata_token(Some(&stale_tok))
                .await
                .map_err(|e| sanitize_token_from_err(e, &[&stale_tok]))?;
            let retry_resp = send_once(Some(&refreshed))
                .await
                .map_err(|e| sanitize_token_from_err(e.to_string(), &[&stale_tok, &refreshed]))?;
            let retry_status = retry_resp.status().as_u16() as i32;
            let retry_bytes = retry_resp
                .bytes()
                .await
                .map_err(|e| sanitize_token_from_err(e.to_string(), &[&stale_tok, &refreshed]))?;
            return Ok((retry_status, retry_bytes));
        }

        let bytes = resp
            .bytes()
            .await
            .map_err(|e| sanitize_token_from_err(e.to_string(), &[&active_secret]))?;
        Ok::<(i32, _), String>((status, bytes))
    });

    match res {
        Ok((status, bytes)) => {
            if !out_status.is_null() {
                unsafe { *out_status = status };
            }
            if !out_body.is_null() {
                unsafe { *out_body = BmStr::from_rust_bytes(&bytes) };
            }
            true
        }
        Err(msg) => {
            let clean = sanitize_token_from_err(msg, &[&explicit_for_sanitize]);
            unsafe { write_err(out_err, &clean) };
            false
        }
    }
}

struct RequestArenaGuard;

impl RequestArenaGuard {
    #[inline]
    fn enter() -> Self {
        bm_request_arena_enter();
        Self
    }
}

impl Drop for RequestArenaGuard {
    #[inline]
    fn drop(&mut self) {
        bm_request_arena_exit();
    }
}

fn trim_ascii_ows(mut s: &[u8]) -> &[u8] {
    while let Some(&b) = s.first() {
        if b == b' ' || b == b'\t' {
            s = &s[1..];
        } else {
            break;
        }
    }
    while let Some(&b) = s.last() {
        if b == b' ' || b == b'\t' {
            s = &s[..s.len() - 1];
        } else {
            break;
        }
    }
    s
}

fn parse_http_head(head: &[u8]) -> ((usize, usize), (usize, usize), usize) {
    let mut lines = head.split(|&b| b == b'\n');
    let first_raw = lines.next().unwrap_or(&[]);
    let first = first_raw.strip_suffix(b"\r").unwrap_or(first_raw);
    let base = head.as_ptr() as usize;

    let mut i = 0;
    while i < first.len() && first[i].is_ascii_whitespace() {
        i += 1;
    }
    let m_start = i;
    while i < first.len() && !first[i].is_ascii_whitespace() {
        i += 1;
    }
    let m_end = i;
    while i < first.len() && first[i].is_ascii_whitespace() {
        i += 1;
    }
    let p_start = i;
    while i < first.len() && !first[i].is_ascii_whitespace() {
        i += 1;
    }
    let p_end = i;

    let first_off = first.as_ptr() as usize - base;
    let method_range = (first_off + m_start, first_off + m_end);
    let path_range = (first_off + p_start, first_off + p_end);

    let mut content_length: usize = 0;
    for raw_line in lines {
        let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        if let Some(colon) = line.iter().position(|&b| b == b':') {
            let name = trim_ascii_ows(&line[..colon]);
            if name.eq_ignore_ascii_case(b"content-length") {
                let val = trim_ascii_ows(&line[colon + 1..]);
                if let Ok(s) = std::str::from_utf8(val) {
                    content_length = s.parse::<usize>().unwrap_or(0);
                }
            }
        }
    }
    (method_range, path_range, content_length)
}

fn contains_header_prefix(head: &[u8], prefix: &[u8]) -> bool {
    head.split(|&b| b == b'\n').any(|raw| {
        let line = raw.strip_suffix(b"\r").unwrap_or(raw);
        line.len() >= prefix.len() && line[..prefix.len()].eq_ignore_ascii_case(prefix)
    })
}

fn build_http_wire_resp(resp_bytes: &[u8], is_head: bool, allow_raw_and_html: bool) -> Vec<u8> {
    use std::io::Write as _;
    if allow_raw_and_html && resp_bytes.starts_with(b"HTTP/1.1 ") {
        if let Some(pos) = find_header_end(resp_bytes) {
            let resp_head = &resp_bytes[..pos];
            let resp_body = &resp_bytes[(pos + 4)..];
            let has_cl = contains_header_prefix(resp_head, b"content-length:");
            let has_conn = if has_cl {
                true
            } else {
                contains_header_prefix(resp_head, b"connection:")
            };
            let body_out = if is_head { &[][..] } else { resp_body };
            let mut wire = Vec::with_capacity(resp_head.len() + 64 + body_out.len());
            wire.extend_from_slice(resp_head);
            if !has_cl {
                let _ = write!(&mut wire, "\r\nContent-Length: {}", resp_body.len());
            }
            if !has_conn {
                wire.extend_from_slice(b"\r\nConnection: close");
            }
            wire.extend_from_slice(b"\r\n\r\n");
            wire.extend_from_slice(body_out);
            return wire;
        }
    }

    let trimmed = resp_bytes
        .iter()
        .copied()
        .find(|b| !b.is_ascii_whitespace());
    let content_type = if matches!(trimmed, Some(b'{') | Some(b'[')) {
        b"application/json; charset=utf-8".as_slice()
    } else if allow_raw_and_html
        && (resp_bytes.starts_with(b"<!DOCTYPE")
            || resp_bytes.starts_with(b"<!doctype")
            || resp_bytes.starts_with(b"<html"))
    {
        b"text/html; charset=utf-8".as_slice()
    } else {
        b"text/plain; charset=utf-8".as_slice()
    };
    let body_out = if is_head { &[][..] } else { resp_bytes };
    let mut wire = Vec::with_capacity(128 + body_out.len());
    wire.extend_from_slice(b"HTTP/1.1 200 OK\r\nContent-Type: ");
    wire.extend_from_slice(content_type);
    let _ = write!(
        &mut wire,
        "\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        resp_bytes.len()
    );
    wire.extend_from_slice(body_out);
    wire
}

async fn run_in_place_or_blocking<F, R>(f: F) -> Result<R, String>
where
    F: FnOnce() -> R + Send + 'static,
    R: Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| format!("handler task failed: {}", e))
}

#[no_mangle]
pub unsafe extern "C" fn bm_http_serve_once(
    port: u16,
    handler: Option<unsafe extern "C" fn(BmStr, BmStr, BmStr, *mut c_void) -> BmStr>,
    user_ctx: *mut c_void,
    out_err: *mut BmStr,
) -> bool {
    let Some(handler_fn) = handler else {
        unsafe { write_err(out_err, "bm_http_serve_once called with null handler") };
        return false;
    };
    let ctx_ptr = SendMutPtr(user_ctx);

    let res: Result<(), String> = block_on(async move {
        let listener = TcpListener::bind(("127.0.0.1", port))
            .await
            .map_err(|e| format!("bind 127.0.0.1:{} failed: {}", port, e))?;
        let (mut stream, _) = listener
            .accept()
            .await
            .map_err(|e| format!("accept failed: {}", e))?;
        let _ = stream.set_nodelay(true);

        let mut buf = Vec::with_capacity(4096);
        let mut chunk = [0u8; 4096];
        let header_end = loop {
            let n = stream
                .read(&mut chunk)
                .await
                .map_err(|e| format!("read failed: {}", e))?;
            if n == 0 {
                break None;
            }
            buf.extend_from_slice(&chunk[..n]);
            if let Some(pos) = find_header_end(&buf) {
                break Some(pos);
            }
            if buf.len() > 1024 * 1024 {
                return Err("HTTP headers exceeded 1 MiB".to_string());
            }
        };

        let (head_end, body_start) = match header_end {
            Some(pos) => (pos, pos + 4),
            None => (buf.len(), buf.len()),
        };
        let (method_range, path_range, content_length) = parse_http_head(&buf[..head_end]);

        while buf.len() - body_start < content_length {
            let n = stream
                .read(&mut chunk)
                .await
                .map_err(|e| format!("read body failed: {}", e))?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        if content_length > 0 && buf.len() - body_start > content_length {
            buf.truncate(body_start + content_length);
        }

        let wire_resp = run_in_place_or_blocking(move || {
            let _arena = RequestArenaGuard::enter();
            bm_core::bm_req_headers_enter_raw(&buf[..head_end]);
            let method = if method_range.0 < method_range.1 {
                &buf[method_range.0..method_range.1]
            } else {
                b"GET"
            };
            let path = if path_range.0 < path_range.1 {
                &buf[path_range.0..path_range.1]
            } else {
                b"/"
            };
            let body = &buf[body_start..];
            let m = BmStr::from_rust_bytes(method);
            let p = BmStr::from_rust_bytes(path);
            let b = BmStr::from_rust_bytes(body);
            let r = unsafe { handler_fn(m, p, b, ctx_ptr.as_ptr()) };
            let wire = build_http_wire_resp(r.as_bytes(), false, false);
            bm_str_release(m);
            bm_str_release(p);
            bm_str_release(b);
            bm_str_release(r);
            wire
        })
        .await?;

        stream
            .write_all(&wire_resp)
            .await
            .map_err(|e| format!("write response failed: {}", e))?;
        let _ = stream.shutdown().await;
        Ok(())
    });

    match res {
        Ok(()) => true,
        Err(msg) => {
            unsafe { write_err(out_err, &msg) };
            false
        }
    }
}

async fn handle_http_conn(
    mut stream: tokio::net::TcpStream,
    handler_fn: unsafe extern "C" fn(BmStr, BmStr, BmStr, *mut c_void) -> BmStr,
    ctx_ptr: SendMutPtr,
) -> Result<(), String> {
    const MAX_HEADER_BYTES: usize = 64 * 1024;
    const MAX_BODY_BYTES: usize = 2 * 1024 * 1024;

    let _ = stream.set_nodelay(true);

    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        let n = stream
            .read(&mut chunk)
            .await
            .map_err(|e| format!("read failed: {}", e))?;
        if n == 0 {
            break None;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = find_header_end(&buf) {
            break Some(pos);
        }
        if buf.len() > MAX_HEADER_BYTES {
            let resp = b"HTTP/1.1 431 Request Header Fields Too Large\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(resp).await;
            let _ = stream.shutdown().await;
            return Ok(());
        }
    };

    if buf.is_empty() {
        return Ok(());
    }

    let (head_end, body_start) = match header_end {
        Some(pos) => (pos, pos + 4),
        None => (buf.len(), buf.len()),
    };
    let (method_range, path_range, content_length) = parse_http_head(&buf[..head_end]);

    if content_length > MAX_BODY_BYTES {
        let resp = b"HTTP/1.1 413 Payload Too Large\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: 40\r\nConnection: close\r\n\r\n{\"ok\":false,\"error\":\"payload too large\"}";
        let _ = stream.write_all(resp).await;
        let _ = stream.shutdown().await;
        return Ok(());
    }

    while buf.len() - body_start < content_length {
        let n = stream
            .read(&mut chunk)
            .await
            .map_err(|e| format!("read body failed: {}", e))?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() - body_start > MAX_BODY_BYTES {
            break;
        }
    }
    if buf.len() - body_start > content_length {
        buf.truncate(body_start + content_length);
    }

    let wire_resp = run_in_place_or_blocking(move || {
        let _arena = RequestArenaGuard::enter();
        bm_core::bm_req_headers_enter_raw(&buf[..head_end]);
        let method = if method_range.0 < method_range.1 {
            &buf[method_range.0..method_range.1]
        } else {
            b"GET"
        };
        let path = if path_range.0 < path_range.1 {
            &buf[path_range.0..path_range.1]
        } else {
            b"/"
        };
        let body = &buf[body_start..];
        let is_head = method.eq_ignore_ascii_case(b"HEAD");
        let m = BmStr::from_rust_bytes(method);
        let p = BmStr::from_rust_bytes(path);
        let b = BmStr::from_rust_bytes(body);
        let r = unsafe { handler_fn(m, p, b, ctx_ptr.as_ptr()) };
        let wire = build_http_wire_resp(r.as_bytes(), is_head, true);
        bm_str_release(m);
        bm_str_release(p);
        bm_str_release(b);
        bm_str_release(r);
        wire
    })
    .await?;

    stream
        .write_all(&wire_resp)
        .await
        .map_err(|e| format!("write response failed: {}", e))?;
    let _ = stream.shutdown().await;
    Ok(())
}

#[no_mangle]
pub unsafe extern "C" fn bm_http_serve(
    host: BmStr,
    port: u16,
    handler: Option<unsafe extern "C" fn(BmStr, BmStr, BmStr, *mut c_void) -> BmStr>,
    user_ctx: *mut c_void,
    out_err: *mut BmStr,
) -> bool {
    let Some(handler_fn) = handler else {
        unsafe { write_err(out_err, "bm_http_serve called with null handler") };
        return false;
    };
    let raw_host = host.to_owned_string();
    let bind_host = if raw_host.trim().is_empty() {
        "0.0.0.0".to_string()
    } else {
        raw_host.trim().to_string()
    };
    let ctx_ptr = SendMutPtr(user_ctx);

    let res: Result<(), String> = block_on(async move {
        let listener = TcpListener::bind((bind_host.as_str(), port))
            .await
            .map_err(|e| format!("bind {}:{} failed: {}", bind_host, port, e))?;
        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    tokio::spawn(async move {
                        let _ = handle_http_conn(stream, handler_fn, ctx_ptr).await;
                    });
                }
                Err(e) => {
                    eprintln!("http accept warning: {}", e);
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }
        }
    });

    match res {
        Ok(()) => true,
        Err(msg) => {
            unsafe { write_err(out_err, &msg) };
            false
        }
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use bm_core::{bm_bytes_from_str, bm_bytes_release};
    use std::sync::atomic::{AtomicUsize, Ordering};

    static METADATA_ENV_LOCK: Mutex<()> = Mutex::new(());

    fn bms(s: &str) -> BmStr {
        BmStr::from_rust_str(s)
    }

    fn take_str(s: BmStr) -> String {
        let out = s.to_owned_string();
        bm_str_release(s);
        out
    }

    async fn read_one_http_request(
        stream: &mut tokio::net::TcpStream,
        buf: &mut Vec<u8>,
    ) -> Option<(String, String, Vec<(String, String)>, Vec<u8>)> {
        let mut chunk = [0u8; 4096];
        let header_end = loop {
            if let Some(pos) = find_header_end(buf) {
                break pos;
            }
            let n = stream.read(&mut chunk).await.ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&chunk[..n]);
        };
        let head_end = header_end;
        let body_start = header_end + 4;
        let (m_range, p_range, content_len) = parse_http_head(&buf[..head_end]);
        while buf.len() - body_start < content_len {
            let n = stream.read(&mut chunk).await.ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        let method = String::from_utf8_lossy(&buf[m_range.0..m_range.1]).into_owned();
        let path = String::from_utf8_lossy(&buf[p_range.0..p_range.1]).into_owned();
        let mut headers = Vec::new();
        for raw_line in buf[..head_end].split(|&b| b == b'\n').skip(1) {
            let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
            if let Some(colon) = line.iter().position(|&b| b == b':') {
                let k = String::from_utf8_lossy(trim_ascii_ows(&line[..colon]))
                    .to_ascii_lowercase();
                let v = String::from_utf8_lossy(trim_ascii_ows(&line[colon + 1..])).into_owned();
                headers.push((k, v));
            }
        }
        let body = buf[body_start..body_start + content_len].to_vec();
        buf.drain(..body_start + content_len);
        Some((method, path, headers, body))
    }

    async fn write_keepalive_resp(
        stream: &mut tokio::net::TcpStream,
        status: u16,
        reason: &str,
        body: &str,
    ) {
        let wire = format!(
            "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{}",
            status,
            reason,
            body.len(),
            body
        );
        let _ = stream.write_all(wire.as_bytes()).await;
    }

    #[test]
    fn async_client_reuses_keepalive_connection_across_methods() {
        let accepted = Arc::new(AtomicUsize::new(0));
        let req_count = Arc::new(AtomicUsize::new(0));

        let acc_c = Arc::clone(&accepted);
        let req_c = Arc::clone(&req_count);
        let port = block_on(async move {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let port = listener.local_addr().unwrap().port();
            tokio::spawn(async move {
                while let Ok((mut stream, _)) = listener.accept().await {
                    acc_c.fetch_add(1, Ordering::SeqCst);
                    let req_inner = Arc::clone(&req_c);
                    tokio::spawn(async move {
                        let mut buf = Vec::new();
                        while let Some((method, path, _hdrs, _body)) =
                            read_one_http_request(&mut stream, &mut buf).await
                        {
                            req_inner.fetch_add(1, Ordering::SeqCst);
                            if path == "/missing" {
                                write_keepalive_resp(
                                    &mut stream,
                                    404,
                                    "Not Found",
                                    r#"{"error":"missing"}"#,
                                )
                                .await;
                            } else {
                                let body = format!(r#"{{"method":"{}","path":"{}"}}"#, method, path);
                                write_keepalive_resp(&mut stream, 200, "OK", &body).await;
                            }
                        }
                    });
                }
            });
            port
        });

        let base = format!("http://127.0.0.1:{}", port);

        // 5 sequential calls across bm_http_call_raw and bm_http_request (GET, POST, PATCH, DELETE, 404 GET)
        for (method, path, expected_status) in [
            ("GET", "/d1", 200),
            ("POST", "/d1", 200),
            ("PATCH", "/d1", 200),
            ("DELETE", "/d1", 200),
            ("GET", "/missing", 404),
        ] {
            let mut status: i32 = 0;
            let mut body = BmStr::empty();
            let mut err = BmStr::empty();
            let m = bms(method);
            let u = bms(&format!("{}{}", base, path));
            let b = if method == "POST" || method == "PATCH" {
                bms(r#"{"x":1}"#)
            } else {
                BmStr::empty()
            };
            let ok = unsafe {
                bm_http_call_raw(
                    m,
                    u,
                    std::ptr::null(),
                    b,
                    &mut status,
                    &mut body,
                    &mut err,
                )
            };
            bm_str_release(m);
            bm_str_release(u);
            bm_str_release(b);
            assert!(ok, "bm_http_call_raw transport failed: {}", take_str(err));
            assert_eq!(status, expected_status);
            let body_s = take_str(body);
            if expected_status == 200 {
                assert!(body_s.contains(method));
            }
        }

        // Also call refactored bm_http_request on the exact same host:port -> still reuses keep-alive socket!
        {
            let m = bms("PATCH");
            let u = bms(&format!("{}/via_req", base));
            let payload_s = bms(r#"{"hello":true}"#);
            let payload_b = bm_bytes_from_str(payload_s);
            let mut resp_json = BmStr::empty();
            let mut err = BmStr::empty();
            let ok = unsafe {
                bm_http_request(
                    m,
                    u,
                    std::ptr::null(),
                    payload_b,
                    &mut resp_json,
                    &mut err,
                )
            };
            bm_str_release(m);
            bm_str_release(u);
            bm_bytes_release(payload_b);
            bm_str_release(payload_s);
            assert!(ok);
            let env: serde_json::Value = serde_json::from_str(&take_str(resp_json)).unwrap();
            assert_eq!(env["status"], 200);
        }

        assert_eq!(req_count.load(Ordering::SeqCst), 6);
        assert_eq!(
            accepted.load(Ordering::SeqCst),
            1,
            "expected all 6 sequential HTTP calls to reuse 1 pooled keep-alive TCP socket"
        );
    }

    #[test]
    fn gcp_metadata_32_thread_singleflight_reactive_401_and_emulator_modes() {
        let _guard = METADATA_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());

        let token_hits = Arc::new(AtomicUsize::new(0));
        let proj_hits = Arc::new(AtomicUsize::new(0));
        let fs_hits = Arc::new(AtomicUsize::new(0));
        // Phase 0: accept tok_v1; Phase 1: reject tok_v1 with 401 and accept tok_v2.
        let phase = Arc::new(AtomicUsize::new(0));

        let th_c = Arc::clone(&token_hits);
        let ph_c = Arc::clone(&proj_hits);
        let fh_c = Arc::clone(&fs_hits);
        let phase_c = Arc::clone(&phase);

        let port = block_on(async move {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let port = listener.local_addr().unwrap().port();
            tokio::spawn(async move {
                while let Ok((mut stream, _)) = listener.accept().await {
                    let th = Arc::clone(&th_c);
                    let ph = Arc::clone(&ph_c);
                    let fh = Arc::clone(&fh_c);
                    let phs = Arc::clone(&phase_c);
                    tokio::spawn(async move {
                        let mut buf = Vec::new();
                        while let Some((_method, path, hdrs, body)) =
                            read_one_http_request(&mut stream, &mut buf).await
                        {
                            let get_hdr = |name: &str| -> Option<&str> {
                                hdrs.iter()
                                    .find(|(k, _)| k == name)
                                    .map(|(_, v)| v.as_str())
                            };
                            if path.starts_with("/computeMetadata/v1/project/project-id") {
                                assert_eq!(get_hdr("metadata-flavor"), Some("Google"));
                                ph.fetch_add(1, Ordering::SeqCst);
                                write_keepalive_resp(&mut stream, 200, "OK", "mock-gcp-proj\n")
                                    .await;
                            } else if path.starts_with(
                                "/computeMetadata/v1/instance/service-accounts/default/token",
                            ) {
                                assert_eq!(get_hdr("metadata-flavor"), Some("Google"));
                                let n = th.fetch_add(1, Ordering::SeqCst) + 1;
                                // Delay 35ms so 32 concurrent stampede threads overlap in singleflight!
                                tokio::time::sleep(Duration::from_millis(35)).await;
                                let tok_json = format!(
                                    r#"{{"access_token":"secret_meta_tok_v{}","expires_in":3600,"token_type":"Bearer"}}"#,
                                    n
                                );
                                write_keepalive_resp(&mut stream, 200, "OK", &tok_json).await;
                            } else if path.starts_with("/v1/projects/") {
                                fh.fetch_add(1, Ordering::SeqCst);
                                let xg = get_hdr("x-goog-request-params").unwrap_or("");
                                assert_eq!(xg, "project_id=mock-gcp-proj&database_id=orders-ent");
                                if !body.is_empty() {
                                    assert_eq!(get_hdr("content-type"), Some("application/json"));
                                }
                                let auth = get_hdr("authorization").unwrap_or("");
                                let cur_phase = phs.load(Ordering::SeqCst);
                                if path.ends_with("/emu") {
                                    assert_eq!(auth, "Bearer owner");
                                    write_keepalive_resp(&mut stream, 200, "OK", r#"{"emu":true}"#)
                                        .await;
                                } else if path.ends_with("/explicit") {
                                    assert_eq!(auth, "Bearer super_secret_explicit_999");
                                    write_keepalive_resp(
                                        &mut stream,
                                        200,
                                        "OK",
                                        r#"{"explicit":true}"#,
                                    )
                                    .await;
                                } else if cur_phase == 0 {
                                    if auth == "Bearer secret_meta_tok_v1" {
                                        write_keepalive_resp(
                                            &mut stream,
                                            200,
                                            "OK",
                                            r#"{"ok":true,"v":1}"#,
                                        )
                                        .await;
                                    } else {
                                        write_keepalive_resp(
                                            &mut stream,
                                            401,
                                            "Unauthorized",
                                            r#"{"error":"bad token"}"#,
                                        )
                                        .await;
                                    }
                                } else if auth == "Bearer secret_meta_tok_v2" {
                                    write_keepalive_resp(
                                        &mut stream,
                                        200,
                                        "OK",
                                        r#"{"ok":true,"v":2}"#,
                                    )
                                    .await;
                                } else {
                                    write_keepalive_resp(
                                        &mut stream,
                                        401,
                                        "Unauthorized",
                                        r#"{"error":"token expired"}"#,
                                    )
                                    .await;
                                }
                            } else {
                                write_keepalive_resp(&mut stream, 404, "Not Found", "{}").await;
                            }
                        }
                    });
                }
            });
            port
        });

        let base_url = format!("http://127.0.0.1:{}", port);
        std::env::set_var("BM_GCP_METADATA_URL", &base_url);

        // 1. Metadata Project ID discovery + caching
        for _ in 0..3 {
            let mut proj = BmStr::empty();
            let mut err = BmStr::empty();
            let ok = unsafe { bm_gcp_metadata_project_id(&mut proj, &mut err) };
            assert!(ok, "project id failed: {}", take_str(err));
            assert_eq!(take_str(proj), "mock-gcp-proj");
        }
        assert_eq!(
            proj_hits.load(Ordering::SeqCst),
            1,
            "project-id should be cached after first fetch"
        );

        // 2. 32-thread concurrent Metadata token stampede -> MUST coalesce into 1 upstream /token request!
        let barrier = Arc::new(std::sync::Barrier::new(32));
        let mut handles = Vec::with_capacity(32);
        for _ in 0..32 {
            let bar = Arc::clone(&barrier);
            let url = format!(
                "{}/v1/projects/mock-gcp-proj/databases/orders-ent/documents/orders/o1",
                base_url
            );
            handles.push(std::thread::spawn(move || {
                bar.wait();
                let mut status: i32 = 0;
                let mut body = BmStr::empty();
                let mut err = BmStr::empty();
                let ok = unsafe {
                    bm_gcp_firestore_request(
                        bms("GET"),
                        bms(&url),
                        bms("mock-gcp-proj"),
                        bms("orders-ent"),
                        bms("metadata"),
                        BmStr::empty(),
                        BmStr::empty(),
                        &mut status,
                        &mut body,
                        &mut err,
                    )
                };
                assert!(ok, "stampede call failed: {}", take_str(err));
                assert_eq!(status, 200);
                let b = take_str(body);
                assert!(b.contains(r#""v":1"#));
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(
            token_hits.load(Ordering::SeqCst),
            1,
            "32-thread stampede must issue exactly 1 Metadata token HTTP request"
        );
        assert_eq!(fs_hits.load(Ordering::SeqCst), 32);

        // 3. Reactive 401 invalidation + 1x retry -> rotates from v1 to v2 seamlessly!
        phase.store(1, Ordering::SeqCst);
        {
            let mut status: i32 = 0;
            let mut body = BmStr::empty();
            let mut err = BmStr::empty();
            let url = format!(
                "{}/v1/projects/mock-gcp-proj/databases/orders-ent/documents/orders/o1",
                base_url
            );
            let ok = unsafe {
                bm_gcp_firestore_request(
                    bms("POST"),
                    bms(&url),
                    bms("mock-gcp-proj"),
                    bms("orders-ent"),
                    bms("metadata"),
                    BmStr::empty(),
                    bms(r#"{"fields":{}}"#),
                    &mut status,
                    &mut body,
                    &mut err,
                )
            };
            assert!(ok, "reactive 401 retry failed: {}", take_str(err));
            assert_eq!(status, 200);
            assert!(take_str(body).contains(r#""v":2"#));
            assert_eq!(
                token_hits.load(Ordering::SeqCst),
                2,
                "reactive 401 must trigger exactly 1 token refresh"
            );
        }

        // 4. Emulator `Bearer owner` and explicit `bearer` mode + secret hygiene on transport error
        {
            let mut status: i32 = 0;
            let mut body = BmStr::empty();
            let mut err = BmStr::empty();
            let emu_url = format!("{}/v1/projects/mock-gcp-proj/emu", base_url);
            let ok = unsafe {
                bm_gcp_firestore_request(
                    bms("GET"),
                    bms(&emu_url),
                    bms("mock-gcp-proj"),
                    bms("orders-ent"),
                    bms("emulator"),
                    BmStr::empty(),
                    BmStr::empty(),
                    &mut status,
                    &mut body,
                    &mut err,
                )
            };
            assert!(ok);
            assert_eq!(status, 200);
            assert!(take_str(body).contains("emu"));

            let exp_url = format!("{}/v1/projects/mock-gcp-proj/explicit", base_url);
            let mut body2 = BmStr::empty();
            let ok2 = unsafe {
                bm_gcp_firestore_request(
                    bms("POST"),
                    bms(&exp_url),
                    bms("mock-gcp-proj"),
                    bms("orders-ent"),
                    bms("bearer"),
                    bms("super_secret_explicit_999"),
                    bms("{}"),
                    &mut status,
                    &mut body2,
                    &mut err,
                )
            };
            assert!(ok2);
            assert_eq!(status, 200);
            assert!(take_str(body2).contains("explicit"));

            // Transport failure must NEVER leak bearer token in out_err
            let mut fail_err = BmStr::empty();
            let ok_fail = unsafe {
                bm_gcp_firestore_request(
                    bms("GET"),
                    bms("http://127.0.0.1:1/v1/unreachable"),
                    bms("mock-gcp-proj"),
                    bms("orders-ent"),
                    bms("bearer"),
                    bms("never_leak_this_secret_token_xyz"),
                    BmStr::empty(),
                    &mut status,
                    &mut body2,
                    &mut fail_err,
                )
            };
            assert!(!ok_fail);
            let err_msg = take_str(fail_err);
            assert!(!err_msg.is_empty());
            assert!(
                !err_msg.contains("never_leak_this_secret_token_xyz"),
                "token leaked into error message: {}",
                err_msg
            );
        }

        std::env::remove_var("BM_GCP_METADATA_URL");
    }
}
