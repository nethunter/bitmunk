//! Thread-safe in-memory named ordered KV store for Bitmunk (`bm-core`).
//! Entries are ordered by `(score desc, key asc)` with zero-copy RequestArena
//! snapshot pinning and 256-stripe re-entrant per-key locks.

use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};
use std::ptr;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, RwLock};

use crate::types_rt::{
    arena_try_pin, bm_list_from_bm_strs, bm_list_new, fast_hash_bytes, BmList, BmStr,
    FxBuildHasher, PinnedItem,
};

struct TableSnapshot {
    keys: Box<[BmStr]>,
    vals: Box<[BmStr]>,
    _hold: Box<[Arc<[u8]>]>,
}

unsafe impl Send for TableSnapshot {}
unsafe impl Sync for TableSnapshot {}

struct CacheTable {
    version: i64,
    by_key: HashMap<Arc<[u8]>, (i64, Arc<[u8]>), FxBuildHasher>,
    ordered: BTreeMap<(Reverse<i64>, Arc<[u8]>), Arc<[u8]>>,
    snapshot: Option<Arc<TableSnapshot>>,
}

impl CacheTable {
    fn new() -> Self {
        Self {
            version: 0,
            by_key: HashMap::with_hasher(FxBuildHasher::default()),
            ordered: BTreeMap::new(),
            snapshot: None,
        }
    }

    fn build_snapshot(&mut self) -> Arc<TableSnapshot> {
        if let Some(ref snap) = self.snapshot {
            return Arc::clone(snap);
        }
        let n = self.ordered.len();
        let mut keys = Vec::with_capacity(n);
        let mut vals = Vec::with_capacity(n);
        let mut hold = Vec::with_capacity(n * 2);
        for ((_, k_arc), v_arc) in &self.ordered {
            if k_arc.is_empty() {
                keys.push(BmStr::empty());
            } else {
                keys.push(BmStr {
                    ptr: k_arc.as_ptr(),
                    len: k_arc.len() as u64,
                    arc: ptr::null_mut(),
                });
                hold.push(Arc::clone(k_arc));
            }
            if v_arc.is_empty() {
                vals.push(BmStr::empty());
            } else {
                vals.push(BmStr {
                    ptr: v_arc.as_ptr(),
                    len: v_arc.len() as u64,
                    arc: ptr::null_mut(),
                });
                hold.push(Arc::clone(v_arc));
            }
        }
        let snap = Arc::new(TableSnapshot {
            keys: keys.into_boxed_slice(),
            vals: vals.into_boxed_slice(),
            _hold: hold.into_boxed_slice(),
        });
        self.snapshot = Some(Arc::clone(&snap));
        snap
    }
}

type Registry = RwLock<HashMap<Box<[u8]>, Arc<RwLock<CacheTable>>, FxBuildHasher>>;

static REGISTRY: OnceLock<Registry> = OnceLock::new();
static STRIPES: OnceLock<[Mutex<()>; 256]> = OnceLock::new();

fn registry() -> &'static Registry {
    REGISTRY.get_or_init(|| RwLock::new(HashMap::with_hasher(FxBuildHasher::default())))
}

fn stripes() -> &'static [Mutex<()>; 256] {
    STRIPES.get_or_init(|| std::array::from_fn(|_| Mutex::new(())))
}

fn get_table(name: &[u8]) -> Arc<RwLock<CacheTable>> {
    let reg = registry();
    {
        let r = reg.read().unwrap_or_else(|e| e.into_inner());
        if let Some(t) = r.get(name) {
            return Arc::clone(t);
        }
    }
    let mut w = reg.write().unwrap_or_else(|e| e.into_inner());
    if let Some(t) = w.get(name) {
        return Arc::clone(t);
    }
    let t = Arc::new(RwLock::new(CacheTable::new()));
    w.insert(name.to_vec().into_boxed_slice(), Arc::clone(&t));
    t
}

#[inline(always)]
fn stripe_index(table: &[u8], key: &[u8]) -> usize {
    let ht = fast_hash_bytes(table);
    let hk = fast_hash_bytes(key);
    let mix = ht.rotate_left(17) ^ hk.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    ((mix ^ (mix >> 33)) as usize) & 255
}

thread_local! {
    static HELD_STRIPES: RefCell<Vec<(usize, usize, Option<MutexGuard<'static, ()>>)>> =
        const { RefCell::new(Vec::new()) };
}

pub fn cache_release_thread_locks() {
    HELD_STRIPES.with(|cell| {
        let mut held = cell.borrow_mut();
        while let Some((_, _, guard)) = held.pop() {
            drop(guard);
        }
    });
}

#[no_mangle]
pub extern "C" fn bm_cache_lock_key(table: BmStr, key: BmStr) -> i64 {
    let idx = stripe_index(table.as_bytes(), key.as_bytes());
    let already_held = HELD_STRIPES.with(|cell| {
        let mut held = cell.borrow_mut();
        for entry in held.iter_mut().rev() {
            if entry.0 == idx {
                entry.1 += 1;
                return true;
            }
        }
        false
    });
    if already_held {
        return idx as i64;
    }
    let guard = stripes()[idx].lock().unwrap_or_else(|e| e.into_inner());
    HELD_STRIPES.with(|cell| {
        cell.borrow_mut().push((idx, 1, Some(guard)));
    });
    idx as i64
}

#[no_mangle]
pub extern "C" fn bm_cache_unlock_key(token: i64) {
    if token < 0 || token >= 256 {
        return;
    }
    let idx = token as usize;
    let to_drop = HELD_STRIPES.with(|cell| {
        let mut held = cell.borrow_mut();
        for pos in (0..held.len()).rev() {
            if held[pos].0 == idx {
                if held[pos].1 > 1 {
                    held[pos].1 -= 1;
                    return None;
                }
                return Some(held.remove(pos).2);
            }
        }
        None
    });
    drop(to_drop);
}

#[no_mangle]
pub unsafe extern "C" fn bm_cache_get(table: BmStr, key: BmStr, out_val: *mut BmStr) -> bool {
    let tbl = get_table(table.as_bytes());
    let guard = tbl.read().unwrap_or_else(|e| e.into_inner());
    let Some((_, val_arc)) = guard.by_key.get(key.as_bytes()) else {
        return false;
    };
    if !out_val.is_null() {
        let s = if val_arc.is_empty() {
            BmStr::empty()
        } else {
            let cloned = Arc::clone(val_arc);
            let ptr = cloned.as_ptr();
            let len = cloned.len() as u64;
            if arena_try_pin(PinnedItem::Bytes(cloned)) {
                BmStr {
                    ptr,
                    len,
                    arc: ptr::null_mut(),
                }
            } else {
                BmStr::from_rust_bytes(val_arc)
            }
        };
        unsafe { *out_val = s };
    }
    true
}

#[no_mangle]
pub extern "C" fn bm_cache_contains(table: BmStr, key: BmStr) -> bool {
    let tbl = get_table(table.as_bytes());
    let guard = tbl.read().unwrap_or_else(|e| e.into_inner());
    guard.by_key.contains_key(key.as_bytes())
}

#[no_mangle]
pub extern "C" fn bm_cache_len(table: BmStr) -> i64 {
    let tbl = get_table(table.as_bytes());
    let guard = tbl.read().unwrap_or_else(|e| e.into_inner());
    guard.by_key.len() as i64
}

#[no_mangle]
pub extern "C" fn bm_cache_version(table: BmStr) -> i64 {
    let tbl = get_table(table.as_bytes());
    let guard = tbl.read().unwrap_or_else(|e| e.into_inner());
    guard.version
}

fn upsert_locked(guard: &mut CacheTable, key: &[u8], score: Option<i64>, val: &[u8]) {
    let val_arc: Arc<[u8]> = Arc::from(val);
    let existing = guard
        .by_key
        .get_key_value(key)
        .map(|(k_arc, (old_score, _))| (Arc::clone(k_arc), *old_score));
    if let Some((k_cloned, old_score)) = existing {
        let target_score = score.unwrap_or(old_score);
        if old_score != target_score {
            guard
                .ordered
                .remove(&(Reverse(old_score), Arc::clone(&k_cloned)));
            guard
                .ordered
                .insert((Reverse(target_score), k_cloned), Arc::clone(&val_arc));
        } else {
            guard
                .ordered
                .insert((Reverse(target_score), k_cloned), Arc::clone(&val_arc));
        }
        if let Some((s_ref, v_ref)) = guard.by_key.get_mut(key) {
            *s_ref = target_score;
            *v_ref = val_arc;
        }
    } else {
        let s = score.unwrap_or(0);
        let k_arc: Arc<[u8]> = Arc::from(key);
        guard.by_key.insert(Arc::clone(&k_arc), (s, Arc::clone(&val_arc)));
        guard.ordered.insert((Reverse(s), k_arc), val_arc);
    }
    guard.version = guard.version.wrapping_add(1);
    guard.snapshot = None;
}

#[no_mangle]
pub extern "C" fn bm_cache_put(table: BmStr, key: BmStr, val: BmStr) {
    let tbl = get_table(table.as_bytes());
    let mut guard = tbl.write().unwrap_or_else(|e| e.into_inner());
    upsert_locked(&mut guard, key.as_bytes(), None, val.as_bytes());
}

#[no_mangle]
pub extern "C" fn bm_cache_put_scored(table: BmStr, key: BmStr, score: i64, val: BmStr) {
    let tbl = get_table(table.as_bytes());
    let mut guard = tbl.write().unwrap_or_else(|e| e.into_inner());
    upsert_locked(&mut guard, key.as_bytes(), Some(score), val.as_bytes());
}

#[no_mangle]
pub extern "C" fn bm_cache_put_if_absent(table: BmStr, key: BmStr, val: BmStr) -> bool {
    bm_cache_put_scored_if_absent(table, key, 0, val)
}

#[no_mangle]
pub extern "C" fn bm_cache_put_scored_if_absent(
    table: BmStr,
    key: BmStr,
    score: i64,
    val: BmStr,
) -> bool {
    let tbl = get_table(table.as_bytes());
    let mut guard = tbl.write().unwrap_or_else(|e| e.into_inner());
    if guard.by_key.contains_key(key.as_bytes()) {
        return false;
    }
    let k_arc: Arc<[u8]> = Arc::from(key.as_bytes());
    let v_arc: Arc<[u8]> = Arc::from(val.as_bytes());
    guard.by_key.insert(Arc::clone(&k_arc), (score, Arc::clone(&v_arc)));
    guard.ordered.insert((Reverse(score), k_arc), v_arc);
    guard.version = guard.version.wrapping_add(1);
    guard.snapshot = None;
    true
}

#[no_mangle]
pub extern "C" fn bm_cache_remove(table: BmStr, key: BmStr) -> bool {
    let tbl = get_table(table.as_bytes());
    let mut guard = tbl.write().unwrap_or_else(|e| e.into_inner());
    let Some((k_arc, (old_score, _))) = guard.by_key.remove_entry(key.as_bytes()) else {
        return false;
    };
    guard.ordered.remove(&(Reverse(old_score), k_arc));
    guard.version = guard.version.wrapping_add(1);
    guard.snapshot = None;
    true
}

#[no_mangle]
pub extern "C" fn bm_cache_clear(table: BmStr) {
    let tbl = get_table(table.as_bytes());
    let mut guard = tbl.write().unwrap_or_else(|e| e.into_inner());
    if guard.by_key.is_empty() && guard.snapshot.is_none() {
        return;
    }
    guard.by_key.clear();
    guard.ordered.clear();
    guard.version = guard.version.wrapping_add(1);
    guard.snapshot = None;
}

fn get_snapshot(table: &[u8]) -> Arc<TableSnapshot> {
    let tbl = get_table(table);
    {
        let r = tbl.read().unwrap_or_else(|e| e.into_inner());
        if let Some(ref snap) = r.snapshot {
            return Arc::clone(snap);
        }
    }
    let mut w = tbl.write().unwrap_or_else(|e| e.into_inner());
    w.build_snapshot()
}

fn snapshot_to_list(snap: Arc<TableSnapshot>, want_vals: bool) -> *mut BmList {
    let slice = if want_vals { &snap.vals } else { &snap.keys };
    if slice.is_empty() {
        return bm_list_new(std::mem::size_of::<BmStr>());
    }
    let snap_ref = Arc::clone(&snap);
    if arena_try_pin(PinnedItem::Obj(snap_ref)) {
        bm_list_from_bm_strs(slice)
    } else {
        let mut owned = Vec::with_capacity(slice.len());
        for s in slice.iter() {
            owned.push(BmStr::from_rust_bytes(s.as_bytes()));
        }
        bm_list_from_bm_strs(&owned)
    }
}

#[no_mangle]
pub extern "C" fn bm_cache_values(table: BmStr) -> *mut BmList {
    let snap = get_snapshot(table.as_bytes());
    snapshot_to_list(snap, true)
}

#[no_mangle]
pub extern "C" fn bm_cache_keys(table: BmStr) -> *mut BmList {
    let snap = get_snapshot(table.as_bytes());
    snapshot_to_list(snap, false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types_rt::{
        bm_list_get, bm_list_len, bm_list_release, bm_request_arena_enter, bm_request_arena_exit,
        bm_str_release,
    };
    use std::ffi::c_void;

    fn bms(s: &str) -> BmStr {
        BmStr::from_rust_str(s)
    }

    fn read_list_strs(list: *mut BmList) -> Vec<String> {
        let mut out = Vec::new();
        unsafe {
            for i in 0..bm_list_len(list) {
                let mut s = BmStr::empty();
                assert!(bm_list_get(list, i, (&mut s as *mut BmStr).cast::<c_void>()));
                out.push(s.to_owned_string());
                bm_str_release(s);
            }
            bm_list_release(list);
        }
        out
    }

    #[test]
    fn cache_ordering_upsert_version_and_arena_pinning() {
        let t = bms("test_cache_ord_1");
        bm_cache_clear(t);
        let v0 = bm_cache_version(t);
        assert_eq!(bm_cache_len(t), 0);
        assert!(!bm_cache_contains(t, bms("a")));
        assert!(bm_cache_put_scored_if_absent(t, bms("b"), 10, bms("vb")));
        assert!(!bm_cache_put_scored_if_absent(t, bms("b"), 99, bms("vb2")));
        bm_cache_put_scored(t, bms("a"), 10, bms("va"));
        bm_cache_put_scored(t, bms("c"), 20, bms("vc"));
        // put preserves existing score (20)
        bm_cache_put(t, bms("c"), bms("vc2"));
        assert_eq!(bm_cache_len(t), 3);
        assert!(bm_cache_version(t) > v0);

        // Ordered by (score desc, key asc): c(20), a(10), b(10)
        assert_eq!(read_list_strs(bm_cache_keys(t)), vec!["c", "a", "b"]);
        assert_eq!(read_list_strs(bm_cache_values(t)), vec!["vc2", "va", "vb"]);

        // Re-scoring moves key cleanly
        bm_cache_put_scored(t, bms("b"), 30, bms("vb_top"));
        assert_eq!(read_list_strs(bm_cache_keys(t)), vec!["b", "c", "a"]);

        // Arena zero-copy pinning + lock auto-release safety net
        bm_request_arena_enter();
        let mut gv = BmStr::empty();
        assert!(unsafe { bm_cache_get(t, bms("b"), &mut gv) });
        assert_eq!(gv.to_owned_string(), "vb_top");
        assert!(gv.arc.is_null(), "arena-pinned cache value should be zero-copy");
        let vals = bm_cache_values(t);
        assert_eq!(unsafe { bm_list_len(vals) }, 3);
        let mut first = BmStr::empty();
        assert!(unsafe { bm_list_get(vals, 0, (&mut first as *mut BmStr).cast::<c_void>()) });
        assert_eq!(first.to_owned_string(), "vb_top");
        assert!(first.arc.is_null(), "arena-pinned snapshot entry should be zero-copy");
        let lk1 = bm_cache_lock_key(t, bms("b"));
        let lk2 = bm_cache_lock_key(t, bms("b"));
        assert_eq!(lk1, lk2);
        bm_cache_unlock_key(lk2);
        bm_request_arena_exit();

        assert!(bm_cache_remove(t, bms("a")));
        assert!(!bm_cache_remove(t, bms("a")));
        assert_eq!(bm_cache_len(t), 2);
        bm_cache_clear(t);
        assert_eq!(bm_cache_len(t), 0);
        bm_str_release(t);
    }

    #[test]
    fn cache_concurrent_lock_key_put_if_absent() {
        let t = bms("test_cache_conc_1");
        bm_cache_clear(t);
        let handles: Vec<_> = (0..8)
            .map(|i| {
                std::thread::spawn(move || {
                    let tbl = BmStr::from_rust_str("test_cache_conc_1");
                    let k = BmStr::from_rust_str("shared");
                    let v = BmStr::from_rust_str(&format!("v{}", i));
                    let lk = bm_cache_lock_key(tbl, k);
                    let won = bm_cache_put_if_absent(tbl, k, v);
                    bm_cache_unlock_key(lk);
                    bm_str_release(tbl);
                    bm_str_release(k);
                    bm_str_release(v);
                    won
                })
            })
            .collect();
        let winners: usize = handles
            .into_iter()
            .map(|h| h.join().unwrap())
            .filter(|&won| won)
            .count();
        assert_eq!(winners, 1);
        bm_cache_clear(t);
        bm_str_release(t);
    }
}
