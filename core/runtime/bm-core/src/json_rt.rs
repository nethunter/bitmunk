//! Fast strict RFC 8259 zero-copy JSON parser, DOM, serializer, and bump-slab
//! scoped reclamation (`bm_json_scope_mark` / `bm_json_scope_release`).

use std::alloc::{alloc, dealloc, Layout};
use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::fmt::Write as FmtWrite;
use std::os::raw::c_char;
use std::ptr;
use std::str::FromStr;

use rust_decimal::Decimal;

use crate::types_rt::{
    bm_arc_is_sentinel, bm_arc_release, bm_arc_retain, bm_arc_retain_n, bm_list_new, bm_list_push,
    bm_str_release, bm_str_retain, fast_bytes_eq, push_json_escaped_bytes, write_err, BmDecimal,
    BmList, BmStr, StackBufWriter,
};

const MAX_JSON_DEPTH: usize = 128;
const JSON_ARENA_CHUNK_BYTES: usize = 64 * 1024;
const JSON_ARENA_ALIGN: usize = 16;

// ============================================================================
// Scoped Bump-Slab BmJson Arena & Reclamation
// ============================================================================

struct JsonChunk {
    ptr: *mut u8,
    cap: usize,
}

impl JsonChunk {
    fn new(cap: usize) -> Self {
        let layout =
            Layout::from_size_align(cap, JSON_ARENA_ALIGN).expect("invalid json arena layout");
        let ptr = unsafe { alloc(layout) };
        if ptr.is_null() {
            std::alloc::handle_alloc_error(layout);
        }
        Self { ptr, cap }
    }

    #[inline(always)]
    fn contains(&self, addr: usize) -> bool {
        let base = self.ptr as usize;
        addr >= base && addr < base + self.cap
    }
}

impl Drop for JsonChunk {
    fn drop(&mut self) {
        if !self.ptr.is_null() && self.cap > 0 {
            let layout = Layout::from_size_align(self.cap, JSON_ARENA_ALIGN)
                .expect("invalid json arena layout");
            unsafe { dealloc(self.ptr, layout) };
        }
    }
}

#[derive(Copy, Clone)]
struct JsonMark {
    chunk_idx: usize,
    chunk_off: usize,
    arcs_len: usize,
    heap_len: usize,
}

struct JsonScopeTls {
    depth: usize,
    chunks: Vec<JsonChunk>,
    chunk_idx: usize,
    chunk_off: usize,
    owned_arcs: Vec<*mut c_void>,
    heap_ptrs: Vec<*mut BmJson>,
    marks: Vec<JsonMark>,
    scratch_arr: Vec<BmJson>,
    scratch_obj: Vec<(BmStr, BmJson)>,
}

impl JsonScopeTls {
    fn new() -> Self {
        Self {
            depth: 0,
            chunks: Vec::new(),
            chunk_idx: 0,
            chunk_off: 0,
            owned_arcs: Vec::new(),
            heap_ptrs: Vec::new(),
            marks: Vec::new(),
            scratch_arr: Vec::new(),
            scratch_obj: Vec::new(),
        }
    }

    #[inline(always)]
    fn alloc_raw(&mut self, size: usize, align: usize) -> *mut u8 {
        let mask = align - 1;
        if self.chunks.is_empty() {
            self.chunks
                .push(JsonChunk::new(size.max(JSON_ARENA_CHUNK_BYTES)));
        }
        loop {
            let off = (self.chunk_off + mask) & !mask;
            let ch = &self.chunks[self.chunk_idx];
            if off + size <= ch.cap {
                self.chunk_off = off + size;
                return unsafe { ch.ptr.add(off) };
            }
            self.chunk_idx += 1;
            self.chunk_off = 0;
            if self.chunk_idx == self.chunks.len() {
                let cap = size
                    .max(JSON_ARENA_CHUNK_BYTES)
                    .next_power_of_two();
                self.chunks.push(JsonChunk::new(cap));
            }
        }
    }

    #[inline(always)]
    fn alloc_val(&mut self, val: BmJson) -> *mut BmJson {
        let p = self.alloc_raw(std::mem::size_of::<BmJson>(), std::mem::align_of::<BmJson>())
            as *mut BmJson;
        unsafe { p.write(val) };
        p
    }

    #[inline(always)]
    fn alloc_scratch_arr(&mut self, base: usize) -> (*mut BmJson, u32) {
        let count = self.scratch_arr.len() - base;
        if count == 0 {
            return (ptr::null_mut(), 0);
        }
        let bytes = count * std::mem::size_of::<BmJson>();
        let p = self.alloc_raw(bytes, std::mem::align_of::<BmJson>()) as *mut BmJson;
        unsafe {
            ptr::copy_nonoverlapping(self.scratch_arr.as_ptr().add(base), p, count);
            self.scratch_arr.set_len(base);
        }
        (p, count as u32)
    }

    #[inline(always)]
    fn alloc_scratch_obj(&mut self, base: usize) -> (*mut (BmStr, BmJson), u32) {
        let count = self.scratch_obj.len() - base;
        if count == 0 {
            return (ptr::null_mut(), 0);
        }
        let bytes = count * std::mem::size_of::<(BmStr, BmJson)>();
        let p =
            self.alloc_raw(bytes, std::mem::align_of::<(BmStr, BmJson)>()) as *mut (BmStr, BmJson);
        unsafe {
            ptr::copy_nonoverlapping(self.scratch_obj.as_ptr().add(base), p, count);
            self.scratch_obj.set_len(base);
        }
        (p, count as u32)
    }

    #[inline(always)]
    fn contains_ptr(&self, ptr: *const BmJson) -> bool {
        if self.chunks.is_empty() || ptr.is_null() {
            return false;
        }
        let addr = ptr as usize;
        for ch in &self.chunks {
            if ch.contains(addr) {
                return true;
            }
        }
        false
    }
}

impl Drop for JsonScopeTls {
    fn drop(&mut self) {
        for arc in self.owned_arcs.drain(..) {
            unsafe { bm_arc_release(arc) };
        }
        for p in self.heap_ptrs.drain(..) {
            if !p.is_null() {
                unsafe { drop(Box::from_raw(p)) };
            }
        }
    }
}

thread_local! {
    static JSON_SCOPE: UnsafeCell<JsonScopeTls> = UnsafeCell::new(JsonScopeTls::new());
}

#[no_mangle]
pub extern "C" fn bm_json_scope_mark() -> u64 {
    JSON_SCOPE.with(|cell| {
        let st = unsafe { &mut *cell.get() };
        let id = st.marks.len() as u64;
        st.marks.push(JsonMark {
            chunk_idx: st.chunk_idx,
            chunk_off: st.chunk_off,
            arcs_len: st.owned_arcs.len(),
            heap_len: st.heap_ptrs.len(),
        });
        st.depth += 1;
        id
    })
}

#[no_mangle]
pub extern "C" fn bm_json_scope_release(mark: u64) {
    let mut inline_arcs = [ptr::null_mut::<c_void>(); 8];
    let mut inline_arcs_n = 0usize;
    let mut extra_arcs: Vec<*mut c_void> = Vec::new();

    let mut inline_heap = [ptr::null_mut::<BmJson>(); 8];
    let mut inline_heap_n = 0usize;
    let mut extra_heap: Vec<*mut BmJson> = Vec::new();

    JSON_SCOPE.with(|cell| {
        let st = unsafe { &mut *cell.get() };
        let idx = mark as usize;
        if idx >= st.marks.len() {
            st.depth = st.depth.saturating_sub(1);
            return;
        }
        let saved = st.marks[idx];
        st.marks.truncate(idx);
        st.depth = idx;

        while st.owned_arcs.len() > saved.arcs_len {
            if let Some(a) = st.owned_arcs.pop() {
                if !a.is_null() {
                    if inline_arcs_n < inline_arcs.len() {
                        inline_arcs[inline_arcs_n] = a;
                        inline_arcs_n += 1;
                    } else {
                        extra_arcs.push(a);
                    }
                }
            }
        }

        while st.heap_ptrs.len() > saved.heap_len {
            if let Some(p) = st.heap_ptrs.pop() {
                if !p.is_null() {
                    if inline_heap_n < inline_heap.len() {
                        inline_heap[inline_heap_n] = p;
                        inline_heap_n += 1;
                    } else {
                        extra_heap.push(p);
                    }
                }
            }
        }

        st.chunk_idx = saved.chunk_idx;
        st.chunk_off = saved.chunk_off;
        if saved.chunk_idx == 0 && st.chunks.len() > 2 {
            st.chunks.truncate(2);
        }
    });

    for &p in &inline_heap[..inline_heap_n] {
        unsafe { drop(Box::from_raw(p)) };
    }
    for p in extra_heap {
        unsafe { drop(Box::from_raw(p)) };
    }
    for &a in &inline_arcs[..inline_arcs_n] {
        unsafe { bm_arc_release(a) };
    }
    for a in extra_arcs {
        unsafe { bm_arc_release(a) };
    }
}

#[inline]
fn json_scope_track_heap(ptr: *mut BmJson) {
    if ptr.is_null() {
        return;
    }
    JSON_SCOPE.with(|cell| {
        let st = unsafe { &mut *cell.get() };
        if st.depth > 0 {
            st.heap_ptrs.push(ptr);
        }
    });
}

#[inline]
fn json_scope_untrack_heap(ptr: *mut BmJson) {
    if ptr.is_null() {
        return;
    }
    JSON_SCOPE.with(|cell| {
        let st = unsafe { &mut *cell.get() };
        for slot in st.heap_ptrs.iter_mut().rev() {
            if *slot == ptr {
                *slot = ptr::null_mut();
                break;
            }
        }
    });
}

#[inline(always)]
fn json_scope_is_arena_ptr(ptr: *const BmJson) -> bool {
    if ptr.is_null() {
        return false;
    }
    JSON_SCOPE.with(|cell| {
        let st = unsafe { &*cell.get() };
        st.contains_ptr(ptr)
    })
}

// ============================================================================
// BmJson DOM & Kind
// ============================================================================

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

pub enum BmJson {
    Null,
    Bool(bool),
    Int(i64),
    Uint(u64),
    Float(f64),
    Str(BmStr),
    Array(Vec<BmJson>),
    Object(Vec<(BmStr, BmJson)>),
    ArenaStr(BmStr),
    ArenaArray {
        ptr: *mut BmJson,
        len: u32,
    },
    ArenaObject {
        ptr: *mut (BmStr, BmJson),
        len: u32,
    },
}

impl BmJson {
    fn deep_clone_to_heap(&self) -> BmJson {
        match self {
            BmJson::Null => BmJson::Null,
            BmJson::Bool(b) => BmJson::Bool(*b),
            BmJson::Int(v) => BmJson::Int(*v),
            BmJson::Uint(v) => BmJson::Uint(*v),
            BmJson::Float(f) => BmJson::Float(*f),
            BmJson::Str(s) | BmJson::ArenaStr(s) => BmJson::Str(bm_str_retain(*s)),
            BmJson::Array(items) => {
                BmJson::Array(items.iter().map(|v| v.deep_clone_to_heap()).collect())
            }
            BmJson::ArenaArray { ptr, len } => {
                let slice = if *len == 0 || ptr.is_null() {
                    &[]
                } else {
                    unsafe { std::slice::from_raw_parts(*ptr, *len as usize) }
                };
                BmJson::Array(slice.iter().map(|v| v.deep_clone_to_heap()).collect())
            }
            BmJson::Object(entries) => BmJson::Object(
                entries
                    .iter()
                    .map(|(k, v)| (bm_str_retain(*k), v.deep_clone_to_heap()))
                    .collect(),
            ),
            BmJson::ArenaObject { ptr, len } => {
                let slice = if *len == 0 || ptr.is_null() {
                    &[]
                } else {
                    unsafe { std::slice::from_raw_parts(*ptr, *len as usize) }
                };
                BmJson::Object(
                    slice
                        .iter()
                        .map(|(k, v)| (bm_str_retain(*k), v.deep_clone_to_heap()))
                        .collect(),
                )
            }
        }
    }
}

impl Drop for BmJson {
    fn drop(&mut self) {
        match self {
            BmJson::Str(s) => bm_str_release(*s),
            BmJson::Object(entries) => {
                for (k, _) in entries.drain(..) {
                    bm_str_release(k);
                }
            }
            _ => {}
        }
    }
}

// ============================================================================
// Fast ASCII-Optimistic UTF-8 Validation & SWAR String Scanner
// ============================================================================

#[inline(always)]
pub fn is_valid_utf8_fast(bytes: &[u8]) -> bool {
    let mut i = 0usize;
    let len = bytes.len();
    let ptr = bytes.as_ptr();
    while i + 8 <= len {
        let w = unsafe { (ptr.add(i) as *const u64).read_unaligned() };
        if (w & 0x8080_8080_8080_8080) != 0 {
            return std::str::from_utf8(&bytes[i..]).is_ok();
        }
        i += 8;
    }
    while i < len {
        if bytes[i] >= 0x80 {
            return std::str::from_utf8(&bytes[i..]).is_ok();
        }
        i += 1;
    }
    true
}

#[inline(always)]
pub(crate) fn scan_json_str_fast(bytes: &[u8], mut pos: usize) -> usize {
    #[cfg(target_endian = "little")]
    {
        const LO: u64 = 0x0101_0101_0101_0101;
        const HI: u64 = 0x8080_8080_8080_8080;
        const CTRL: u64 = 0x2020_2020_2020_2020;
        const QMASK: u64 = LO * (b'"' as u64);
        const BMASK: u64 = LO * (b'\\' as u64);
        let len = bytes.len();
        let ptr = bytes.as_ptr();
        while pos + 8 <= len {
            let w = unsafe { (ptr.add(pos) as *const u64).read_unaligned() };
            let has_ctrl = w.wrapping_sub(CTRL) & !w & HI;
            let xq = w ^ QMASK;
            let has_q = xq.wrapping_sub(LO) & !xq & HI;
            let xb = w ^ BMASK;
            let has_b = xb.wrapping_sub(LO) & !xb & HI;
            let hit = has_ctrl | has_q | has_b;
            if hit != 0 {
                return pos + ((hit.trailing_zeros() >> 3) as usize);
            }
            pos += 8;
        }
    }
    while pos < bytes.len() {
        let b = bytes[pos];
        if b == b'"' || b == b'\\' || b < 0x20 {
            break;
        }
        pos += 1;
    }
    pos
}

// ============================================================================
// Strict RFC 8259 Zero-Copy Parser (Heap & Scoped Arena Modes)
// ============================================================================

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
    zc_arc: *mut c_void,
    zc_count: usize,
    depth: usize,
    arena: Option<*mut JsonScopeTls>,
}

impl<'a> Parser<'a> {
    #[inline(always)]
    fn skip_ws(&mut self) {
        let bytes = self.bytes;
        while self.pos < bytes.len() {
            match bytes[self.pos] {
                b' ' | b'\t' | b'\r' | b'\n' => self.pos += 1,
                _ => break,
            }
        }
    }

    #[inline(always)]
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn strip_zc_str(&mut self, s: &mut BmStr) {
        if !self.zc_arc.is_null() && s.arc == self.zc_arc {
            s.arc = ptr::null_mut();
            self.zc_count -= 1;
        }
    }

    fn strip_zc_val(&mut self, val: &mut BmJson) {
        match val {
            BmJson::Str(s) => self.strip_zc_str(s),
            BmJson::Array(items) => {
                for item in items {
                    self.strip_zc_val(item);
                }
            }
            BmJson::Object(entries) => {
                for (k, v) in entries {
                    self.strip_zc_str(k);
                    self.strip_zc_val(v);
                }
            }
            _ => {}
        }
    }

    fn discard_val(&mut self, mut val: BmJson) {
        if self.arena.is_none() {
            self.strip_zc_val(&mut val);
            drop(val);
        }
    }

    fn discard_str(&mut self, mut s: BmStr) {
        if self.arena.is_none() {
            self.strip_zc_str(&mut s);
            bm_str_release(s);
        }
    }

    fn discard_entries(&mut self, mut entries: Vec<(BmStr, BmJson)>) {
        if self.arena.is_none() {
            for (k, v) in entries.drain(..) {
                self.discard_str(k);
                self.discard_val(v);
            }
        }
    }

    fn parse_value(&mut self) -> Result<BmJson, &'static str> {
        self.skip_ws();
        let Some(b) = self.peek() else {
            return Err("unexpected EOF while parsing JSON value");
        };
        match b {
            b'n' => {
                if self.bytes[self.pos..].starts_with(b"null") {
                    self.pos += 4;
                    Ok(BmJson::Null)
                } else {
                    Err("invalid JSON literal")
                }
            }
            b't' => {
                if self.bytes[self.pos..].starts_with(b"true") {
                    self.pos += 4;
                    Ok(BmJson::Bool(true))
                } else {
                    Err("invalid JSON literal")
                }
            }
            b'f' => {
                if self.bytes[self.pos..].starts_with(b"false") {
                    self.pos += 5;
                    Ok(BmJson::Bool(false))
                } else {
                    Err("invalid JSON literal")
                }
            }
            b'"' => {
                let s = self.parse_string()?;
                if self.arena.is_some() {
                    Ok(BmJson::ArenaStr(s))
                } else {
                    Ok(BmJson::Str(s))
                }
            }
            b'[' => self.parse_array(),
            b'{' => self.parse_object(),
            b'-' | b'0'..=b'9' => self.parse_number(),
            _ => Err("unexpected character in JSON"),
        }
    }

    fn parse_hex4(&mut self) -> Result<u16, &'static str> {
        if self.pos + 4 > self.bytes.len() {
            return Err("truncated unicode escape");
        }
        let mut val: u16 = 0;
        for i in 0..4 {
            let b = self.bytes[self.pos + i];
            let d = match b {
                b'0'..=b'9' => (b - b'0') as u16,
                b'a'..=b'f' => (b - b'a' + 10) as u16,
                b'A'..=b'F' => (b - b'A' + 10) as u16,
                _ => return Err("invalid hex digit in unicode escape"),
            };
            val = (val << 4) | d;
        }
        self.pos += 4;
        Ok(val)
    }

    #[inline]
    fn parse_string(&mut self) -> Result<BmStr, &'static str> {
        if self.peek() != Some(b'"') {
            return Err("expected '\"'");
        }
        self.pos += 1;
        let start = self.pos;
        let bytes = self.bytes;

        self.pos = scan_json_str_fast(bytes, start);
        if self.pos >= bytes.len() {
            return Err("unterminated JSON string");
        }
        let hit = bytes[self.pos];
        if hit == b'"' {
            let len = self.pos - start;
            self.pos += 1;
            if len == 0 {
                return Ok(BmStr::empty());
            }
            if !self.zc_arc.is_null() {
                self.zc_count += 1;
            }
            return Ok(BmStr {
                ptr: unsafe { bytes.as_ptr().add(start) },
                len: len as u64,
                arc: self.zc_arc,
            });
        }
        if hit < 0x20 {
            return Err("unescaped control character in JSON string");
        }

        // Slow path: string contains escape sequences.
        let mut buf = Vec::with_capacity((self.pos - start) + 16);
        buf.extend_from_slice(&bytes[start..self.pos]);
        let mut utf8_tmp = [0u8; 4];

        loop {
            if self.pos >= bytes.len() {
                return Err("unterminated JSON string");
            }
            let b = bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                let s = BmStr::from_rust_bytes(&buf);
                if let Some(ap) = self.arena {
                    if !s.arc.is_null() && !unsafe { bm_arc_is_sentinel(s.arc) } {
                        unsafe { (*ap).owned_arcs.push(s.arc) };
                    }
                }
                return Ok(s);
            }
            if b < 0x20 {
                return Err("unescaped control character in JSON string");
            }
            if b != b'\\' {
                buf.push(b);
                self.pos += 1;
                continue;
            }
            self.pos += 1;
            if self.pos >= bytes.len() {
                return Err("unterminated escape sequence in JSON string");
            }
            let esc = bytes[self.pos];
            self.pos += 1;
            match esc {
                b'"' => buf.push(b'"'),
                b'\\' => buf.push(b'\\'),
                b'/' => buf.push(b'/'),
                b'b' => buf.push(0x08),
                b'f' => buf.push(0x0c),
                b'n' => buf.push(b'\n'),
                b'r' => buf.push(b'\r'),
                b't' => buf.push(b'\t'),
                b'u' => {
                    let code = self.parse_hex4()?;
                    let scalar = if (0xD800..=0xDBFF).contains(&code) {
                        if self.pos + 2 > bytes.len()
                            || bytes[self.pos] != b'\\'
                            || bytes[self.pos + 1] != b'u'
                        {
                            return Err("unpaired high surrogate in JSON string");
                        }
                        self.pos += 2;
                        let low = self.parse_hex4()?;
                        if !(0xDC00..=0xDFFF).contains(&low) {
                            return Err("invalid low surrogate in JSON string");
                        }
                        0x10000 + (((code - 0xD800) as u32) << 10) + ((low - 0xDC00) as u32)
                    } else if (0xDC00..=0xDFFF).contains(&code) {
                        return Err("lone low surrogate in JSON string");
                    } else {
                        code as u32
                    };
                    let ch =
                        char::from_u32(scalar).ok_or("invalid unicode scalar in JSON string")?;
                    buf.extend_from_slice(ch.encode_utf8(&mut utf8_tmp).as_bytes());
                }
                _ => return Err("invalid escape sequence in JSON string"),
            }
        }
    }

    fn parse_number(&mut self) -> Result<BmJson, &'static str> {
        let start = self.pos;
        let bytes = self.bytes;
        let neg = if self.peek() == Some(b'-') {
            self.pos += 1;
            true
        } else {
            false
        };

        let Some(first) = self.peek() else {
            return Err("invalid JSON number");
        };
        match first {
            b'0' => {
                self.pos += 1;
                if matches!(self.peek(), Some(b'0'..=b'9')) {
                    return Err("leading zero in JSON number");
                }
            }
            b'1'..=b'9' => {
                self.pos += 1;
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => return Err("invalid JSON number"),
        }

        let mut is_float = false;
        if self.peek() == Some(b'.') {
            is_float = true;
            self.pos += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err("missing fractional digits in JSON number");
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }

        if matches!(self.peek(), Some(b'e' | b'E')) {
            is_float = true;
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err("missing exponent digits in JSON number");
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }

        let num_bytes = &bytes[start..self.pos];
        if !is_float {
            if neg && num_bytes == b"-0" {
                return Ok(BmJson::Float(-0.0));
            }
            // Fast inline integer parsing for typical <= 18-digit integers.
            let digits = if neg { &num_bytes[1..] } else { num_bytes };
            if digits.len() <= 18 {
                let mut acc: i64 = 0;
                for &d in digits {
                    acc = acc * 10 + (d - b'0') as i64;
                }
                return Ok(BmJson::Int(if neg { -acc } else { acc }));
            }
            let num_str = unsafe { std::str::from_utf8_unchecked(num_bytes) };
            if neg {
                if let Ok(v) = num_str.parse::<i64>() {
                    return Ok(BmJson::Int(v));
                }
            } else if let Ok(v) = num_str.parse::<i64>() {
                return Ok(BmJson::Int(v));
            } else if let Ok(v) = num_str.parse::<u64>() {
                return Ok(BmJson::Uint(v));
            }
        }
        let num_str = unsafe { std::str::from_utf8_unchecked(num_bytes) };
        let f = num_str
            .parse::<f64>()
            .map_err(|_| "invalid floating-point number")?;
        if !f.is_finite() {
            return Err("JSON number out of finite float range");
        }
        Ok(BmJson::Float(f))
    }

    fn parse_array(&mut self) -> Result<BmJson, &'static str> {
        if self.depth >= MAX_JSON_DEPTH {
            return Err("JSON nesting depth limit exceeded");
        }
        self.depth += 1;
        self.pos += 1; // skip '['
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            self.depth -= 1;
            return Ok(if self.arena.is_some() {
                BmJson::ArenaArray {
                    ptr: ptr::null_mut(),
                    len: 0,
                }
            } else {
                BmJson::Array(Vec::new())
            });
        }

        if let Some(ap) = self.arena {
            let base = unsafe { (*ap).scratch_arr.len() };
            loop {
                let val = match self.parse_value() {
                    Ok(v) => v,
                    Err(e) => {
                        unsafe { (*ap).scratch_arr.truncate(base) };
                        self.depth -= 1;
                        return Err(e);
                    }
                };
                unsafe { (*ap).scratch_arr.push(val) };
                self.skip_ws();
                match self.peek() {
                    Some(b',') => {
                        self.pos += 1;
                        self.skip_ws();
                    }
                    Some(b']') => {
                        self.pos += 1;
                        self.depth -= 1;
                        let (ptr, len) = unsafe { (*ap).alloc_scratch_arr(base) };
                        return Ok(BmJson::ArenaArray { ptr, len });
                    }
                    _ => {
                        unsafe { (*ap).scratch_arr.truncate(base) };
                        self.depth -= 1;
                        return Err("expected ',' or ']' in JSON array");
                    }
                }
            }
        }

        let mut items = Vec::with_capacity(4);
        loop {
            let val = match self.parse_value() {
                Ok(v) => v,
                Err(e) => {
                    for item in items {
                        self.discard_val(item);
                    }
                    self.depth -= 1;
                    return Err(e);
                }
            };
            items.push(val);
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                    self.skip_ws();
                }
                Some(b']') => {
                    self.pos += 1;
                    self.depth -= 1;
                    return Ok(BmJson::Array(items));
                }
                _ => {
                    for item in items {
                        self.discard_val(item);
                    }
                    self.depth -= 1;
                    return Err("expected ',' or ']' in JSON array");
                }
            }
        }
    }

    fn parse_object(&mut self) -> Result<BmJson, &'static str> {
        if self.depth >= MAX_JSON_DEPTH {
            return Err("JSON nesting depth limit exceeded");
        }
        self.depth += 1;
        self.pos += 1; // skip '{'
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            self.depth -= 1;
            return Ok(if self.arena.is_some() {
                BmJson::ArenaObject {
                    ptr: ptr::null_mut(),
                    len: 0,
                }
            } else {
                BmJson::Object(Vec::new())
            });
        }

        if let Some(ap) = self.arena {
            let mut stack_entries: [std::mem::MaybeUninit<(BmStr, BmJson)>; 16] =
                unsafe { std::mem::MaybeUninit::uninit().assume_init() };
            let mut stack_len = 0usize;
            let mut spilled = false;
            let mut base = 0usize;
            let mut seen_mask: u64 = 0;

            loop {
                self.skip_ws();
                let key = match self.parse_string() {
                    Ok(k) => k,
                    Err(e) => {
                        if spilled {
                            unsafe { (*ap).scratch_obj.truncate(base) };
                        }
                        self.depth -= 1;
                        return Err(e);
                    }
                };
                self.skip_ws();
                if self.peek() != Some(b':') {
                    if spilled {
                        unsafe { (*ap).scratch_obj.truncate(base) };
                    }
                    self.depth -= 1;
                    return Err("expected ':' after object key");
                }
                self.pos += 1;
                let val = match self.parse_value() {
                    Ok(v) => v,
                    Err(e) => {
                        if spilled {
                            unsafe { (*ap).scratch_obj.truncate(base) };
                        }
                        self.depth -= 1;
                        return Err(e);
                    }
                };

                let kb = key.as_bytes();
                let klen = kb.len();
                let kh = (klen
                    .wrapping_mul(31)
                    .wrapping_add(if klen > 0 { kb[0] as usize } else { 0 })
                    .wrapping_add(if klen > 1 { (kb[klen - 1] as usize) << 2 } else { 0 }))
                    & 63;
                let bit = 1u64 << kh;
                let may_dup = (seen_mask & bit) != 0;
                seen_mask |= bit;

                let mut dup_idx: Option<usize> = None;
                if may_dup {
                    if !spilled {
                        for (i, slot) in stack_entries[..stack_len].iter().enumerate() {
                            let pair = unsafe { slot.assume_init_ref() };
                            if fast_bytes_eq(pair.0.as_bytes(), kb) {
                                dup_idx = Some(i);
                                break;
                            }
                        }
                    } else {
                        let scratch = unsafe { &(*ap).scratch_obj };
                        for (i, (k, _)) in scratch[base..].iter().enumerate() {
                            if fast_bytes_eq(k.as_bytes(), kb) {
                                dup_idx = Some(base + i);
                                break;
                            }
                        }
                    }
                }
                if let Some(di) = dup_idx {
                    if !spilled {
                        unsafe { stack_entries[di].assume_init_mut().1 = val };
                    } else {
                        unsafe { (&mut (*ap).scratch_obj)[di].1 = val };
                    }
                } else if !spilled {
                    if stack_len < 16 {
                        stack_entries[stack_len].write((key, val));
                        stack_len += 1;
                    } else {
                        let scratch = unsafe { &mut (*ap).scratch_obj };
                        base = scratch.len();
                        scratch.reserve(24);
                        for slot in &stack_entries {
                            scratch.push(unsafe { slot.as_ptr().read() });
                        }
                        scratch.push((key, val));
                        spilled = true;
                    }
                } else {
                    unsafe { (*ap).scratch_obj.push((key, val)) };
                }

                self.skip_ws();
                match self.peek() {
                    Some(b',') => {
                        self.pos += 1;
                    }
                    Some(b'}') => {
                        self.pos += 1;
                        self.depth -= 1;
                        let (ptr, len) = if !spilled {
                            let bytes = stack_len * std::mem::size_of::<(BmStr, BmJson)>();
                            let p = unsafe {
                                (*ap).alloc_raw(bytes, std::mem::align_of::<(BmStr, BmJson)>())
                                    as *mut (BmStr, BmJson)
                            };
                            unsafe {
                                ptr::copy_nonoverlapping(
                                    stack_entries.as_ptr() as *const (BmStr, BmJson),
                                    p,
                                    stack_len,
                                );
                            }
                            (p, stack_len as u32)
                        } else {
                            unsafe { (*ap).alloc_scratch_obj(base) }
                        };
                        return Ok(BmJson::ArenaObject { ptr, len });
                    }
                    _ => {
                        if spilled {
                            unsafe { (*ap).scratch_obj.truncate(base) };
                        }
                        self.depth -= 1;
                        return Err("expected ',' or '}' in JSON object");
                    }
                }
            }
        }

        let mut entries: Vec<(BmStr, BmJson)> = Vec::with_capacity(8);
        loop {
            self.skip_ws();
            let key = match self.parse_string() {
                Ok(k) => k,
                Err(e) => {
                    self.discard_entries(entries);
                    self.depth -= 1;
                    return Err(e);
                }
            };
            self.skip_ws();
            if self.peek() != Some(b':') {
                self.discard_str(key);
                self.discard_entries(entries);
                self.depth -= 1;
                return Err("expected ':' after object key");
            }
            self.pos += 1;
            let val = match self.parse_value() {
                Ok(v) => v,
                Err(e) => {
                    self.discard_str(key);
                    self.discard_entries(entries);
                    self.depth -= 1;
                    return Err(e);
                }
            };

            let kb = key.as_bytes();
            if let Some((_, existing_val)) = entries
                .iter_mut()
                .find(|(k, _)| fast_bytes_eq(k.as_bytes(), kb))
            {
                let old = std::mem::replace(existing_val, val);
                self.discard_val(old);
                self.discard_str(key);
            } else {
                entries.push((key, val));
            }

            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b'}') => {
                    self.pos += 1;
                    self.depth -= 1;
                    return Ok(BmJson::Object(entries));
                }
                _ => {
                    self.discard_entries(entries);
                    self.depth -= 1;
                    return Err("expected ',' or '}' in JSON object");
                }
            }
        }
    }
}

// ============================================================================
// Serializer
// ============================================================================

fn write_json_f64(out: &mut Vec<u8>, f: f64) {
    if !f.is_finite() {
        out.extend_from_slice(b"null");
        return;
    }
    let mut stack = [0u8; 64];
    let mut w = StackBufWriter::new(&mut stack);
    let _ = write!(&mut w, "{}", f);
    let written = w.as_bytes();
    out.extend_from_slice(written);
    if !written.iter().any(|&b| b == b'.' || b == b'e' || b == b'E') {
        out.extend_from_slice(b".0");
    }
}

fn write_json_i64(out: &mut Vec<u8>, v: i64) {
    let mut stack = [0u8; 24];
    let slice = crate::types_rt::fmt_i64_stack(v, &mut stack);
    out.extend_from_slice(slice);
}

fn write_json_u64(out: &mut Vec<u8>, mut v: u64) {
    let mut stack = [0u8; 24];
    let mut pos = stack.len();
    if v == 0 {
        out.push(b'0');
        return;
    }
    while v > 0 {
        pos -= 1;
        stack[pos] = b'0' + (v % 10) as u8;
        v /= 10;
    }
    out.extend_from_slice(&stack[pos..]);
}

fn stringify_array_slice(items: &[BmJson], out: &mut Vec<u8>) {
    out.push(b'[');
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push(b',');
        }
        stringify_into(item, out);
    }
    out.push(b']');
}

fn stringify_object_slice(entries: &[(BmStr, BmJson)], out: &mut Vec<u8>) {
    out.push(b'{');
    if !entries.is_empty() {
        let mut idxs: Vec<usize> = (0..entries.len()).collect();
        idxs.sort_by(|&a, &b| entries[a].0.as_bytes().cmp(entries[b].0.as_bytes()));
        for (pos, idx) in idxs.into_iter().enumerate() {
            if pos > 0 {
                out.push(b',');
            }
            let (ref k, ref v) = entries[idx];
            push_json_escaped_bytes(out, k.as_bytes());
            out.push(b':');
            stringify_into(v, out);
        }
    }
    out.push(b'}');
}

fn stringify_into(val: &BmJson, out: &mut Vec<u8>) {
    match val {
        BmJson::Null => out.extend_from_slice(b"null"),
        BmJson::Bool(true) => out.extend_from_slice(b"true"),
        BmJson::Bool(false) => out.extend_from_slice(b"false"),
        BmJson::Int(v) => write_json_i64(out, *v),
        BmJson::Uint(v) => write_json_u64(out, *v),
        BmJson::Float(f) => write_json_f64(out, *f),
        BmJson::Str(s) | BmJson::ArenaStr(s) => push_json_escaped_bytes(out, s.as_bytes()),
        BmJson::Array(items) => stringify_array_slice(items, out),
        BmJson::ArenaArray { ptr, len } => {
            let slice = if *len == 0 || ptr.is_null() {
                &[]
            } else {
                unsafe { std::slice::from_raw_parts(*ptr, *len as usize) }
            };
            stringify_array_slice(slice, out);
        }
        BmJson::Object(entries) => stringify_object_slice(entries, out),
        BmJson::ArenaObject { ptr, len } => {
            let slice = if *len == 0 || ptr.is_null() {
                &[]
            } else {
                unsafe { std::slice::from_raw_parts(*ptr, *len as usize) }
            };
            stringify_object_slice(slice, out);
        }
    }
}

// ============================================================================
// C ABI Exports
// ============================================================================

#[no_mangle]
pub unsafe extern "C" fn bm_json_parse(text: BmStr, out_err: *mut BmStr) -> *mut BmJson {
    let bytes = text.as_bytes();
    if !is_valid_utf8_fast(bytes) {
        unsafe { write_err(out_err, "invalid UTF-8 in JSON input") };
        return ptr::null_mut();
    }

    let in_scope = JSON_SCOPE.with(|cell| unsafe { (*cell.get()).depth > 0 });
    if in_scope {
        let mut rollback_arcs: Vec<*mut c_void> = Vec::new();
        let res: Result<*mut BmJson, &'static str> = JSON_SCOPE.with(|cell| {
            let ap = cell.get();
            let st = unsafe { &mut *ap };
            let saved_idx = st.chunk_idx;
            let saved_off = st.chunk_off;
            let saved_arcs = st.owned_arcs.len();
            let mut parser = Parser {
                bytes,
                pos: 0,
                zc_arc: text.arc,
                zc_count: 0,
                depth: 0,
                arena: Some(ap),
            };
            let parsed = match parser.parse_value() {
                Ok(v) => {
                    parser.skip_ws();
                    if parser.pos != bytes.len() {
                        Err("trailing characters after JSON value")
                    } else {
                        Ok(v)
                    }
                }
                Err(msg) => Err(msg),
            };
            match parsed {
                Ok(val) => {
                    if parser.zc_count > 0
                        && !parser.zc_arc.is_null()
                        && !unsafe { bm_arc_is_sentinel(parser.zc_arc) }
                    {
                        unsafe { bm_arc_retain(parser.zc_arc) };
                        st.owned_arcs.push(parser.zc_arc);
                    }
                    Ok(st.alloc_val(val))
                }
                Err(msg) => {
                    while st.owned_arcs.len() > saved_arcs {
                        if let Some(a) = st.owned_arcs.pop() {
                            rollback_arcs.push(a);
                        }
                    }
                    st.chunk_idx = saved_idx;
                    st.chunk_off = saved_off;
                    Err(msg)
                }
            }
        });
        for a in rollback_arcs {
            unsafe { bm_arc_release(a) };
        }
        return match res {
            Ok(ptr) => ptr,
            Err(msg) => {
                unsafe { write_err(out_err, msg) };
                ptr::null_mut()
            }
        };
    }

    let mut parser = Parser {
        bytes,
        pos: 0,
        zc_arc: text.arc,
        zc_count: 0,
        depth: 0,
        arena: None,
    };
    let val = match parser.parse_value() {
        Ok(v) => v,
        Err(msg) => {
            debug_assert_eq!(parser.zc_count, 0);
            unsafe { write_err(out_err, msg) };
            return ptr::null_mut();
        }
    };
    parser.skip_ws();
    if parser.pos != bytes.len() {
        parser.discard_val(val);
        debug_assert_eq!(parser.zc_count, 0);
        unsafe { write_err(out_err, "trailing characters after JSON value") };
        return ptr::null_mut();
    }
    if !parser.zc_arc.is_null() && parser.zc_count > 0 {
        unsafe { bm_arc_retain_n(parser.zc_arc, parser.zc_count) };
    }
    Box::into_raw(Box::new(val))
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_stringify(json: *const BmJson) -> BmStr {
    if json.is_null() {
        return BmStr {
            ptr: b"null".as_ptr(),
            len: 4,
            arc: ptr::null_mut(),
        };
    }
    let mut buf = Vec::with_capacity(64);
    stringify_into(unsafe { &*json }, &mut buf);
    BmStr::from_rust_bytes(&buf)
}

#[inline(always)]
unsafe fn find_json_field<'a>(json: *const BmJson, key: BmStr) -> Option<&'a BmJson> {
    if json.is_null() {
        return None;
    }
    let kb = key.as_bytes();
    let entries: &[(BmStr, BmJson)] = match unsafe { &*json } {
        BmJson::ArenaObject { ptr, len } => {
            if *len == 0 || ptr.is_null() {
                return None;
            }
            unsafe { std::slice::from_raw_parts(*ptr, *len as usize) }
        }
        BmJson::Object(entries) => entries.as_slice(),
        _ => return None,
    };
    for (k, v) in entries {
        if fast_bytes_eq(k.as_bytes(), kb) {
            return Some(v);
        }
    }
    None
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_get_field(json: *const BmJson, key: BmStr) -> *const BmJson {
    match unsafe { find_json_field(json, key) } {
        Some(v) => v as *const BmJson,
        None => ptr::null(),
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_get_str(
    json: *const BmJson,
    key: BmStr,
    out_val: *mut BmStr,
) -> bool {
    let Some(v) = (unsafe { find_json_field(json, key) }) else {
        return false;
    };
    match v {
        BmJson::ArenaStr(s) | BmJson::Str(s) => {
            if !out_val.is_null() {
                unsafe {
                    *out_val = if bm_arc_is_sentinel(s.arc) {
                        *s
                    } else {
                        bm_str_retain(*s)
                    };
                }
            }
            true
        }
        _ => false,
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_get_i64(
    json: *const BmJson,
    key: BmStr,
    out_val: *mut i64,
) -> bool {
    let Some(v) = (unsafe { find_json_field(json, key) }) else {
        return false;
    };
    let n = match v {
        BmJson::Int(i) => *i,
        BmJson::Uint(u) => match i64::try_from(*u) {
            Ok(i) => i,
            Err(_) => return false,
        },
        _ => return false,
    };
    if !out_val.is_null() {
        unsafe { *out_val = n };
    }
    true
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_get_f64(
    json: *const BmJson,
    key: BmStr,
    out_val: *mut f64,
) -> bool {
    let Some(v) = (unsafe { find_json_field(json, key) }) else {
        return false;
    };
    let n = match v {
        BmJson::Int(i) => *i as f64,
        BmJson::Uint(u) => *u as f64,
        BmJson::Float(f) => *f,
        _ => return false,
    };
    if !out_val.is_null() {
        unsafe { *out_val = n };
    }
    true
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_get_bool(
    json: *const BmJson,
    key: BmStr,
    out_val: *mut bool,
) -> bool {
    let Some(v) = (unsafe { find_json_field(json, key) }) else {
        return false;
    };
    match v {
        BmJson::Bool(b) => {
            if !out_val.is_null() {
                unsafe { *out_val = *b };
            }
            true
        }
        _ => false,
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_as_str(json: *const BmJson, out_val: *mut BmStr) -> bool {
    if json.is_null() {
        return false;
    }
    match unsafe { &*json } {
        BmJson::ArenaStr(s) | BmJson::Str(s) => {
            if !out_val.is_null() {
                unsafe {
                    *out_val = if bm_arc_is_sentinel(s.arc) {
                        *s
                    } else {
                        bm_str_retain(*s)
                    };
                }
            }
            true
        }
        _ => false,
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_as_i64(json: *const BmJson, out_val: *mut i64) -> bool {
    if json.is_null() {
        return false;
    }
    let v = match unsafe { &*json } {
        BmJson::Int(v) => *v,
        BmJson::Uint(v) => match i64::try_from(*v) {
            Ok(i) => i,
            Err(_) => return false,
        },
        _ => return false,
    };
    if !out_val.is_null() {
        unsafe { *out_val = v };
    }
    true
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_as_f64(json: *const BmJson, out_val: *mut f64) -> bool {
    if json.is_null() {
        return false;
    }
    let v = match unsafe { &*json } {
        BmJson::Int(v) => *v as f64,
        BmJson::Uint(v) => *v as f64,
        BmJson::Float(v) => *v,
        _ => return false,
    };
    if !out_val.is_null() {
        unsafe { *out_val = v };
    }
    true
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_as_bool(json: *const BmJson, out_val: *mut bool) -> bool {
    if json.is_null() {
        return false;
    }
    match unsafe { &*json } {
        BmJson::Bool(v) => {
            if !out_val.is_null() {
                unsafe { *out_val = *v };
            }
            true
        }
        _ => false,
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_as_decimal(json: *const BmJson, out_val: *mut BmDecimal) -> bool {
    if json.is_null() {
        return false;
    }
    let dec = match unsafe { &*json } {
        BmJson::Str(s) | BmJson::ArenaStr(s) => std::str::from_utf8(s.as_bytes())
            .ok()
            .and_then(|t| Decimal::from_str(t.trim()).ok()),
        BmJson::Int(v) => Some(Decimal::from(*v)),
        BmJson::Uint(v) => Some(Decimal::from(*v)),
        BmJson::Float(f) => Decimal::from_str(&f.to_string()).ok(),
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
    match unsafe { &*json } {
        BmJson::Array(a) => a.len() as u64,
        BmJson::ArenaArray { len, .. } => *len as u64,
        BmJson::Object(o) => o.len() as u64,
        BmJson::ArenaObject { len, .. } => *len as u64,
        BmJson::Str(s) | BmJson::ArenaStr(s) => s.len,
        _ => 0,
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_at(json: *const BmJson, idx: u64) -> *const BmJson {
    if json.is_null() {
        return ptr::null();
    }
    match unsafe { &*json } {
        BmJson::Array(a) => a
            .get(idx as usize)
            .map(|v| v as *const BmJson)
            .unwrap_or(ptr::null()),
        BmJson::ArenaArray { ptr, len } => {
            if (idx as usize) < (*len as usize) && !ptr.is_null() {
                unsafe { ptr.add(idx as usize) as *const BmJson }
            } else {
                ptr::null()
            }
        }
        _ => ptr::null(),
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_kind(json: *const BmJson) -> BmJsonKind {
    if json.is_null() {
        return BmJsonKind::Null;
    }
    match unsafe { &*json } {
        BmJson::Null => BmJsonKind::Null,
        BmJson::Bool(_) => BmJsonKind::Bool,
        BmJson::Int(_) | BmJson::Uint(_) => BmJsonKind::Int,
        BmJson::Float(_) => BmJsonKind::Float,
        BmJson::Str(_) | BmJson::ArenaStr(_) => BmJsonKind::String,
        BmJson::Array(_) | BmJson::ArenaArray { .. } => BmJsonKind::Array,
        BmJson::Object(_) | BmJson::ArenaObject { .. } => BmJsonKind::Object,
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_free(json: *mut BmJson) {
    if !json.is_null() {
        if json_scope_is_arena_ptr(json) {
            return;
        }
        json_scope_untrack_heap(json);
        unsafe { drop(Box::from_raw(json)) };
    }
}

#[no_mangle]
pub extern "C" fn bm_json_obj_new() -> *mut BmJson {
    let ptr = Box::into_raw(Box::new(BmJson::Object(Vec::new())));
    json_scope_track_heap(ptr);
    ptr
}

fn obj_set_entry(obj: *mut BmJson, key: BmStr, val: BmJson) {
    if obj.is_null() {
        drop(val);
        return;
    }
    if let BmJson::Object(entries) = unsafe { &mut *obj } {
        let kb = key.as_bytes();
        if let Some((_, existing_val)) = entries
            .iter_mut()
            .find(|(k, _)| fast_bytes_eq(k.as_bytes(), kb))
        {
            *existing_val = val;
        } else {
            entries.push((bm_str_retain(key), val));
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_obj_set_str(obj: *mut BmJson, key: BmStr, val: BmStr) {
    obj_set_entry(obj, key, BmJson::Str(bm_str_retain(val)));
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_obj_set_i64(obj: *mut BmJson, key: BmStr, val: i64) {
    obj_set_entry(obj, key, BmJson::Int(val));
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_obj_set_f64(obj: *mut BmJson, key: BmStr, val: f64) {
    let jval = if val.is_finite() {
        BmJson::Float(val)
    } else {
        BmJson::Null
    };
    obj_set_entry(obj, key, jval);
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_obj_set_bool(obj: *mut BmJson, key: BmStr, val: bool) {
    obj_set_entry(obj, key, BmJson::Bool(val));
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_obj_set_null(obj: *mut BmJson, key: BmStr) {
    obj_set_entry(obj, key, BmJson::Null);
}

fn take_owned_json_val(val: *mut BmJson) -> BmJson {
    if val.is_null() {
        return BmJson::Null;
    }
    if json_scope_is_arena_ptr(val) {
        return unsafe { (*val).deep_clone_to_heap() };
    }
    json_scope_untrack_heap(val);
    unsafe { *Box::from_raw(val) }
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_obj_set_json(obj: *mut BmJson, key: BmStr, val: *mut BmJson) {
    let owned_val = take_owned_json_val(val);
    obj_set_entry(obj, key, owned_val);
}

#[no_mangle]
pub extern "C" fn bm_json_arr_new() -> *mut BmJson {
    let ptr = Box::into_raw(Box::new(BmJson::Array(Vec::new())));
    json_scope_track_heap(ptr);
    ptr
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_arr_push(arr: *mut BmJson, val: *mut BmJson) {
    let owned_val = take_owned_json_val(val);
    if arr.is_null() {
        return;
    }
    if let BmJson::Array(vec) = unsafe { &mut *arr } {
        vec.push(owned_val);
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_json_obj_keys(json: *const BmJson) -> *mut BmList {
    let mut list = bm_list_new(std::mem::size_of::<BmStr>());
    if json.is_null() {
        return list;
    }
    let entries: &[(BmStr, BmJson)] = match unsafe { &*json } {
        BmJson::Object(entries) => entries.as_slice(),
        BmJson::ArenaObject { ptr, len } if *len > 0 && !ptr.is_null() => unsafe {
            std::slice::from_raw_parts(*ptr, *len as usize)
        },
        _ => return list,
    };
    let mut keys: Vec<&BmStr> = entries.iter().map(|(k, _)| k).collect();
    keys.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    for k in keys {
        let s = bm_str_retain(*k);
        unsafe { bm_list_push(&mut list, (&s as *const BmStr) as *const c_void) };
    }
    list
}

// ============================================================================
// Streaming Typed JSON Scanner (Zero-DOM RFC 8259)
// ============================================================================

#[repr(C)]
pub struct BmJsonScan {
    pub ptr: *const u8,
    pub len: u64,
    pub pos: u64,
    pub arc: *mut c_void,
    pub zc_refs: u64,
    pub flags: u64,
    pub err: BmStr,
}

impl<'a> Parser<'a> {
    fn skip_string(&mut self) -> Result<(), &'static str> {
        if self.peek() != Some(b'"') {
            return Err("expected '\"'");
        }
        self.pos += 1;
        let bytes = self.bytes;
        loop {
            self.pos = scan_json_str_fast(bytes, self.pos);
            if self.pos >= bytes.len() {
                return Err("unterminated JSON string");
            }
            let b = bytes[self.pos];
            if b == b'"' {
                self.pos += 1;
                return Ok(());
            }
            if b < 0x20 {
                return Err("unescaped control character in JSON string");
            }
            // Escape sequence
            self.pos += 1;
            if self.pos >= bytes.len() {
                return Err("unterminated escape sequence in JSON string");
            }
            let esc = bytes[self.pos];
            self.pos += 1;
            match esc {
                b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => {}
                b'u' => {
                    let code = self.parse_hex4()?;
                    if (0xD800..=0xDBFF).contains(&code) {
                        if self.pos + 2 > bytes.len()
                            || bytes[self.pos] != b'\\'
                            || bytes[self.pos + 1] != b'u'
                        {
                            return Err("unpaired high surrogate in JSON string");
                        }
                        self.pos += 2;
                        let low = self.parse_hex4()?;
                        if !(0xDC00..=0xDFFF).contains(&low) {
                            return Err("invalid low surrogate in JSON string");
                        }
                    } else if (0xDC00..=0xDFFF).contains(&code) {
                        return Err("lone low surrogate in JSON string");
                    }
                }
                _ => return Err("invalid escape sequence in JSON string"),
            }
        }
    }

    fn skip_number(&mut self) -> Result<(), &'static str> {
        let _ = self.parse_number()?;
        Ok(())
    }

    fn skip_value(&mut self) -> Result<(), &'static str> {
        self.skip_ws();
        let Some(b) = self.peek() else {
            return Err("unexpected EOF while parsing JSON value");
        };
        match b {
            b'n' => {
                if self.bytes[self.pos..].starts_with(b"null") {
                    self.pos += 4;
                    Ok(())
                } else {
                    Err("invalid JSON literal")
                }
            }
            b't' => {
                if self.bytes[self.pos..].starts_with(b"true") {
                    self.pos += 4;
                    Ok(())
                } else {
                    Err("invalid JSON literal")
                }
            }
            b'f' => {
                if self.bytes[self.pos..].starts_with(b"false") {
                    self.pos += 5;
                    Ok(())
                } else {
                    Err("invalid JSON literal")
                }
            }
            b'"' => self.skip_string(),
            b'-' | b'0'..=b'9' => self.skip_number(),
            b'[' => {
                if self.depth >= MAX_JSON_DEPTH {
                    return Err("JSON nesting depth exceeded");
                }
                self.depth += 1;
                self.pos += 1;
                self.skip_ws();
                if self.peek() == Some(b']') {
                    self.pos += 1;
                    self.depth -= 1;
                    return Ok(());
                }
                loop {
                    self.skip_value()?;
                    self.skip_ws();
                    match self.peek() {
                        Some(b',') => self.pos += 1,
                        Some(b']') => {
                            self.pos += 1;
                            self.depth -= 1;
                            return Ok(());
                        }
                        _ => {
                            self.depth -= 1;
                            return Err("expected ',' or ']' in JSON array");
                        }
                    }
                }
            }
            b'{' => {
                if self.depth >= MAX_JSON_DEPTH {
                    return Err("JSON nesting depth exceeded");
                }
                self.depth += 1;
                self.pos += 1;
                self.skip_ws();
                if self.peek() == Some(b'}') {
                    self.pos += 1;
                    self.depth -= 1;
                    return Ok(());
                }
                loop {
                    self.skip_ws();
                    self.skip_string()?;
                    self.skip_ws();
                    if self.peek() != Some(b':') {
                        self.depth -= 1;
                        return Err("expected ':' after object key");
                    }
                    self.pos += 1;
                    self.skip_value()?;
                    self.skip_ws();
                    match self.peek() {
                        Some(b',') => self.pos += 1,
                        Some(b'}') => {
                            self.pos += 1;
                            self.depth -= 1;
                            return Ok(());
                        }
                        _ => {
                            self.depth -= 1;
                            return Err("expected ',' or '}' in JSON object");
                        }
                    }
                }
            }
            _ => Err("unexpected character in JSON"),
        }
    }
}

#[inline(always)]
unsafe fn jscan_set_err(sc: *mut BmJsonScan, msg: &str) -> bool {
    if !sc.is_null() {
        unsafe { (*sc).err = BmStr::from_rust_str(msg) };
    }
    false
}

#[inline(always)]
unsafe fn jscan_bytes<'a>(sc: *const BmJsonScan) -> &'a [u8] {
    let s = unsafe { &*sc };
    if s.ptr.is_null() || s.len == 0 {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(s.ptr, s.len as usize) }
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_jscan_init_obj_slow(sc: *mut BmJsonScan, raw: BmStr) -> bool {
    if sc.is_null() {
        return false;
    }
    let bytes = raw.as_bytes();
    unsafe {
        (*sc).ptr = raw.ptr;
        (*sc).len = raw.len;
        (*sc).pos = 0;
        (*sc).arc = raw.arc;
        (*sc).zc_refs = 0;
        (*sc).flags = 0;
        (*sc).err = BmStr::empty();
    }
    if !is_valid_utf8_fast(bytes) {
        return unsafe { jscan_set_err(sc, "invalid UTF-8 in JSON input") };
    }
    let mut pos = 0usize;
    while pos < bytes.len() && matches!(bytes[pos], b' ' | b'\t' | b'\r' | b'\n') {
        pos += 1;
    }
    if pos >= bytes.len() || bytes[pos] != b'{' {
        return unsafe { jscan_set_err(sc, "expected JSON object") };
    }
    pos += 1;
    while pos < bytes.len() && matches!(bytes[pos], b' ' | b'\t' | b'\r' | b'\n') {
        pos += 1;
    }
    unsafe { (*sc).pos = pos as u64 };
    true
}

#[no_mangle]
pub unsafe extern "C" fn bm_jscan_key_slow(sc: *mut BmJsonScan, out_key: *mut BmStr) -> bool {
    if sc.is_null() {
        return false;
    }
    let bytes = unsafe { jscan_bytes(sc) };
    let mut parser = Parser {
        bytes,
        pos: unsafe { (*sc).pos as usize },
        zc_arc: ptr::null_mut(),
        zc_count: 0,
        depth: 0,
        arena: None,
    };
    let key = match parser.parse_string() {
        Ok(k) => k,
        Err(msg) => return unsafe { jscan_set_err(sc, msg) },
    };
    parser.skip_ws();
    if parser.peek() != Some(b':') {
        if !key.arc.is_null() {
            bm_str_release(key);
        }
        return unsafe { jscan_set_err(sc, "expected ':' after object key") };
    }
    parser.pos += 1;
    parser.skip_ws();
    unsafe { (*sc).pos = parser.pos as u64 };
    if !out_key.is_null() {
        unsafe { *out_key = key };
    } else if !key.arc.is_null() {
        bm_str_release(key);
    }
    true
}

#[no_mangle]
pub unsafe extern "C" fn bm_jscan_str_slow(sc: *mut BmJsonScan, out_val: *mut BmStr) -> bool {
    if sc.is_null() {
        return false;
    }
    let bytes = unsafe { jscan_bytes(sc) };
    let sc_arc = unsafe { (*sc).arc };
    let mut parser = Parser {
        bytes,
        pos: unsafe { (*sc).pos as usize },
        zc_arc: sc_arc,
        zc_count: 0,
        depth: 0,
        arena: None,
    };
    let s = match parser.parse_string() {
        Ok(v) => v,
        Err(msg) => return unsafe { jscan_set_err(sc, msg) },
    };
    unsafe { (*sc).pos = parser.pos as u64 };
    if !out_val.is_null() {
        let prev_shared = !sc_arc.is_null() && unsafe { (*out_val).arc } == sc_arc;
        if parser.zc_count > 0 && !prev_shared {
            unsafe { (*sc).zc_refs += 1 };
        }
        unsafe { *out_val = s };
    }
    true
}

#[no_mangle]
pub unsafe extern "C" fn bm_jscan_i64_slow(sc: *mut BmJsonScan, out_val: *mut i64) -> bool {
    if sc.is_null() {
        return false;
    }
    let bytes = unsafe { jscan_bytes(sc) };
    let mut parser = Parser {
        bytes,
        pos: unsafe { (*sc).pos as usize },
        zc_arc: ptr::null_mut(),
        zc_count: 0,
        depth: 0,
        arena: None,
    };
    match parser.parse_number() {
        Ok(BmJson::Int(v)) => {
            unsafe { (*sc).pos = parser.pos as u64 };
            if !out_val.is_null() {
                unsafe { *out_val = v };
            }
            true
        }
        Ok(BmJson::Uint(u)) => match i64::try_from(u) {
            Ok(v) => {
                unsafe { (*sc).pos = parser.pos as u64 };
                if !out_val.is_null() {
                    unsafe { *out_val = v };
                }
                true
            }
            Err(_) => unsafe { jscan_set_err(sc, "integer overflow in JSON") },
        },
        Ok(_) => unsafe { jscan_set_err(sc, "expected JSON integer") },
        Err(msg) => unsafe { jscan_set_err(sc, msg) },
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_jscan_f64(sc: *mut BmJsonScan, out_val: *mut f64) -> bool {
    if sc.is_null() {
        return false;
    }
    let bytes = unsafe { jscan_bytes(sc) };
    let mut parser = Parser {
        bytes,
        pos: unsafe { (*sc).pos as usize },
        zc_arc: ptr::null_mut(),
        zc_count: 0,
        depth: 0,
        arena: None,
    };
    let v = match parser.parse_number() {
        Ok(BmJson::Int(i)) => i as f64,
        Ok(BmJson::Uint(u)) => u as f64,
        Ok(BmJson::Float(f)) => f,
        Ok(_) => return unsafe { jscan_set_err(sc, "expected JSON number") },
        Err(msg) => return unsafe { jscan_set_err(sc, msg) },
    };
    unsafe { (*sc).pos = parser.pos as u64 };
    if !out_val.is_null() {
        unsafe { *out_val = v };
    }
    true
}

#[no_mangle]
pub unsafe extern "C" fn bm_jscan_bool_slow(sc: *mut BmJsonScan, out_val: *mut bool) -> bool {
    if sc.is_null() {
        return false;
    }
    let bytes = unsafe { jscan_bytes(sc) };
    let pos = unsafe { (*sc).pos as usize };
    if pos < bytes.len() {
        if bytes[pos..].starts_with(b"true") {
            unsafe { (*sc).pos = (pos + 4) as u64 };
            if !out_val.is_null() {
                unsafe { *out_val = true };
            }
            return true;
        }
        if bytes[pos..].starts_with(b"false") {
            unsafe { (*sc).pos = (pos + 5) as u64 };
            if !out_val.is_null() {
                unsafe { *out_val = false };
            }
            return true;
        }
    }
    unsafe { jscan_set_err(sc, "expected JSON boolean") }
}

#[no_mangle]
pub unsafe extern "C" fn bm_jscan_skip(sc: *mut BmJsonScan) -> bool {
    if sc.is_null() {
        return false;
    }
    let bytes = unsafe { jscan_bytes(sc) };
    let mut parser = Parser {
        bytes,
        pos: unsafe { (*sc).pos as usize },
        zc_arc: ptr::null_mut(),
        zc_count: 0,
        depth: 1,
        arena: None,
    };
    match parser.skip_value() {
        Ok(()) => {
            unsafe { (*sc).pos = parser.pos as u64 };
            true
        }
        Err(msg) => unsafe { jscan_set_err(sc, msg) },
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_jscan_fail(sc: *mut BmJsonScan, msg: BmStr) -> bool {
    if !sc.is_null() {
        unsafe { (*sc).err = msg };
    }
    false
}

#[allow(dead_code)]
fn _unused_c_char_marker(_: *const c_char) {}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types_rt::*;
    use std::ffi::CStr;

    fn owned(s: &str) -> BmStr {
        BmStr::from_rust_str(s)
    }

    fn as_string(s: BmStr) -> String {
        s.to_owned_string()
    }

    #[test]
    fn json_parity_with_serde_json() {
        let samples = [
            "null",
            "true",
            "false",
            "0",
            "-0",
            "-0.0",
            "42",
            "100.0",
            "19.99",
            "-9223372036854775808",
            "9223372036854775807",
            "18446744073709551615",
            r#""hello\nworld\t\"\\\/\b\f\u0001\u001f""#,
            r#""\uD83E\uDD80""#,
            r#"{"z":1,"a":[true,false,null,{"k":"v"}],"m":100.0}"#,
            r#"{"dup":"first","other":2,"dup":"second"}"#,
            r#"{"\u0061":"escaped_a","a":"final_a"}"#,
        ];

        // Test both heap mode (depth == 0) and scoped bump-slab arena mode (depth > 0).
        for scoped in [false, true] {
            let mark = if scoped { bm_json_scope_mark() } else { 0 };
            for sample in samples {
                let input = owned(sample);
                let mut err = BmStr::empty();
                let parsed = unsafe { bm_json_parse(input, &mut err) };
                assert!(
                    !parsed.is_null(),
                    "failed to parse (scoped={}) {}: {}",
                    scoped,
                    sample,
                    as_string(err)
                );
                let out = unsafe { bm_json_stringify(parsed) };
                let serde_val: serde_json::Value = serde_json::from_str(sample).unwrap();
                let expected = serde_json::to_string(&serde_val).unwrap();
                assert_eq!(as_string(out), expected, "mismatch for {}", sample);
                bm_str_release(out);
                unsafe { bm_json_free(parsed) };
                bm_str_release(input);
            }
            if scoped {
                bm_json_scope_release(mark);
            }
        }
    }

    #[test]
    fn json_int_vs_float_and_zero_copy() {
        let input = owned(r#"{"i":100,"f":100.0,"u":18446744073709551615,"s":"zerocopy"}"#);
        let mut err = BmStr::empty();
        let parsed = unsafe { bm_json_parse(input, &mut err) };
        assert!(!parsed.is_null());

        let fi = unsafe { bm_json_get_field(parsed, owned("i")) };
        let ff = unsafe { bm_json_get_field(parsed, owned("f")) };
        let fu = unsafe { bm_json_get_field(parsed, owned("u")) };
        let fs = unsafe { bm_json_get_field(parsed, owned("s")) };
        unsafe {
            assert_eq!(bm_json_kind(fi), BmJsonKind::Int);
            assert_eq!(bm_json_kind(ff), BmJsonKind::Float);
            assert_eq!(bm_json_kind(fu), BmJsonKind::Int);
            let mut iv = 0i64;
            let mut fv = 0.0f64;
            assert!(bm_json_as_i64(fi, &mut iv));
            assert_eq!(iv, 100);
            assert!(bm_json_as_f64(fi, &mut fv));
            assert_eq!(fv, 100.0);

            assert!(!bm_json_as_i64(ff, &mut iv));
            assert!(bm_json_as_f64(ff, &mut fv));
            assert_eq!(fv, 100.0);

            assert!(!bm_json_as_i64(fu, &mut iv));
            assert!(bm_json_as_f64(fu, &mut fv));

            let mut s = BmStr::empty();
            assert!(bm_json_as_str(fs, &mut s));
            assert_eq!(as_string(s), "zerocopy");
            assert_eq!(s.arc, input.arc, "unescaped string should share input arc");
            bm_str_release(s);

            bm_json_free(parsed);
        }
        bm_str_release(input);
    }

    #[test]
    fn json_rfc8259_rejections() {
        let bad_cases = [
            "",
            "   ",
            "01",
            "-01",
            "00",
            "+1",
            "1.",
            "-.5",
            ".5",
            "1e",
            "1e+",
            "1e-",
            "1e9999",
            "NaN",
            "Infinity",
            "-Infinity",
            "[1,]",
            r#"{"a":1,}"#,
            r#"{a:1}"#,
            r#"{"a":1} trailing"#,
            "\"raw\nnewline\"",
            "\"raw\x01ctrl\"",
            "\"1234567\x1f\"",
            "\"12345678\x07ok\"",
            r#""\x41""#,
            r#""\uD800""#,
            r#""\uDC00""#,
            r#""\uD800\u0041""#,
            r#"{"a":"zc","a":1"#,
            r#"{"a":"zc","b":[bad"#,
        ];

        for scoped in [false, true] {
            let mark = if scoped { bm_json_scope_mark() } else { 0 };
            for bad in bad_cases {
                let input = owned(bad);
                let mut err = BmStr::empty();
                let parsed = unsafe { bm_json_parse(input, &mut err) };
                assert!(parsed.is_null(), "expected rejection for {:?}", bad);
                assert!(!as_string(err).is_empty());
                bm_str_release(err);
                bm_str_release(input);
            }
            if scoped {
                bm_json_scope_release(mark);
            }
        }

        // Deep nesting limit (> 128) must fail cleanly without stack overflow.
        let deep = "[".repeat(200) + &"]".repeat(200);
        let input = owned(&deep);
        let mut err = BmStr::empty();
        let parsed = unsafe { bm_json_parse(input, &mut err) };
        assert!(parsed.is_null());
        bm_str_release(err);
        bm_str_release(input);
    }

    #[test]
    fn json_duplicate_key_overwrite_and_scope_reclamation() {
        let mark = bm_json_scope_mark();
        let mut err = BmStr::empty();
        // Unfreed arena root reclaimed by scope release, while extracted string survives.
        let src = owned(r#"{"a":"survives_scope","esc":"line\n2","b":[1,2,3]}"#);
        let leak_me = unsafe { bm_json_parse(src, &mut err) };
        assert!(!leak_me.is_null());
        let mut extracted = BmStr::empty();
        let mut extracted_esc = BmStr::empty();
        unsafe {
            assert!(bm_json_as_str(bm_json_get_field(leak_me, owned("a")), &mut extracted));
            assert!(bm_json_as_str(bm_json_get_field(leak_me, owned("esc")), &mut extracted_esc));
        }
        bm_str_release(src);

        // Explicitly freed arena root must be a safe no-op.
        let freed = unsafe { bm_json_parse(owned(r#"{"ok":true}"#), &mut err) };
        assert!(!freed.is_null());
        unsafe { bm_json_free(freed) };

        // Transferring arena child into heap parent must deep-clone safely.
        let parent = bm_json_obj_new();
        let arr = bm_json_arr_new();
        let item = bm_json_obj_new();
        unsafe {
            bm_json_obj_set_str(item, owned("k"), owned("v"));
            bm_json_obj_set_str(item, owned("k"), owned("v2"));
            bm_json_arr_push(arr, item);
            bm_json_arr_push(arr, leak_me);
            bm_json_obj_set_json(parent, owned("items"), arr);
            let out = bm_json_stringify(parent);
            assert_eq!(
                as_string(out),
                r#"{"items":[{"k":"v2"},{"a":"survives_scope","b":[1,2,3],"esc":"line\n2"}]}"#
            );
            bm_str_release(out);
            bm_json_free(parent);
        }
        bm_json_scope_release(mark);

        // Extracted strings remain valid after scope release!
        assert_eq!(as_string(extracted), "survives_scope");
        assert_eq!(as_string(extracted_esc), "line\n2");
        bm_str_release(extracted);
        bm_str_release(extracted_esc);

        // Verify duplicate-key zc overwrite keeps refcount balanced.
        let s = owned(r#"{"k":"keep_arc_alive","k":42,"z":"final"}"#);
        let p = unsafe { bm_json_parse(s, &mut err) };
        assert!(!p.is_null());
        unsafe {
            let mut iv = 0i64;
            assert!(bm_json_as_i64(bm_json_get_field(p, owned("k")), &mut iv));
            assert_eq!(iv, 42);
            bm_json_free(p);
        }
        bm_str_release(s);
    }

    #[test]
    fn strbuf_json_and_new_helpers() {
        unsafe {
            let sb = bm_strbuf_with_cap(16);
            bm_strbuf_push_cstr(sb, CStr::from_bytes_with_nul(b"{\0").unwrap().as_ptr());
            bm_strbuf_push_json_str(sb, owned("a\nb\"\\"));
            bm_strbuf_push_cstr(sb, CStr::from_bytes_with_nul(b":\0").unwrap().as_ptr());
            bm_strbuf_push_i64(sb, i64::MIN);
            bm_strbuf_push_cstr(sb, CStr::from_bytes_with_nul(b",\"b\":\0").unwrap().as_ptr());
            bm_strbuf_push_bool(sb, true);
            bm_strbuf_push_cstr(sb, CStr::from_bytes_with_nul(b",\"f\":\0").unwrap().as_ptr());
            bm_strbuf_push_f64(sb, 2.5);
            bm_strbuf_push_char(sb, '}' as u32);
            let out = bm_strbuf_finish(sb);
            assert_eq!(
                as_string(out),
                r#"{"a\nb\"\\":-9223372036854775808,"b":true,"f":2.5}"#
            );
            bm_str_release(out);
            bm_strbuf_free(sb);
        }
        assert!(bm_instant_unix_ms() > 0);
        assert!(bm_instant_unix_sec() > 0);
    }

    #[test]
    fn json_fused_getters_and_streaming_scanner() {
        let input = owned(r#"{"s":"hello","i":42,"f":3.5,"b":true,"bad_i":100.0}"#);
        let mut err = BmStr::empty();
        let parsed = unsafe { bm_json_parse(input, &mut err) };
        assert!(!parsed.is_null());
        unsafe {
            let mut sv = BmStr::empty();
            let mut iv = 0i64;
            let mut fv = 0.0f64;
            let mut bv = false;
            assert!(bm_json_get_str(parsed, owned("s"), &mut sv));
            assert_eq!(as_string(sv), "hello");
            bm_str_release(sv);
            assert!(bm_json_get_i64(parsed, owned("i"), &mut iv));
            assert_eq!(iv, 42);
            assert!(!bm_json_get_i64(parsed, owned("bad_i"), &mut iv));
            assert!(bm_json_get_f64(parsed, owned("f"), &mut fv));
            assert_eq!(fv, 3.5);
            assert!(bm_json_get_bool(parsed, owned("b"), &mut bv));
            assert!(bv);
            assert!(!bm_json_get_str(parsed, owned("missing"), &mut sv));
            bm_json_free(parsed);
        }
        bm_str_release(input);

        // Streaming scanner slow paths: escaped key, escaped string, nested skip, strict i64, f64.
        let sraw = owned(r#"{"\u0061":"line\n1","n":9223372036854775807,"x":{"k":[1,true,null,"ok\u0021"]},"f":1.25}"#);
        let mut sc = BmJsonScan {
            ptr: ptr::null(),
            len: 0,
            pos: 0,
            arc: ptr::null_mut(),
            zc_refs: 0,
            flags: 0,
            err: BmStr::empty(),
        };
        unsafe {
            assert!(bm_jscan_init_obj_slow(&mut sc, sraw));
            let mut k = BmStr::empty();
            assert!(bm_jscan_key_slow(&mut sc, &mut k));
            assert_eq!(as_string(k), "a");
            bm_str_release(k);
            let mut v = BmStr::empty();
            assert!(bm_jscan_str_slow(&mut sc, &mut v));
            assert_eq!(as_string(v), "line\n1");
            bm_str_release(v);
            assert_eq!((sc.ptr.add(sc.pos as usize)).read(), b',');
            sc.pos += 1;
            assert!(bm_jscan_key_slow(&mut sc, &mut k));
            assert_eq!(as_string(k), "n");
            let mut iv = 0i64;
            assert!(bm_jscan_i64_slow(&mut sc, &mut iv));
            assert_eq!(iv, i64::MAX);
            assert_eq!((sc.ptr.add(sc.pos as usize)).read(), b',');
            sc.pos += 1;
            assert!(bm_jscan_key_slow(&mut sc, &mut k));
            assert_eq!(as_string(k), "x");
            assert!(bm_jscan_skip(&mut sc));
            assert_eq!((sc.ptr.add(sc.pos as usize)).read(), b',');
            sc.pos += 1;
            assert!(bm_jscan_key_slow(&mut sc, &mut k));
            assert_eq!(as_string(k), "f");
            let mut fv = 0.0f64;
            assert!(bm_jscan_f64(&mut sc, &mut fv));
            assert_eq!(fv, 1.25);
            assert_eq!((sc.ptr.add(sc.pos as usize)).read(), b'}');
        }
        bm_str_release(sraw);

        // Strict integer rejection of 100.0 and -0 and deep nesting rejection on skip.
        for bad_num in ["100.0", "-0", "01", "true", "9223372036854775808"] {
            let raw = owned(bad_num);
            let mut sc = BmJsonScan {
                ptr: raw.ptr,
                len: raw.len,
                pos: 0,
                arc: raw.arc,
                zc_refs: 0,
                flags: 0,
                err: BmStr::empty(),
            };
            let mut iv = 0i64;
            unsafe {
                assert!(!bm_jscan_i64_slow(&mut sc, &mut iv), "must reject {:?}", bad_num);
                bm_str_release(sc.err);
            }
            bm_str_release(raw);
        }
        let deep = "[".repeat(160) + &"]".repeat(160);
        let draw = owned(&deep);
        let mut sc = BmJsonScan {
            ptr: draw.ptr,
            len: draw.len,
            pos: 0,
            arc: draw.arc,
            zc_refs: 0,
            flags: 0,
            err: BmStr::empty(),
        };
        unsafe {
            assert!(!bm_jscan_skip(&mut sc));
            bm_str_release(sc.err);
        }
        bm_str_release(draw);
    }
}
