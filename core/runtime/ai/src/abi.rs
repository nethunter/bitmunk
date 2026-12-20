use std::ffi::c_void;
use std::ptr;
use std::slice;

use indexmap::IndexMap;

use crate::types::{AnswerOutput, DecisionOutput, FieldSpec, TypeSpec, VariantSpec};

/// ABI mirror of `BmStr` in `core/include/bitmunk_core.h`.
#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct BmStr {
    pub ptr: *const u8,
    pub len: u64,
    pub arc: *mut c_void,
}

impl BmStr {
    pub const fn empty() -> Self {
        Self {
            ptr: ptr::null(),
            len: 0,
            arc: ptr::null_mut(),
        }
    }
}

/// Opaque ABI mirror of `BmMap` in `core/include/bitmunk_core.h`.
#[repr(C)]
pub struct BmMap {
    _private: [u8; 0],
}

/// ABI mirror of `BmTypeKind` in `core/include/bitmunk_core.h`.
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

/// ABI mirror of `BmFieldInfo` in `core/include/bitmunk_core.h`.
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

/// ABI mirror of `BmVariantInfo` in `core/include/bitmunk_core.h`.
#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct BmVariantInfo {
    pub name: BmStr,
    pub doc: BmStr,
    pub tag: u32,
    pub arity: u32,
    pub payload_types: *const BmStr,
}

/// ABI mirror of `BmTypeInfo` in `core/include/bitmunk_core.h`.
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

/// ABI mirror of `BmDecisionResult` in `include/bitmunk_ai.h`.
#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct BmDecisionResult {
    pub ok: bool,
    pub choice_idx: i32,
    pub confidence: f64,
    pub expected: f64,
    pub probs: *mut BmMap,
    pub route_review: bool,
    pub model_used: BmStr,
    pub err_msg: BmStr,
}

/// ABI mirror of `BmAnswerResult` in `include/bitmunk_ai.h`.
#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct BmAnswerResult {
    pub ok: bool,
    pub raw_text: BmStr,
    pub model_used: BmStr,
    pub err_msg: BmStr,
}

/// ABI mirror of `BmDecisionQuestion` in `include/bitmunk_ai.h`.
#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct BmDecisionQuestion {
    pub target_type: *const BmTypeInfo,
    pub question: BmStr,
    pub context: BmStr,
}

extern "C" {
    pub fn bm_str_from_bytes(ptr: *const u8, len: u64) -> BmStr;
    pub fn bm_str_retain(s: BmStr) -> BmStr;
    pub fn bm_str_release(s: BmStr);

    pub fn bm_map_new(val_size: usize) -> *mut BmMap;
    pub fn bm_map_len(map: *const BmMap) -> u64;
    pub fn bm_map_insert(map_ptr: *mut *mut BmMap, key: BmStr, val: *const c_void);
    pub fn bm_map_key_at(map: *const BmMap, idx: u64) -> BmStr;
    pub fn bm_map_val_at(map: *const BmMap, idx: u64, out_val: *mut c_void) -> bool;
    pub fn bm_map_release(map: *mut BmMap);
}

/// Convert a borrowed `BmStr` into an owned Rust `String`.
///
/// # Safety
/// If `s.len > 0`, `s.ptr` must point to at least `s.len` readable bytes.
pub unsafe fn bm_str_to_string(s: BmStr) -> String {
    if s.ptr.is_null() || s.len == 0 {
        return String::new();
    }
    let bytes = slice::from_raw_parts(s.ptr, s.len as usize);
    String::from_utf8_lossy(bytes).into_owned()
}

/// Allocate an owned `BmStr` via the Bitmunk runtime (`bm_str_from_bytes`).
pub fn string_to_bm_str(s: &str) -> BmStr {
    if s.is_empty() {
        return BmStr::empty();
    }
    unsafe { bm_str_from_bytes(s.as_ptr(), s.len() as u64) }
}

/// Build a `BmMap*` mapping `BmStr -> f64` from an `IndexMap<String, f64>`.
pub fn probs_to_bm_map(probs: &IndexMap<String, f64>) -> *mut BmMap {
    if probs.is_empty() {
        return ptr::null_mut();
    }
    unsafe {
        let mut map = bm_map_new(std::mem::size_of::<f64>());
        if map.is_null() {
            return ptr::null_mut();
        }
        for (k, v) in probs {
            let key = string_to_bm_str(k);
            let val: f64 = *v;
            bm_map_insert(&mut map, key, (&val as *const f64).cast::<c_void>());
            bm_str_release(key);
        }
        map
    }
}

/// Read a `BmMap*` of `BmStr -> f64` into an `IndexMap<String, f64>`.
///
/// # Safety
/// `map` must be null or a valid `BmMap*` whose value size is `sizeof(f64)`.
pub unsafe fn bm_map_to_probs(map: *const BmMap) -> IndexMap<String, f64> {
    let mut out = IndexMap::new();
    if map.is_null() {
        return out;
    }
    let len = bm_map_len(map);
    for i in 0..len {
        let key = bm_map_key_at(map, i);
        let key_str = bm_str_to_string(key);
        bm_str_release(key);
        let mut val: f64 = 0.0;
        if bm_map_val_at(map, i, (&mut val as *mut f64).cast::<c_void>()) {
            out.insert(key_str, val);
        }
    }
    out
}

/// Convert a C `BmTypeInfo*` into a pure Rust `TypeSpec`.
///
/// # Safety
/// `info` must be null or point to a valid `BmTypeInfo` with valid nested arrays.
pub unsafe fn type_info_to_spec(info: *const BmTypeInfo) -> TypeSpec {
    if info.is_null() {
        return TypeSpec::noul("bool");
    }
    let ti = &*info;
    let name = bm_str_to_string(ti.name);
    let mut fields = Vec::new();
    if !ti.fields.is_null() && ti.fields_len > 0 {
        for f in slice::from_raw_parts(ti.fields, ti.fields_len as usize) {
            fields.push(FieldSpec {
                name: bm_str_to_string(f.name),
                type_name: bm_str_to_string(f.type_name),
                doc: bm_str_to_string(f.doc),
                range: if f.has_range != 0 {
                    Some((f.range_min, f.range_max))
                } else {
                    None
                },
            });
        }
    }
    let mut variants = Vec::new();
    if !ti.variants.is_null() && ti.variants_len > 0 {
        for v in slice::from_raw_parts(ti.variants, ti.variants_len as usize) {
            variants.push(VariantSpec {
                name: bm_str_to_string(v.name),
                doc: bm_str_to_string(v.doc),
                tag: v.tag,
                arity: v.arity,
            });
        }
    }
    let raw_schema = bm_str_to_string(ti.json_schema);
    let json_schema = if raw_schema.trim().is_empty() {
        None
    } else {
        Some(raw_schema)
    };
    TypeSpec {
        name,
        is_primitive: ti.kind == BmTypeKind::Primitive,
        is_struct: ti.kind == BmTypeKind::Struct,
        is_enum: ti.kind == BmTypeKind::Enum,
        is_score: ti.kind == BmTypeKind::Score,
        fields,
        variants,
        score_range: if ti.has_score_range != 0 {
            Some((ti.score_min, ti.score_max))
        } else {
            None
        },
        json_schema,
    }
}

pub fn decision_output_to_c(out: DecisionOutput) -> BmDecisionResult {
    BmDecisionResult {
        ok: out.ok,
        choice_idx: out.choice_idx,
        confidence: out.confidence,
        expected: out.expected,
        probs: probs_to_bm_map(&out.probs),
        route_review: out.route_review,
        model_used: string_to_bm_str(&out.model_used),
        err_msg: string_to_bm_str(&out.err_msg),
    }
}

/// Borrow a `BmDecisionResult` into an owned pure Rust `DecisionOutput`.
///
/// # Safety
/// All pointers inside `res` must be null or valid.
pub unsafe fn decision_c_to_output(res: BmDecisionResult) -> DecisionOutput {
    DecisionOutput {
        ok: res.ok,
        choice_idx: res.choice_idx,
        confidence: res.confidence,
        expected: res.expected,
        probs: bm_map_to_probs(res.probs),
        route_review: res.route_review,
        model_used: bm_str_to_string(res.model_used),
        err_msg: bm_str_to_string(res.err_msg),
    }
}

pub fn answer_output_to_c(out: AnswerOutput) -> BmAnswerResult {
    BmAnswerResult {
        ok: out.ok,
        raw_text: string_to_bm_str(&out.raw_text),
        model_used: string_to_bm_str(&out.model_used),
        err_msg: string_to_bm_str(&out.err_msg),
    }
}

/// Borrow a `BmAnswerResult` into an owned pure Rust `AnswerOutput`.
///
/// # Safety
/// All pointers inside `res` must be null or valid.
pub unsafe fn answer_c_to_output(res: BmAnswerResult) -> AnswerOutput {
    AnswerOutput {
        ok: res.ok,
        raw_text: bm_str_to_string(res.raw_text),
        model_used: bm_str_to_string(res.model_used),
        err_msg: bm_str_to_string(res.err_msg),
    }
}

/// Release heap resources held by a `BmDecisionResult`.
///
/// # Safety
/// `res` must be null or point to a valid `BmDecisionResult`.
pub unsafe fn free_decision_result(res: *mut BmDecisionResult) {
    if res.is_null() {
        return;
    }
    let r = &mut *res;
    if !r.probs.is_null() {
        bm_map_release(r.probs);
        r.probs = ptr::null_mut();
    }
    bm_str_release(r.model_used);
    r.model_used = BmStr::empty();
    bm_str_release(r.err_msg);
    r.err_msg = BmStr::empty();
}

/// Release heap resources held by a `BmAnswerResult`.
///
/// # Safety
/// `res` must be null or point to a valid `BmAnswerResult`.
pub unsafe fn free_answer_result(res: *mut BmAnswerResult) {
    if res.is_null() {
        return;
    }
    let r = &mut *res;
    bm_str_release(r.raw_text);
    r.raw_text = BmStr::empty();
    bm_str_release(r.model_used);
    r.model_used = BmStr::empty();
    bm_str_release(r.err_msg);
    r.err_msg = BmStr::empty();
}

/// Minimal test-only runtime stubs so `cargo test -p bitmunk-ai` links and tests the C ABI
/// without pulling `bitmunk-runtime` into `libbitmunk_ai.a`.
#[cfg(test)]
mod test_rt_stubs {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TestArcStr {
        refs: AtomicUsize,
        _bytes: Vec<u8>,
    }

    struct TestMap {
        val_size: usize,
        entries: IndexMap<String, Vec<u8>>,
    }

    #[no_mangle]
    pub unsafe extern "C" fn bm_str_from_bytes(ptr: *const u8, len: u64) -> BmStr {
        if ptr.is_null() || len == 0 {
            return BmStr::empty();
        }
        let data = slice::from_raw_parts(ptr, len as usize).to_vec();
        let raw_ptr = data.as_ptr();
        let boxed = Box::new(TestArcStr {
            refs: AtomicUsize::new(1),
            _bytes: data,
        });
        let arc = Box::into_raw(boxed).cast::<c_void>();
        BmStr {
            ptr: raw_ptr,
            len,
            arc,
        }
    }

    #[no_mangle]
    pub unsafe extern "C" fn bm_str_retain(s: BmStr) -> BmStr {
        if !s.arc.is_null() {
            let inner = &*(s.arc as *const TestArcStr);
            inner.refs.fetch_add(1, Ordering::Relaxed);
        }
        s
    }

    #[no_mangle]
    pub unsafe extern "C" fn bm_str_release(s: BmStr) {
        if !s.arc.is_null() {
            let inner = &*(s.arc as *const TestArcStr);
            if inner.refs.fetch_sub(1, Ordering::AcqRel) == 1 {
                drop(Box::from_raw(s.arc as *mut TestArcStr));
            }
        }
    }

    #[no_mangle]
    pub extern "C" fn bm_map_new(val_size: usize) -> *mut BmMap {
        let m = Box::new(TestMap {
            val_size,
            entries: IndexMap::new(),
        });
        Box::into_raw(m).cast::<BmMap>()
    }

    #[no_mangle]
    pub unsafe extern "C" fn bm_map_len(map: *const BmMap) -> u64 {
        if map.is_null() {
            return 0;
        }
        (*(map.cast::<TestMap>())).entries.len() as u64
    }

    #[no_mangle]
    pub unsafe extern "C" fn bm_map_insert(
        map_ptr: *mut *mut BmMap,
        key: BmStr,
        val: *const c_void,
    ) {
        if map_ptr.is_null() || (*map_ptr).is_null() {
            return;
        }
        let m = &mut *((*map_ptr).cast::<TestMap>());
        let k = bm_str_to_string(key);
        let bytes = if val.is_null() || m.val_size == 0 {
            Vec::new()
        } else {
            slice::from_raw_parts(val.cast::<u8>(), m.val_size).to_vec()
        };
        m.entries.insert(k, bytes);
    }

    #[no_mangle]
    pub unsafe extern "C" fn bm_map_key_at(map: *const BmMap, idx: u64) -> BmStr {
        if map.is_null() {
            return BmStr::empty();
        }
        let m = &*(map.cast::<TestMap>());
        if let Some((k, _)) = m.entries.get_index(idx as usize) {
            BmStr {
                ptr: k.as_ptr(),
                len: k.len() as u64,
                arc: ptr::null_mut(),
            }
        } else {
            BmStr::empty()
        }
    }

    #[no_mangle]
    pub unsafe extern "C" fn bm_map_val_at(
        map: *const BmMap,
        idx: u64,
        out_val: *mut c_void,
    ) -> bool {
        if map.is_null() || out_val.is_null() {
            return false;
        }
        let m = &*(map.cast::<TestMap>());
        if let Some((_, v)) = m.entries.get_index(idx as usize) {
            if !v.is_empty() {
                ptr::copy_nonoverlapping(v.as_ptr(), out_val.cast::<u8>(), m.val_size);
            }
            true
        } else {
            false
        }
    }

    #[no_mangle]
    pub unsafe extern "C" fn bm_map_release(map: *mut BmMap) {
        if !map.is_null() {
            drop(Box::from_raw(map.cast::<TestMap>()));
        }
    }
}
