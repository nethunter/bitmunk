//! Structured concurrency scheduler (lazy multi-threaded Tokio runtime),
//! bounded `BmChannel`, and HTTP client/server runtime hooks for Bitmunk.

use std::collections::VecDeque;
use std::os::raw::c_void;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::runtime::{Builder, Handle, Runtime};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::types_rt::{
    bm_list_get, bm_list_len, bm_str_release, list_elem_size, map_extract_str_headers, write_err,
    BmBytes, BmDuration, BmList, BmMap, BmStr,
};

// ============================================================================
// Lazy Global Tokio Runtime & HTTP Client
// ============================================================================

static RUNTIME: OnceLock<Runtime> = OnceLock::new();
static HTTP_CLIENT: OnceLock<reqwest::blocking::Client> = OnceLock::new();

pub(crate) fn runtime() -> &'static Runtime {
    RUNTIME.get_or_init(|| {
        let threads = std::thread::available_parallelism()
            .map(|n| n.get().clamp(2, 16))
            .unwrap_or(4);
        Builder::new_multi_thread()
            .worker_threads(threads)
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

    let max_conc = limit.max(1) as usize;
    let items_base = SendConstPtr(items);
    let results_base = SendMutPtr(out_results);
    let env_ptr = SendMutPtr(env);
    let deadline = opt_timeout(timeout);

    let res: Result<(), String> = block_on(async move {
        let sem = Arc::new(Semaphore::new(max_conc));
        let mut join_set = JoinSet::new();

        for i in 0..(count as usize) {
            let sem_cloned = Arc::clone(&sem);
            let item_ptr = SendConstPtr(if item_size > 0 {
                unsafe { (items_base.as_ptr() as *const u8).add(i * item_size) as *const c_void }
            } else {
                items_base.as_ptr()
            });
            let out_ptr = SendMutPtr(if result_size > 0 {
                unsafe { (results_base.as_ptr() as *mut u8).add(i * result_size) as *mut c_void }
            } else {
                results_base.as_ptr()
            });
            join_set.spawn(async move {
                let permit = sem_cloned
                    .acquire_owned()
                    .await
                    .map_err(|e| format!("semaphore closed: {}", e))?;
                let join_res = tokio::task::spawn_blocking(move || {
                    let _keep = permit;
                    unsafe { func(item_ptr.as_ptr(), env_ptr.as_ptr(), out_ptr.as_ptr()) };
                })
                .await;
                join_res.map_err(|e| format!("par_map task failed: {}", e))
            });
        }

        let wait_all = async {
            while let Some(res) = join_set.join_next().await {
                match res {
                    Ok(Ok(())) => {}
                    Ok(Err(msg)) => {
                        join_set.abort_all();
                        return Err(msg);
                    }
                    Err(e) => {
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

#[no_mangle]
pub unsafe extern "C" fn bm_http_request(
    method: BmStr,
    url: BmStr,
    headers: *const BmList,
    body: BmBytes,
    out_resp_json: *mut BmStr,
    out_err: *mut BmStr,
) -> bool {
    let client = match reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(120))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            unsafe { write_err(out_err, &format!("failed to build HTTP client: {}", e)) };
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
    let mut req = client.request(req_method, &url_str);

    if !headers.is_null() && unsafe { list_elem_size(headers) } == std::mem::size_of::<BmStr>() {
        let n = unsafe { bm_list_len(headers) };
        for i in 0..n {
            let mut s = BmStr::empty();
            if unsafe { bm_list_get(headers, i, (&mut s as *mut BmStr) as *mut c_void) } {
                let line = s.to_owned_string();
                if let Some((k, v)) = line.split_once(':') {
                    req = req.header(k.trim(), v.trim());
                }
            }
        }
    }

    let body_slice = body.as_bytes();
    if !body_slice.is_empty() {
        req = req.body(body_slice.to_vec());
    }

    match req.send() {
        Ok(resp) => {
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
            let resp_body = match resp.text() {
                Ok(t) => t,
                Err(e) => {
                    unsafe { write_err(out_err, &e.to_string()) };
                    return false;
                }
            };
            let payload = serde_json::json!({
                "status": status,
                "location": location,
                "www_authenticate": www_authenticate,
                "docker_content_digest": docker_content_digest,
                "content_type": content_type,
                "body": resp_body,
            });
            if !out_resp_json.is_null() {
                unsafe { *out_resp_json = BmStr::from_rust_str(&payload.to_string()) };
            }
            true
        }
        Err(e) => {
            unsafe { write_err(out_err, &e.to_string()) };
            false
        }
    }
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

        let (head_bytes, mut body_bytes) = match header_end {
            Some(pos) => (buf[..pos].to_vec(), buf[(pos + 4)..].to_vec()),
            None => (buf, Vec::new()),
        };

        let head_str = String::from_utf8_lossy(&head_bytes);
        let mut lines = head_str.split("\r\n");
        let req_line = lines.next().unwrap_or("");
        let mut parts = req_line.split_whitespace();
        let method = parts.next().unwrap_or("GET").to_string();
        let path = parts.next().unwrap_or("/").to_string();

        let mut content_length: usize = 0;
        for line in lines {
            if let Some((name, val)) = line.split_once(':') {
                if name.trim().eq_ignore_ascii_case("content-length") {
                    content_length = val.trim().parse::<usize>().unwrap_or(0);
                }
            }
        }

        while body_bytes.len() < content_length {
            let n = stream
                .read(&mut chunk)
                .await
                .map_err(|e| format!("read body failed: {}", e))?;
            if n == 0 {
                break;
            }
            body_bytes.extend_from_slice(&chunk[..n]);
        }
        if body_bytes.len() > content_length && content_length > 0 {
            body_bytes.truncate(content_length);
        }

        let resp_body = tokio::task::spawn_blocking(move || {
            let m = BmStr::from_rust_str(&method);
            let p = BmStr::from_rust_str(&path);
            let b = BmStr::from_rust_bytes(&body_bytes);
            let r = unsafe { handler_fn(m, p, b, ctx_ptr.as_ptr()) };
            let out = r.as_bytes().to_vec();
            bm_str_release(m);
            bm_str_release(p);
            bm_str_release(b);
            bm_str_release(r);
            out
        })
        .await
        .map_err(|e| format!("handler task failed: {}", e))?;

        let trimmed = resp_body
            .iter()
            .copied()
            .find(|b| !b.is_ascii_whitespace());
        let content_type = if matches!(trimmed, Some(b'{') | Some(b'[')) {
            "application/json; charset=utf-8"
        } else {
            "text/plain; charset=utf-8"
        };
        let header = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            content_type,
            resp_body.len()
        );
        stream
            .write_all(header.as_bytes())
            .await
            .map_err(|e| format!("write header failed: {}", e))?;
        stream
            .write_all(&resp_body)
            .await
            .map_err(|e| format!("write body failed: {}", e))?;
        stream
            .flush()
            .await
            .map_err(|e| format!("flush failed: {}", e))?;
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
            let _ = stream.flush().await;
            return Ok(());
        }
    };

    if buf.is_empty() {
        return Ok(());
    }

    let (head_bytes, mut body_bytes) = match header_end {
        Some(pos) => (buf[..pos].to_vec(), buf[(pos + 4)..].to_vec()),
        None => (buf, Vec::new()),
    };

    let head_str = String::from_utf8_lossy(&head_bytes);
    let mut lines = head_str.split("\r\n");
    let req_line = lines.next().unwrap_or("");
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("GET").to_string();
    let path = parts.next().unwrap_or("/").to_string();

    let mut content_length: usize = 0;
    for line in lines {
        if let Some((name, val)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                content_length = val.trim().parse::<usize>().unwrap_or(0);
            }
        }
    }

    if content_length > MAX_BODY_BYTES {
        let body = b"{\"ok\":false,\"error\":\"payload too large\"}";
        let hdr = format!(
            "HTTP/1.1 413 Payload Too Large\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(hdr.as_bytes()).await;
        let _ = stream.write_all(body).await;
        let _ = stream.flush().await;
        return Ok(());
    }

    while body_bytes.len() < content_length {
        let n = stream
            .read(&mut chunk)
            .await
            .map_err(|e| format!("read body failed: {}", e))?;
        if n == 0 {
            break;
        }
        body_bytes.extend_from_slice(&chunk[..n]);
        if body_bytes.len() > MAX_BODY_BYTES {
            break;
        }
    }
    if body_bytes.len() > content_length {
        body_bytes.truncate(content_length);
    }

    let is_head = method.eq_ignore_ascii_case("HEAD");
    let resp_bytes = tokio::task::spawn_blocking(move || {
        let m = BmStr::from_rust_str(&method);
        let p = BmStr::from_rust_str(&path);
        let b = BmStr::from_rust_bytes(&body_bytes);
        let r = unsafe { handler_fn(m, p, b, ctx_ptr.as_ptr()) };
        let out = r.as_bytes().to_vec();
        bm_str_release(m);
        bm_str_release(p);
        bm_str_release(b);
        bm_str_release(r);
        out
    })
    .await
    .map_err(|e| format!("handler task failed: {}", e))?;

    if resp_bytes.starts_with(b"HTTP/1.1 ") {
        if let Some(pos) = find_header_end(&resp_bytes) {
            let resp_head = String::from_utf8_lossy(&resp_bytes[..pos]);
            let resp_body = &resp_bytes[(pos + 4)..];
            let has_cl = resp_head.split("\r\n").any(|l| {
                l.len() >= 15 && l[..15].eq_ignore_ascii_case("content-length:")
            });
            let final_head = if has_cl {
                format!("{}\r\n\r\n", resp_head)
            } else {
                let has_conn = resp_head.split("\r\n").any(|l| {
                    l.len() >= 11 && l[..11].eq_ignore_ascii_case("connection:")
                });
                if has_conn {
                    format!("{}\r\nContent-Length: {}\r\n\r\n", resp_head, resp_body.len())
                } else {
                    format!(
                        "{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        resp_head,
                        resp_body.len()
                    )
                }
            };
            stream
                .write_all(final_head.as_bytes())
                .await
                .map_err(|e| format!("write header failed: {}", e))?;
            if !is_head {
                stream
                    .write_all(resp_body)
                    .await
                    .map_err(|e| format!("write body failed: {}", e))?;
            }
            stream
                .flush()
                .await
                .map_err(|e| format!("flush failed: {}", e))?;
            let _ = stream.shutdown().await;
            return Ok(());
        }
    }

    let trimmed = resp_bytes
        .iter()
        .copied()
        .find(|b| !b.is_ascii_whitespace());
    let content_type = if matches!(trimmed, Some(b'{') | Some(b'[')) {
        "application/json; charset=utf-8"
    } else if resp_bytes.starts_with(b"<!DOCTYPE")
        || resp_bytes.starts_with(b"<!doctype")
        || resp_bytes.starts_with(b"<html")
    {
        "text/html; charset=utf-8"
    } else {
        "text/plain; charset=utf-8"
    };
    let header = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        content_type,
        resp_bytes.len()
    );
    stream
        .write_all(header.as_bytes())
        .await
        .map_err(|e| format!("write header failed: {}", e))?;
    if !is_head {
        stream
            .write_all(&resp_bytes)
            .await
            .map_err(|e| format!("write body failed: {}", e))?;
    }
    stream
        .flush()
        .await
        .map_err(|e| format!("flush failed: {}", e))?;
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
