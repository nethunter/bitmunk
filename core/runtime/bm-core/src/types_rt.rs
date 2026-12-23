//! Core runtime ABI types, ARC memory management, strings, collections, and JSON
//! for Bitmunk (`bm-core`).

use std::alloc::{alloc, alloc_zeroed, dealloc, realloc, Layout};
use std::cell::{RefCell, UnsafeCell};
use std::collections::hash_map::DefaultHasher;
use std::collections::HashSet;
use std::ffi::{CStr, CString};
use std::fmt::{self, Write as FmtWrite};
use std::hash::{BuildHasherDefault, Hash, Hasher};
use std::io::Write;
use std::ops::BitXor;
use std::os::raw::{c_char, c_void};
use std::ptr;
use std::str::FromStr;
use std::sync::atomic::{fence, AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rust_decimal::Decimal;
use uuid::Uuid;

pub use crate::json_rt::*;

// ============================================================================
// Fast Non-Cryptographic Hash Helpers (zero external deps)
// ============================================================================

#[derive(Default)]
pub(crate) struct FxHasher {
    hash: usize,
}

#[cfg(target_pointer_width = "64")]
const FX_K: usize = 0x517cc1b727220a95;
#[cfg(target_pointer_width = "32")]
const FX_K: usize = 0x9e3779b9;

impl FxHasher {
    #[inline]
    fn add_to_hash(&mut self, i: usize) {
        self.hash = self.hash.rotate_left(5).bitxor(i).wrapping_mul(FX_K);
    }
}

impl Hasher for FxHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.hash as u64
    }

    #[inline]
    fn write(&mut self, mut bytes: &[u8]) {
        #[cfg(target_pointer_width = "64")]
        while bytes.len() >= 8 {
            let chunk = u64::from_ne_bytes(bytes[..8].try_into().unwrap());
            self.add_to_hash(chunk as usize);
            bytes = &bytes[8..];
        }
        if bytes.len() >= 4 {
            let chunk = u32::from_ne_bytes(bytes[..4].try_into().unwrap());
            self.add_to_hash(chunk as usize);
            bytes = &bytes[4..];
        }
        if bytes.len() >= 2 {
            let chunk = u16::from_ne_bytes(bytes[..2].try_into().unwrap());
            self.add_to_hash(chunk as usize);
            bytes = &bytes[2..];
        }
        if let Some(&b) = bytes.first() {
            self.add_to_hash(b as usize);
        }
    }

    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.add_to_hash(i as usize);
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.add_to_hash(i as usize);
    }

    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.add_to_hash(i);
    }
}

pub(crate) type FxBuildHasher = BuildHasherDefault<FxHasher>;
pub(crate) type FxHashSet<T> = HashSet<T, FxBuildHasher>;

#[inline(always)]
pub(crate) fn fast_hash_bytes(bytes: &[u8]) -> u64 {
    const K1: u64 = 0x517c_c1b7_2722_0a95;
    const K2: u64 = 0x9e37_79b9_7f4a_7c15;
    const M1: u64 = 0xff51_afd7_ed55_8ccd;
    const M2: u64 = 0xc4ce_b9fe_1a85_ec53;
    let len = bytes.len();
    let ptr = bytes.as_ptr();
    let mut h = (len as u64).wrapping_mul(K2);
    unsafe {
        if len <= 16 {
            if len >= 8 {
                let a = (ptr as *const u64).read_unaligned();
                let b = (ptr.add(len - 8) as *const u64).read_unaligned();
                h = (h ^ a).wrapping_mul(K1);
                h = (h.rotate_left(27) ^ b).wrapping_mul(K2);
            } else if len >= 4 {
                let a = (ptr as *const u32).read_unaligned() as u64;
                let b = (ptr.add(len - 4) as *const u32).read_unaligned() as u64;
                h = (h ^ (a | (b << 32))).wrapping_mul(K1);
            } else if len > 0 {
                let mut v = *ptr as u64;
                if len >= 2 {
                    v |= (*ptr.add(1) as u64) << 8;
                }
                if len == 3 {
                    v |= (*ptr.add(2) as u64) << 16;
                }
                h = (h ^ v).wrapping_mul(K1);
            }
        } else {
            let mut i = 0;
            while i + 8 <= len {
                let w = (ptr.add(i) as *const u64).read_unaligned();
                h = (h.rotate_left(5) ^ w).wrapping_mul(K1);
                i += 8;
            }
            let tail = (ptr.add(len - 8) as *const u64).read_unaligned();
            h = (h.rotate_left(5) ^ tail).wrapping_mul(K2);
        }
    }
    h ^= h >> 33;
    h = h.wrapping_mul(M1);
    h ^= h >> 33;
    h = h.wrapping_mul(M2);
    h ^ (h >> 33)
}

#[inline(always)]
pub(crate) fn fast_bytes_eq(a: &[u8], b: &[u8]) -> bool {
    let len = a.len();
    if len != b.len() {
        return false;
    }
    if len == 0 {
        return true;
    }
    let pa = a.as_ptr();
    let pb = b.as_ptr();
    if pa == pb {
        return true;
    }
    unsafe {
        if len <= 16 {
            if len >= 8 {
                let a0 = (pa as *const u64).read_unaligned();
                let b0 = (pb as *const u64).read_unaligned();
                let a1 = (pa.add(len - 8) as *const u64).read_unaligned();
                let b1 = (pb.add(len - 8) as *const u64).read_unaligned();
                return ((a0 ^ b0) | (a1 ^ b1)) == 0;
            }
            if len >= 4 {
                let a0 = (pa as *const u32).read_unaligned();
                let b0 = (pb as *const u32).read_unaligned();
                let a1 = (pa.add(len - 4) as *const u32).read_unaligned();
                let b1 = (pb.add(len - 4) as *const u32).read_unaligned();
                return ((a0 ^ b0) | (a1 ^ b1)) == 0;
            }
            if len >= 2 {
                let a0 = (pa as *const u16).read_unaligned();
                let b0 = (pb as *const u16).read_unaligned();
                return a0 == b0 && *pa.add(len - 1) == *pb.add(len - 1);
            }
            return *pa == *pb;
        }
    }
    a == b
}

// ============================================================================
// Stack Formatting & JSON Escaping Helpers
// ============================================================================

pub(crate) fn fmt_i64_stack(v: i64, buf: &mut [u8; 24]) -> &[u8] {
    let mut pos = buf.len();
    let neg = v < 0;
    let mut n = v.unsigned_abs();
    if n == 0 {
        pos -= 1;
        buf[pos] = b'0';
    } else {
        while n > 0 {
            pos -= 1;
            buf[pos] = b'0' + (n % 10) as u8;
            n /= 10;
        }
    }
    if neg {
        pos -= 1;
        buf[pos] = b'-';
    }
    &buf[pos..]
}

pub(crate) struct StackBufWriter<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl<'a> StackBufWriter<'a> {
    pub(crate) fn new(buf: &'a mut [u8]) -> Self {
        Self { buf, len: 0 }
    }

    pub(crate) fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }
}

impl FmtWrite for StackBufWriter<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let bytes = s.as_bytes();
        let avail = self.buf.len() - self.len;
        if bytes.len() > avail {
            return Err(fmt::Error);
        }
        self.buf[self.len..self.len + bytes.len()].copy_from_slice(bytes);
        self.len += bytes.len();
        Ok(())
    }
}

pub(crate) fn push_json_escaped_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    out.reserve(bytes.len() + 2);
    out.push(b'"');
    let mut span_start = 0;
    for (i, &b) in bytes.iter().enumerate() {
        let esc: &[u8] = match b {
            b'"' => b"\\\"",
            b'\\' => b"\\\\",
            0x08 => b"\\b",
            0x0c => b"\\f",
            b'\n' => b"\\n",
            b'\r' => b"\\r",
            b'\t' => b"\\t",
            0x00..=0x1f => {
                if span_start < i {
                    out.extend_from_slice(&bytes[span_start..i]);
                }
                let seq = [b'\\', b'u', b'0', b'0', HEX[(b >> 4) as usize], HEX[(b & 0x0f) as usize]];
                out.extend_from_slice(&seq);
                span_start = i + 1;
                continue;
            }
            _ => continue,
        };
        if span_start < i {
            out.extend_from_slice(&bytes[span_start..i]);
        }
        out.extend_from_slice(esc);
        span_start = i + 1;
    }
    if span_start < bytes.len() {
        out.extend_from_slice(&bytes[span_start..]);
    }
    out.push(b'"');
}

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
// Generic ARC Box & Thread-Local Request Arena
// ============================================================================

const ARC_ALIGN: usize = 16;
const BM_ARENA_SENTINEL: usize = 1usize << (usize::BITS - 2);
const ARENA_PRIMARY_BYTES: usize = 512 * 1024;
const ARENA_OVERFLOW_MIN_BYTES: usize = 64 * 1024;
const ARC_SLAB_BYTES: usize = 64 * 1024;
const ARC_SLAB_MAX_ALLOC: usize = 1024;
const ARC_SLAB_BIAS: usize = 1usize << 30;

struct ArcSlab {
    remaining: AtomicUsize,
    ptr: *mut u8,
    cap: usize,
}

impl ArcSlab {
    fn new(cap: usize) -> *mut Self {
        let layout = Layout::from_size_align(cap, ARC_ALIGN).expect("invalid arc slab layout");
        let ptr = unsafe { alloc(layout) };
        if ptr.is_null() {
            std::alloc::handle_alloc_error(layout);
        }
        Box::into_raw(Box::new(Self {
            remaining: AtomicUsize::new(ARC_SLAB_BIAS),
            ptr,
            cap,
        }))
    }

    unsafe fn destroy(slab: *mut Self) {
        let b = unsafe { Box::from_raw(slab) };
        let layout = Layout::from_size_align(b.cap, ARC_ALIGN).expect("invalid arc slab layout");
        unsafe { dealloc(b.ptr, layout) };
    }
}

struct ArcSlabTls {
    slab: *mut ArcSlab,
    off: usize,
    allocs: usize,
}

impl ArcSlabTls {
    fn new() -> Self {
        Self {
            slab: ptr::null_mut(),
            off: 0,
            allocs: 0,
        }
    }

    fn retire(&mut self) {
        if !self.slab.is_null() {
            let s = self.slab;
            let sub = ARC_SLAB_BIAS - self.allocs;
            self.slab = ptr::null_mut();
            self.off = 0;
            self.allocs = 0;
            if unsafe { (*s).remaining.fetch_sub(sub, Ordering::Release) } == sub {
                fence(Ordering::Acquire);
                unsafe { ArcSlab::destroy(s) };
            }
        }
    }

    #[inline(always)]
    fn alloc_bytes(&mut self, aligned_size: usize) -> (*mut u8, *mut ArcSlab) {
        if self.slab.is_null() || self.off + aligned_size > unsafe { (*self.slab).cap } {
            self.retire();
            self.slab = ArcSlab::new(ARC_SLAB_BYTES);
            self.off = 0;
            self.allocs = 0;
        }
        let base = unsafe { (*self.slab).ptr.add(self.off) };
        self.off += aligned_size;
        self.allocs += 1;
        (base, self.slab)
    }
}

impl Drop for ArcSlabTls {
    fn drop(&mut self) {
        self.retire();
    }
}

thread_local! {
    static ARC_SLAB_TLS: UnsafeCell<ArcSlabTls> = UnsafeCell::new(ArcSlabTls::new());
}

#[repr(C, align(16))]
struct ArcHeader {
    refcount: AtomicUsize,
    total_size: usize,
    drop_fn: Option<unsafe extern "C" fn(*mut c_void)>,
    slab: *mut ArcSlab,
}

const ARC_HEADER_SIZE: usize = std::mem::size_of::<ArcHeader>();

struct ArenaChunk {
    ptr: *mut u8,
    cap: usize,
    off: usize,
}

impl ArenaChunk {
    fn new(cap: usize) -> Self {
        let layout = Layout::from_size_align(cap, ARC_ALIGN).expect("invalid arena chunk layout");
        let ptr = unsafe { alloc(layout) };
        if ptr.is_null() {
            std::alloc::handle_alloc_error(layout);
        }
        Self { ptr, cap, off: 0 }
    }

    #[inline]
    fn try_alloc(&mut self, aligned_size: usize) -> Option<*mut u8> {
        if self.cap - self.off >= aligned_size {
            let p = unsafe { self.ptr.add(self.off) };
            self.off += aligned_size;
            Some(p)
        } else {
            None
        }
    }
}

impl Drop for ArenaChunk {
    fn drop(&mut self) {
        if !self.ptr.is_null() && self.cap > 0 {
            let layout =
                Layout::from_size_align(self.cap, ARC_ALIGN).expect("invalid arena chunk layout");
            unsafe { dealloc(self.ptr, layout) };
        }
    }
}

pub enum PinnedItem {
    Bytes(std::sync::Arc<[u8]>),
    Obj(std::sync::Arc<dyn std::any::Any + Send + Sync>),
}

#[derive(Default)]
struct RequestArena {
    depth: usize,
    draining: bool,
    json_mark: u64,
    primary: Option<ArenaChunk>,
    overflow: Vec<ArenaChunk>,
    lists: FxHashSet<usize>,
    maps: FxHashSet<usize>,
    sets: FxHashSet<usize>,
    strbufs: FxHashSet<usize>,
    bytebufs: FxHashSet<usize>,
    arc_drops: FxHashSet<usize>,
    pinned: Vec<PinnedItem>,
}

impl RequestArena {
    fn bump_alloc(&mut self, aligned_size: usize) -> *mut u8 {
        if aligned_size <= ARENA_PRIMARY_BYTES {
            let primary = self
                .primary
                .get_or_insert_with(|| ArenaChunk::new(ARENA_PRIMARY_BYTES));
            if let Some(p) = primary.try_alloc(aligned_size) {
                return p;
            }
        }
        if let Some(last) = self.overflow.last_mut() {
            if let Some(p) = last.try_alloc(aligned_size) {
                return p;
            }
        }
        let chunk_cap = aligned_size.max(ARENA_OVERFLOW_MIN_BYTES);
        let mut chunk = ArenaChunk::new(chunk_cap);
        let p = chunk.try_alloc(aligned_size).expect("fresh chunk fits alloc");
        self.overflow.push(chunk);
        p
    }
}

static ARENA_ACTIVE_THREADS: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static ARENA: RefCell<RequestArena> = RefCell::new(RequestArena::default());
}

#[inline(always)]
fn arena_maybe_active() -> bool {
    ARENA_ACTIVE_THREADS.load(Ordering::Relaxed) != 0
}

#[inline]
pub fn arena_try_pin(hold: PinnedItem) -> bool {
    if !arena_maybe_active() {
        return false;
    }
    ARENA.with(|cell| {
        if let Ok(mut st) = cell.try_borrow_mut() {
            if st.depth > 0 {
                st.pinned.push(hold);
                return true;
            }
        }
        false
    })
}

#[inline]
fn arena_track_list(ptr: *mut BmList) {
    if ptr.is_null() || !arena_maybe_active() {
        return;
    }
    ARENA.with(|cell| {
        if let Ok(mut st) = cell.try_borrow_mut() {
            if st.depth > 0 {
                st.lists.insert(ptr as usize);
            }
        }
    });
}

#[inline]
fn arena_untrack_list(ptr: *mut BmList) {
    if !arena_maybe_active() {
        return;
    }
    ARENA.with(|cell| {
        if let Ok(mut st) = cell.try_borrow_mut() {
            if st.depth > 0 || st.draining {
                st.lists.remove(&(ptr as usize));
            }
        }
    });
}

#[inline]
fn arena_track_map(ptr: *mut BmMap) {
    if ptr.is_null() || !arena_maybe_active() {
        return;
    }
    ARENA.with(|cell| {
        if let Ok(mut st) = cell.try_borrow_mut() {
            if st.depth > 0 {
                st.maps.insert(ptr as usize);
            }
        }
    });
}

#[inline]
fn arena_untrack_map(ptr: *mut BmMap) {
    if !arena_maybe_active() {
        return;
    }
    ARENA.with(|cell| {
        if let Ok(mut st) = cell.try_borrow_mut() {
            if st.depth > 0 || st.draining {
                st.maps.remove(&(ptr as usize));
            }
        }
    });
}

#[inline]
fn arena_track_set(ptr: *mut BmSet) {
    if ptr.is_null() || !arena_maybe_active() {
        return;
    }
    ARENA.with(|cell| {
        if let Ok(mut st) = cell.try_borrow_mut() {
            if st.depth > 0 {
                st.sets.insert(ptr as usize);
            }
        }
    });
}

#[inline]
fn arena_untrack_set(ptr: *mut BmSet) {
    if !arena_maybe_active() {
        return;
    }
    ARENA.with(|cell| {
        if let Ok(mut st) = cell.try_borrow_mut() {
            if st.depth > 0 || st.draining {
                st.sets.remove(&(ptr as usize));
            }
        }
    });
}

#[inline]
fn arena_track_strbuf(ptr: *mut BmStrBuf) {
    if ptr.is_null() || !arena_maybe_active() {
        return;
    }
    ARENA.with(|cell| {
        if let Ok(mut st) = cell.try_borrow_mut() {
            if st.depth > 0 {
                st.strbufs.insert(ptr as usize);
            }
        }
    });
}

#[inline]
fn arena_untrack_strbuf(ptr: *mut BmStrBuf) {
    if !arena_maybe_active() {
        return;
    }
    ARENA.with(|cell| {
        if let Ok(mut st) = cell.try_borrow_mut() {
            if st.depth > 0 || st.draining {
                st.strbufs.remove(&(ptr as usize));
            }
        }
    });
}

#[inline]
fn arena_track_bytebuf(ptr: *mut BmByteBuf) {
    if ptr.is_null() || !arena_maybe_active() {
        return;
    }
    ARENA.with(|cell| {
        if let Ok(mut st) = cell.try_borrow_mut() {
            if st.depth > 0 {
                st.bytebufs.insert(ptr as usize);
            }
        }
    });
}

#[inline]
fn arena_untrack_bytebuf(ptr: *mut BmByteBuf) {
    if !arena_maybe_active() {
        return;
    }
    ARENA.with(|cell| {
        if let Ok(mut st) = cell.try_borrow_mut() {
            if st.depth > 0 || st.draining {
                st.bytebufs.remove(&(ptr as usize));
            }
        }
    });
}

#[no_mangle]
pub extern "C" fn bm_request_arena_enter() {
    let need_json_mark = ARENA.with(|cell| {
        let mut st = cell.borrow_mut();
        st.depth += 1;
        st.depth == 1
    });
    if need_json_mark {
        ARENA_ACTIVE_THREADS.fetch_add(1, Ordering::Relaxed);
        let mark = bm_json_scope_mark();
        ARENA.with(|cell| {
            cell.borrow_mut().json_mark = mark;
        });
    }
}

#[no_mangle]
pub extern "C" fn bm_request_arena_exit() {
    let json_mark_opt = ARENA.with(|cell| {
        let mut st = cell.borrow_mut();
        if st.depth == 0 {
            return None;
        }
        if st.depth > 1 {
            st.depth -= 1;
            return None;
        }
        st.depth = 0;
        st.draining = true;
        Some(st.json_mark)
    });
    let Some(json_mark) = json_mark_opt else {
        return;
    };

    // 1. Release all scoped BmJson roots while the bump arena and collections are still live.
    bm_json_scope_release(json_mark);

    // 2. Drain ARC boxes with custom drop_fn (defer dealloc so any cross-references stay valid
    //    with sentinel refcounts during destructor execution).
    let mut to_dealloc: Vec<(*mut u8, Layout)> = Vec::new();
    loop {
        let next = ARENA.with(|cell| {
            let mut st = cell.borrow_mut();
            let addr = st.arc_drops.iter().next().copied();
            if let Some(a) = addr {
                st.arc_drops.remove(&a);
            }
            addr
        });
        let Some(addr) = next else {
            break;
        };
        let ptr = addr as *mut c_void;
        let base = unsafe { (ptr as *mut u8).sub(ARC_HEADER_SIZE) };
        let header = base as *const ArcHeader;
        unsafe {
            (*header).refcount.store(BM_ARENA_SENTINEL, Ordering::Release);
            let drop_fn = (*header).drop_fn;
            let total_size = (*header).total_size;
            if let Some(df) = drop_fn {
                df(ptr);
            }
            let layout = Layout::from_size_align(total_size, ARC_ALIGN).expect("invalid arc layout");
            to_dealloc.push((base, layout));
        }
    }

    // 3. Take remaining tracked collections/builders out before dropping to avoid borrow re-entrancy.
    let (lists, maps, sets, strbufs, bytebufs) = ARENA.with(|cell| {
        let mut st = cell.borrow_mut();
        (
            std::mem::take(&mut st.lists),
            std::mem::take(&mut st.maps),
            std::mem::take(&mut st.sets),
            std::mem::take(&mut st.strbufs),
            std::mem::take(&mut st.bytebufs),
        )
    });

    for addr in strbufs {
        unsafe { drop(Box::from_raw(addr as *mut BmStrBuf)) };
    }
    for addr in bytebufs {
        unsafe { drop(Box::from_raw(addr as *mut BmByteBuf)) };
    }
    for addr in lists {
        unsafe { drop(Box::from_raw(addr as *mut BmList)) };
    }
    for addr in maps {
        unsafe { drop(Box::from_raw(addr as *mut BmMap)) };
    }
    for addr in sets {
        unsafe { drop(Box::from_raw(addr as *mut BmSet)) };
    }

    // 4. Free deferred arc_drop allocations, drop overflow chunks, and reset warm primary chunk.
    for (base, layout) in to_dealloc {
        unsafe { dealloc(base, layout) };
    }
    let pinned = ARENA.with(|cell| {
        let mut st = cell.borrow_mut();
        st.overflow.clear();
        if let Some(primary) = st.primary.as_mut() {
            primary.off = 0;
        }
        st.json_mark = 0;
        st.draining = false;
        if st.pinned.is_empty() {
            Vec::new()
        } else {
            let cap = st.pinned.capacity().min(32);
            std::mem::replace(&mut st.pinned, Vec::with_capacity(cap))
        }
    });
    ARENA_ACTIVE_THREADS.fetch_sub(1, Ordering::Relaxed);
    REQ_HEADERS.with(|h| h.borrow_mut().clear());
    crate::cache_rt::cache_release_thread_locks();
    drop(pinned);
}

thread_local! {
    static REQ_HEADERS: RefCell<Vec<(Vec<u8>, Vec<u8>)>> = const { RefCell::new(Vec::new()) };
    static TEST_REQ_HEADERS: RefCell<Option<Vec<(Vec<u8>, Vec<u8>)>>> = const { RefCell::new(None) };
}

fn trim_ascii_ows_bytes(mut s: &[u8]) -> &[u8] {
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

pub fn bm_req_headers_enter_raw(head: &[u8]) {
    let mut parsed: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    let mut lines = head.split(|&b| b == b'\n');
    let _ = lines.next();
    for raw_line in lines {
        let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        let Some(colon) = line.iter().position(|&b| b == b':') else {
            continue;
        };
        let raw_name = trim_ascii_ows_bytes(&line[..colon]);
        if raw_name.is_empty() {
            continue;
        }
        let val = trim_ascii_ows_bytes(&line[colon + 1..]);
        let name: Vec<u8> = raw_name.iter().map(|b| b.to_ascii_lowercase()).collect();
        if let Some((_, existing)) = parsed.iter_mut().find(|(k, _)| k == &name) {
            if name == b"cookie" {
                existing.extend_from_slice(b"; ");
            } else {
                existing.extend_from_slice(b", ");
            }
            existing.extend_from_slice(val);
        } else {
            parsed.push((name, val.to_vec()));
        }
    }
    REQ_HEADERS.with(|h| {
        *h.borrow_mut() = parsed;
    });
}

fn with_active_req_headers<R>(f: impl FnOnce(&[(Vec<u8>, Vec<u8>)]) -> R) -> R {
    TEST_REQ_HEADERS.with(|th| {
        let tb = th.borrow();
        if let Some(ref hdrs) = *tb {
            f(hdrs.as_slice())
        } else {
            REQ_HEADERS.with(|rh| {
                let rb = rh.borrow();
                f(rb.as_slice())
            })
        }
    })
}

#[no_mangle]
pub unsafe extern "C" fn bm_req_header_get(name: BmStr, out_val: *mut BmStr) -> bool {
    let needle = name.as_bytes();
    with_active_req_headers(|hdrs| {
        if let Some((_, v)) = hdrs.iter().find(|(k, _)| k.eq_ignore_ascii_case(needle)) {
            if !out_val.is_null() {
                unsafe { *out_val = BmStr::from_rust_bytes(v) };
            }
            true
        } else {
            false
        }
    })
}

#[no_mangle]
pub extern "C" fn bm_req_headers_all() -> *mut BmMap {
    let mut map = bm_map_new(std::mem::size_of::<BmStr>());
    with_active_req_headers(|hdrs| {
        for (k, v) in hdrs {
            let ks = BmStr {
                ptr: k.as_ptr(),
                len: k.len() as u64,
                arc: ptr::null_mut(),
            };
            let vs = BmStr::from_rust_bytes(v);
            unsafe {
                bm_map_insert(&mut map, ks, (&vs as *const BmStr) as *const c_void);
            }
        }
    });
    map
}

#[no_mangle]
pub unsafe extern "C" fn bm_req_headers_set_test(hdrs: *const BmMap) {
    let mut entries: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    if !hdrs.is_null() {
        let m = unsafe { &*hdrs };
        let str_sz = std::mem::size_of::<BmStr>();
        if m.val_size == str_sz {
            for (k, mv) in &m.entries {
                let vbytes = mv.as_slice(str_sz);
                let mut s = BmStr::empty();
                unsafe {
                    ptr::copy_nonoverlapping(
                        vbytes.as_ptr(),
                        (&mut s as *mut BmStr) as *mut u8,
                        str_sz,
                    );
                }
                let lk: Vec<u8> = k.as_bytes().iter().map(|b| b.to_ascii_lowercase()).collect();
                let vb = s.as_bytes().to_vec();
                if let Some((_, existing)) = entries.iter_mut().find(|(ek, _)| ek == &lk) {
                    *existing = vb;
                } else {
                    entries.push((lk, vb));
                }
            }
        }
    }
    TEST_REQ_HEADERS.with(|th| {
        *th.borrow_mut() = Some(entries);
    });
}

#[no_mangle]
pub extern "C" fn bm_req_headers_clear_test() {
    TEST_REQ_HEADERS.with(|th| {
        *th.borrow_mut() = None;
    });
}

#[no_mangle]
pub unsafe extern "C" fn bm_arc_alloc(
    size: usize,
    drop_fn: Option<unsafe extern "C" fn(*mut c_void)>,
) -> *mut c_void {
    let total_size = ARC_HEADER_SIZE
        .checked_add(size)
        .expect("bm_arc_alloc size overflow");

    if drop_fn.is_none() {
        let aligned_size = total_size
            .checked_add(ARC_ALIGN - 1)
            .expect("bm_arc_alloc align overflow")
            & !(ARC_ALIGN - 1);
        if arena_maybe_active() {
            let bump_base = ARENA.with(|cell| {
                if let Ok(mut st) = cell.try_borrow_mut() {
                    if st.depth > 0 {
                        return Some(st.bump_alloc(aligned_size));
                    }
                }
                None
            });
            if let Some(base) = bump_base {
                let header = base as *mut ArcHeader;
                unsafe {
                    header.write(ArcHeader {
                        refcount: AtomicUsize::new(BM_ARENA_SENTINEL),
                        total_size,
                        drop_fn: None,
                        slab: ptr::null_mut(),
                    });
                    return base.add(ARC_HEADER_SIZE) as *mut c_void;
                }
            }
        }
        if aligned_size <= ARC_SLAB_MAX_ALLOC {
            let (base, slab) =
                ARC_SLAB_TLS.with(|cell| unsafe { (*cell.get()).alloc_bytes(aligned_size) });
            let header = base as *mut ArcHeader;
            unsafe {
                header.write(ArcHeader {
                    refcount: AtomicUsize::new(1),
                    total_size,
                    drop_fn: None,
                    slab,
                });
                return base.add(ARC_HEADER_SIZE) as *mut c_void;
            }
        }
        let layout = Layout::from_size_align(total_size, ARC_ALIGN).expect("invalid arc layout");
        let base = unsafe { alloc(layout) };
        if base.is_null() {
            std::alloc::handle_alloc_error(layout);
        }
        let header = base as *mut ArcHeader;
        unsafe {
            header.write(ArcHeader {
                refcount: AtomicUsize::new(1),
                total_size,
                drop_fn: None,
                slab: ptr::null_mut(),
            });
            return base.add(ARC_HEADER_SIZE) as *mut c_void;
        }
    }

    let layout = Layout::from_size_align(total_size, ARC_ALIGN).expect("invalid arc layout");
    let base = unsafe { alloc_zeroed(layout) };
    if base.is_null() {
        std::alloc::handle_alloc_error(layout);
    }
    let header = base as *mut ArcHeader;
    let payload = unsafe {
        header.write(ArcHeader {
            refcount: AtomicUsize::new(1),
            total_size,
            drop_fn,
            slab: ptr::null_mut(),
        });
        base.add(ARC_HEADER_SIZE) as *mut c_void
    };
    if arena_maybe_active() {
        ARENA.with(|cell| {
            if let Ok(mut st) = cell.try_borrow_mut() {
                if st.depth > 0 {
                    st.arc_drops.insert(payload as usize);
                }
            }
        });
    }
    payload
}

#[inline(always)]
pub(crate) unsafe fn bm_arc_is_sentinel(ptr: *const c_void) -> bool {
    if ptr.is_null() {
        return true;
    }
    let header = unsafe { (ptr as *const u8).sub(ARC_HEADER_SIZE) as *const ArcHeader };
    unsafe { (*header).refcount.load(Ordering::Relaxed) >= BM_ARENA_SENTINEL }
}

#[no_mangle]
pub unsafe extern "C" fn bm_arc_retain_n(ptr: *mut c_void, count: usize) -> *mut c_void {
    if ptr.is_null() || count == 0 {
        return ptr;
    }
    let header = unsafe { (ptr as *mut u8).sub(ARC_HEADER_SIZE) as *const ArcHeader };
    let rc = unsafe { (*header).refcount.load(Ordering::Relaxed) };
    if rc >= BM_ARENA_SENTINEL {
        return ptr;
    }
    let prev = unsafe { (*header).refcount.fetch_add(count, Ordering::Relaxed) };
    if prev == 0
        || prev >= BM_ARENA_SENTINEL
        || prev.checked_add(count).map_or(true, |n| n >= BM_ARENA_SENTINEL)
    {
        std::process::abort();
    }
    ptr
}

#[no_mangle]
pub unsafe extern "C" fn bm_arc_retain(ptr: *mut c_void) -> *mut c_void {
    if ptr.is_null() {
        return ptr::null_mut();
    }
    unsafe { bm_arc_retain_n(ptr, 1) }
}

#[no_mangle]
pub unsafe extern "C" fn bm_arc_release(ptr: *mut c_void) {
    if ptr.is_null() {
        return;
    }
    let base = unsafe { (ptr as *mut u8).sub(ARC_HEADER_SIZE) };
    let header = base as *const ArcHeader;
    let rc = unsafe { (*header).refcount.load(Ordering::Acquire) };
    if rc >= BM_ARENA_SENTINEL {
        return;
    }
    if rc == 0 {
        std::process::abort();
    }
    let should_free = if rc == 1 {
        true
    } else if unsafe { (*header).refcount.fetch_sub(1, Ordering::Release) } == 1 {
        fence(Ordering::Acquire);
        true
    } else {
        false
    };
    if should_free {
        let drop_fn = unsafe { (*header).drop_fn };
        let total_size = unsafe { (*header).total_size };
        let slab = unsafe { (*header).slab };
        if let Some(df) = drop_fn {
            if arena_maybe_active() {
                ARENA.with(|cell| {
                    if let Ok(mut st) = cell.try_borrow_mut() {
                        if st.depth > 0 || st.draining {
                            st.arc_drops.remove(&(ptr as usize));
                        }
                    }
                });
            }
            unsafe { df(ptr) };
        }
        if !slab.is_null() {
            if unsafe { (*slab).remaining.fetch_sub(1, Ordering::Release) } == 1 {
                fence(Ordering::Acquire);
                unsafe { ArcSlab::destroy(slab) };
            }
        } else {
            let layout = Layout::from_size_align(total_size, ARC_ALIGN).expect("invalid arc layout");
            unsafe { dealloc(base, layout) };
        }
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

pub unsafe fn write_err(out_err: *mut BmStr, msg: &str) {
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
    // O(1) ASCII boundary fast path skips full UTF-8 validation.
    let fast_boundary = bytes[st] < 0x80 && (en == len || bytes[en] < 0x80);
    if !fast_boundary {
        if std::str::from_utf8(bytes).is_ok() {
            while st < en && (bytes[st] & 0xC0) == 0x80 {
                st += 1;
            }
            while en > st && en < len && (bytes[en] & 0xC0) == 0x80 {
                en -= 1;
            }
            if st >= en {
                return BmStr::empty();
            }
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
            arc: ptr::null_mut(),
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
                arc: ptr::null_mut(),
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
    let mut stack = [0u8; 24];
    let slice = fmt_i64_stack(v, &mut stack);
    BmStr::from_rust_bytes(slice)
}

#[no_mangle]
pub extern "C" fn bm_float_to_str(v: f64) -> BmStr {
    let mut stack = [0u8; 64];
    let mut w = StackBufWriter::new(&mut stack);
    if write!(&mut w, "{}", v).is_ok() {
        BmStr::from_rust_bytes(w.as_bytes())
    } else {
        BmStr::from_rust_str(&v.to_string())
    }
}

#[no_mangle]
pub extern "C" fn bm_bool_to_str(v: bool) -> BmStr {
    if v {
        BmStr {
            ptr: b"true".as_ptr(),
            len: 4,
            arc: ptr::null_mut(),
        }
    } else {
        BmStr {
            ptr: b"false".as_ptr(),
            len: 5,
            arc: ptr::null_mut(),
        }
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
    if bytes.is_ascii() {
        return bytes.get(idx as usize).map(|&b| b as u32).unwrap_or(0);
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        text.chars().nth(idx as usize).map(|c| c as u32).unwrap_or(0)
    } else {
        bytes.get(idx as usize).map(|&b| b as u32).unwrap_or(0)
    }
}

#[inline]
fn find_subbytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    if needle.len() > haystack.len() {
        return None;
    }
    let first = needle[0];
    let nlen = needle.len();
    let limit = haystack.len() - nlen;
    let mut i = 0;
    while i <= limit {
        if haystack[i] == first && &haystack[i..i + nlen] == needle {
            return Some(i);
        }
        i += 1;
    }
    None
}

#[no_mangle]
pub unsafe extern "C" fn bm_str_find(s: BmStr, sub: BmStr, out_idx: *mut i64) -> bool {
    match find_subbytes(s.as_bytes(), sub.as_bytes()) {
        Some(idx) => {
            if !out_idx.is_null() {
                unsafe { *out_idx = idx as i64 };
            }
            true
        }
        None => false,
    }
}

#[no_mangle]
pub extern "C" fn bm_str_to_lower(s: BmStr) -> BmStr {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return BmStr::empty();
    }
    if bytes.is_ascii() {
        if !bytes.iter().any(|b| b.is_ascii_uppercase()) {
            return bm_str_retain(s);
        }
        let arc = unsafe { bm_arc_alloc(bytes.len(), None) };
        let dst = arc as *mut u8;
        for (i, &b) in bytes.iter().enumerate() {
            unsafe { *dst.add(i) = b.to_ascii_lowercase() };
        }
        return BmStr {
            ptr: arc as *const u8,
            len: bytes.len() as u64,
            arc,
        };
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        BmStr::from_rust_str(&text.to_lowercase())
    } else {
        let arc = unsafe { bm_arc_alloc(bytes.len(), None) };
        let dst = arc as *mut u8;
        for (i, &b) in bytes.iter().enumerate() {
            unsafe { *dst.add(i) = b.to_ascii_lowercase() };
        }
        BmStr {
            ptr: arc as *const u8,
            len: bytes.len() as u64,
            arc,
        }
    }
}

#[no_mangle]
pub extern "C" fn bm_str_to_upper(s: BmStr) -> BmStr {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return BmStr::empty();
    }
    if !bytes.iter().any(|b| b.is_ascii_lowercase()) {
        return bm_str_retain(s);
    }
    let arc = unsafe { bm_arc_alloc(bytes.len(), None) };
    let dst = arc as *mut u8;
    for (i, &b) in bytes.iter().enumerate() {
        unsafe { *dst.add(i) = b.to_ascii_uppercase() };
    }
    BmStr {
        ptr: arc as *const u8,
        len: bytes.len() as u64,
        arc,
    }
}

#[no_mangle]
pub extern "C" fn bm_str_replace(s: BmStr, needle: BmStr, repl: BmStr) -> BmStr {
    let hay = s.as_bytes();
    let ndl = needle.as_bytes();
    if hay.is_empty() || ndl.is_empty() || ndl.len() > hay.len() {
        return bm_str_retain(s);
    }
    let Some(first_pos) = find_subbytes(hay, ndl) else {
        return bm_str_retain(s);
    };
    let rep = repl.as_bytes();
    let nlen = ndl.len();
    let rlen = rep.len();
    let mut count: usize = 1;
    let mut scan = first_pos + nlen;
    while scan <= hay.len().saturating_sub(nlen) {
        if let Some(rel) = find_subbytes(&hay[scan..], ndl) {
            count += 1;
            scan += rel + nlen;
        } else {
            break;
        }
    }
    let out_len = hay
        .len()
        .checked_sub(count * nlen)
        .and_then(|base| base.checked_add(count.checked_mul(rlen)?))
        .expect("bm_str_replace size overflow");
    if out_len == 0 {
        return BmStr::empty();
    }
    let arc = unsafe { bm_arc_alloc(out_len, None) };
    let dst = arc as *mut u8;
    let mut write_pos = 0usize;
    let mut read_pos = 0usize;
    let mut match_pos = first_pos;
    loop {
        let prefix_len = match_pos - read_pos;
        if prefix_len > 0 {
            unsafe {
                ptr::copy_nonoverlapping(hay.as_ptr().add(read_pos), dst.add(write_pos), prefix_len);
            }
            write_pos += prefix_len;
        }
        if rlen > 0 {
            unsafe {
                ptr::copy_nonoverlapping(rep.as_ptr(), dst.add(write_pos), rlen);
            }
            write_pos += rlen;
        }
        read_pos = match_pos + nlen;
        if read_pos > hay.len().saturating_sub(nlen) {
            break;
        }
        if let Some(rel) = find_subbytes(&hay[read_pos..], ndl) {
            match_pos = read_pos + rel;
        } else {
            break;
        }
    }
    let tail_len = hay.len() - read_pos;
    if tail_len > 0 {
        unsafe {
            ptr::copy_nonoverlapping(hay.as_ptr().add(read_pos), dst.add(write_pos), tail_len);
        }
    }
    BmStr {
        ptr: arc as *const u8,
        len: out_len as u64,
        arc,
    }
}

#[no_mangle]
pub extern "C" fn bm_str_byte_at(s: BmStr, idx: u64) -> i64 {
    if s.ptr.is_null() || idx >= s.len {
        return -1;
    }
    unsafe { *s.ptr.add(idx as usize) as i64 }
}

#[inline(always)]
fn html_esc_seq(b: u8) -> Option<&'static [u8]> {
    match b {
        b'&' => Some(b"&amp;"),
        b'<' => Some(b"&lt;"),
        b'>' => Some(b"&gt;"),
        b'"' => Some(b"&quot;"),
        b'\'' => Some(b"&#39;"),
        _ => None,
    }
}

#[no_mangle]
pub extern "C" fn bm_str_html_escape(s: BmStr) -> BmStr {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return BmStr::empty();
    }
    let mut extra = 0usize;
    for &b in bytes {
        if let Some(seq) = html_esc_seq(b) {
            extra += seq.len() - 1;
        }
    }
    if extra == 0 {
        return bm_str_retain(s);
    }
    let out_len = bytes.len() + extra;
    let arc = unsafe { bm_arc_alloc(out_len, None) };
    let dst = arc as *mut u8;
    let mut off = 0usize;
    let mut span = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        if let Some(seq) = html_esc_seq(b) {
            if span < i {
                let n = i - span;
                unsafe { ptr::copy_nonoverlapping(bytes.as_ptr().add(span), dst.add(off), n) };
                off += n;
            }
            unsafe { ptr::copy_nonoverlapping(seq.as_ptr(), dst.add(off), seq.len()) };
            off += seq.len();
            span = i + 1;
        }
    }
    if span < bytes.len() {
        let n = bytes.len() - span;
        unsafe { ptr::copy_nonoverlapping(bytes.as_ptr().add(span), dst.add(off), n) };
    }
    BmStr {
        ptr: arc as *const u8,
        len: out_len as u64,
        arc,
    }
}

#[no_mangle]
pub extern "C" fn bm_str_json_escape(s: BmStr) -> BmStr {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return BmStr::empty();
    }
    if !bytes.iter().any(|&b| b < 0x20 || b == b'"' || b == b'\\') {
        return bm_str_retain(s);
    }
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = Vec::with_capacity(bytes.len() + 8);
    let mut span = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        let esc: &[u8] = match b {
            b'"' => b"\\\"",
            b'\\' => b"\\\\",
            0x08 => b"\\b",
            0x0c => b"\\f",
            b'\n' => b"\\n",
            b'\r' => b"\\r",
            b'\t' => b"\\t",
            0x00..=0x1f => {
                if span < i {
                    out.extend_from_slice(&bytes[span..i]);
                }
                out.extend_from_slice(&[b'\\', b'u', b'0', b'0', HEX[(b >> 4) as usize], HEX[(b & 0x0f) as usize]]);
                span = i + 1;
                continue;
            }
            _ => continue,
        };
        if span < i {
            out.extend_from_slice(&bytes[span..i]);
        }
        out.extend_from_slice(esc);
        span = i + 1;
    }
    if span < bytes.len() {
        out.extend_from_slice(&bytes[span..]);
    }
    BmStr::from_rust_bytes(&out)
}

#[no_mangle]
pub extern "C" fn bm_str_json_quote(s: BmStr) -> BmStr {
    let bytes = s.as_bytes();
    if !bytes.iter().any(|&b| b < 0x20 || b == b'"' || b == b'\\') {
        let out_len = bytes.len() + 2;
        let arc = unsafe { bm_arc_alloc(out_len, None) };
        let dst = arc as *mut u8;
        unsafe {
            *dst = b'"';
            if !bytes.is_empty() {
                ptr::copy_nonoverlapping(bytes.as_ptr(), dst.add(1), bytes.len());
            }
            *dst.add(1 + bytes.len()) = b'"';
        }
        return BmStr {
            ptr: arc as *const u8,
            len: out_len as u64,
            arc,
        };
    }
    let mut out = Vec::with_capacity(bytes.len() + 8);
    push_json_escaped_bytes(&mut out, bytes);
    BmStr::from_rust_bytes(&out)
}

#[no_mangle]
pub extern "C" fn bm_str_split(s: BmStr, delim: BmStr) -> *mut BmList {
    let mut list = bm_list_new(std::mem::size_of::<BmStr>());
    let sb = s.as_bytes();
    let db = delim.as_bytes();
    if db.is_empty() {
        let kept = bm_str_retain(s);
        unsafe { bm_list_push(&mut list, (&kept as *const BmStr).cast::<c_void>()) };
        return list;
    }

    let mut start = 0usize;
    let mut zc_count = 0usize;
    let base = s.ptr;
    while let Some(rel) = find_subbytes(&sb[start..], db) {
        let seg = if rel == 0 {
            BmStr::empty()
        } else {
            if !s.arc.is_null() {
                zc_count += 1;
            }
            BmStr {
                ptr: unsafe { base.add(start) },
                len: rel as u64,
                arc: s.arc,
            }
        };
        unsafe { bm_list_push(&mut list, (&seg as *const BmStr).cast::<c_void>()) };
        start += rel + db.len();
    }
    let rem = sb.len() - start;
    let tail = if rem == 0 {
        BmStr::empty()
    } else {
        if !s.arc.is_null() {
            zc_count += 1;
        }
        BmStr {
            ptr: unsafe { base.add(start) },
            len: rem as u64,
            arc: s.arc,
        }
    };
    unsafe { bm_list_push(&mut list, (&tail as *const BmStr).cast::<c_void>()) };

    if !s.arc.is_null() && zc_count > 0 {
        unsafe { bm_arc_retain_n(s.arc, zc_count) };
    }
    list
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
        ptr::copy_nonoverlapping(ptr, arc as *mut u8, len as usize);
    }
    BmBytes {
        ptr: arc as *const u8,
        len,
        arc,
    }
}

#[no_mangle]
pub extern "C" fn bm_bytes_from_str(s: BmStr) -> BmBytes {
    if s.ptr.is_null() || s.len == 0 {
        return BmBytes::empty();
    }
    let arc = if !s.arc.is_null() {
        unsafe { bm_arc_retain(s.arc) }
    } else {
        ptr::null_mut()
    };
    BmBytes {
        ptr: s.ptr,
        len: s.len,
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
    let len = if b.ptr.is_null() { 0 } else { b.len as usize };
    let s = (start as usize).min(len);
    let e = (end as usize).min(len);
    if e <= s {
        return BmBytes::empty();
    }
    let arc = if !b.arc.is_null() {
        unsafe { bm_arc_retain(b.arc) }
    } else {
        ptr::null_mut()
    };
    BmBytes {
        ptr: unsafe { b.ptr.add(s) },
        len: (e - s) as u64,
        arc,
    }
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
            ptr::copy_nonoverlapping(ab.as_ptr(), arc as *mut u8, ab.len());
        }
        if !bb.is_empty() {
            ptr::copy_nonoverlapping(bb.as_ptr(), (arc as *mut u8).add(ab.len()), bb.len());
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
    if b.ptr.is_null() || b.len == 0 {
        return BmStr::empty();
    }
    let arc = if !b.arc.is_null() {
        unsafe { bm_arc_retain(b.arc) }
    } else {
        ptr::null_mut()
    };
    BmStr {
        ptr: b.ptr,
        len: b.len,
        arc,
    }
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
// Byte Buffer Builder (BmByteBuf) — transparent #[repr(C)] matching bitmunk_core.h
// ============================================================================

const BM_BUF_HEAP: u64 = 0;
const BM_BUF_ARENA: u64 = 1;
const BM_BUF_STACK_INLINE: u64 = 2;
const BM_BUF_STACK_HEAP_DATA: u64 = 3;

#[inline]
fn arena_try_bump_bytes(size: usize) -> Option<*mut u8> {
    if !arena_maybe_active() {
        return None;
    }
    if size == 0 {
        return Some(ptr::null_mut());
    }
    let aligned = size.checked_add(ARC_ALIGN - 1).expect("arena bump align overflow") & !(ARC_ALIGN - 1);
    ARENA.with(|cell| {
        if let Ok(mut st) = cell.try_borrow_mut() {
            if st.depth > 0 {
                return Some(st.bump_alloc(aligned));
            }
        }
        None
    })
}

#[repr(C)]
pub struct BmByteBuf {
    pub data: *mut u8,
    pub len: u64,
    pub cap: u64,
    pub flags: u64,
}

unsafe impl Send for BmByteBuf {}
unsafe impl Sync for BmByteBuf {}

impl Drop for BmByteBuf {
    fn drop(&mut self) {
        if self.flags == BM_BUF_HEAP || self.flags == BM_BUF_STACK_HEAP_DATA {
            raw_buf_dealloc(self.data, self.cap as usize);
        }
        self.data = ptr::null_mut();
        self.len = 0;
        self.cap = 0;
        self.flags = BM_BUF_HEAP;
    }
}

#[no_mangle]
pub extern "C" fn bm_bytebuf_new() -> *mut BmByteBuf {
    let header_opt = arena_try_bump_bytes(std::mem::size_of::<BmByteBuf>());
    if let Some(hdr_raw) = header_opt {
        let data = arena_try_bump_bytes(BUF_INIT_CAP).unwrap_or_else(|| raw_buf_alloc(BUF_INIT_CAP));
        let ptr = hdr_raw as *mut BmByteBuf;
        unsafe {
            ptr.write(BmByteBuf {
                data,
                len: 0,
                cap: BUF_INIT_CAP as u64,
                flags: BM_BUF_ARENA,
            });
        }
        return ptr;
    }
    let ptr = Box::into_raw(Box::new(BmByteBuf {
        data: raw_buf_alloc(BUF_INIT_CAP),
        len: 0,
        cap: BUF_INIT_CAP as u64,
        flags: BM_BUF_HEAP,
    }));
    arena_track_bytebuf(ptr);
    ptr
}

#[no_mangle]
pub unsafe extern "C" fn bm_bytebuf_push_byte(bb: *mut BmByteBuf, byte_val: i64) {
    if !bb.is_null() {
        let bb = unsafe { &mut *bb };
        raw_buf_reserve_flagged(&mut bb.data, bb.len, &mut bb.cap, &mut bb.flags, 1);
        unsafe {
            *bb.data.add(bb.len as usize) = (byte_val & 0xff) as u8;
        }
        bb.len += 1;
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_bytebuf_push_bytes(bb: *mut BmByteBuf, data: BmBytes) {
    if !bb.is_null() {
        let bb = unsafe { &mut *bb };
        raw_buf_push_bytes_flagged(&mut bb.data, &mut bb.len, &mut bb.cap, &mut bb.flags, data.as_bytes());
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_bytebuf_push_str(bb: *mut BmByteBuf, s: BmStr) {
    if !bb.is_null() {
        let bb = unsafe { &mut *bb };
        raw_buf_push_bytes_flagged(&mut bb.data, &mut bb.len, &mut bb.cap, &mut bb.flags, s.as_bytes());
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_bytebuf_push_zeros(bb: *mut BmByteBuf, count: i64) {
    if !bb.is_null() && count > 0 {
        let n = count as usize;
        let bb = unsafe { &mut *bb };
        raw_buf_reserve_flagged(&mut bb.data, bb.len, &mut bb.cap, &mut bb.flags, n);
        unsafe {
            ptr::write_bytes(bb.data.add(bb.len as usize), 0u8, n);
        }
        bb.len += n as u64;
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_bytebuf_len(bb: *const BmByteBuf) -> u64 {
    if bb.is_null() {
        0
    } else {
        unsafe { (*bb).len }
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_bytebuf_finish(bb: *mut BmByteBuf) -> BmBytes {
    if bb.is_null() {
        return BmBytes::empty();
    }
    let bb = unsafe { &*bb };
    if bb.data.is_null() || bb.len == 0 {
        return BmBytes::empty();
    }
    unsafe { bm_bytes_from_raw(bb.data, bb.len) }
}

#[no_mangle]
pub unsafe extern "C" fn bm_bytebuf_free(bb: *mut BmByteBuf) {
    if !bb.is_null() {
        if unsafe { (*bb).flags } == BM_BUF_ARENA {
            return;
        }
        arena_untrack_bytebuf(bb);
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
    pub(crate) fn from_decimal(d: Decimal) -> Self {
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
pub extern "C" fn bm_instant_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64
}

#[no_mangle]
pub extern "C" fn bm_instant_unix_sec() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .min(i64::MAX as u64) as i64
}

#[no_mangle]
pub extern "C" fn bm_sleep_ms(ms: i64) {
    if ms > 0 {
        std::thread::sleep(Duration::from_millis(ms as u64));
    }
}

// ============================================================================
// String Builder (BmStrBuf) — transparent #[repr(C)] matching bitmunk_core.h
// ============================================================================

const BUF_ALIGN: usize = 16;
const BUF_INIT_CAP: usize = 64;

#[inline]
fn raw_buf_alloc(cap: usize) -> *mut u8 {
    if cap == 0 {
        return ptr::null_mut();
    }
    let layout = Layout::from_size_align(cap, BUF_ALIGN).expect("invalid buffer layout");
    let p = unsafe { alloc(layout) };
    if p.is_null() {
        std::alloc::handle_alloc_error(layout);
    }
    p
}

#[inline]
fn raw_buf_dealloc(data: *mut u8, cap: usize) {
    if !data.is_null() && cap > 0 {
        let layout = Layout::from_size_align(cap, BUF_ALIGN).expect("invalid buffer layout");
        unsafe { dealloc(data, layout) };
    }
}

#[inline]
fn raw_buf_reserve_flagged(
    data: &mut *mut u8,
    len: u64,
    cap: &mut u64,
    flags: &mut u64,
    extra: usize,
) {
    let cur_len = len as usize;
    let cur_cap = *cap as usize;
    let needed = cur_len.checked_add(extra).expect("buffer size overflow");
    if needed <= cur_cap {
        return;
    }
    let mut new_cap = if cur_cap == 0 {
        BUF_INIT_CAP
    } else {
        cur_cap.checked_mul(2).unwrap_or(needed)
    };
    if new_cap < needed {
        new_cap = needed;
    }
    if *flags == BM_BUF_ARENA || *flags == BM_BUF_STACK_INLINE {
        if let Some(new_ptr) = arena_try_bump_bytes(new_cap) {
            if !(*data).is_null() && cur_len > 0 {
                unsafe { ptr::copy_nonoverlapping(*data, new_ptr, cur_len) };
            }
            *data = new_ptr;
            *cap = new_cap as u64;
            *flags = BM_BUF_ARENA;
            return;
        }
        let new_ptr = raw_buf_alloc(new_cap);
        if !(*data).is_null() && cur_len > 0 {
            unsafe { ptr::copy_nonoverlapping(*data, new_ptr, cur_len) };
        }
        *data = new_ptr;
        *cap = new_cap as u64;
        *flags = BM_BUF_STACK_HEAP_DATA;
        return;
    }
    let new_layout = Layout::from_size_align(new_cap, BUF_ALIGN).expect("invalid buffer layout");
    let new_ptr = if (*data).is_null() || cur_cap == 0 {
        unsafe { alloc(new_layout) }
    } else {
        let old_layout = Layout::from_size_align(cur_cap, BUF_ALIGN).expect("invalid buffer layout");
        unsafe { realloc(*data, old_layout, new_cap) }
    };
    if new_ptr.is_null() {
        std::alloc::handle_alloc_error(new_layout);
    }
    *data = new_ptr;
    *cap = new_cap as u64;
}

#[inline]
fn raw_buf_push_bytes_flagged(
    data: &mut *mut u8,
    len: &mut u64,
    cap: &mut u64,
    flags: &mut u64,
    bytes: &[u8],
) {
    if bytes.is_empty() {
        return;
    }
    raw_buf_reserve_flagged(data, *len, cap, flags, bytes.len());
    unsafe {
        ptr::copy_nonoverlapping(bytes.as_ptr(), (*data).add(*len as usize), bytes.len());
    }
    *len += bytes.len() as u64;
}

#[repr(C)]
pub struct BmStrBuf {
    pub data: *mut u8,
    pub len: u64,
    pub cap: u64,
    pub flags: u64,
}

unsafe impl Send for BmStrBuf {}
unsafe impl Sync for BmStrBuf {}

impl Drop for BmStrBuf {
    fn drop(&mut self) {
        if self.flags == BM_BUF_HEAP || self.flags == BM_BUF_STACK_HEAP_DATA {
            raw_buf_dealloc(self.data, self.cap as usize);
        }
        self.data = ptr::null_mut();
        self.len = 0;
        self.cap = 0;
        self.flags = BM_BUF_HEAP;
    }
}

#[no_mangle]
pub extern "C" fn bm_strbuf_with_cap(cap: u64) -> *mut BmStrBuf {
    let init_cap = if cap == 0 { BUF_INIT_CAP } else { cap as usize };
    if let Some(hdr_raw) = arena_try_bump_bytes(std::mem::size_of::<BmStrBuf>()) {
        let data = arena_try_bump_bytes(init_cap).unwrap_or_else(|| raw_buf_alloc(init_cap));
        let ptr = hdr_raw as *mut BmStrBuf;
        unsafe {
            ptr.write(BmStrBuf {
                data,
                len: 0,
                cap: init_cap as u64,
                flags: BM_BUF_ARENA,
            });
        }
        return ptr;
    }
    let ptr = Box::into_raw(Box::new(BmStrBuf {
        data: raw_buf_alloc(init_cap),
        len: 0,
        cap: init_cap as u64,
        flags: BM_BUF_HEAP,
    }));
    arena_track_strbuf(ptr);
    ptr
}

#[no_mangle]
pub extern "C" fn bm_strbuf_new() -> *mut BmStrBuf {
    bm_strbuf_with_cap(BUF_INIT_CAP as u64)
}

#[no_mangle]
pub unsafe extern "C" fn bm_strbuf_push_str(sb: *mut BmStrBuf, s: BmStr) {
    if sb.is_null() {
        return;
    }
    let sb = unsafe { &mut *sb };
    raw_buf_push_bytes_flagged(&mut sb.data, &mut sb.len, &mut sb.cap, &mut sb.flags, s.as_bytes());
}

#[no_mangle]
pub unsafe extern "C" fn bm_strbuf_push_cstr(sb: *mut BmStrBuf, cstr: *const c_char) {
    if sb.is_null() || cstr.is_null() {
        return;
    }
    let sb = unsafe { &mut *sb };
    let bytes = unsafe { CStr::from_ptr(cstr) }.to_bytes();
    raw_buf_push_bytes_flagged(&mut sb.data, &mut sb.len, &mut sb.cap, &mut sb.flags, bytes);
}

#[no_mangle]
pub unsafe extern "C" fn bm_strbuf_push_char(sb: *mut BmStrBuf, ch: u32) {
    if sb.is_null() {
        return;
    }
    if let Some(c) = char::from_u32(ch) {
        let mut tmp = [0u8; 4];
        let enc = c.encode_utf8(&mut tmp);
        let sb = unsafe { &mut *sb };
        raw_buf_push_bytes_flagged(
            &mut sb.data,
            &mut sb.len,
            &mut sb.cap,
            &mut sb.flags,
            enc.as_bytes(),
        );
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_strbuf_push_i64(sb: *mut BmStrBuf, v: i64) {
    if sb.is_null() {
        return;
    }
    let mut stack = [0u8; 24];
    let slice = fmt_i64_stack(v, &mut stack);
    let sb = unsafe { &mut *sb };
    raw_buf_push_bytes_flagged(&mut sb.data, &mut sb.len, &mut sb.cap, &mut sb.flags, slice);
}

#[no_mangle]
pub unsafe extern "C" fn bm_strbuf_push_f64(sb: *mut BmStrBuf, v: f64) {
    if sb.is_null() {
        return;
    }
    let sb = unsafe { &mut *sb };
    if !v.is_finite() {
        raw_buf_push_bytes_flagged(&mut sb.data, &mut sb.len, &mut sb.cap, &mut sb.flags, b"null");
        return;
    }
    let mut stack = [0u8; 64];
    let mut w = StackBufWriter::new(&mut stack);
    let _ = write!(&mut w, "{}", v);
    raw_buf_push_bytes_flagged(
        &mut sb.data,
        &mut sb.len,
        &mut sb.cap,
        &mut sb.flags,
        w.as_bytes(),
    );
}

#[no_mangle]
pub unsafe extern "C" fn bm_strbuf_push_bool(sb: *mut BmStrBuf, v: bool) {
    if sb.is_null() {
        return;
    }
    let sb = unsafe { &mut *sb };
    let lit: &[u8] = if v { b"true" } else { b"false" };
    raw_buf_push_bytes_flagged(&mut sb.data, &mut sb.len, &mut sb.cap, &mut sb.flags, lit);
}

#[no_mangle]
pub unsafe extern "C" fn bm_strbuf_push_json_str(sb: *mut BmStrBuf, s: BmStr) {
    if sb.is_null() {
        return;
    }
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let bytes = s.as_bytes();
    let sb = unsafe { &mut *sb };
    raw_buf_reserve_flagged(&mut sb.data, sb.len, &mut sb.cap, &mut sb.flags, bytes.len() + 2);
    unsafe {
        *sb.data.add(sb.len as usize) = b'"';
    }
    sb.len += 1;
    let mut span_start = 0;
    for (i, &b) in bytes.iter().enumerate() {
        let esc: &[u8] = match b {
            b'"' => b"\\\"",
            b'\\' => b"\\\\",
            0x08 => b"\\b",
            0x0c => b"\\f",
            b'\n' => b"\\n",
            b'\r' => b"\\r",
            b'\t' => b"\\t",
            0x00..=0x1f => {
                if span_start < i {
                    raw_buf_push_bytes_flagged(
                        &mut sb.data,
                        &mut sb.len,
                        &mut sb.cap,
                        &mut sb.flags,
                        &bytes[span_start..i],
                    );
                }
                let seq = [b'\\', b'u', b'0', b'0', HEX[(b >> 4) as usize], HEX[(b & 0x0f) as usize]];
                raw_buf_push_bytes_flagged(
                    &mut sb.data,
                    &mut sb.len,
                    &mut sb.cap,
                    &mut sb.flags,
                    &seq,
                );
                span_start = i + 1;
                continue;
            }
            _ => continue,
        };
        if span_start < i {
            raw_buf_push_bytes_flagged(
                &mut sb.data,
                &mut sb.len,
                &mut sb.cap,
                &mut sb.flags,
                &bytes[span_start..i],
            );
        }
        raw_buf_push_bytes_flagged(&mut sb.data, &mut sb.len, &mut sb.cap, &mut sb.flags, esc);
        span_start = i + 1;
    }
    if span_start < bytes.len() {
        raw_buf_push_bytes_flagged(
            &mut sb.data,
            &mut sb.len,
            &mut sb.cap,
            &mut sb.flags,
            &bytes[span_start..],
        );
    }
    raw_buf_push_bytes_flagged(&mut sb.data, &mut sb.len, &mut sb.cap, &mut sb.flags, b"\"");
}

#[no_mangle]
pub unsafe extern "C" fn bm_strbuf_push_html_str(sb: *mut BmStrBuf, s: BmStr) {
    if sb.is_null() {
        return;
    }
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return;
    }
    let sb = unsafe { &mut *sb };
    let mut span = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        if let Some(seq) = html_esc_seq(b) {
            if span < i {
                raw_buf_push_bytes_flagged(
                    &mut sb.data,
                    &mut sb.len,
                    &mut sb.cap,
                    &mut sb.flags,
                    &bytes[span..i],
                );
            }
            raw_buf_push_bytes_flagged(&mut sb.data, &mut sb.len, &mut sb.cap, &mut sb.flags, seq);
            span = i + 1;
        }
    }
    if span < bytes.len() {
        raw_buf_push_bytes_flagged(
            &mut sb.data,
            &mut sb.len,
            &mut sb.cap,
            &mut sb.flags,
            &bytes[span..],
        );
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_strbuf_finish(sb: *mut BmStrBuf) -> BmStr {
    if sb.is_null() {
        return BmStr::empty();
    }
    let sb = unsafe { &mut *sb };
    let out = if sb.data.is_null() || sb.len == 0 {
        BmStr::empty()
    } else {
        let slice = unsafe { std::slice::from_raw_parts(sb.data, sb.len as usize) };
        BmStr::from_rust_bytes(slice)
    };
    sb.len = 0;
    out
}

#[no_mangle]
pub unsafe extern "C" fn bm_strbuf_free_data(sb: *mut BmStrBuf) {
    if !sb.is_null() {
        let sb = unsafe { &mut *sb };
        if sb.flags == BM_BUF_STACK_HEAP_DATA {
            raw_buf_dealloc(sb.data, sb.cap as usize);
            sb.data = ptr::null_mut();
            sb.len = 0;
            sb.cap = 0;
            sb.flags = BM_BUF_HEAP;
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_strbuf_free(sb: *mut BmStrBuf) {
    if !sb.is_null() {
        if unsafe { (*sb).flags } == BM_BUF_ARENA {
            return;
        }
        arena_untrack_strbuf(sb);
        unsafe { drop(Box::from_raw(sb)) };
    }
}

// ============================================================================
// Persistent / CoW Collections (BmList, BmMap, BmSet)
// ============================================================================

#[repr(C)]
pub struct BmList {
    pub data_ptr: *mut u8,
    pub len: u64,
    pub cap_elems: u64,
    pub elem_size: u64,
    pub rc: AtomicUsize,
}

unsafe impl Send for BmList {}
unsafe impl Sync for BmList {}

impl BmList {
    fn clone_unique(&self) -> Box<Self> {
        let len = self.len as usize;
        let sz = self.elem_size as usize;
        if len == 0 || sz == 0 || self.data_ptr.is_null() {
            return Box::new(Self {
                data_ptr: ptr::null_mut(),
                len: self.len,
                cap_elems: 0,
                elem_size: self.elem_size,
                rc: AtomicUsize::new(1),
            });
        }
        let byte_len = len.checked_mul(sz).expect("BmList clone size overflow");
        let new_ptr = raw_buf_alloc(byte_len);
        unsafe {
            ptr::copy_nonoverlapping(self.data_ptr, new_ptr, byte_len);
        }
        Box::new(Self {
            data_ptr: new_ptr,
            len: self.len,
            cap_elems: self.len,
            elem_size: self.elem_size,
            rc: AtomicUsize::new(1),
        })
    }

    fn ensure_one_slot(&mut self) {
        let sz = self.elem_size as usize;
        if sz == 0 || self.len < self.cap_elems {
            return;
        }
        let cur_cap = self.cap_elems as usize;
        let new_cap = cur_cap.checked_mul(2).expect("BmList cap overflow").max(8);
        let new_bytes = new_cap.checked_mul(sz).expect("BmList byte cap overflow");
        let new_layout = Layout::from_size_align(new_bytes, BUF_ALIGN).expect("invalid list layout");
        let new_ptr = if self.data_ptr.is_null() || cur_cap == 0 {
            unsafe { alloc(new_layout) }
        } else {
            let old_bytes = cur_cap.checked_mul(sz).expect("BmList old byte cap overflow");
            let old_layout =
                Layout::from_size_align(old_bytes, BUF_ALIGN).expect("invalid list layout");
            unsafe { realloc(self.data_ptr, old_layout, new_bytes) }
        };
        if new_ptr.is_null() {
            std::alloc::handle_alloc_error(new_layout);
        }
        self.data_ptr = new_ptr;
        self.cap_elems = new_cap as u64;
    }
}

impl Drop for BmList {
    fn drop(&mut self) {
        if !self.data_ptr.is_null() && self.cap_elems > 0 && self.elem_size > 0 {
            let cap_bytes = (self.cap_elems as usize)
                .checked_mul(self.elem_size as usize)
                .expect("BmList drop size overflow");
            raw_buf_dealloc(self.data_ptr, cap_bytes);
        }
        self.data_ptr = ptr::null_mut();
        self.len = 0;
        self.cap_elems = 0;
    }
}

#[inline]
unsafe fn bm_list_make_mut(list_ptr: *mut *mut BmList) -> *mut BmList {
    let old_ptr = unsafe { *list_ptr };
    if unsafe { (*old_ptr).rc.load(Ordering::Acquire) } == 1 {
        return old_ptr;
    }
    let cloned = unsafe { (*old_ptr).clone_unique() };
    let new_ptr = Box::into_raw(cloned);
    unsafe { bm_list_release(old_ptr) };
    arena_track_list(new_ptr);
    unsafe { *list_ptr = new_ptr };
    new_ptr
}

#[no_mangle]
pub extern "C" fn bm_list_new(elem_size: usize) -> *mut BmList {
    let ptr = Box::into_raw(Box::new(BmList {
        data_ptr: ptr::null_mut(),
        len: 0,
        cap_elems: 0,
        elem_size: elem_size as u64,
        rc: AtomicUsize::new(1),
    }));
    arena_track_list(ptr);
    ptr
}

pub fn bm_list_from_bm_strs(items: &[BmStr]) -> *mut BmList {
    let sz = std::mem::size_of::<BmStr>();
    let len = items.len();
    let data_ptr = if len == 0 {
        ptr::null_mut()
    } else {
        let bytes = len.checked_mul(sz).expect("BmList byte cap overflow");
        let layout = Layout::from_size_align(bytes, BUF_ALIGN).expect("invalid list layout");
        let p = unsafe { alloc(layout) };
        if p.is_null() {
            std::alloc::handle_alloc_error(layout);
        }
        unsafe {
            ptr::copy_nonoverlapping(items.as_ptr() as *const u8, p, bytes);
        }
        p
    };
    let ptr = Box::into_raw(Box::new(BmList {
        data_ptr,
        len: len as u64,
        cap_elems: len as u64,
        elem_size: sz as u64,
        rc: AtomicUsize::new(1),
    }));
    arena_track_list(ptr);
    ptr
}

#[no_mangle]
pub unsafe extern "C" fn bm_list_len(list: *const BmList) -> u64 {
    if list.is_null() {
        return 0;
    }
    unsafe { (*list).len }
}

#[no_mangle]
pub unsafe extern "C" fn bm_list_push(list_ptr: *mut *mut BmList, elem: *const c_void) {
    if list_ptr.is_null() || unsafe { (*list_ptr).is_null() } {
        return;
    }
    let ptr = unsafe { bm_list_make_mut(list_ptr) };
    let list = unsafe { &mut *ptr };
    let sz = list.elem_size as usize;
    if sz > 0 {
        list.ensure_one_slot();
        let offset = (list.len as usize) * sz;
        unsafe {
            let dst = list.data_ptr.add(offset);
            if !elem.is_null() {
                ptr::copy_nonoverlapping(elem as *const u8, dst, sz);
            } else {
                ptr::write_bytes(dst, 0, sz);
            }
        }
    }
    list.len += 1;
}

#[no_mangle]
pub unsafe extern "C" fn bm_list_get(list: *const BmList, idx: u64, out_elem: *mut c_void) -> bool {
    if list.is_null() {
        return false;
    }
    let list = unsafe { &*list };
    if idx >= list.len {
        return false;
    }
    let sz = list.elem_size as usize;
    if sz > 0 && !out_elem.is_null() {
        let offset = (idx as usize) * sz;
        unsafe {
            ptr::copy_nonoverlapping(list.data_ptr.add(offset), out_elem as *mut u8, sz);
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
    let old_ptr = unsafe { *list_ptr };
    if idx >= unsafe { (*old_ptr).len } {
        return false;
    }
    let ptr = unsafe { bm_list_make_mut(list_ptr) };
    let list = unsafe { &mut *ptr };
    let sz = list.elem_size as usize;
    if sz > 0 && !elem.is_null() {
        let offset = (idx as usize) * sz;
        unsafe {
            ptr::copy_nonoverlapping(elem as *const u8, list.data_ptr.add(offset), sz);
        }
    }
    true
}

#[no_mangle]
pub unsafe extern "C" fn bm_list_sort_i64(list_ptr: *mut *mut BmList) {
    if list_ptr.is_null() || unsafe { (*list_ptr).is_null() } {
        return;
    }
    let old_ptr = unsafe { *list_ptr };
    if unsafe { (*old_ptr).len <= 1 || (*old_ptr).elem_size != 8 } {
        return;
    }
    let ptr = unsafe { bm_list_make_mut(list_ptr) };
    let list = unsafe { &mut *ptr };
    if list.data_ptr.is_null() {
        return;
    }
    let slice =
        unsafe { std::slice::from_raw_parts_mut(list.data_ptr as *mut i64, list.len as usize) };
    slice.sort_unstable();
}

#[no_mangle]
pub unsafe extern "C" fn bm_list_sort_str(list_ptr: *mut *mut BmList) {
    if list_ptr.is_null() || unsafe { (*list_ptr).is_null() } {
        return;
    }
    let old_ptr = unsafe { *list_ptr };
    let str_sz = std::mem::size_of::<BmStr>() as u64;
    if unsafe { (*old_ptr).len <= 1 || (*old_ptr).elem_size != str_sz } {
        return;
    }
    let ptr = unsafe { bm_list_make_mut(list_ptr) };
    let list = unsafe { &mut *ptr };
    if list.data_ptr.is_null() {
        return;
    }
    let slice =
        unsafe { std::slice::from_raw_parts_mut(list.data_ptr as *mut BmStr, list.len as usize) };
    slice.sort_unstable_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
}

#[no_mangle]
pub unsafe extern "C" fn bm_list_extend(list_ptr: *mut *mut BmList, other: *const BmList) {
    if list_ptr.is_null() || other.is_null() || unsafe { (*list_ptr).is_null() } {
        return;
    }
    let other_len = unsafe { (*other).len as usize };
    if other_len == 0 {
        return;
    }
    let sz = unsafe { (*other).elem_size as usize };
    let old_ptr = unsafe { *list_ptr };
    assert_eq!(unsafe { (*old_ptr).elem_size as usize }, sz);
    if sz == 0 {
        let ptr = unsafe { bm_list_make_mut(list_ptr) };
        unsafe { (*ptr).len += other_len as u64 };
        return;
    }
    let self_extend = std::ptr::eq(old_ptr, other);
    let ptr = unsafe { bm_list_make_mut(list_ptr) };
    let dst = unsafe { &mut *ptr };
    let old_len = dst.len as usize;
    let needed = old_len.checked_add(other_len).expect("BmList extend len overflow");
    if needed > dst.cap_elems as usize {
        let new_cap = (dst.cap_elems as usize)
            .checked_mul(2)
            .unwrap_or(needed)
            .max(needed)
            .max(8);
        let new_bytes = new_cap.checked_mul(sz).expect("BmList extend bytes overflow");
        let new_layout = Layout::from_size_align(new_bytes, BUF_ALIGN).expect("invalid list layout");
        let new_ptr = if dst.data_ptr.is_null() || dst.cap_elems == 0 {
            unsafe { alloc(new_layout) }
        } else {
            let old_bytes = (dst.cap_elems as usize)
                .checked_mul(sz)
                .expect("BmList extend old bytes overflow");
            let old_layout =
                Layout::from_size_align(old_bytes, BUF_ALIGN).expect("invalid list layout");
            unsafe { realloc(dst.data_ptr, old_layout, new_bytes) }
        };
        if new_ptr.is_null() {
            std::alloc::handle_alloc_error(new_layout);
        }
        dst.data_ptr = new_ptr;
        dst.cap_elems = new_cap as u64;
    }
    let copy_bytes = other_len.checked_mul(sz).expect("BmList extend copy overflow");
    let src_ptr = if self_extend {
        dst.data_ptr as *const u8
    } else {
        unsafe { (*other).data_ptr as *const u8 }
    };
    unsafe {
        ptr::copy_nonoverlapping(src_ptr, dst.data_ptr.add(old_len * sz), copy_bytes);
    }
    dst.len = needed as u64;
}

#[no_mangle]
pub extern "C" fn bm_bytes_find_byte(b: BmBytes, byte: i64, start: u64) -> i64 {
    if b.ptr.is_null() || !(0..=255).contains(&byte) || start >= b.len {
        return -1;
    }
    let target = byte as u8;
    let slice = unsafe { std::slice::from_raw_parts(b.ptr.add(start as usize), (b.len - start) as usize) };
    match slice.iter().position(|&v| v == target) {
        Some(off) => (start as usize + off) as i64,
        None => -1,
    }
}

#[no_mangle]
pub extern "C" fn bm_str_find_byte(s: BmStr, byte: i64, start: u64) -> i64 {
    if s.ptr.is_null() || !(0..=255).contains(&byte) || start >= s.len {
        return -1;
    }
    let target = byte as u8;
    let slice = unsafe { std::slice::from_raw_parts(s.ptr.add(start as usize), (s.len - start) as usize) };
    match slice.iter().position(|&v| v == target) {
        Some(off) => (start as usize + off) as i64,
        None => -1,
    }
}

#[no_mangle]
pub extern "C" fn bm_str_hash(s: BmStr) -> i64 {
    (fast_hash_bytes(s.as_bytes()) & 0x7fff_ffff_ffff_ffff) as i64
}

#[no_mangle]
pub unsafe extern "C" fn bm_list_retain(list: *mut BmList) -> *mut BmList {
    if list.is_null() {
        return ptr::null_mut();
    }
    unsafe { (*list).rc.fetch_add(1, Ordering::Relaxed) };
    list
}

#[no_mangle]
pub unsafe extern "C" fn bm_list_release(list: *mut BmList) {
    if !list.is_null() {
        let rc = unsafe { (*list).rc.load(Ordering::Acquire) };
        let should_free = if rc == 1 {
            true
        } else if unsafe { (*list).rc.fetch_sub(1, Ordering::Release) } == 1 {
            fence(Ordering::Acquire);
            true
        } else {
            false
        };
        if should_free {
            arena_untrack_list(list);
            unsafe { drop(Box::from_raw(list)) };
        }
    }
}

pub unsafe fn list_elem_size(list: *const BmList) -> usize {
    if list.is_null() {
        0
    } else {
        unsafe { (*list).elem_size as usize }
    }
}

// ============================================================================
// Compact Inline-Optimized Keys & Values for BmMap / BmSet
// ============================================================================

#[derive(Clone)]
enum CompactBytes {
    Inline { len: u8, buf: [u8; 23] },
    Heap(Box<[u8]>),
}

impl CompactBytes {
    #[inline(always)]
    fn from_slice(s: &[u8]) -> Self {
        if s.len() <= 23 {
            let mut buf = [0u8; 23];
            unsafe { ptr::copy_nonoverlapping(s.as_ptr(), buf.as_mut_ptr(), s.len()) };
            Self::Inline {
                len: s.len() as u8,
                buf,
            }
        } else {
            Self::Heap(s.to_vec().into_boxed_slice())
        }
    }

    #[inline(always)]
    fn as_bytes(&self) -> &[u8] {
        match self {
            Self::Inline { len, buf } => &buf[..(*len as usize)],
            Self::Heap(b) => b,
        }
    }
}

impl PartialEq for CompactBytes {
    #[inline(always)]
    fn eq(&self, other: &Self) -> bool {
        fast_bytes_eq(self.as_bytes(), other.as_bytes())
    }
}

impl Eq for CompactBytes {}

impl Hash for CompactBytes {
    #[inline(always)]
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_bytes().hash(state);
    }
}

#[derive(Clone)]
enum MapVal {
    Inline([u8; 24]),
    Heap(Box<[u8]>),
}

impl MapVal {
    #[inline(always)]
    unsafe fn from_raw(src: *const c_void, sz: usize) -> Self {
        if sz <= 24 {
            let mut buf = [0u8; 24];
            if sz == 8 && !src.is_null() {
                unsafe {
                    (buf.as_mut_ptr() as *mut u64)
                        .write_unaligned((src as *const u64).read_unaligned());
                }
            } else if sz > 0 && !src.is_null() {
                unsafe { ptr::copy_nonoverlapping(src as *const u8, buf.as_mut_ptr(), sz) };
            }
            Self::Inline(buf)
        } else {
            let mut vec = vec![0u8; sz];
            if !src.is_null() {
                unsafe { ptr::copy_nonoverlapping(src as *const u8, vec.as_mut_ptr(), sz) };
            }
            Self::Heap(vec.into_boxed_slice())
        }
    }

    #[inline(always)]
    unsafe fn overwrite_from_raw(&mut self, src: *const c_void, sz: usize) {
        match self {
            Self::Inline(buf) if sz <= 24 => {
                if sz == 8 && !src.is_null() {
                    unsafe {
                        (buf.as_mut_ptr() as *mut u64)
                            .write_unaligned((src as *const u64).read_unaligned());
                    }
                } else if sz > 0 {
                    if !src.is_null() {
                        unsafe { ptr::copy_nonoverlapping(src as *const u8, buf.as_mut_ptr(), sz) };
                    } else {
                        buf[..sz].fill(0);
                    }
                }
            }
            Self::Heap(b) if b.len() == sz => {
                if !src.is_null() {
                    unsafe { ptr::copy_nonoverlapping(src as *const u8, b.as_mut_ptr(), sz) };
                } else {
                    b.fill(0);
                }
            }
            _ => {
                *self = unsafe { Self::from_raw(src, sz) };
            }
        }
    }

    #[inline(always)]
    fn as_slice(&self, sz: usize) -> &[u8] {
        match self {
            Self::Inline(buf) => &buf[..sz],
            Self::Heap(b) => &b[..sz],
        }
    }
}

pub struct BmMap {
    val_size: usize,
    slots: Vec<(u32, u32)>,
    entries: Vec<(CompactBytes, MapVal)>,
    rc: AtomicUsize,
}

impl BmMap {
    fn clone_unique(&self) -> Box<Self> {
        Box::new(Self {
            val_size: self.val_size,
            slots: self.slots.clone(),
            entries: self.entries.clone(),
            rc: AtomicUsize::new(1),
        })
    }

    #[inline(always)]
    fn find_idx(&self, kb: &[u8]) -> Option<usize> {
        let cap = self.slots.len();
        if cap == 0 {
            return None;
        }
        let h = fast_hash_bytes(kb);
        let mask = cap - 1;
        let tag = (h >> 32) as u32;
        let mut i = (h as usize) & mask;
        loop {
            let (stag, idx1) = unsafe { *self.slots.get_unchecked(i) };
            if idx1 == 0 {
                return None;
            }
            if stag == tag {
                let idx = (idx1 - 1) as usize;
                let k = unsafe { &self.entries.get_unchecked(idx).0 };
                if fast_bytes_eq(k.as_bytes(), kb) {
                    return Some(idx);
                }
            }
            i = (i + 1) & mask;
        }
    }

    fn rehash(&mut self, new_cap: usize) {
        let mut new_slots = vec![(0u32, 0u32); new_cap];
        let mask = new_cap - 1;
        for (idx, (k, _)) in self.entries.iter().enumerate() {
            let h = fast_hash_bytes(k.as_bytes());
            let tag = (h >> 32) as u32;
            let mut i = (h as usize) & mask;
            while new_slots[i].1 != 0 {
                i = (i + 1) & mask;
            }
            new_slots[i] = (tag, (idx + 1) as u32);
        }
        self.slots = new_slots;
    }

    #[inline]
    unsafe fn insert_raw(&mut self, kb: &[u8], val: *const c_void) {
        if self.entries.len() * 2 >= self.slots.len() {
            let new_cap = (self.slots.len() * 2).max(16);
            self.rehash(new_cap);
        }
        let h = fast_hash_bytes(kb);
        let mask = self.slots.len() - 1;
        let tag = (h >> 32) as u32;
        let mut i = (h as usize) & mask;
        let sz = self.val_size;
        loop {
            let (stag, idx1) = unsafe { *self.slots.get_unchecked(i) };
            if idx1 == 0 {
                let new_idx = self.entries.len();
                self.entries
                    .push((CompactBytes::from_slice(kb), unsafe { MapVal::from_raw(val, sz) }));
                unsafe { *self.slots.get_unchecked_mut(i) = (tag, (new_idx + 1) as u32) };
                return;
            }
            if stag == tag {
                let idx = (idx1 - 1) as usize;
                let entry = unsafe { self.entries.get_unchecked_mut(idx) };
                if fast_bytes_eq(entry.0.as_bytes(), kb) {
                    unsafe { entry.1.overwrite_from_raw(val, sz) };
                    return;
                }
            }
            i = (i + 1) & mask;
        }
    }
}

#[inline]
unsafe fn bm_map_make_mut(map_ptr: *mut *mut BmMap) -> *mut BmMap {
    let old_ptr = unsafe { *map_ptr };
    if unsafe { (*old_ptr).rc.load(Ordering::Acquire) } == 1 {
        return old_ptr;
    }
    let new_ptr = Box::into_raw(unsafe { (*old_ptr).clone_unique() });
    unsafe { bm_map_release(old_ptr) };
    arena_track_map(new_ptr);
    unsafe { *map_ptr = new_ptr };
    new_ptr
}

#[no_mangle]
pub extern "C" fn bm_map_new(val_size: usize) -> *mut BmMap {
    let ptr = Box::into_raw(Box::new(BmMap {
        val_size,
        slots: Vec::new(),
        entries: Vec::new(),
        rc: AtomicUsize::new(1),
    }));
    arena_track_map(ptr);
    ptr
}

#[no_mangle]
pub unsafe extern "C" fn bm_map_len(map: *const BmMap) -> u64 {
    if map.is_null() {
        return 0;
    }
    unsafe { (*map).entries.len() as u64 }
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
    let ptr = unsafe { bm_map_make_mut(map_ptr) };
    unsafe { (*ptr).insert_raw(key.as_bytes(), val) };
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
    let m = unsafe { &*map };
    let Some(idx) = m.find_idx(key.as_bytes()) else {
        return false;
    };
    let sz = m.val_size;
    if sz == 8 && !out_val.is_null() {
        let bytes = unsafe { m.entries.get_unchecked(idx).1.as_slice(8) };
        unsafe {
            (out_val as *mut u64).write_unaligned((bytes.as_ptr() as *const u64).read_unaligned());
        }
    } else if sz > 0 && !out_val.is_null() {
        let bytes = unsafe { m.entries.get_unchecked(idx).1.as_slice(sz) };
        unsafe {
            ptr::copy_nonoverlapping(bytes.as_ptr(), out_val as *mut u8, sz);
        }
    }
    true
}

#[no_mangle]
pub unsafe extern "C" fn bm_map_contains(map: *const BmMap, key: BmStr) -> bool {
    if map.is_null() {
        return false;
    }
    unsafe { (*map).find_idx(key.as_bytes()).is_some() }
}

#[no_mangle]
pub unsafe extern "C" fn bm_map_key_at(map: *const BmMap, idx: u64) -> BmStr {
    if map.is_null() {
        return BmStr::empty();
    }
    match unsafe { (&(*map).entries).get(idx as usize) } {
        Some((k, _)) => BmStr::from_rust_bytes(k.as_bytes()),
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
    let m = unsafe { &*map };
    let Some((_, mv)) = m.entries.get(idx as usize) else {
        return false;
    };
    if m.val_size > 0 && !out_val.is_null() {
        let bytes = mv.as_slice(m.val_size);
        unsafe {
            ptr::copy_nonoverlapping(bytes.as_ptr(), out_val as *mut u8, m.val_size);
        }
    }
    true
}

#[no_mangle]
pub unsafe extern "C" fn bm_map_keys(map: *const BmMap) -> *mut BmList {
    if map.is_null() {
        return bm_list_new(std::mem::size_of::<BmStr>());
    }
    let m = unsafe { &*map };
    let mut keys: Vec<BmStr> = Vec::with_capacity(m.entries.len());
    for (k, _) in &m.entries {
        keys.push(BmStr::from_rust_bytes(k.as_bytes()));
    }
    bm_list_from_bm_strs(&keys)
}

#[no_mangle]
pub unsafe extern "C" fn bm_map_remove(map_ptr: *mut *mut BmMap, key: BmStr) -> bool {
    if map_ptr.is_null() || unsafe { (*map_ptr).is_null() } {
        return false;
    }
    if unsafe { (**map_ptr).find_idx(key.as_bytes()).is_none() } {
        return false;
    }
    let ptr = unsafe { bm_map_make_mut(map_ptr) };
    let m = unsafe { &mut *ptr };
    if let Some(idx) = m.find_idx(key.as_bytes()) {
        m.entries.remove(idx);
        if m.entries.is_empty() {
            m.slots.clear();
        } else {
            let cap = m.slots.len();
            m.rehash(cap);
        }
        true
    } else {
        false
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_map_retain(map: *mut BmMap) -> *mut BmMap {
    if map.is_null() {
        return ptr::null_mut();
    }
    unsafe { (*map).rc.fetch_add(1, Ordering::Relaxed) };
    map
}

#[no_mangle]
pub unsafe extern "C" fn bm_map_release(map: *mut BmMap) {
    if !map.is_null() {
        let rc = unsafe { (*map).rc.load(Ordering::Acquire) };
        let should_free = if rc == 1 {
            true
        } else if unsafe { (*map).rc.fetch_sub(1, Ordering::Release) } == 1 {
            fence(Ordering::Acquire);
            true
        } else {
            false
        };
        if should_free {
            arena_untrack_map(map);
            unsafe { drop(Box::from_raw(map)) };
        }
    }
}

pub unsafe fn map_extract_str_headers(map: *const BmMap) -> Vec<(String, String)> {
    if map.is_null() {
        return Vec::new();
    }
    let m = unsafe { &*map };
    let str_sz = std::mem::size_of::<BmStr>();
    if m.val_size != str_sz {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(m.entries.len());
    for (k, mv) in &m.entries {
        let vbytes = mv.as_slice(str_sz);
        let mut s = BmStr::empty();
        unsafe {
            ptr::copy_nonoverlapping(vbytes.as_ptr(), (&mut s as *mut BmStr) as *mut u8, str_sz);
        }
        out.push((
            String::from_utf8_lossy(k.as_bytes()).into_owned(),
            s.to_owned_string(),
        ));
    }
    out
}

pub struct BmSet {
    slots: Vec<(u32, u32)>,
    entries: Vec<CompactBytes>,
    rc: AtomicUsize,
}

impl BmSet {
    fn clone_unique(&self) -> Box<Self> {
        Box::new(Self {
            slots: self.slots.clone(),
            entries: self.entries.clone(),
            rc: AtomicUsize::new(1),
        })
    }

    #[inline(always)]
    fn contains_bytes(&self, kb: &[u8]) -> bool {
        let cap = self.slots.len();
        if cap == 0 {
            return false;
        }
        let h = fast_hash_bytes(kb);
        let mask = cap - 1;
        let tag = (h >> 32) as u32;
        let mut i = (h as usize) & mask;
        loop {
            let (stag, idx1) = unsafe { *self.slots.get_unchecked(i) };
            if idx1 == 0 {
                return false;
            }
            if stag == tag {
                let k = unsafe { self.entries.get_unchecked((idx1 - 1) as usize) };
                if fast_bytes_eq(k.as_bytes(), kb) {
                    return true;
                }
            }
            i = (i + 1) & mask;
        }
    }

    fn rehash(&mut self, new_cap: usize) {
        let mut new_slots = vec![(0u32, 0u32); new_cap];
        let mask = new_cap - 1;
        for (idx, k) in self.entries.iter().enumerate() {
            let h = fast_hash_bytes(k.as_bytes());
            let tag = (h >> 32) as u32;
            let mut i = (h as usize) & mask;
            while new_slots[i].1 != 0 {
                i = (i + 1) & mask;
            }
            new_slots[i] = (tag, (idx + 1) as u32);
        }
        self.slots = new_slots;
    }

    #[inline]
    fn insert_bytes(&mut self, kb: &[u8]) {
        if self.entries.len() * 2 >= self.slots.len() {
            let new_cap = (self.slots.len() * 2).max(16);
            self.rehash(new_cap);
        }
        let h = fast_hash_bytes(kb);
        let mask = self.slots.len() - 1;
        let tag = (h >> 32) as u32;
        let mut i = (h as usize) & mask;
        loop {
            let (stag, idx1) = unsafe { *self.slots.get_unchecked(i) };
            if idx1 == 0 {
                let new_idx = self.entries.len();
                self.entries.push(CompactBytes::from_slice(kb));
                unsafe { *self.slots.get_unchecked_mut(i) = (tag, (new_idx + 1) as u32) };
                return;
            }
            if stag == tag {
                let k = unsafe { self.entries.get_unchecked((idx1 - 1) as usize) };
                if fast_bytes_eq(k.as_bytes(), kb) {
                    return;
                }
            }
            i = (i + 1) & mask;
        }
    }
}

#[no_mangle]
pub extern "C" fn bm_set_new() -> *mut BmSet {
    let ptr = Box::into_raw(Box::new(BmSet {
        slots: Vec::new(),
        entries: Vec::new(),
        rc: AtomicUsize::new(1),
    }));
    arena_track_set(ptr);
    ptr
}

#[no_mangle]
pub unsafe extern "C" fn bm_set_insert(set_ptr: *mut *mut BmSet, item: BmStr) {
    if set_ptr.is_null() || unsafe { (*set_ptr).is_null() } {
        return;
    }
    let old_ptr = unsafe { *set_ptr };
    let ib = item.as_bytes();
    if unsafe { (*old_ptr).rc.load(Ordering::Acquire) } == 1 {
        unsafe { (*old_ptr).insert_bytes(ib) };
        return;
    }
    if unsafe { (*old_ptr).contains_bytes(ib) } {
        return;
    }
    let new_ptr = Box::into_raw(unsafe { (*old_ptr).clone_unique() });
    unsafe {
        (*new_ptr).insert_bytes(ib);
        bm_set_release(old_ptr);
    }
    arena_track_set(new_ptr);
    unsafe { *set_ptr = new_ptr };
}

#[no_mangle]
pub unsafe extern "C" fn bm_set_contains(set: *const BmSet, item: BmStr) -> bool {
    if set.is_null() {
        return false;
    }
    unsafe { (*set).contains_bytes(item.as_bytes()) }
}

#[no_mangle]
pub unsafe extern "C" fn bm_set_len(set: *const BmSet) -> u64 {
    if set.is_null() {
        return 0;
    }
    unsafe { (*set).entries.len() as u64 }
}

#[no_mangle]
pub unsafe extern "C" fn bm_set_at(set: *const BmSet, idx: u64) -> BmStr {
    if set.is_null() {
        return BmStr::empty();
    }
    match unsafe { (&(*set).entries).get(idx as usize) } {
        Some(item) => BmStr::from_rust_bytes(item.as_bytes()),
        None => BmStr::empty(),
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_set_retain(set: *mut BmSet) -> *mut BmSet {
    if set.is_null() {
        return ptr::null_mut();
    }
    unsafe { (*set).rc.fetch_add(1, Ordering::Relaxed) };
    set
}

#[no_mangle]
pub unsafe extern "C" fn bm_set_release(set: *mut BmSet) {
    if !set.is_null() {
        let rc = unsafe { (*set).rc.load(Ordering::Acquire) };
        let should_free = if rc == 1 {
            true
        } else if unsafe { (*set).rc.fetch_sub(1, Ordering::Release) } == 1 {
            fence(Ordering::Acquire);
            true
        } else {
            false
        };
        if should_free {
            arena_untrack_set(set);
            unsafe { drop(Box::from_raw(set)) };
        }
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

// JSON (BmJson) moved to `crate::json_rt` and re-exported above.

#[cfg(test)]
mod rt_opt_tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn arena_reclaims_strings_collections_builders_and_arc_drops() {
        static DROPS: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "C" fn drop_cb(ptr: *mut c_void) {
            let v = unsafe { *(ptr as *const u64) };
            assert_eq!(v, 0x1234_5678_ABCD_EF01);
            DROPS.fetch_add(1, Ordering::SeqCst);
        }
        DROPS.store(0, Ordering::SeqCst);

        bm_request_arena_enter();
        bm_request_arena_enter(); // nested enter should not prematurely tear down
        unsafe {
            let s1 = BmStr::from_rust_str("arena-str-1");
            let s2 = bm_str_concat(s1, BmStr::from_rust_str("-2"));
            let rc_before = {
                let hdr = (s2.arc as *mut u8).sub(ARC_HEADER_SIZE) as *const ArcHeader;
                (*hdr).refcount.load(Ordering::Relaxed)
            };
            assert!(rc_before >= BM_ARENA_SENTINEL);
            let s3 = bm_str_retain(s2);
            bm_str_release(s3);
            assert_eq!(s2.to_owned_string(), "arena-str-1-2");

            // Unreleased collections & builders reclaimed on final arena exit.
            let mut l = bm_list_new(std::mem::size_of::<i64>());
            let x: i64 = 77;
            bm_list_push(&mut l, (&x as *const i64).cast::<c_void>());
            let _l2 = bm_list_retain(l);
            let mut m = bm_map_new(std::mem::size_of::<i64>());
            bm_map_insert(&mut m, s1, (&x as *const i64).cast::<c_void>());
            let mut set = bm_set_new();
            bm_set_insert(&mut set, s1);
            let _sb = bm_strbuf_new();
            let _bb = bm_bytebuf_new();

            // Unreleased drop_fn box reclaimed on final arena exit.
            let bx = bm_arc_alloc(8, Some(drop_cb));
            *(bx as *mut u64) = 0x1234_5678_ABCD_EF01;

            // Explicitly released drop_fn box inside arena must not double-drop.
            let bx2 = bm_arc_alloc(8, Some(drop_cb));
            *(bx2 as *mut u64) = 0x1234_5678_ABCD_EF01;
            bm_arc_release(bx2);
            assert_eq!(DROPS.load(Ordering::SeqCst), 1);

            // Unreleased BmJson root reclaimed by arena's json_mark.
            let mut err = BmStr::empty();
            let j = bm_json_parse(BmStr::from_rust_str(r#"{"k":"v"}"#), &mut err);
            assert!(!j.is_null());

            // Nested exit does NOT drop `bx` yet.
            bm_request_arena_exit();
            assert_eq!(DROPS.load(Ordering::SeqCst), 1);

            // Final exit drops `bx` and everything else.
            bm_request_arena_exit();
            assert_eq!(DROPS.load(Ordering::SeqCst), 2);
        }
        // Arena is reusable cleanly on a second request.
        bm_request_arena_enter();
        let fresh = BmStr::from_rust_str("reused-warm-chunk");
        assert_eq!(fresh.to_owned_string(), "reused-warm-chunk");
        bm_request_arena_exit();
    }

    #[test]
    fn arena_drop_fn_parent_releasing_child_no_double_free() {
        static CHILD_DROPS: AtomicUsize = AtomicUsize::new(0);
        static PARENT_DROPS: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "C" fn drop_child(_ptr: *mut c_void) {
            CHILD_DROPS.fetch_add(1, Ordering::SeqCst);
        }
        unsafe extern "C" fn drop_parent(ptr: *mut c_void) {
            let child = unsafe { *(ptr as *const *mut c_void) };
            unsafe { bm_arc_release(child) };
            PARENT_DROPS.fetch_add(1, Ordering::SeqCst);
        }
        CHILD_DROPS.store(0, Ordering::SeqCst);
        PARENT_DROPS.store(0, Ordering::SeqCst);

        bm_request_arena_enter();
        unsafe {
            let child = bm_arc_alloc(8, Some(drop_child));
            let parent = bm_arc_alloc(std::mem::size_of::<*mut c_void>(), Some(drop_parent));
            *(parent as *mut *mut c_void) = child;
            // Neither parent nor child released explicitly.
        }
        bm_request_arena_exit();
        assert_eq!(CHILD_DROPS.load(Ordering::SeqCst), 1);
        assert_eq!(PARENT_DROPS.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn map_set_inline_overwrite_and_str_bytes_zero_copy() {
        unsafe {
            let mut m = bm_map_new(std::mem::size_of::<i64>());
            let k_short = BmStr::from_rust_str("short");
            let k_long = BmStr::from_rust_str("this_is_a_very_long_key_exceeding_23_bytes_inline");
            let v1: i64 = 1;
            let v2: i64 = 2;
            bm_map_insert(&mut m, k_short, (&v1 as *const i64).cast::<c_void>());
            bm_map_insert(&mut m, k_short, (&v2 as *const i64).cast::<c_void>());
            bm_map_insert(&mut m, k_long, (&v1 as *const i64).cast::<c_void>());
            assert_eq!(bm_map_len(m), 2);
            let mut out = 0i64;
            assert!(bm_map_get(m, k_short, (&mut out as *mut i64).cast::<c_void>()));
            assert_eq!(out, 2);
            assert!(bm_map_get(m, k_long, (&mut out as *mut i64).cast::<c_void>()));
            assert_eq!(out, 1);
            bm_map_release(m);
            bm_str_release(k_short);
            bm_str_release(k_long);

            // Large value (>32 bytes) heap path in MapVal
            let mut ml = bm_map_new(40);
            let buf1 = [0xAAu8; 40];
            let buf2 = [0xBBu8; 40];
            let kl = BmStr::from_rust_str("big");
            bm_map_insert(&mut ml, kl, buf1.as_ptr().cast::<c_void>());
            bm_map_insert(&mut ml, kl, buf2.as_ptr().cast::<c_void>());
            let mut outb = [0u8; 40];
            assert!(bm_map_get(ml, kl, outb.as_mut_ptr().cast::<c_void>()));
            assert_eq!(outb, buf2);
            bm_map_release(ml);
            bm_str_release(kl);

            // Zero-copy BmBytes <-> BmStr & slice
            let s = BmStr::from_rust_str("Hello, Bitmunk!");
            let b = bm_bytes_from_str(s);
            assert_eq!(b.arc, s.arc);
            let bs = bm_bytes_slice(b, 7, 14);
            assert_eq!(bs.arc, s.arc);
            let st = bm_bytes_to_str(bs);
            assert_eq!(st.arc, s.arc);
            assert_eq!(st.to_owned_string(), "Bitmunk");
            bm_str_release(st);
            bm_bytes_release(bs);
            bm_bytes_release(b);

            // bm_str_split / bm_str_find / bm_str_to_lower
            let csv = BmStr::from_rust_str("alpha,,BETA,gamma");
            let parts = bm_str_split(csv, BmStr::from_rust_str(","));
            assert_eq!(bm_list_len(parts), 4);
            let mut p = BmStr::empty();
            assert!(bm_list_get(parts, 0, (&mut p as *mut BmStr).cast::<c_void>()));
            assert_eq!(p.to_owned_string(), "alpha");
            assert_eq!(p.arc, csv.arc);
            assert!(bm_list_get(parts, 1, (&mut p as *mut BmStr).cast::<c_void>()));
            assert_eq!(p.to_owned_string(), "");
            assert!(bm_list_get(parts, 2, (&mut p as *mut BmStr).cast::<c_void>()));
            let low = bm_str_to_lower(p);
            assert_eq!(low.to_owned_string(), "beta");
            bm_str_release(low);
            for i in 0..bm_list_len(parts) {
                let mut seg = BmStr::empty();
                if bm_list_get(parts, i, (&mut seg as *mut BmStr).cast::<c_void>()) {
                    bm_str_release(seg);
                }
            }
            bm_list_release(parts);

            let mut idx = -1i64;
            assert!(bm_str_find(csv, BmStr::from_rust_str("BETA"), &mut idx));
            assert_eq!(idx, 7);
            assert!(!bm_str_find(csv, BmStr::from_rust_str("NOPE"), &mut idx));
            bm_str_release(csv);

            // Already-lowercase ASCII to_lower shares arc zero-copy
            let al = BmStr::from_rust_str("already_lower");
            let al2 = bm_str_to_lower(al);
            assert_eq!(al2.arc, al.arc);
            bm_str_release(al2);
            bm_str_release(al);
            // bm_int_to_str edge case i64::MIN & bm_bool_to_str static literal
            let imin = bm_int_to_str(i64::MIN);
            assert_eq!(imin.to_owned_string(), "-9223372036854775808");
            bm_str_release(imin);
            let bt = bm_bool_to_str(true);
            assert!(bt.arc.is_null());
            assert_eq!(bt.to_owned_string(), "true");
            let bf = bm_bool_to_str(false);
            assert!(bf.arc.is_null());
            assert_eq!(bf.to_owned_string(), "false");

            // bm_str_byte_at / html_escape / json_escape / json_quote / strbuf_push_html_str
            let clean = BmStr::from_rust_str("plain_ascii_123");
            assert_eq!(bm_str_byte_at(clean, 0), b'p' as i64);
            assert_eq!(bm_str_byte_at(clean, 99), -1);
            let h_clean = bm_str_html_escape(clean);
            assert_eq!(h_clean.arc, clean.arc, "clean html_escape must be zero-copy");
            let j_clean = bm_str_json_escape(clean);
            assert_eq!(j_clean.arc, clean.arc, "clean json_escape must be zero-copy");
            let jq_clean = bm_str_json_quote(clean);
            assert_eq!(jq_clean.to_owned_string(), "\"plain_ascii_123\"");
            bm_str_release(h_clean);
            bm_str_release(j_clean);
            bm_str_release(jq_clean);
            bm_str_release(clean);

            let xss = BmStr::from_rust_str("<a href=\"x\" onclick='y'>&</a>");
            let hx = bm_str_html_escape(xss);
            assert_eq!(
                hx.to_owned_string(),
                "&lt;a href=&quot;x&quot; onclick=&#39;y&#39;&gt;&amp;&lt;/a&gt;"
            );
            let sb = bm_strbuf_new();
            bm_strbuf_push_html_str(sb, xss);
            let hsb = bm_strbuf_finish(sb);
            assert_eq!(hsb.to_owned_string(), hx.to_owned_string());
            bm_strbuf_free(sb);
            bm_str_release(hsb);
            bm_str_release(hx);
            bm_str_release(xss);

            let jraw = BmStr::from_rust_str("a\"b\\c\n\t\x01");
            let je = bm_str_json_escape(jraw);
            let jq = bm_str_json_quote(jraw);
            assert_eq!(je.to_owned_string(), "a\\\"b\\\\c\\n\\t\\u0001");
            assert_eq!(jq.to_owned_string(), "\"a\\\"b\\\\c\\n\\t\\u0001\"");
            bm_str_release(je);
            bm_str_release(jq);
            bm_str_release(jraw);
        }
    }

    #[test]
    fn list_sort_extend_find_byte_and_hash() {
        unsafe {
            let mut li = bm_list_new(std::mem::size_of::<i64>());
            for v in [42i64, -5, 19, 0, 19, 3] {
                bm_list_push(&mut li, (&v as *const i64).cast::<c_void>());
            }
            let z: i64 = 1;
            assert!(bm_list_set(&mut li, 3, (&z as *const i64).cast::<c_void>()));
            bm_list_sort_i64(&mut li);
            let mut got = Vec::new();
            for i in 0..bm_list_len(li) {
                let mut out: i64 = 0;
                assert!(bm_list_get(li, i, (&mut out as *mut i64).cast::<c_void>()));
                got.push(out);
            }
            assert_eq!(got, vec![-5, 1, 3, 19, 19, 42]);

            let mut l2 = bm_list_new(std::mem::size_of::<i64>());
            for v in [100i64, 200] {
                bm_list_push(&mut l2, (&v as *const i64).cast::<c_void>());
            }
            bm_list_extend(&mut li, l2);
            assert_eq!(bm_list_len(li), 8);
            bm_list_extend(&mut l2, l2);
            assert_eq!(bm_list_len(l2), 4);
            let mut last: i64 = 0;
            assert!(bm_list_get(l2, 3, (&mut last as *mut i64).cast::<c_void>()));
            assert_eq!(last, 200);
            bm_list_release(l2);
            bm_list_release(li);

            let mut ls = bm_list_new(std::mem::size_of::<BmStr>());
            let raw = ["zeta", "alpha", "mid", "alpha"];
            let mut kept = Vec::new();
            for s in raw {
                let bs = BmStr::from_rust_str(s);
                kept.push(bs);
                bm_list_push(&mut ls, (&bs as *const BmStr).cast::<c_void>());
            }
            bm_list_sort_str(&mut ls);
            let mut sgot = Vec::new();
            for i in 0..bm_list_len(ls) {
                let mut out = BmStr::empty();
                assert!(bm_list_get(ls, i, (&mut out as *mut BmStr).cast::<c_void>()));
                sgot.push(out.to_owned_string());
            }
            assert_eq!(sgot, vec!["alpha", "alpha", "mid", "zeta"]);
            bm_list_release(ls);
            for bs in kept {
                bm_str_release(bs);
            }

            let hay = BmStr::from_rust_str("/api/v1/users/42?tab=1");
            assert_eq!(bm_str_find_byte(hay, b'?' as i64, 0), 16);
            assert_eq!(bm_str_find_byte(hay, b'/' as i64, 1), 4);
            assert_eq!(bm_str_find_byte(hay, b'Z' as i64, 0), -1);
            assert_eq!(bm_str_find_byte(hay, 300, 0), -1);
            assert_eq!(bm_str_find_byte(hay, b'/' as i64, 99), -1);
            let hb = bm_bytes_from_str(hay);
            assert_eq!(bm_bytes_find_byte(hb, b'?' as i64, 0), 16);
            assert_eq!(bm_bytes_find_byte(hb, b'/' as i64, 5), 7);
            assert_eq!(bm_bytes_find_byte(hb, b'Z' as i64, 0), -1);
            let h1 = bm_str_hash(hay);
            let h2 = bm_str_hash(hay);
            assert!(h1 >= 0 && h1 == h2);
            bm_bytes_release(hb);
            bm_str_release(hay);
        }
    }

    #[test]
    fn wave1_strings_maps_and_req_headers() {
        unsafe {
            // bm_str_to_upper preserves UTF-8 and retains fast path
            let up_src = BmStr::from_rust_str("Abc-é-z");
            let up = bm_str_to_upper(up_src);
            assert_eq!(up.to_owned_string(), "ABC-é-Z");
            let already_up = bm_str_to_upper(up);
            assert_eq!(already_up.arc, up.arc);
            bm_str_release(already_up);
            bm_str_release(up);
            bm_str_release(up_src);

            // bm_str_replace
            let rsrc = BmStr::from_rust_str("a-b-c--d");
            let r_dash = BmStr::from_rust_str("-");
            let r_under = BmStr::from_rust_str("_");
            let r_empty = BmStr::from_rust_str("");
            let r_miss = BmStr::from_rust_str("XYZ");
            let rep = bm_str_replace(rsrc, r_dash, r_under);
            assert_eq!(rep.to_owned_string(), "a_b_c__d");
            let rep_del = bm_str_replace(rsrc, r_dash, r_empty);
            assert_eq!(rep_del.to_owned_string(), "abcd");
            let rep_same1 = bm_str_replace(rsrc, r_empty, r_under);
            assert_eq!(rep_same1.arc, rsrc.arc);
            let rep_same2 = bm_str_replace(rsrc, r_miss, r_under);
            assert_eq!(rep_same2.arc, rsrc.arc);
            let r_grow_src = BmStr::from_rust_str("xx");
            let r_grow_n = BmStr::from_rust_str("x");
            let r_grow_r = BmStr::from_rust_str("123");
            let rep_grow = bm_str_replace(r_grow_src, r_grow_n, r_grow_r);
            assert_eq!(rep_grow.to_owned_string(), "123123");
            bm_str_release(rep);
            bm_str_release(rep_del);
            bm_str_release(rep_same1);
            bm_str_release(rep_same2);
            bm_str_release(rep_grow);
            bm_str_release(r_grow_src);
            bm_str_release(r_grow_n);
            bm_str_release(r_grow_r);
            bm_str_release(rsrc);
            bm_str_release(r_dash);
            bm_str_release(r_under);
            bm_str_release(r_empty);
            bm_str_release(r_miss);

            // bm_map_keys & bm_map_remove (including CoW shared map)
            let mut m = bm_map_new(std::mem::size_of::<i64>());
            for (k, v) in [("first", 1i64), ("second", 2), ("third", 3)] {
                let ks = BmStr::from_rust_str(k);
                bm_map_insert(&mut m, ks, (&v as *const i64).cast::<c_void>());
                bm_str_release(ks);
            }
            let keys = bm_map_keys(m);
            assert_eq!(bm_list_len(keys), 3);
            let mut got_keys = Vec::new();
            for i in 0..bm_list_len(keys) {
                let mut ks = BmStr::empty();
                assert!(bm_list_get(keys, i, (&mut ks as *mut BmStr).cast::<c_void>()));
                got_keys.push(ks.to_owned_string());
                bm_str_release(ks);
            }
            assert_eq!(got_keys, vec!["first", "second", "third"]);
            bm_list_release(keys);

            let m_shared = bm_map_retain(m);
            let k_miss = BmStr::from_rust_str("nope");
            assert!(!bm_map_remove(&mut m, k_miss));
            let k_mid = BmStr::from_rust_str("second");
            assert!(bm_map_remove(&mut m, k_mid));
            assert_eq!(bm_map_len(m), 2);
            assert_eq!(bm_map_len(m_shared), 3);
            assert!(!bm_map_contains(m, k_mid));
            assert!(bm_map_contains(m_shared, k_mid));
            let k_first = BmStr::from_rust_str("first");
            let mut out_v = 0i64;
            assert!(bm_map_get(m, k_first, (&mut out_v as *mut i64).cast::<c_void>()));
            assert_eq!(out_v, 1);
            let k_third = BmStr::from_rust_str("third");
            assert!(bm_map_get(m, k_third, (&mut out_v as *mut i64).cast::<c_void>()));
            assert_eq!(out_v, 3);
            bm_map_release(m_shared);
            bm_map_release(m);
            bm_str_release(k_miss);
            bm_str_release(k_mid);
            bm_str_release(k_first);
            bm_str_release(k_third);

            // Request headers parsing, joining, arena cleanup, and test overrides
            bm_request_arena_enter();
            bm_req_headers_enter_raw(
                b"GET /items HTTP/1.1\r\nHost: example.com\r\nX-Tag:  a \t\r\nX-Tag: b\r\nCookie: s=1\r\nCOOKIE: t=2",
            );
            let mut hv = BmStr::empty();
            let q_host = BmStr::from_rust_str("HOST");
            assert!(bm_req_header_get(q_host, &mut hv));
            assert_eq!(hv.to_owned_string(), "example.com");
            bm_str_release(hv);
            let q_tag = BmStr::from_rust_str("x-tag");
            assert!(bm_req_header_get(q_tag, &mut hv));
            assert_eq!(hv.to_owned_string(), "a, b");
            bm_str_release(hv);
            let q_cookie = BmStr::from_rust_str("cookie");
            assert!(bm_req_header_get(q_cookie, &mut hv));
            assert_eq!(hv.to_owned_string(), "s=1; t=2");
            bm_str_release(hv);

            // Test override takes precedence
            let mut th = bm_map_new(std::mem::size_of::<BmStr>());
            let tk = BmStr::from_rust_str("X-Test");
            let tv = BmStr::from_rust_str("mocked");
            bm_map_insert(&mut th, tk, (&tv as *const BmStr).cast::<c_void>());
            bm_req_headers_set_test(th);
            assert!(!bm_req_header_get(q_host, &mut hv));
            let q_test = BmStr::from_rust_str("x-test");
            assert!(bm_req_header_get(q_test, &mut hv));
            assert_eq!(hv.to_owned_string(), "mocked");
            bm_str_release(hv);
            let all = bm_req_headers_all();
            assert_eq!(bm_map_len(all), 1);
            let mut av = BmStr::empty();
            assert!(bm_map_get(all, q_test, (&mut av as *mut BmStr).cast::<c_void>()));
            assert_eq!(av.to_owned_string(), "mocked");
            bm_map_release(all);
            bm_req_headers_clear_test();
            assert!(bm_req_header_get(q_host, &mut hv));
            assert_eq!(hv.to_owned_string(), "example.com");
            bm_str_release(hv);
            bm_map_release(th);
            bm_str_release(tk);
            bm_str_release(tv);
            bm_str_release(q_host);
            bm_str_release(q_tag);
            bm_str_release(q_cookie);
            bm_str_release(q_test);
            bm_request_arena_exit();
            let q_after = BmStr::from_rust_str("HOST");
            assert!(!bm_req_header_get(q_after, &mut hv));
            bm_str_release(q_after);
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
