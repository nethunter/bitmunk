use std::ffi::{c_void, CString};
use std::sync::atomic::{AtomicUsize, Ordering};

use bitmunk_core::*;

fn cstr_bm(s: &str) -> BmStr {
    let cs = CString::new(s).unwrap();
    unsafe { bm_str_from_cstr(cs.as_ptr()) }
}

#[test]
fn core_abi_version_matches_modules() {
    assert_eq!(bm_core_abi_version(), 3);
}

#[test]
fn core_arc_str_list_and_fs() {
    static DROPS: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn drop_cb(ptr: *mut c_void) {
        let val = unsafe { *(ptr as *const u64) };
        assert_eq!(val, 0xCAFE_BABE_1234_5678);
        DROPS.fetch_add(1, Ordering::SeqCst);
    }
    DROPS.store(0, Ordering::SeqCst);
    unsafe {
        let p = bm_arc_alloc(8, Some(drop_cb));
        *(p as *mut u64) = 0xCAFE_BABE_1234_5678;
        let p2 = bm_arc_retain(p);
        bm_arc_release(p);
        assert_eq!(DROPS.load(Ordering::SeqCst), 0);
        bm_arc_release(p2);
        assert_eq!(DROPS.load(Ordering::SeqCst), 1);

        let ab = bm_str_concat(cstr_bm("bit"), cstr_bm("munk"));
        assert_eq!(ab.to_owned_string(), "bitmunk");

        let mut list = bm_list_new(std::mem::size_of::<i64>());
        let v: i64 = 42;
        bm_list_push(&mut list, (&v as *const i64).cast::<c_void>());
        assert_eq!(bm_list_len(list), 1);
        let mut out: i64 = 0;
        assert!(bm_list_get(list, 0, (&mut out as *mut i64).cast::<c_void>()));
        assert_eq!(out, 42);
        bm_list_release(list);
    }

    let tmp_path = std::env::temp_dir().join(format!("bm_core_abi_{}.txt", std::process::id()));
    let path_bm = cstr_bm(tmp_path.to_str().unwrap());
    let mut err = BmStr::empty();
    unsafe {
        assert!(bm_fs_write_str(path_bm, cstr_bm("core-ok"), &mut err));
        assert!(bm_fs_exists(path_bm));
        let mut read_back = BmStr::empty();
        assert!(bm_fs_read_to_str(path_bm, &mut read_back, &mut err));
        assert_eq!(read_back.to_owned_string(), "core-ok");
    }
    let _ = std::fs::remove_file(&tmp_path);
}
