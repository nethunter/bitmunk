//! Liveness telemetry runtime (`bm_liveness_init`, `bm_liveness_flush`) with
//! async-signal-safe `SIGUSR1` self-pipe handling, `atexit` registration, and
//! `flock`-serialized atomic JSON merging.

use std::ffi::CStr;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::raw::{c_char, c_int, c_void};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};
use std::sync::{Mutex, Once};

use serde_json::{json, Map, Value};

#[repr(C)]
#[derive(Copy, Clone)]
pub struct BmCovSite {
    pub id: u64,
    pub fn_name: *const c_char,
    pub file: *const c_char,
    pub line: i32,
}

#[derive(Clone)]
struct OwnedCovSite {
    id: u64,
    kind: &'static str,
    fn_name: String,
    file: String,
    line: i32,
}

struct LivenessState {
    path: PathBuf,
    sites: Vec<OwnedCovSite>,
    counters_ptr: usize,
    count: usize,
    is_test_run: bool,
    last_flushed: Vec<u64>,
}

static STATE: Mutex<Option<LivenessState>> = Mutex::new(None);
static INIT_HOOKS: Once = Once::new();
static SIG_WRITE_FD: AtomicI32 = AtomicI32::new(-1);
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

unsafe fn cstr_or_empty(ptr: *const c_char) -> String {
    if ptr.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned()
    }
}

fn infer_site_kind(fn_name: &str) -> &'static str {
    if fn_name.starts_with("branch:")
        || fn_name.contains("::branch")
        || fn_name.contains("@branch")
    {
        "branch"
    } else {
        "fn"
    }
}

extern "C" fn sigusr1_handler(_sig: c_int) {
    // Strictly async-signal-safe: write a single byte to the non-blocking self-pipe.
    let fd = SIG_WRITE_FD.load(Ordering::Relaxed);
    if fd >= 0 {
        let byte: u8 = 1;
        unsafe {
            let _ = libc::write(fd, (&byte as *const u8) as *const c_void, 1);
        }
    }
}

fn install_hooks_once() {
    INIT_HOOKS.call_once(|| {
        unsafe {
            libc::atexit(bm_liveness_flush);
        }

        let mut fds = [0 as c_int; 2];
        let rc = unsafe { libc::pipe(fds.as_mut_ptr()) };
        if rc == 0 {
            let read_fd = fds[0];
            let write_fd = fds[1];
            unsafe {
                // Non-blocking write end so signal handler can never block.
                let wflags = libc::fcntl(write_fd, libc::F_GETFL);
                if wflags >= 0 {
                    libc::fcntl(write_fd, libc::F_SETFL, wflags | libc::O_NONBLOCK);
                }
                libc::fcntl(read_fd, libc::F_SETFD, libc::FD_CLOEXEC);
                libc::fcntl(write_fd, libc::F_SETFD, libc::FD_CLOEXEC);
            }
            SIG_WRITE_FD.store(write_fd, Ordering::Release);

            let _ = std::thread::Builder::new()
                .name("bm-liveness".to_string())
                .spawn(move || {
                    let mut buf = [0u8; 64];
                    loop {
                        let n = unsafe {
                            libc::read(read_fd, buf.as_mut_ptr() as *mut c_void, buf.len())
                        };
                        if n > 0 {
                            bm_liveness_flush();
                        } else if n == 0 {
                            break;
                        } else {
                            let err = std::io::Error::last_os_error();
                            if err.raw_os_error() == Some(libc::EINTR) {
                                continue;
                            }
                            break;
                        }
                    }
                });

            unsafe {
                let mut sa: libc::sigaction = std::mem::zeroed();
                sa.sa_sigaction = sigusr1_handler as *const () as usize;
                sa.sa_flags = libc::SA_RESTART;
                libc::sigemptyset(&mut sa.sa_mask);
                libc::sigaction(libc::SIGUSR1, &sa, std::ptr::null_mut());
            }
        }
    });
}

#[no_mangle]
pub unsafe extern "C" fn bm_liveness_init(
    path: *const c_char,
    sites: *const BmCovSite,
    counters: *mut AtomicU64,
    count: usize,
    is_test_run: i32,
) {
    let path_str = unsafe { cstr_or_empty(path) };
    if path_str.is_empty() {
        return;
    }

    let mut owned_sites = Vec::with_capacity(count);
    if !sites.is_null() && count > 0 {
        for i in 0..count {
            let s = unsafe { &*sites.add(i) };
            let fn_name = unsafe { cstr_or_empty(s.fn_name) };
            let file = unsafe { cstr_or_empty(s.file) };
            owned_sites.push(OwnedCovSite {
                id: s.id,
                kind: infer_site_kind(&fn_name),
                fn_name,
                file,
                line: s.line,
            });
        }
    }

    {
        let mut guard = match STATE.lock() {
            Ok(g) => g,
            Err(e) => e.into_inner(),
        };
        *guard = Some(LivenessState {
            path: PathBuf::from(path_str),
            sites: owned_sites,
            counters_ptr: counters as usize,
            count,
            is_test_run: is_test_run != 0,
            last_flushed: vec![0u64; count],
        });
    }

    install_hooks_once();
}

struct FlockGuard {
    file: File,
}

impl FlockGuard {
    fn lock(lock_path: &Path) -> std::io::Result<Self> {
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(lock_path)?;
        loop {
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
            if rc == 0 {
                break;
            }
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() != Some(libc::EINTR) {
                return Err(err);
            }
        }
        Ok(Self { file })
    }
}

impl Drop for FlockGuard {
    fn drop(&mut self) {
        unsafe {
            libc::flock(self.file.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

#[no_mangle]
pub extern "C" fn bm_liveness_flush() {
    let mut guard = match STATE.lock() {
        Ok(g) => g,
        Err(e) => e.into_inner(),
    };
    let Some(state) = guard.as_mut() else {
        return;
    };
    if state.sites.is_empty() || state.counters_ptr == 0 {
        return;
    }

    let path = state.path.clone();
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            if fs::create_dir_all(parent).is_err() {
                return;
            }
        }
    }

    let lock_path = path.with_extension(match path.extension().and_then(|e| e.to_str()) {
        Some(ext) => format!("{}.lock", ext),
        None => "lock".to_string(),
    });
    let Ok(_flock) = FlockGuard::lock(&lock_path) else {
        return;
    };

    let mut root: Value = fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .filter(|v| v.is_object())
        .unwrap_or_else(|| json!({ "sites": {} }));

    let root_obj = match root.as_object_mut() {
        Some(m) => m,
        None => return,
    };
    let sites_val = root_obj
        .entry("sites".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if !sites_val.is_object() {
        *sites_val = Value::Object(Map::new());
    }
    let sites_map = sites_val.as_object_mut().expect("ensured object");

    let counters_ptr = state.counters_ptr as *const AtomicU64;
    let is_test = state.is_test_run;

    for (i, site) in state.sites.iter().enumerate() {
        if i >= state.count {
            break;
        }
        let current = unsafe { (*counters_ptr.add(i)).load(Ordering::Relaxed) };
        let prev_flushed = state.last_flushed[i];
        let delta = current.saturating_sub(prev_flushed);
        state.last_flushed[i] = current;

        let key = format!("{}@{}:{}", site.fn_name, site.file, site.line);
        let entry = sites_map.entry(key).or_insert_with(|| {
            json!({
                "id": site.id,
                "kind": site.kind,
                "fn_name": site.fn_name,
                "file": site.file,
                "line": site.line,
                "test_calls": 0u64,
                "runtime_calls": 0u64
            })
        });
        if let Some(obj) = entry.as_object_mut() {
            obj.insert("id".to_string(), json!(site.id));
            obj.insert("kind".to_string(), json!(site.kind));
            obj.insert("fn_name".to_string(), json!(site.fn_name));
            obj.insert("file".to_string(), json!(site.file));
            obj.insert("line".to_string(), json!(site.line));
            let field = if is_test {
                "test_calls"
            } else {
                "runtime_calls"
            };
            let existing = obj.get(field).and_then(|v| v.as_u64()).unwrap_or(0);
            obj.insert(field.to_string(), json!(existing.saturating_add(delta)));
        }
    }

    let Ok(serialized) = serde_json::to_vec_pretty(&root) else {
        return;
    };

    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let tmp_name = format!(
        "{}.tmp.{}.{}",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("liveness"),
        pid,
        seq
    );
    let tmp_path = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(tmp_name),
        _ => PathBuf::from(tmp_name),
    };

    let write_ok = File::create(&tmp_path).and_then(|mut f| {
        f.write_all(&serialized)?;
        f.sync_all()
    });
    if write_ok.is_ok() {
        let _ = fs::rename(&tmp_path, &path);
    } else {
        let _ = fs::remove_file(&tmp_path);
    }
}
