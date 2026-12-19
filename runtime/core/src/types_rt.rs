//! Core runtime ABI types, ARC memory management, strings, collections, JSON,
//! crypto, and OS/FS/CLI/process helpers for Bitmunk (`libbitmunk_rt.a`).

use std::alloc::{alloc_zeroed, dealloc, Layout};
use std::collections::hash_map::DefaultHasher;
use std::ffi::{CStr, CString};
use std::hash::Hasher;
use std::io::Write;
use std::os::raw::{c_char, c_void};
use std::path::Path;
use std::process::{Command, Stdio};
use std::str::FromStr;
use std::sync::atomic::{fence, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use hmac::{Hmac, Mac};
use indexmap::{IndexMap, IndexSet};
use rust_decimal::Decimal;
use sha2::{Digest, Sha256};
use uuid::Uuid;

type HmacSha256 = Hmac<Sha256>;

// ============================================================================
// Panic & Assertion Helpers
// ============================================================================

#[no_mangle]
pub unsafe extern "C" fn bm_panic(msg: *const c_char, file: *const c_char, line: i32) -> ! {
    let msg_str = if msg.is_null() {
        "<panic>"
    } else {
        unsafe { CStr::from_ptr(msg) }.to_str().unwrap_or("<non-utf8 panic>")
    };
    let file_str = if file.is_null() {
        "<unknown>"
    } else {
        unsafe { CStr::from_ptr(file) }.to_str().unwrap_or("<non-utf8 file>")
    };
    let _ = writeln!(std::io::stderr(), "bitmunk panic at {}:{}: {}", file_str, line, msg_str);
    let _ = std::io::stderr().flush();
    std::process::abort();
}

#[no_mangle]
pub unsafe extern "C" fn bm_assert(cond: bool, msg: *const c_char, file: *const c_char, line: i32) {
    if !cond {
        let fallback = if msg.is_null() {
            c"assertion failed".as_ptr()
        } else {
            msg
        };
        unsafe { bm_panic(fallback, file, line) }
    }
}

// ============================================================================
// Generic ARC Box
// ============================================================================

const ARC_ALIGN: usize = 16;

#[repr(C, align(16))]
struct ArcHeader {
    refcount: AtomicUsize,
    total_size: usize,
    drop_fn: Option<unsafe extern "C" fn(*mut c_void)>,
}

const ARC_HEADER_SIZE: usize = std::mem::size_of::<ArcHeader>();

#[no_mangle]
pub unsafe extern "C" fn bm_arc_alloc(
    size: usize,
    drop_fn: Option<unsafe extern "C" fn(*mut c_void)>,
) -> *mut c_void {
    let total_size = ARC_HEADER_SIZE
        .checked_add(size)
        .expect("bm_arc_alloc size overflow");
    let layout = Layout::from_size_align(total_size, ARC_ALIGN).expect("invalid arc layout");
    let base = unsafe { alloc_zeroed(layout) };
    if base.is_null() {
        std::alloc::handle_alloc_error(layout);
    }
    let header = base as *mut ArcHeader;
    unsafe {
        header.write(ArcHeader {
            refcount: AtomicUsize::new(1),
            total_size,
            drop_fn,
        });
        base.add(ARC_HEADER_SIZE) as *mut c_void
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_arc_retain(ptr: *mut c_void) -> *mut c_void {
    if ptr.is_null() {
        return std::ptr::null_mut();
    }
    let header = unsafe { (ptr as *mut u8).sub(ARC_HEADER_SIZE) as *const ArcHeader };
    let prev = unsafe { (*header).refcount.fetch_add(1, Ordering::Relaxed) };
    if prev == usize::MAX || prev == 0 {
        std::process::abort();
    }
    ptr
}

#[no_mangle]
pub unsafe extern "C" fn bm_arc_release(ptr: *mut c_void) {
    if ptr.is_null() {
        return;
    }
    let base = unsafe { (ptr as *mut u8).sub(ARC_HEADER_SIZE) };
    let header = base as *const ArcHeader;
    if unsafe { (*header).refcount.fetch_sub(1, Ordering::Release) } == 1 {
        fence(Ordering::Acquire);
        let drop_fn = unsafe { (*header).drop_fn };
        let total_size = unsafe { (*header).total_size };
        if let Some(df) = drop_fn {
            unsafe { df(ptr) };
        }
        let layout = Layout::from_size_align(total_size, ARC_ALIGN).expect("invalid arc layout");
        unsafe { dealloc(base, layout) };
    }
}

// ============================================================================
// Strings (BmStr)
// ============================================================================

#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct BmStr {
    pub ptr: *const u8,
    pub len: u64,
    pub arc: *mut c_void,
}

unsafe impl Send for BmStr {}
unsafe impl Sync for BmStr {}

impl BmStr {
    pub const fn empty() -> Self {
        Self {
            ptr: b"".as_ptr(),
            len: 0,
            arc: std::ptr::null_mut(),
        }
    }

    pub fn from_rust_str(s: &str) -> Self {
        Self::from_rust_bytes(s.as_bytes())
    }

    pub fn from_rust_bytes(bytes: &[u8]) -> Self {
        if bytes.is_empty() {
            return Self::empty();
        }
        let arc = unsafe { bm_arc_alloc(bytes.len(), None) };
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), arc as *mut u8, bytes.len());
        }
        Self {
            ptr: arc as *const u8,
            len: bytes.len() as u64,
            arc,
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        if self.ptr.is_null() || self.len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(self.ptr, self.len as usize) }
        }
    }

    pub fn as_str_lossy(&self) -> std::borrow::Cow<'_, str> {
        String::from_utf8_lossy(self.as_bytes())
    }

    pub fn to_owned_string(&self) -> String {
        self.as_str_lossy().into_owned()
    }
}

pub(crate) unsafe fn write_err(out_err: *mut BmStr, msg: &str) {
    if !out_err.is_null() {
        unsafe { *out_err = BmStr::from_rust_str(msg) };
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_str_from_cstr(cstr: *const c_char) -> BmStr {
    if cstr.is_null() {
        return BmStr::empty();
    }
    let bytes = unsafe { CStr::from_ptr(cstr) }.to_bytes();
    BmStr::from_rust_bytes(bytes)
}

#[no_mangle]
pub unsafe extern "C" fn bm_str_from_bytes(ptr: *const u8, len: u64) -> BmStr {
    if ptr.is_null() || len == 0 {
        return BmStr::empty();
    }
    let bytes = unsafe { std::slice::from_raw_parts(ptr, len as usize) };
    BmStr::from_rust_bytes(bytes)
}

#[no_mangle]
pub extern "C" fn bm_str_concat(a: BmStr, b: BmStr) -> BmStr {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let total = match ab.len().checked_add(bb.len()) {
        Some(n) => n,
        None => std::process::abort(),
    };
    if total == 0 {
        return BmStr::empty();
    }
    let arc = unsafe { bm_arc_alloc(total, None) };
    unsafe {
        if !ab.is_empty() {
            std::ptr::copy_nonoverlapping(ab.as_ptr(), arc as *mut u8, ab.len());
        }
        if !bb.is_empty() {
            std::ptr::copy_nonoverlapping(bb.as_ptr(), (arc as *mut u8).add(ab.len()), bb.len());
        }
    }
    BmStr {
        ptr: arc as *const u8,
        len: total as u64,
        arc,
    }
}

#[no_mangle]
pub extern "C" fn bm_str_eq(a: BmStr, b: BmStr) -> bool {
    a.as_bytes() == b.as_bytes()
}

#[no_mangle]
pub extern "C" fn bm_str_contains(haystack: BmStr, needle: BmStr) -> bool {
    let hb = haystack.as_bytes();
    let nb = needle.as_bytes();
    if nb.is_empty() {
        return true;
    }
    if nb.len() > hb.len() {
        return false;
    }
    hb.windows(nb.len()).any(|w| w == nb)
}

#[no_mangle]
pub extern "C" fn bm_str_starts_with(s: BmStr, prefix: BmStr) -> bool {
    s.as_bytes().starts_with(prefix.as_bytes())
}

#[no_mangle]
pub extern "C" fn bm_str_ends_with(s: BmStr, suffix: BmStr) -> bool {
    s.as_bytes().ends_with(suffix.as_bytes())
}

#[no_mangle]
pub extern "C" fn bm_str_slice(s: BmStr, start: u64, end: u64) -> BmStr {
    let bytes = s.as_bytes();
    let len = bytes.len();
    let mut st = (start as usize).min(len);
    let mut en = (end as usize).min(len);
    if st >= en {
        return BmStr::empty();
    }
    // If valid UTF-8, snap boundaries inward to valid char boundaries so we never split a code point.
    if let Ok(text) = std::str::from_utf8(bytes) {
        while st < en && !text.is_char_boundary(st) {
            st += 1;
        }
        while en > st && !text.is_char_boundary(en) {
            en -= 1;
        }
        if st >= en {
            return BmStr::empty();
        }
    }
    if !s.arc.is_null() {
        let arc = unsafe { bm_arc_retain(s.arc) };
        BmStr {
            ptr: unsafe { s.ptr.add(st) },
            len: (en - st) as u64,
            arc,
        }
    } else {
        BmStr {
            ptr: unsafe { s.ptr.add(st) },
            len: (en - st) as u64,
            arc: std::ptr::null_mut(),
        }
    }
}

#[no_mangle]
pub extern "C" fn bm_str_trim(s: BmStr) -> BmStr {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return BmStr::empty();
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return BmStr::empty();
        }
        let offset = trimmed.as_ptr() as usize - text.as_ptr() as usize;
        if !s.arc.is_null() {
            let arc = unsafe { bm_arc_retain(s.arc) };
            BmStr {
                ptr: unsafe { s.ptr.add(offset) },
                len: trimmed.len() as u64,
                arc,
            }
        } else {
            BmStr {
                ptr: unsafe { s.ptr.add(offset) },
                len: trimmed.len() as u64,
                arc: std::ptr::null_mut(),
            }
        }
    } else {
        let mut st = 0;
        let mut en = bytes.len();
        while st < en && bytes[st].is_ascii_whitespace() {
            st += 1;
        }
        while en > st && bytes[en - 1].is_ascii_whitespace() {
            en -= 1;
        }
        bm_str_slice(s, st as u64, en as u64)
    }
}

#[no_mangle]
pub extern "C" fn bm_str_len(s: BmStr) -> u64 {
    if s.ptr.is_null() { 0 } else { s.len }
}

#[no_mangle]
pub extern "C" fn bm_str_retain(s: BmStr) -> BmStr {
    if !s.arc.is_null() {
        unsafe { bm_arc_retain(s.arc) };
    }
    s
}

#[no_mangle]
pub extern "C" fn bm_str_release(s: BmStr) {
    if !s.arc.is_null() {
        unsafe { bm_arc_release(s.arc) };
    }
}

#[no_mangle]
pub extern "C" fn bm_int_to_str(v: i64) -> BmStr {
    BmStr::from_rust_str(&v.to_string())
}

#[no_mangle]
pub extern "C" fn bm_float_to_str(v: f64) -> BmStr {
    BmStr::from_rust_str(&v.to_string())
}

#[no_mangle]
pub extern "C" fn bm_bool_to_str(v: bool) -> BmStr {
    if v {
        BmStr::from_rust_str("true")
    } else {
        BmStr::from_rust_str("false")
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_str_parse_i64(s: BmStr, out_val: *mut i64) -> bool {
    let Ok(text) = std::str::from_utf8(s.as_bytes()) else {
        return false;
    };
    match text.trim().parse::<i64>() {
        Ok(v) => {
            if !out_val.is_null() {
                unsafe { *out_val = v };
            }
            true
        }
        Err(_) => false,
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_str_parse_f64(s: BmStr, out_val: *mut f64) -> bool {
    let Ok(text) = std::str::from_utf8(s.as_bytes()) else {
        return false;
    };
    match text.trim().parse::<f64>() {
        Ok(v) => {
            if !out_val.is_null() {
                unsafe { *out_val = v };
            }
            true
        }
        Err(_) => false,
    }
}

#[no_mangle]
pub extern "C" fn bm_str_char_at(s: BmStr, idx: u64) -> u32 {
    let bytes = s.as_bytes();
    if let Ok(text) = std::str::from_utf8(bytes) {
        text.chars().nth(idx as usize).map(|c| c as u32).unwrap_or(0)
    } else {
        bytes.get(idx as usize).map(|&b| b as u32).unwrap_or(0)
    }
}

// ============================================================================
// Byte Slices (BmBytes)
// ============================================================================

#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct BmBytes {
    pub ptr: *const u8,
    pub len: u64,
    pub arc: *mut c_void,
}

unsafe impl Send for BmBytes {}
unsafe impl Sync for BmBytes {}

impl BmBytes {
    pub const fn empty() -> Self {
        Self {
            ptr: [].as_ptr(),
            len: 0,
            arc: std::ptr::null_mut(),
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        if self.ptr.is_null() || self.len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(self.ptr, self.len as usize) }
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_bytes_from_raw(ptr: *const u8, len: u64) -> BmBytes {
    if ptr.is_null() || len == 0 {
        return BmBytes::empty();
    }
    let arc = unsafe { bm_arc_alloc(len as usize, None) };
    unsafe {
        std::ptr::copy_nonoverlapping(ptr, arc as *mut u8, len as usize);
    }
    BmBytes {
        ptr: arc as *const u8,
        len,
        arc,
    }
}

#[no_mangle]
pub extern "C" fn bm_bytes_retain(b: BmBytes) -> BmBytes {
    if !b.arc.is_null() {
        unsafe { bm_arc_retain(b.arc) };
    }
    b
}

#[no_mangle]
pub extern "C" fn bm_bytes_release(b: BmBytes) {
    if !b.arc.is_null() {
        unsafe { bm_arc_release(b.arc) };
    }
}

#[no_mangle]
pub extern "C" fn bm_bytes_eq(a: BmBytes, b: BmBytes) -> bool {
    a.as_bytes() == b.as_bytes()
}

#[no_mangle]
pub extern "C" fn bm_bytes_len(b: BmBytes) -> u64 {
    if b.ptr.is_null() { 0 } else { b.len }
}

#[no_mangle]
pub extern "C" fn bm_bytes_slice(b: BmBytes, start: u64, end: u64) -> BmBytes {
    let bytes = b.as_bytes();
    let s = (start as usize).min(bytes.len());
    let e = (end as usize).min(bytes.len());
    if e <= s {
        return BmBytes::empty();
    }
    let slice = &bytes[s..e];
    unsafe { bm_bytes_from_raw(slice.as_ptr(), slice.len() as u64) }
}

#[no_mangle]
pub extern "C" fn bm_bytes_byte_at(b: BmBytes, idx: u64) -> i64 {
    b.as_bytes()
        .get(idx as usize)
        .map(|&v| v as i64)
        .unwrap_or(-1)
}

#[no_mangle]
pub extern "C" fn bm_bytes_concat(a: BmBytes, b: BmBytes) -> BmBytes {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let total = match ab.len().checked_add(bb.len()) {
        Some(n) => n,
        None => std::process::abort(),
    };
    if total == 0 {
        return BmBytes::empty();
    }
    let arc = unsafe { bm_arc_alloc(total, None) };
    unsafe {
        if !ab.is_empty() {
            std::ptr::copy_nonoverlapping(ab.as_ptr(), arc as *mut u8, ab.len());
        }
        if !bb.is_empty() {
            std::ptr::copy_nonoverlapping(bb.as_ptr(), (arc as *mut u8).add(ab.len()), bb.len());
        }
    }
    BmBytes {
        ptr: arc as *const u8,
        len: total as u64,
        arc,
    }
}

#[no_mangle]
pub extern "C" fn bm_bytes_to_str(b: BmBytes) -> BmStr {
    BmStr::from_rust_bytes(b.as_bytes())
}

#[no_mangle]
pub extern "C" fn bm_bytes_gzip(data: BmBytes) -> BmBytes {
    let gz = crate::gzip::gzip_compress(data.as_bytes());
    if gz.is_empty() {
        return BmBytes::empty();
    }
    unsafe { bm_bytes_from_raw(gz.as_ptr(), gz.len() as u64) }
}

// ============================================================================
// Byte Buffer Builder (BmByteBuf)
// ============================================================================

pub struct BmByteBuf {
    buf: Vec<u8>,
}

#[no_mangle]
pub extern "C" fn bm_bytebuf_new() -> *mut BmByteBuf {
    Box::into_raw(Box::new(BmByteBuf { buf: Vec::new() }))
}

#[no_mangle]
pub unsafe extern "C" fn bm_bytebuf_push_byte(bb: *mut BmByteBuf, byte_val: i64) {
    if !bb.is_null() {
        unsafe { (*bb).buf.push((byte_val & 0xff) as u8) };
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_bytebuf_push_bytes(bb: *mut BmByteBuf, data: BmBytes) {
    if !bb.is_null() {
        unsafe { (*bb).buf.extend_from_slice(data.as_bytes()) };
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_bytebuf_push_str(bb: *mut BmByteBuf, s: BmStr) {
    if !bb.is_null() {
        unsafe { (*bb).buf.extend_from_slice(s.as_bytes()) };
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_bytebuf_push_zeros(bb: *mut BmByteBuf, count: i64) {
    if !bb.is_null() && count > 0 {
        let cur = unsafe { (*bb).buf.len() };
        unsafe { (*bb).buf.resize(cur + count as usize, 0u8) };
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_bytebuf_len(bb: *const BmByteBuf) -> u64 {
    if bb.is_null() {
        0
    } else {
        unsafe { (*bb).buf.len() as u64 }
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_bytebuf_finish(bb: *mut BmByteBuf) -> BmBytes {
    if bb.is_null() {
        return BmBytes::empty();
    }
    let slice = unsafe { (*bb).buf.as_slice() };
    unsafe { bm_bytes_from_raw(slice.as_ptr(), slice.len() as u64) }
}

#[no_mangle]
pub unsafe extern "C" fn bm_bytebuf_free(bb: *mut BmByteBuf) {
    if !bb.is_null() {
        unsafe { drop(Box::from_raw(bb)) };
    }
}

// ============================================================================
// Exact Decimal (BmDecimal)
// ============================================================================

#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct BmDecimal {
    pub bytes: [u8; 16],
}

impl BmDecimal {
    fn from_decimal(d: Decimal) -> Self {
        Self { bytes: d.serialize() }
    }

    fn to_decimal(self) -> Decimal {
        Decimal::deserialize(self.bytes)
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_dec_from_str(s: BmStr, out_val: *mut BmDecimal) -> bool {
    let Ok(text) = std::str::from_utf8(s.as_bytes()) else {
        return false;
    };
    match Decimal::from_str(text.trim()) {
        Ok(d) => {
            if !out_val.is_null() {
                unsafe { *out_val = BmDecimal::from_decimal(d) };
            }
            true
        }
        Err(_) => false,
    }
}

#[no_mangle]
pub extern "C" fn bm_dec_to_str(v: BmDecimal) -> BmStr {
    BmStr::from_rust_str(&v.to_decimal().to_string())
}

#[no_mangle]
pub extern "C" fn bm_dec_add(a: BmDecimal, b: BmDecimal) -> BmDecimal {
    match a.to_decimal().checked_add(b.to_decimal()) {
        Some(d) => BmDecimal::from_decimal(d),
        None => unsafe { bm_panic(c"decimal overflow in addition".as_ptr(), c"<runtime>".as_ptr(), 0) },
    }
}

#[no_mangle]
pub extern "C" fn bm_dec_sub(a: BmDecimal, b: BmDecimal) -> BmDecimal {
    match a.to_decimal().checked_sub(b.to_decimal()) {
        Some(d) => BmDecimal::from_decimal(d),
        None => unsafe { bm_panic(c"decimal overflow in subtraction".as_ptr(), c"<runtime>".as_ptr(), 0) },
    }
}

#[no_mangle]
pub extern "C" fn bm_dec_mul(a: BmDecimal, b: BmDecimal) -> BmDecimal {
    match a.to_decimal().checked_mul(b.to_decimal()) {
        Some(d) => BmDecimal::from_decimal(d),
        None => unsafe { bm_panic(c"decimal overflow in multiplication".as_ptr(), c"<runtime>".as_ptr(), 0) },
    }
}

#[no_mangle]
pub extern "C" fn bm_dec_div(a: BmDecimal, b: BmDecimal) -> BmDecimal {
    let db = b.to_decimal();
    if db.is_zero() {
        unsafe { bm_panic(c"decimal division by zero".as_ptr(), c"<runtime>".as_ptr(), 0) };
    }
    match a.to_decimal().checked_div(db) {
        Some(d) => BmDecimal::from_decimal(d),
        None => unsafe { bm_panic(c"decimal overflow in division".as_ptr(), c"<runtime>".as_ptr(), 0) },
    }
}

#[no_mangle]
pub extern "C" fn bm_dec_cmp(a: BmDecimal, b: BmDecimal) -> i32 {
    match a.to_decimal().cmp(&b.to_decimal()) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

#[no_mangle]
pub extern "C" fn bm_dec_eq(a: BmDecimal, b: BmDecimal) -> bool {
    a.to_decimal() == b.to_decimal()
}

// ============================================================================
// UUID (BmUuid)
// ============================================================================

#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct BmUuid {
    pub bytes: [u8; 16],
}

#[no_mangle]
pub extern "C" fn bm_uuid_v4() -> BmUuid {
    BmUuid { bytes: *Uuid::new_v4().as_bytes() }
}

#[no_mangle]
pub unsafe extern "C" fn bm_uuid_parse(s: BmStr, out_val: *mut BmUuid) -> bool {
    let Ok(text) = std::str::from_utf8(s.as_bytes()) else {
        return false;
    };
    match Uuid::parse_str(text.trim()) {
        Ok(u) => {
            if !out_val.is_null() {
                unsafe { *out_val = BmUuid { bytes: *u.as_bytes() } };
            }
            true
        }
        Err(_) => false,
    }
}

#[no_mangle]
pub extern "C" fn bm_uuid_to_str(v: BmUuid) -> BmStr {
    let u = Uuid::from_bytes(v.bytes);
    BmStr::from_rust_str(&u.to_string())
}

#[no_mangle]
pub extern "C" fn bm_uuid_eq(a: BmUuid, b: BmUuid) -> bool {
    a.bytes == b.bytes
}

// ============================================================================
// Time (BmDuration & BmInstant)
// ============================================================================

#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct BmDuration {
    pub nanos: i64,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct BmInstant {
    pub epoch_nanos: i64,
}

fn now_epoch_nanos() -> i64 {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    dur.as_nanos().min(i64::MAX as u128) as i64
}

#[no_mangle]
pub extern "C" fn bm_instant_now() -> BmInstant {
    BmInstant { epoch_nanos: now_epoch_nanos() }
}

#[no_mangle]
pub extern "C" fn bm_instant_elapsed_ms(since: BmInstant) -> i64 {
    let now = now_epoch_nanos();
    now.saturating_sub(since.epoch_nanos) / 1_000_000
}

#[no_mangle]
pub extern "C" fn bm_sleep_ms(ms: i64) {
    if ms > 0 {
        std::thread::sleep(Duration::from_millis(ms as u64));
    }
}

// ============================================================================
// String Builder (BmStrBuf)
// ============================================================================

pub struct BmStrBuf {
    buf: String,
}

#[no_mangle]
pub extern "C" fn bm_strbuf_new() -> *mut BmStrBuf {
    Box::into_raw(Box::new(BmStrBuf { buf: String::new() }))
}

#[no_mangle]
pub unsafe extern "C" fn bm_strbuf_push_str(sb: *mut BmStrBuf, s: BmStr) {
    if sb.is_null() {
        return;
    }
    let sb = unsafe { &mut *sb };
    sb.buf.push_str(&s.as_str_lossy());
}

#[no_mangle]
pub unsafe extern "C" fn bm_strbuf_push_cstr(sb: *mut BmStrBuf, cstr: *const c_char) {
    if sb.is_null() || cstr.is_null() {
        return;
    }
    let sb = unsafe { &mut *sb };
    let text = unsafe { CStr::from_ptr(cstr) }.to_string_lossy();
    sb.buf.push_str(&text);
}

#[no_mangle]
pub unsafe extern "C" fn bm_strbuf_push_char(sb: *mut BmStrBuf, ch: u32) {
    if sb.is_null() {
        return;
    }
    if let Some(c) = char::from_u32(ch) {
        unsafe { (*sb).buf.push(c) };
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_strbuf_finish(sb: *mut BmStrBuf) -> BmStr {
    if sb.is_null() {
        return BmStr::empty();
    }
    let sb = unsafe { &mut *sb };
    let out = BmStr::from_rust_str(&sb.buf);
    sb.buf.clear();
    out
}

#[no_mangle]
pub unsafe extern "C" fn bm_strbuf_free(sb: *mut BmStrBuf) {
    if !sb.is_null() {
        unsafe { drop(Box::from_raw(sb)) };
    }
}

// ============================================================================
// Persistent / CoW Collections (BmList, BmMap, BmSet)
// ============================================================================

#[derive(Clone)]
struct BmListInner {
    elem_size: usize,
    len: usize,
    data: Vec<u8>,
}

#[derive(Clone)]
pub struct BmList {
    inner: BmListInner,
}

#[no_mangle]
pub extern "C" fn bm_list_new(elem_size: usize) -> *mut BmList {
    let arc = Arc::new(BmList {
        inner: BmListInner {
            elem_size,
            len: 0,
            data: Vec::new(),
        },
    });
    Arc::into_raw(arc) as *mut BmList
}

#[no_mangle]
pub unsafe extern "C" fn bm_list_len(list: *const BmList) -> u64 {
    if list.is_null() {
        return 0;
    }
    unsafe { (*list).inner.len as u64 }
}

#[no_mangle]
pub unsafe extern "C" fn bm_list_push(list_ptr: *mut *mut BmList, elem: *const c_void) {
    if list_ptr.is_null() || unsafe { (*list_ptr).is_null() } {
        return;
    }
    let mut arc = unsafe { Arc::from_raw(*list_ptr) };
    let inner = &mut Arc::make_mut(&mut arc).inner;
    let sz = inner.elem_size;
    if sz > 0 {
        let start = inner.data.len();
        inner.data.resize(start + sz, 0);
        if !elem.is_null() {
            unsafe {
                std::ptr::copy_nonoverlapping(elem as *const u8, inner.data.as_mut_ptr().add(start), sz);
            }
        }
    }
    inner.len += 1;
    unsafe { *list_ptr = Arc::into_raw(arc) as *mut BmList };
}

#[no_mangle]
pub unsafe extern "C" fn bm_list_get(list: *const BmList, idx: u64, out_elem: *mut c_void) -> bool {
    if list.is_null() {
        return false;
    }
    let inner = unsafe { &(*list).inner };
    let i = idx as usize;
    if i >= inner.len {
        return false;
    }
    let sz = inner.elem_size;
    if sz > 0 && !out_elem.is_null() {
        let offset = i * sz;
        unsafe {
            std::ptr::copy_nonoverlapping(inner.data.as_ptr().add(offset), out_elem as *mut u8, sz);
        }
    }
    true
}

#[no_mangle]
pub unsafe extern "C" fn bm_list_set(
    list_ptr: *mut *mut BmList,
    idx: u64,
    elem: *const c_void,
) -> bool {
    if list_ptr.is_null() || unsafe { (*list_ptr).is_null() } {
        return false;
    }
    let mut arc = unsafe { Arc::from_raw(*list_ptr) };
    let len = arc.inner.len;
    let i = idx as usize;
    if i >= len {
        unsafe { *list_ptr = Arc::into_raw(arc) as *mut BmList };
        return false;
    }
    let inner = &mut Arc::make_mut(&mut arc).inner;
    let sz = inner.elem_size;
    if sz > 0 && !elem.is_null() {
        let offset = i * sz;
        unsafe {
            std::ptr::copy_nonoverlapping(elem as *const u8, inner.data.as_mut_ptr().add(offset), sz);
        }
    }
    unsafe { *list_ptr = Arc::into_raw(arc) as *mut BmList };
    true
}

#[no_mangle]
pub unsafe extern "C" fn bm_list_retain(list: *mut BmList) -> *mut BmList {
    if list.is_null() {
        return std::ptr::null_mut();
    }
    unsafe { Arc::increment_strong_count(list) };
    list
}

#[no_mangle]
pub unsafe extern "C" fn bm_list_release(list: *mut BmList) {
    if !list.is_null() {
        unsafe { drop(Arc::from_raw(list)) };
    }
}

pub(crate) unsafe fn list_elem_size(list: *const BmList) -> usize {
    if list.is_null() {
        0
    } else {
        unsafe { (*list).inner.elem_size }
    }
}

#[derive(Clone)]
struct BmMapInner {
    val_size: usize,
    entries: IndexMap<String, Vec<u8>>,
}

#[derive(Clone)]
pub struct BmMap {
    inner: BmMapInner,
}

#[no_mangle]
pub extern "C" fn bm_map_new(val_size: usize) -> *mut BmMap {
    let arc = Arc::new(BmMap {
        inner: BmMapInner {
            val_size,
            entries: IndexMap::new(),
        },
    });
    Arc::into_raw(arc) as *mut BmMap
}

#[no_mangle]
pub unsafe extern "C" fn bm_map_len(map: *const BmMap) -> u64 {
    if map.is_null() {
        return 0;
    }
    unsafe { (*map).inner.entries.len() as u64 }
}

#[no_mangle]
pub unsafe extern "C" fn bm_map_insert(
    map_ptr: *mut *mut BmMap,
    key: BmStr,
    val: *const c_void,
) {
    if map_ptr.is_null() || unsafe { (*map_ptr).is_null() } {
        return;
    }
    let mut arc = unsafe { Arc::from_raw(*map_ptr) };
    let inner = &mut Arc::make_mut(&mut arc).inner;
    let sz = inner.val_size;
    let mut bytes = vec![0u8; sz];
    if sz > 0 && !val.is_null() {
        unsafe {
            std::ptr::copy_nonoverlapping(val as *const u8, bytes.as_mut_ptr(), sz);
        }
    }
    inner.entries.insert(key.to_owned_string(), bytes);
    unsafe { *map_ptr = Arc::into_raw(arc) as *mut BmMap };
}

#[no_mangle]
pub unsafe extern "C" fn bm_map_get(
    map: *const BmMap,
    key: BmStr,
    out_val: *mut c_void,
) -> bool {
    if map.is_null() {
        return false;
    }
    let inner = unsafe { &(*map).inner };
    let k = key.as_str_lossy();
    let Some(bytes) = inner.entries.get(k.as_ref()) else {
        return false;
    };
    if inner.val_size > 0 && !out_val.is_null() {
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), out_val as *mut u8, inner.val_size);
        }
    }
    true
}

#[no_mangle]
pub unsafe extern "C" fn bm_map_contains(map: *const BmMap, key: BmStr) -> bool {
    if map.is_null() {
        return false;
    }
    let k = key.as_str_lossy();
    unsafe { (*map).inner.entries.contains_key(k.as_ref()) }
}

#[no_mangle]
pub unsafe extern "C" fn bm_map_key_at(map: *const BmMap, idx: u64) -> BmStr {
    if map.is_null() {
        return BmStr::empty();
    }
    match unsafe { (*map).inner.entries.get_index(idx as usize) } {
        Some((k, _)) => BmStr::from_rust_str(k),
        None => BmStr::empty(),
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_map_val_at(
    map: *const BmMap,
    idx: u64,
    out_val: *mut c_void,
) -> bool {
    if map.is_null() {
        return false;
    }
    let inner = unsafe { &(*map).inner };
    let Some((_, bytes)) = inner.entries.get_index(idx as usize) else {
        return false;
    };
    if inner.val_size > 0 && !out_val.is_null() {
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), out_val as *mut u8, inner.val_size);
        }
    }
    true
}

#[no_mangle]
pub unsafe extern "C" fn bm_map_retain(map: *mut BmMap) -> *mut BmMap {
    if map.is_null() {
        return std::ptr::null_mut();
    }
    unsafe { Arc::increment_strong_count(map) };
    map
}

#[no_mangle]
pub unsafe extern "C" fn bm_map_release(map: *mut BmMap) {
    if !map.is_null() {
        unsafe { drop(Arc::from_raw(map)) };
    }
}

pub(crate) unsafe fn map_extract_str_headers(map: *const BmMap) -> Vec<(String, String)> {
    if map.is_null() {
        return Vec::new();
    }
    let inner = unsafe { &(*map).inner };
    if inner.val_size != std::mem::size_of::<BmStr>() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(inner.entries.len());
    for (k, vbytes) in &inner.entries {
        if vbytes.len() == std::mem::size_of::<BmStr>() {
            let mut s = BmStr::empty();
            unsafe {
                std::ptr::copy_nonoverlapping(
                    vbytes.as_ptr(),
                    (&mut s as *mut BmStr) as *mut u8,
                    std::mem::size_of::<BmStr>(),
                );
            }
            out.push((k.clone(), s.to_owned_string()));
        }
    }
    out
}

#[derive(Clone)]
struct BmSetInner {
    items: IndexSet<String>,
}

#[derive(Clone)]
pub struct BmSet {
    inner: BmSetInner,
}

#[no_mangle]
pub extern "C" fn bm_set_new() -> *mut BmSet {
    let arc = Arc::new(BmSet {
        inner: BmSetInner {
            items: IndexSet::new(),
        },
    });
    Arc::into_raw(arc) as *mut BmSet
}

#[no_mangle]
pub unsafe extern "C" fn bm_set_insert(set_ptr: *mut *mut BmSet, item: BmStr) {
    if set_ptr.is_null() || unsafe { (*set_ptr).is_null() } {
        return;
    }
    let mut arc = unsafe { Arc::from_raw(*set_ptr) };
    Arc::make_mut(&mut arc)
        .inner
        .items
        .insert(item.to_owned_string());
    unsafe { *set_ptr = Arc::into_raw(arc) as *mut BmSet };
}

#[no_mangle]
pub unsafe extern "C" fn bm_set_contains(set: *const BmSet, item: BmStr) -> bool {
    if set.is_null() {
        return false;
    }
    let s = item.as_str_lossy();
    unsafe { (*set).inner.items.contains(s.as_ref()) }
}

#[no_mangle]
pub unsafe extern "C" fn bm_set_len(set: *const BmSet) -> u64 {
    if set.is_null() {
        return 0;
    }
    unsafe { (*set).inner.items.len() as u64 }
}

#[no_mangle]
pub unsafe extern "C" fn bm_set_at(set: *const BmSet, idx: u64) -> BmStr {
    if set.is_null() {
        return BmStr::empty();
    }
    match unsafe { (*set).inner.items.get_index(idx as usize) } {
        Some(item) => BmStr::from_rust_str(item),
        None => BmStr::empty(),
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_set_retain(set: *mut BmSet) -> *mut BmSet {
    if set.is_null() {
        return std::ptr::null_mut();
    }
    unsafe { Arc::increment_strong_count(set) };
    set
}

#[no_mangle]
pub unsafe extern "C" fn bm_set_release(set: *mut BmSet) {
    if !set.is_null() {
        unsafe { drop(Arc::from_raw(set)) };
    }
}

// ============================================================================
// Tagged Safe Interpolation & Reflection Metadata (ABI-matching types)
// ============================================================================

#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct BmInterp {
    pub tag: BmStr,
    pub parts: *const BmStr,
    pub parts_len: u64,
    pub args: *const BmStr,
    pub arg_tainted: *const u8,
    pub args_len: u64,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum BmTypeKind {
    Primitive = 0,
    Struct = 1,
    Enum = 2,
    Score = 3,
    Alias = 4,
    List = 5,
    Map = 6,
    Set = 7,
    Option = 8,
    Result = 9,
    Tuple = 10,
}

#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct BmFieldInfo {
    pub name: BmStr,
    pub type_name: BmStr,
    pub doc: BmStr,
    pub has_range: i32,
    pub range_min: f64,
    pub range_max: f64,
    pub offset: u64,
}

#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct BmVariantInfo {
    pub name: BmStr,
    pub doc: BmStr,
    pub tag: u32,
    pub arity: u32,
    pub payload_types: *const BmStr,
}

#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct BmTypeInfo {
    pub name: BmStr,
    pub kind: BmTypeKind,
    pub fields: *const BmFieldInfo,
    pub fields_len: u64,
    pub variants: *const BmVariantInfo,
    pub variants_len: u64,
    pub has_score_range: i32,
    pub score_min: f64,
    pub score_max: f64,
    pub json_schema: BmStr,
}

// ============================================================================
// JSON (BmJson)
// ============================================================================

#[repr(transparent)]
pub struct BmJson(pub serde_json::Value);

#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum BmJsonKind {
    Null = 0,
    Bool = 1,
    Int = 2,
    Float = 3,
    String = 4,
    Array = 5,
    Object = 6,
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_parse(text: BmStr, out_err: *mut BmStr) -> *mut BmJson {
    let Ok(s) = std::str::from_utf8(text.as_bytes()) else {
        unsafe { write_err(out_err, "invalid UTF-8 in JSON input") };
        return std::ptr::null_mut();
    };
    match serde_json::from_str::<serde_json::Value>(s) {
        Ok(v) => Box::into_raw(Box::new(BmJson(v))),
        Err(e) => {
            unsafe { write_err(out_err, &e.to_string()) };
            std::ptr::null_mut()
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_stringify(json: *const BmJson) -> BmStr {
    if json.is_null() {
        return BmStr::from_rust_str("null");
    }
    let s = serde_json::to_string(&unsafe { &(*json).0 }).unwrap_or_else(|_| "null".to_string());
    BmStr::from_rust_str(&s)
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_get_field(json: *const BmJson, key: BmStr) -> *const BmJson {
    if json.is_null() {
        return std::ptr::null();
    }
    let k = key.as_str_lossy();
    match unsafe { &(*json).0 }.get(k.as_ref()) {
        Some(v) => (v as *const serde_json::Value) as *const BmJson,
        None => std::ptr::null(),
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_as_str(json: *const BmJson, out_val: *mut BmStr) -> bool {
    if json.is_null() {
        return false;
    }
    match unsafe { &(*json).0 }.as_str() {
        Some(s) => {
            if !out_val.is_null() {
                unsafe { *out_val = BmStr::from_rust_str(s) };
            }
            true
        }
        None => false,
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_as_i64(json: *const BmJson, out_val: *mut i64) -> bool {
    if json.is_null() {
        return false;
    }
    match unsafe { &(*json).0 }.as_i64() {
        Some(v) => {
            if !out_val.is_null() {
                unsafe { *out_val = v };
            }
            true
        }
        None => false,
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_as_f64(json: *const BmJson, out_val: *mut f64) -> bool {
    if json.is_null() {
        return false;
    }
    match unsafe { &(*json).0 }.as_f64() {
        Some(v) => {
            if !out_val.is_null() {
                unsafe { *out_val = v };
            }
            true
        }
        None => false,
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_as_bool(json: *const BmJson, out_val: *mut bool) -> bool {
    if json.is_null() {
        return false;
    }
    match unsafe { &(*json).0 }.as_bool() {
        Some(v) => {
            if !out_val.is_null() {
                unsafe { *out_val = v };
            }
            true
        }
        None => false,
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_as_decimal(json: *const BmJson, out_val: *mut BmDecimal) -> bool {
    if json.is_null() {
        return false;
    }
    let dec = match unsafe { &(*json).0 } {
        serde_json::Value::String(s) => Decimal::from_str(s.trim()).ok(),
        serde_json::Value::Number(n) => Decimal::from_str(&n.to_string()).ok(),
        _ => None,
    };
    match dec {
        Some(d) => {
            if !out_val.is_null() {
                unsafe { *out_val = BmDecimal::from_decimal(d) };
            }
            true
        }
        None => false,
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_len(json: *const BmJson) -> u64 {
    if json.is_null() {
        return 0;
    }
    match unsafe { &(*json).0 } {
        serde_json::Value::Array(a) => a.len() as u64,
        serde_json::Value::Object(o) => o.len() as u64,
        serde_json::Value::String(s) => s.len() as u64,
        _ => 0,
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_at(json: *const BmJson, idx: u64) -> *const BmJson {
    if json.is_null() {
        return std::ptr::null();
    }
    match unsafe { &(*json).0 }.as_array().and_then(|a| a.get(idx as usize)) {
        Some(v) => (v as *const serde_json::Value) as *const BmJson,
        None => std::ptr::null(),
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_kind(json: *const BmJson) -> BmJsonKind {
    if json.is_null() {
        return BmJsonKind::Null;
    }
    match unsafe { &(*json).0 } {
        serde_json::Value::Null => BmJsonKind::Null,
        serde_json::Value::Bool(_) => BmJsonKind::Bool,
        serde_json::Value::Number(n) => {
            if n.is_i64() || n.is_u64() {
                BmJsonKind::Int
            } else {
                BmJsonKind::Float
            }
        }
        serde_json::Value::String(_) => BmJsonKind::String,
        serde_json::Value::Array(_) => BmJsonKind::Array,
        serde_json::Value::Object(_) => BmJsonKind::Object,
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_free(json: *mut BmJson) {
    if !json.is_null() {
        unsafe { drop(Box::from_raw(json)) };
    }
}

#[no_mangle]
pub extern "C" fn bm_json_obj_new() -> *mut BmJson {
    Box::into_raw(Box::new(BmJson(serde_json::Value::Object(serde_json::Map::new()))))
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_obj_set_str(obj: *mut BmJson, key: BmStr, val: BmStr) {
    if obj.is_null() {
        return;
    }
    if let serde_json::Value::Object(map) = unsafe { &mut (*obj).0 } {
        map.insert(key.to_owned_string(), serde_json::Value::String(val.to_owned_string()));
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_obj_set_i64(obj: *mut BmJson, key: BmStr, val: i64) {
    if obj.is_null() {
        return;
    }
    if let serde_json::Value::Object(map) = unsafe { &mut (*obj).0 } {
        map.insert(key.to_owned_string(), serde_json::Value::Number(val.into()));
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_obj_set_f64(obj: *mut BmJson, key: BmStr, val: f64) {
    if obj.is_null() {
        return;
    }
    if let serde_json::Value::Object(map) = unsafe { &mut (*obj).0 } {
        let jval = serde_json::Number::from_f64(val)
            .map(serde_json::Value::Number)
            .unwrap_or(serde_json::Value::Null);
        map.insert(key.to_owned_string(), jval);
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_obj_set_bool(obj: *mut BmJson, key: BmStr, val: bool) {
    if obj.is_null() {
        return;
    }
    if let serde_json::Value::Object(map) = unsafe { &mut (*obj).0 } {
        map.insert(key.to_owned_string(), serde_json::Value::Bool(val));
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_obj_set_null(obj: *mut BmJson, key: BmStr) {
    if obj.is_null() {
        return;
    }
    if let serde_json::Value::Object(map) = unsafe { &mut (*obj).0 } {
        map.insert(key.to_owned_string(), serde_json::Value::Null);
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_obj_set_json(obj: *mut BmJson, key: BmStr, val: *mut BmJson) {
    let owned_val = if val.is_null() {
        serde_json::Value::Null
    } else {
        unsafe { Box::from_raw(val) }.0
    };
    if obj.is_null() {
        return;
    }
    if let serde_json::Value::Object(map) = unsafe { &mut (*obj).0 } {
        map.insert(key.to_owned_string(), owned_val);
    }
}

#[no_mangle]
pub extern "C" fn bm_json_arr_new() -> *mut BmJson {
    Box::into_raw(Box::new(BmJson(serde_json::Value::Array(Vec::new()))))
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_arr_push(arr: *mut BmJson, val: *mut BmJson) {
    let owned_val = if val.is_null() {
        serde_json::Value::Null
    } else {
        unsafe { Box::from_raw(val) }.0
    };
    if arr.is_null() {
        return;
    }
    if let serde_json::Value::Array(vec) = unsafe { &mut (*arr).0 } {
        vec.push(owned_val);
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_obj_keys(json: *const BmJson) -> *mut BmList {
    let mut list = bm_list_new(std::mem::size_of::<BmStr>());
    if json.is_null() {
        return list;
    }
    if let serde_json::Value::Object(map) = unsafe { &(*json).0 } {
        let mut keys: Vec<&String> = map.keys().collect();
        keys.sort();
        for k in keys {
            let s = BmStr::from_rust_str(k);
            unsafe { bm_list_push(&mut list, (&s as *const BmStr) as *const c_void) };
        }
    }
    list
}

// ============================================================================
// Cryptography
// ============================================================================

fn bytes_to_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

#[no_mangle]
pub extern "C" fn bm_crypto_sha256_hex(data: BmBytes) -> BmStr {
    let mut hasher = Sha256::new();
    hasher.update(data.as_bytes());
    let digest = hasher.finalize();
    BmStr::from_rust_str(&bytes_to_hex(&digest))
}

#[no_mangle]
pub extern "C" fn bm_crypto_hmac_sha256_hex(key: BmBytes, msg: BmBytes) -> BmStr {
    let mut mac = match HmacSha256::new_from_slice(key.as_bytes()) {
        Ok(m) => m,
        Err(_) => return BmStr::empty(),
    };
    mac.update(msg.as_bytes());
    let digest = mac.finalize().into_bytes();
    BmStr::from_rust_str(&bytes_to_hex(&digest))
}

#[no_mangle]
pub extern "C" fn bm_crypto_argon2_hash(pwd: BmStr) -> BmStr {
    let salt = SaltString::generate(&mut OsRng);
    let argon2 = Argon2::default();
    match argon2.hash_password(pwd.as_bytes(), &salt) {
        Ok(phc) => BmStr::from_rust_str(&phc.to_string()),
        Err(_) => BmStr::empty(),
    }
}

#[no_mangle]
pub extern "C" fn bm_crypto_argon2_verify(pwd: BmStr, hash: BmStr) -> bool {
    let Ok(hash_str) = std::str::from_utf8(hash.as_bytes()) else {
        return false;
    };
    let Ok(parsed) = PasswordHash::new(hash_str) else {
        return false;
    };
    Argon2::default()
        .verify_password(pwd.as_bytes(), &parsed)
        .is_ok()
}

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

#[allow(dead_code)]
pub(crate) fn _hash_u64(val: u64) -> u64 {
    let mut h = DefaultHasher::new();
    h.write_u64(val);
    h.finish()
}

#[allow(dead_code)]
pub(crate) fn _cstr_to_string(ptr: *const c_char) -> String {
    if ptr.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned()
    }
}

#[allow(dead_code)]
pub(crate) fn _make_cstring(s: &str) -> CString {
    CString::new(s).unwrap_or_else(|_| CString::new(s.replace('\0', "")).unwrap())
}
