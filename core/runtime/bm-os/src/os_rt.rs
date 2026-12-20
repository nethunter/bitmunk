//! OS, IO, filesystem, environment, CLI argument, and subprocess helpers for Bitmunk (`bm-os`).

use std::ffi::c_void;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::UNIX_EPOCH;

use bm_core::{
    bm_bytes_from_raw, bm_list_get, bm_list_len, bm_list_new, bm_list_push, bm_list_release,
    list_elem_size, write_err, BmBytes, BmList, BmStr,
};

// ============================================================================
// OS / CLI / Filesystem / Subprocess
// ============================================================================

#[no_mangle]
pub extern "C" fn bm_io_println(msg: BmStr) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(msg.as_bytes());
    let _ = out.write_all(b"\n");
    let _ = out.flush();
}

#[no_mangle]
pub extern "C" fn bm_io_eprintln(msg: BmStr) {
    let mut err = std::io::stderr().lock();
    let _ = err.write_all(msg.as_bytes());
    let _ = err.write_all(b"\n");
    let _ = err.flush();
}

#[no_mangle]
pub unsafe extern "C" fn bm_fs_read_to_str(
    path: BmStr,
    out_content: *mut BmStr,
    out_err: *mut BmStr,
) -> bool {
    let p = path.to_owned_string();
    match std::fs::read_to_string(&p) {
        Ok(content) => {
            if !out_content.is_null() {
                unsafe { *out_content = BmStr::from_rust_str(&content) };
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
pub unsafe extern "C" fn bm_fs_write_str(
    path: BmStr,
    content: BmStr,
    out_err: *mut BmStr,
) -> bool {
    let p = path.to_owned_string();
    if let Some(parent) = Path::new(&p).parent() {
        if !parent.as_os_str().is_empty() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                unsafe { write_err(out_err, &e.to_string()) };
                return false;
            }
        }
    }
    match std::fs::write(&p, content.as_bytes()) {
        Ok(()) => true,
        Err(e) => {
            unsafe { write_err(out_err, &e.to_string()) };
            false
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_fs_read_bytes(
    path: BmStr,
    out_bytes: *mut BmBytes,
    out_err: *mut BmStr,
) -> bool {
    let p = path.to_owned_string();
    match std::fs::read(&p) {
        Ok(data) => {
            if !out_bytes.is_null() {
                unsafe {
                    *out_bytes = if data.is_empty() {
                        BmBytes::empty()
                    } else {
                        bm_bytes_from_raw(data.as_ptr(), data.len() as u64)
                    };
                }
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
pub unsafe extern "C" fn bm_fs_write_bytes(
    path: BmStr,
    data: BmBytes,
    out_err: *mut BmStr,
) -> bool {
    let p = path.to_owned_string();
    if let Some(parent) = Path::new(&p).parent() {
        if !parent.as_os_str().is_empty() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                unsafe { write_err(out_err, &e.to_string()) };
                return false;
            }
        }
    }
    match std::fs::write(&p, data.as_bytes()) {
        Ok(()) => true,
        Err(e) => {
            unsafe { write_err(out_err, &e.to_string()) };
            false
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_fs_mkdir_all(path: BmStr, out_err: *mut BmStr) -> bool {
    let p = path.to_owned_string();
    match std::fs::create_dir_all(&p) {
        Ok(()) => true,
        Err(e) => {
            unsafe { write_err(out_err, &e.to_string()) };
            false
        }
    }
}

#[no_mangle]
pub extern "C" fn bm_fs_exists(path: BmStr) -> bool {
    Path::new(path.to_owned_string().as_str()).exists()
}

#[no_mangle]
pub unsafe extern "C" fn bm_fs_read_dir(
    path: BmStr,
    out_entries: *mut *mut BmList,
    out_err: *mut BmStr,
) -> bool {
    let p = path.to_owned_string();
    let rd = match std::fs::read_dir(&p) {
        Ok(rd) => rd,
        Err(e) => {
            unsafe { write_err(out_err, &e.to_string()) };
            return false;
        }
    };
    let mut names = Vec::new();
    for entry_res in rd {
        match entry_res {
            Ok(entry) => {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name != "." && name != ".." {
                    names.push(name);
                }
            }
            Err(e) => {
                unsafe { write_err(out_err, &e.to_string()) };
                return false;
            }
        }
    }
    names.sort();
    let mut list = bm_list_new(std::mem::size_of::<BmStr>());
    for name in names {
        let s = BmStr::from_rust_str(&name);
        unsafe { bm_list_push(&mut list, (&s as *const BmStr) as *const c_void) };
    }
    if !out_entries.is_null() {
        unsafe { *out_entries = list };
    } else {
        unsafe { bm_list_release(list) };
    }
    true
}

#[no_mangle]
pub extern "C" fn bm_fs_is_dir(path: BmStr) -> bool {
    Path::new(path.to_owned_string().as_str()).is_dir()
}

#[no_mangle]
pub unsafe extern "C" fn bm_fs_remove_file(path: BmStr, out_err: *mut BmStr) -> bool {
    let p = path.to_owned_string();
    match std::fs::remove_file(&p) {
        Ok(()) => true,
        Err(e) => {
            unsafe { write_err(out_err, &e.to_string()) };
            false
        }
    }
}

#[no_mangle]
pub extern "C" fn bm_fs_mtime_ms(path: BmStr) -> i64 {
    let p = path.to_owned_string();
    std::fs::metadata(&p)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[no_mangle]
pub unsafe extern "C" fn bm_fs_canonicalize(
    path: BmStr,
    out_val: *mut BmStr,
    out_err: *mut BmStr,
) -> bool {
    let p = path.to_owned_string();
    match std::fs::canonicalize(&p) {
        Ok(canon) => {
            if !out_val.is_null() {
                unsafe { *out_val = BmStr::from_rust_str(&canon.to_string_lossy()) };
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
pub unsafe extern "C" fn bm_env_get(name: BmStr, out_val: *mut BmStr) -> bool {
    let key = name.to_owned_string();
    match std::env::var(&key) {
        Ok(val) => {
            if !out_val.is_null() {
                unsafe { *out_val = BmStr::from_rust_str(&val) };
            }
            true
        }
        Err(_) => false,
    }
}

#[no_mangle]
pub extern "C" fn bm_env_cwd() -> BmStr {
    match std::env::current_dir() {
        Ok(p) => BmStr::from_rust_str(&p.to_string_lossy()),
        Err(_) => BmStr::from_rust_str("."),
    }
}

#[no_mangle]
pub extern "C" fn bm_cli_args() -> *mut BmList {
    let mut list = bm_list_new(std::mem::size_of::<BmStr>());
    for arg in std::env::args() {
        let s = BmStr::from_rust_str(&arg);
        unsafe { bm_list_push(&mut list, (&s as *const BmStr) as *const c_void) };
    }
    list
}

#[no_mangle]
pub unsafe extern "C" fn bm_proc_run(
    cmd: BmStr,
    args: *const BmList,
    out_stdout: *mut BmStr,
    out_stderr: *mut BmStr,
    out_code: *mut i32,
    out_err: *mut BmStr,
) -> bool {
    let program = cmd.to_owned_string();
    let mut command = Command::new(&program);
    if !args.is_null() && unsafe { list_elem_size(args) } == std::mem::size_of::<BmStr>() {
        let n = unsafe { bm_list_len(args) };
        for i in 0..n {
            let mut s = BmStr::empty();
            if unsafe { bm_list_get(args, i, (&mut s as *mut BmStr) as *mut c_void) } {
                command.arg(s.to_owned_string());
            }
        }
    }
    match command.output() {
        Ok(output) => {
            if !out_stdout.is_null() {
                unsafe { *out_stdout = BmStr::from_rust_bytes(&output.stdout) };
            }
            if !out_stderr.is_null() {
                unsafe { *out_stderr = BmStr::from_rust_bytes(&output.stderr) };
            }
            if !out_code.is_null() {
                unsafe { *out_code = output.status.code().unwrap_or(-1) };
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
pub unsafe extern "C" fn bm_proc_exec_inherit(
    cmd: BmStr,
    args: *const BmList,
    out_code: *mut i64,
    out_err: *mut BmStr,
) -> bool {
    let program = cmd.to_owned_string();
    let mut command = Command::new(&program);
    if !args.is_null() && unsafe { list_elem_size(args) } == std::mem::size_of::<BmStr>() {
        let n = unsafe { bm_list_len(args) };
        for i in 0..n {
            let mut s = BmStr::empty();
            if unsafe { bm_list_get(args, i, (&mut s as *mut BmStr) as *mut c_void) } {
                command.arg(s.to_owned_string());
            }
        }
    }
    command
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    match command.status() {
        Ok(status) => {
            if !out_code.is_null() {
                unsafe { *out_code = status.code().unwrap_or(-1) as i64 };
            }
            true
        }
        Err(e) => {
            unsafe { write_err(out_err, &e.to_string()) };
            false
        }
    }
}

