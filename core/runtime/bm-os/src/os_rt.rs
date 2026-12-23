//! OS, IO, filesystem, environment, CLI argument, and subprocess helpers for Bitmunk (`bm-os`).

use std::ffi::c_void;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::UNIX_EPOCH;

use bm_core::{
    bm_arc_alloc, bm_arc_release, bm_bytes_from_raw, bm_list_from_bm_strs, bm_list_get,
    bm_list_len, bm_list_new, bm_list_push, bm_list_release, bm_str_release, is_valid_utf8_fast,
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

fn with_path<R>(s: BmStr, f: impl FnOnce(&Path) -> R) -> R {
    if let Ok(utf8) = std::str::from_utf8(s.as_bytes()) {
        f(Path::new(utf8))
    } else {
        let owned = s.as_str_lossy();
        f(Path::new(owned.as_ref()))
    }
}

fn read_file_single_alloc(path: &Path) -> std::io::Result<BmBytes> {
    let mut file = std::fs::File::open(path)?;
    let meta_len = file
        .metadata()
        .ok()
        .filter(|m| m.is_file())
        .map(|m| m.len() as usize)
        .unwrap_or(0);
    if meta_len > 0 {
        let arc = unsafe { bm_arc_alloc(meta_len, None) };
        let dst = unsafe { std::slice::from_raw_parts_mut(arc as *mut u8, meta_len) };
        let mut filled = 0usize;
        while filled < meta_len {
            match file.read(&mut dst[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    unsafe { bm_arc_release(arc) };
                    return Err(e);
                }
            }
        }
        if filled < meta_len {
            if filled == 0 {
                unsafe { bm_arc_release(arc) };
                return Ok(BmBytes::empty());
            }
            return Ok(BmBytes {
                ptr: arc as *const u8,
                len: filled as u64,
                arc,
            });
        }
        let mut probe = [0u8; 1];
        loop {
            match file.read(&mut probe) {
                Ok(0) => {
                    return Ok(BmBytes {
                        ptr: arc as *const u8,
                        len: filled as u64,
                        arc,
                    });
                }
                Ok(n) => {
                    let mut vec = Vec::with_capacity(filled + n + 4096);
                    vec.extend_from_slice(&dst[..filled]);
                    vec.extend_from_slice(&probe[..n]);
                    unsafe { bm_arc_release(arc) };
                    file.read_to_end(&mut vec)?;
                    return Ok(unsafe { bm_bytes_from_raw(vec.as_ptr(), vec.len() as u64) });
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    unsafe { bm_arc_release(arc) };
                    return Err(e);
                }
            }
        }
    }
    let mut vec = Vec::new();
    file.read_to_end(&mut vec)?;
    if vec.is_empty() {
        Ok(BmBytes::empty())
    } else {
        Ok(unsafe { bm_bytes_from_raw(vec.as_ptr(), vec.len() as u64) })
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_fs_read_to_str(
    path: BmStr,
    out_content: *mut BmStr,
    out_err: *mut BmStr,
) -> bool {
    let res = with_path(path, read_file_single_alloc);
    match res {
        Ok(bytes) => {
            if is_valid_utf8_fast(bytes.as_bytes()) {
                if !out_content.is_null() {
                    unsafe {
                        *out_content = BmStr {
                            ptr: bytes.ptr,
                            len: bytes.len,
                            arc: bytes.arc,
                        };
                    }
                } else if !bytes.arc.is_null() {
                    unsafe { bm_arc_release(bytes.arc) };
                }
                true
            } else {
                let msg = match std::str::from_utf8(bytes.as_bytes()) {
                    Err(e) => e.to_string(),
                    Ok(_) => "invalid UTF-8".to_string(),
                };
                if !bytes.arc.is_null() {
                    unsafe { bm_arc_release(bytes.arc) };
                }
                unsafe { write_err(out_err, &msg) };
                false
            }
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
    let res = with_path(path, |p| {
        if let Some(parent) = p.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        std::fs::write(p, content.as_bytes())
    });
    match res {
        Ok(()) => true,
        Err(e) => {
            unsafe { write_err(out_err, &e.to_string()) };
            false
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_fs_append_str(
    path: BmStr,
    content: BmStr,
    out_err: *mut BmStr,
) -> bool {
    let res = with_path(path, |p| {
        if let Some(parent) = p.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(p)?;
        file.write_all(content.as_bytes())
    });
    match res {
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
    let res = with_path(path, read_file_single_alloc);
    match res {
        Ok(data) => {
            if !out_bytes.is_null() {
                unsafe { *out_bytes = data };
            } else if !data.arc.is_null() {
                unsafe { bm_arc_release(data.arc) };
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
    let res = with_path(path, |p| {
        if let Some(parent) = p.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        std::fs::write(p, data.as_bytes())
    });
    match res {
        Ok(()) => true,
        Err(e) => {
            unsafe { write_err(out_err, &e.to_string()) };
            false
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_fs_mkdir_all(path: BmStr, out_err: *mut BmStr) -> bool {
    let res = with_path(path, |p| std::fs::create_dir_all(p));
    match res {
        Ok(()) => true,
        Err(e) => {
            unsafe { write_err(out_err, &e.to_string()) };
            false
        }
    }
}

#[no_mangle]
pub extern "C" fn bm_fs_exists(path: BmStr) -> bool {
    with_path(path, |p| p.exists())
}

#[no_mangle]
pub unsafe extern "C" fn bm_fs_read_dir(
    path: BmStr,
    out_entries: *mut *mut BmList,
    out_err: *mut BmStr,
) -> bool {
    let rd = match with_path(path, |p| std::fs::read_dir(p)) {
        Ok(rd) => rd,
        Err(e) => {
            unsafe { write_err(out_err, &e.to_string()) };
            return false;
        }
    };
    let mut items: Vec<BmStr> = Vec::with_capacity(32);
    for entry_res in rd {
        match entry_res {
            Ok(entry) => {
                let fname = entry.file_name();
                #[cfg(unix)]
                let s = {
                    use std::os::unix::ffi::OsStrExt;
                    let raw = fname.as_bytes();
                    if raw == b"." || raw == b".." {
                        continue;
                    }
                    if is_valid_utf8_fast(raw) {
                        BmStr::from_rust_bytes(raw)
                    } else {
                        let lossy = fname.to_string_lossy();
                        BmStr::from_rust_bytes(lossy.as_bytes())
                    }
                };
                #[cfg(not(unix))]
                let s = {
                    let lossy = fname.to_string_lossy();
                    if lossy == "." || lossy == ".." {
                        continue;
                    }
                    BmStr::from_rust_bytes(lossy.as_bytes())
                };
                items.push(s);
            }
            Err(e) => {
                for s in items {
                    bm_str_release(s);
                }
                unsafe { write_err(out_err, &e.to_string()) };
                return false;
            }
        }
    }
    items.sort_unstable_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    let list = bm_list_from_bm_strs(&items);
    if !out_entries.is_null() {
        unsafe { *out_entries = list };
    } else {
        for s in items {
            bm_str_release(s);
        }
        unsafe { bm_list_release(list) };
    }
    true
}

#[no_mangle]
pub extern "C" fn bm_fs_is_dir(path: BmStr) -> bool {
    with_path(path, |p| p.is_dir())
}

#[no_mangle]
pub unsafe extern "C" fn bm_fs_remove_file(path: BmStr, out_err: *mut BmStr) -> bool {
    let res = with_path(path, |p| std::fs::remove_file(p));
    match res {
        Ok(()) => true,
        Err(e) => {
            unsafe { write_err(out_err, &e.to_string()) };
            false
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_fs_rename(src: BmStr, dst: BmStr, out_err: *mut BmStr) -> bool {
    let res = with_path(src, |sp| with_path(dst, |dp| std::fs::rename(sp, dp)));
    match res {
        Ok(()) => true,
        Err(e) => {
            unsafe { write_err(out_err, &e.to_string()) };
            false
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_fs_hard_link(src: BmStr, dst: BmStr, out_err: *mut BmStr) -> bool {
    let res = with_path(src, |sp| with_path(dst, |dp| std::fs::hard_link(sp, dp)));
    match res {
        Ok(()) => true,
        Err(e) => {
            unsafe { write_err(out_err, &e.to_string()) };
            false
        }
    }
}

#[no_mangle]
pub extern "C" fn bm_fs_mtime_ms(path: BmStr) -> i64 {
    with_path(path, |p| {
        std::fs::metadata(p)
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    })
}

#[no_mangle]
pub unsafe extern "C" fn bm_fs_canonicalize(
    path: BmStr,
    out_val: *mut BmStr,
    out_err: *mut BmStr,
) -> bool {
    let res = with_path(path, |p| std::fs::canonicalize(p));
    match res {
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
    let key = name.as_str_lossy();
    match std::env::var(key.as_ref()) {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fs_rename_hard_link_and_read_utf8() {
        let base = std::env::temp_dir().join(format!("bm_os_opt_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let src = base.join("src.txt");
        let linked = base.join("linked.txt");
        let renamed = base.join("renamed.txt");
        let bad_utf8 = base.join("bad.bin");

        let src_s = BmStr::from_rust_str(src.to_str().unwrap());
        let linked_s = BmStr::from_rust_str(linked.to_str().unwrap());
        let renamed_s = BmStr::from_rust_str(renamed.to_str().unwrap());
        let bad_s = BmStr::from_rust_str(bad_utf8.to_str().unwrap());
        let mut err = BmStr::empty();

        unsafe {
            assert!(bm_fs_write_str(src_s, BmStr::from_rust_str("atomic-ok"), &mut err));
            assert!(bm_fs_hard_link(src_s, linked_s, &mut err));
            assert!(!bm_fs_hard_link(src_s, linked_s, &mut err));
            assert!(!err.to_owned_string().is_empty());
            bm_core::bm_str_release(err);
            err = BmStr::empty();

            assert!(bm_fs_rename(linked_s, renamed_s, &mut err));
            assert!(!bm_fs_exists(linked_s));
            assert!(bm_fs_exists(renamed_s));

            let mut out = BmStr::empty();
            assert!(bm_fs_read_to_str(renamed_s, &mut out, &mut err));
            assert_eq!(out.to_owned_string(), "atomic-ok");
            bm_core::bm_str_release(out);

            std::fs::write(&bad_utf8, [0xFFu8, 0xFEu8]).unwrap();
            assert!(!bm_fs_read_to_str(bad_s, &mut out, &mut err));
            assert!(!err.to_owned_string().is_empty());
            bm_core::bm_str_release(err);

            bm_core::bm_str_release(src_s);
            bm_core::bm_str_release(linked_s);
            bm_core::bm_str_release(renamed_s);
            bm_core::bm_str_release(bad_s);
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn fs_append_str_creates_parent_and_appends() {
        let base = std::env::temp_dir().join(format!("bm_os_append_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let log = base.join("nested").join("events.log");
        let log_s = BmStr::from_rust_str(log.to_str().unwrap());
        let a_s = BmStr::from_rust_str("line1\n");
        let b_s = BmStr::from_rust_str("line2\n");
        let mut err = BmStr::empty();
        unsafe {
            assert!(bm_fs_append_str(log_s, a_s, &mut err));
            assert!(bm_fs_append_str(log_s, b_s, &mut err));
            let mut out = BmStr::empty();
            assert!(bm_fs_read_to_str(log_s, &mut out, &mut err));
            assert_eq!(out.to_owned_string(), "line1\nline2\n");
            bm_core::bm_str_release(out);
            bm_core::bm_str_release(log_s);
            bm_core::bm_str_release(a_s);
            bm_core::bm_str_release(b_s);
        }
        let _ = std::fs::remove_dir_all(&base);
    }
}


