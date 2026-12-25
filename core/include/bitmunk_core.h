#ifndef BITMUNK_CORE_H
#define BITMUNK_CORE_H

#include <stdint.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdatomic.h>
#include <stdlib.h>
#include <string.h>
#include <stdnoreturn.h>

#ifdef __cplusplus
extern "C" {
#endif

/* ============================================================================
 * Panic & Assertion Helpers
 * ============================================================================ */

noreturn void bm_panic(const char* msg, const char* file, int32_t line);
void bm_assert(bool cond, const char* msg, const char* file, int32_t line);

/* ============================================================================
 * Checked Signed 64-bit Integer Arithmetic
 * ============================================================================ */

#if defined(__GNUC__) || defined(__clang__)
#define BM_UNLIKELY(x) __builtin_expect(!!(x), 0)
#define BM_LIKELY(x) __builtin_expect(!!(x), 1)
#else
#define BM_UNLIKELY(x) (x)
#define BM_LIKELY(x) (x)
#endif

static inline int64_t bm_checked_add_i64(int64_t a, int64_t b, const char* file, int32_t line) {
    int64_t res = 0;
    if (BM_UNLIKELY(__builtin_add_overflow(a, b, &res))) {
        bm_panic("integer overflow in addition", file, line);
    }
    return res;
}

static inline int64_t bm_checked_sub_i64(int64_t a, int64_t b, const char* file, int32_t line) {
    int64_t res = 0;
    if (BM_UNLIKELY(__builtin_sub_overflow(a, b, &res))) {
        bm_panic("integer overflow in subtraction", file, line);
    }
    return res;
}

static inline int64_t bm_checked_mul_i64(int64_t a, int64_t b, const char* file, int32_t line) {
    int64_t res = 0;
    if (BM_UNLIKELY(__builtin_mul_overflow(a, b, &res))) {
        bm_panic("integer overflow in multiplication", file, line);
    }
    return res;
}

static inline int64_t bm_checked_div_i64(int64_t a, int64_t b, const char* file, int32_t line) {
    if (BM_UNLIKELY(b == 0)) {
        bm_panic("integer division by zero", file, line);
    }
    if (BM_UNLIKELY(a == INT64_MIN && b == -1)) {
        bm_panic("integer overflow in division", file, line);
    }
    return a / b;
}

static inline int64_t bm_checked_mod_i64(int64_t a, int64_t b, const char* file, int32_t line) {
    if (BM_UNLIKELY(b == 0)) {
        bm_panic("integer modulo by zero", file, line);
    }
    if (BM_UNLIKELY(a == INT64_MIN && b == -1)) {
        bm_panic("integer overflow in modulo", file, line);
    }
    return a % b;
}

static inline int64_t bm_checked_neg_i64(int64_t a, const char* file, int32_t line) {
    if (BM_UNLIKELY(a == INT64_MIN)) {
        bm_panic("integer overflow in negation", file, line);
    }
    return -a;
}

/* ============================================================================
 * Generic ARC Box (for recursive enum payloads & heap objects)
 * ============================================================================ */

void* bm_arc_alloc(size_t size, void (*drop_fn)(void*));
void* bm_arc_retain(void* ptr);
void bm_arc_release(void* ptr);

/* Thread-local HTTP Request Arena (reclaims all per-request allocations on exit) */
void bm_request_arena_enter(void);
void bm_request_arena_exit(void);

/* Scoped BmJson root reclamation */
uint64_t bm_json_scope_mark(void);
void bm_json_scope_release(uint64_t mark);

/* ============================================================================
 * Strings (BmStr) — UTF-8 slice with optional ARC owner (NULL = static lit)
 * ============================================================================ */

typedef struct BmStr {
    const uint8_t* ptr;
    uint64_t len;
    void* arc;
} BmStr;

static inline BmStr bm_str_lit(const char* lit) {
    BmStr s;
    s.ptr = (const uint8_t*)lit;
    s.len = lit ? (uint64_t)strlen(lit) : 0;
    s.arc = NULL;
    return s;
}

BmStr bm_str_from_cstr(const char* cstr);
BmStr bm_str_from_bytes(const uint8_t* ptr, uint64_t len);
BmStr bm_str_concat(BmStr a, BmStr b);
bool bm_str_eq(BmStr a, BmStr b);
bool bm_str_contains(BmStr haystack, BmStr needle);
bool bm_str_starts_with(BmStr s, BmStr prefix);
bool bm_str_ends_with(BmStr s, BmStr suffix);
BmStr bm_str_slice(BmStr s, uint64_t start, uint64_t end);
BmStr bm_str_trim(BmStr s);
uint64_t bm_str_len(BmStr s);
BmStr bm_str_retain(BmStr s);
void bm_str_release(BmStr s);
BmStr bm_int_to_str(int64_t v);
BmStr bm_float_to_str(double v);
BmStr bm_bool_to_str(bool v);
bool bm_str_parse_i64(BmStr s, int64_t* out_val);
bool bm_str_parse_f64(BmStr s, double* out_val);
uint32_t bm_str_char_at(BmStr s, uint64_t idx);
int64_t bm_str_byte_at(BmStr s, uint64_t idx);
bool bm_str_find(BmStr s, BmStr sub, int64_t* out_idx);
int64_t bm_str_find_byte(BmStr s, int64_t byte, uint64_t start);
int64_t bm_str_hash(BmStr s);
BmStr bm_str_to_lower(BmStr s);
BmStr bm_str_to_upper(BmStr s);
BmStr bm_str_replace(BmStr s, BmStr needle, BmStr repl);
BmStr bm_str_html_escape(BmStr s);
BmStr bm_str_json_escape(BmStr s);
BmStr bm_str_json_quote(BmStr s);

/* ============================================================================
 * Byte Slices (BmBytes)
 * ============================================================================ */

typedef struct BmBytes {
    const uint8_t* ptr;
    uint64_t len;
    void* arc;
} BmBytes;

BmBytes bm_bytes_from_raw(const uint8_t* ptr, uint64_t len);
BmBytes bm_bytes_from_str(BmStr s);
BmBytes bm_bytes_retain(BmBytes b);
void bm_bytes_release(BmBytes b);
bool bm_bytes_eq(BmBytes a, BmBytes b);
uint64_t bm_bytes_len(BmBytes b);
BmBytes bm_bytes_slice(BmBytes b, uint64_t start, uint64_t end);
int64_t bm_bytes_byte_at(BmBytes b, uint64_t idx);
int64_t bm_bytes_find_byte(BmBytes b, int64_t byte, uint64_t start);
BmBytes bm_bytes_concat(BmBytes a, BmBytes b);
BmStr bm_bytes_to_str(BmBytes b);
BmBytes bm_bytes_gzip(BmBytes data);

typedef struct BmByteBuf {
    uint8_t* data;
    uint64_t len;
    uint64_t cap;
    uint64_t flags;
} BmByteBuf;

BmByteBuf* bm_bytebuf_new(void);
void bm_bytebuf_push_byte(BmByteBuf* bb, int64_t byte_val);
void bm_bytebuf_push_bytes(BmByteBuf* bb, BmBytes data);
void bm_bytebuf_push_str(BmByteBuf* bb, BmStr s);
void bm_bytebuf_push_zeros(BmByteBuf* bb, int64_t count);
uint64_t bm_bytebuf_len(const BmByteBuf* bb);
BmBytes bm_bytebuf_finish(BmByteBuf* bb);
void bm_bytebuf_free(BmByteBuf* bb);

/* ============================================================================
 * Exact Decimal (BmDecimal) — 128-bit serialized rust_decimal payload
 * ============================================================================ */

typedef struct BmDecimal {
    uint8_t bytes[16];
} BmDecimal;

bool bm_dec_from_str(BmStr s, BmDecimal* out_val);
BmStr bm_dec_to_str(BmDecimal v);
BmDecimal bm_dec_add(BmDecimal a, BmDecimal b);
BmDecimal bm_dec_sub(BmDecimal a, BmDecimal b);
BmDecimal bm_dec_mul(BmDecimal a, BmDecimal b);
BmDecimal bm_dec_div(BmDecimal a, BmDecimal b);
int32_t bm_dec_cmp(BmDecimal a, BmDecimal b);
bool bm_dec_eq(BmDecimal a, BmDecimal b);

/* ============================================================================
 * UUID (BmUuid) — 128-bit UUID v4
 * ============================================================================ */

typedef struct BmUuid {
    uint8_t bytes[16];
} BmUuid;

BmUuid bm_uuid_v4(void);
bool bm_uuid_parse(BmStr s, BmUuid* out_val);
BmStr bm_uuid_to_str(BmUuid v);
bool bm_uuid_eq(BmUuid a, BmUuid b);

/* ============================================================================
 * Time (BmDuration & BmInstant)
 * ============================================================================ */

typedef struct BmDuration {
    int64_t nanos;
} BmDuration;

typedef struct BmInstant {
    int64_t epoch_nanos;
} BmInstant;

BmInstant bm_instant_now(void);
int64_t bm_instant_elapsed_ms(BmInstant since);
int64_t bm_instant_unix_ms(void);
int64_t bm_instant_unix_sec(void);
void bm_sleep_ms(int64_t ms);

/* ============================================================================
 * String Builder (BmStrBuf)
 * ============================================================================ */

typedef struct BmStrBuf {
    uint8_t* data;
    uint64_t len;
    uint64_t cap;
    uint64_t flags;
} BmStrBuf;

BmStrBuf* bm_strbuf_new(void);
BmStrBuf* bm_strbuf_with_cap(uint64_t cap);
void bm_strbuf_push_str(BmStrBuf* sb, BmStr s);
void bm_strbuf_push_cstr(BmStrBuf* sb, const char* cstr);
void bm_strbuf_push_char(BmStrBuf* sb, uint32_t ch);
void bm_strbuf_push_i64(BmStrBuf* sb, int64_t v);
void bm_strbuf_push_f64(BmStrBuf* sb, double v);
void bm_strbuf_push_bool(BmStrBuf* sb, bool v);
void bm_strbuf_push_json_str(BmStrBuf* sb, BmStr s);
void bm_strbuf_push_html_str(BmStrBuf* sb, BmStr s);
BmStr bm_strbuf_finish(BmStrBuf* sb);
void bm_strbuf_free(BmStrBuf* sb);
void bm_strbuf_free_data(BmStrBuf* sb);
static inline void bm_strbuf_drop_stack(BmStrBuf* sb) {
    if (sb && sb->flags == 3ULL) bm_strbuf_free_data(sb);
}

/* ============================================================================
 * Persistent / CoW Collections (BmList, BmMap, BmSet)
 * ============================================================================ */

typedef struct BmList {
    uint8_t* data_ptr;
    uint64_t len;
    uint64_t cap_elems;
    uint64_t elem_size;
    atomic_size_t rc;
} BmList;

BmList* bm_list_new(size_t elem_size);
uint64_t bm_list_len(const BmList* list);
void bm_list_push(BmList** list_ptr, const void* elem);
bool bm_list_get(const BmList* list, uint64_t idx, void* out_elem);
bool bm_list_set(BmList** list_ptr, uint64_t idx, const void* elem);
void bm_list_sort_i64(BmList** list_ptr);
void bm_list_sort_str(BmList** list_ptr);
void bm_list_extend(BmList** list_ptr, const BmList* other);
BmList* bm_list_retain(BmList* list);
void bm_list_release(BmList* list);

BmList* bm_str_split(BmStr s, BmStr delim);

typedef struct BmMap BmMap;

BmMap* bm_map_new(size_t val_size);
uint64_t bm_map_len(const BmMap* map);
void bm_map_insert(BmMap** map_ptr, BmStr key, const void* val);
bool bm_map_get(const BmMap* map, BmStr key, void* out_val);
bool bm_map_contains(const BmMap* map, BmStr key);
BmStr bm_map_key_at(const BmMap* map, uint64_t idx);
bool bm_map_val_at(const BmMap* map, uint64_t idx, void* out_val);
BmList* bm_map_keys(const BmMap* map);
bool bm_map_remove(BmMap** map_ptr, BmStr key);
BmMap* bm_map_retain(BmMap* map);
void bm_map_release(BmMap* map);

bool bm_req_header_get(BmStr name, BmStr* out_val);
BmMap* bm_req_headers_all(void);
void bm_req_headers_set_test(const BmMap* hdrs);
void bm_req_headers_clear_test(void);

typedef struct BmSet BmSet;

BmSet* bm_set_new(void);
void bm_set_insert(BmSet** set_ptr, BmStr item);
bool bm_set_contains(const BmSet* set, BmStr item);
uint64_t bm_set_len(const BmSet* set);
BmStr bm_set_at(const BmSet* set, uint64_t idx);
BmSet* bm_set_retain(BmSet* set);
void bm_set_release(BmSet* set);

/* ============================================================================
 * Tagged Safe Interpolation (BmInterp)
 * ============================================================================ */

typedef struct BmInterp {
    BmStr tag;
    const BmStr* parts;
    uint64_t parts_len;
    const BmStr* args;
    const uint8_t* arg_tainted;
    uint64_t args_len;
} BmInterp;

/* ============================================================================
 * Runtime Reflection Metadata
 * ============================================================================ */

typedef enum BmTypeKind {
    BM_TYPE_PRIMITIVE = 0,
    BM_TYPE_STRUCT    = 1,
    BM_TYPE_ENUM      = 2,
    BM_TYPE_SCORE     = 3,
    BM_TYPE_ALIAS     = 4,
    BM_TYPE_LIST      = 5,
    BM_TYPE_MAP       = 6,
    BM_TYPE_SET       = 7,
    BM_TYPE_OPTION    = 8,
    BM_TYPE_RESULT    = 9,
    BM_TYPE_TUPLE     = 10
} BmTypeKind;

typedef struct BmFieldInfo {
    BmStr name;
    BmStr type_name;
    BmStr doc;
    int32_t has_range;
    double range_min;
    double range_max;
    uint64_t offset;
} BmFieldInfo;

typedef struct BmVariantInfo {
    BmStr name;
    BmStr doc;
    uint32_t tag;
    uint32_t arity;
    const BmStr* payload_types;
} BmVariantInfo;

typedef struct BmTypeInfo {
    BmStr name;
    BmTypeKind kind;
    const BmFieldInfo* fields;
    uint64_t fields_len;
    const BmVariantInfo* variants;
    uint64_t variants_len;
    int32_t has_score_range;
    double score_min;
    double score_max;
    BmStr json_schema;
} BmTypeInfo;

/* ============================================================================
 * JSON (BmJson)
 * ============================================================================ */

typedef struct BmJson BmJson;

typedef enum BmJsonKind {
    BM_JSON_NULL   = 0,
    BM_JSON_BOOL   = 1,
    BM_JSON_INT    = 2,
    BM_JSON_FLOAT  = 3,
    BM_JSON_STRING = 4,
    BM_JSON_ARRAY  = 5,
    BM_JSON_OBJECT = 6
} BmJsonKind;

BmJson* bm_json_parse(BmStr text, BmStr* out_err);
BmStr bm_json_stringify(const BmJson* json);
const BmJson* bm_json_get_field(const BmJson* json, BmStr key);
bool bm_json_get_str(const BmJson* json, BmStr key, BmStr* out_val);
bool bm_json_get_i64(const BmJson* json, BmStr key, int64_t* out_val);
bool bm_json_get_f64(const BmJson* json, BmStr key, double* out_val);
bool bm_json_get_bool(const BmJson* json, BmStr key, bool* out_val);
bool bm_json_as_str(const BmJson* json, BmStr* out_val);
bool bm_json_as_i64(const BmJson* json, int64_t* out_val);
bool bm_json_as_f64(const BmJson* json, double* out_val);
bool bm_json_as_bool(const BmJson* json, bool* out_val);
bool bm_json_as_decimal(const BmJson* json, BmDecimal* out_val);
uint64_t bm_json_len(const BmJson* json);
const BmJson* bm_json_at(const BmJson* json, uint64_t idx);
BmJsonKind bm_json_kind(const BmJson* json);
void bm_json_free(BmJson* json);

BmJson* bm_json_obj_new(void);
void bm_json_obj_set_str(BmJson* obj, BmStr key, BmStr val);
void bm_json_obj_set_i64(BmJson* obj, BmStr key, int64_t val);
void bm_json_obj_set_f64(BmJson* obj, BmStr key, double val);
void bm_json_obj_set_bool(BmJson* obj, BmStr key, bool val);
void bm_json_obj_set_null(BmJson* obj, BmStr key);
void bm_json_obj_set_json(BmJson* obj, BmStr key, BmJson* val);

BmJson* bm_json_arr_new(void);
void bm_json_arr_push(BmJson* arr, BmJson* val);
BmList* bm_json_obj_keys(const BmJson* json);

/* ============================================================================
 * Streaming Zero-DOM JSON Scanner (BmJsonScan)
 * ============================================================================ */

void* bm_arc_retain_n(void* ptr, size_t count);

typedef struct BmJsonScan {
    const uint8_t* ptr;
    uint64_t len;
    uint64_t pos;
    void* arc;
    uint64_t zc_refs;
    uint64_t flags;
    BmStr err;
} BmJsonScan;

bool bm_jscan_init_obj_slow(BmJsonScan* sc, BmStr raw);
bool bm_jscan_key_slow(BmJsonScan* sc, BmStr* out_key);
bool bm_jscan_str_slow(BmJsonScan* sc, BmStr* out_val);
bool bm_jscan_i64_slow(BmJsonScan* sc, int64_t* out_val);
bool bm_jscan_f64(BmJsonScan* sc, double* out_val);
bool bm_jscan_bool_slow(BmJsonScan* sc, bool* out_val);
bool bm_jscan_skip(BmJsonScan* sc);
bool bm_jscan_fail(BmJsonScan* sc, BmStr msg);

static inline void bm_jscan_skip_ws(BmJsonScan* sc) {
    const uint8_t* p = sc->ptr;
    uint64_t pos = sc->pos;
    uint64_t n = sc->len;
    while (pos < n) {
        uint8_t c = p[pos];
        if (c == ' ' || c == '\t' || c == '\r' || c == '\n') pos++;
        else break;
    }
    sc->pos = pos;
}

static inline uint64_t bm_jscan_scan_str_fast(const uint8_t* ptr, uint64_t pos, uint64_t len) {
    while (pos + 8 <= len) {
        uint64_t w;
        memcpy(&w, ptr + pos, 8);
        uint64_t has_ctrl = (w - 0x2020202020202020ULL) & ~w & 0x8080808080808080ULL;
        uint64_t xq = w ^ 0x2222222222222222ULL;
        uint64_t has_q = (xq - 0x0101010101010101ULL) & ~xq & 0x8080808080808080ULL;
        uint64_t xb = w ^ 0x5c5c5c5c5c5c5c5cULL;
        uint64_t has_b = (xb - 0x0101010101010101ULL) & ~xb & 0x8080808080808080ULL;
        uint64_t hit = has_ctrl | has_q | has_b;
        if (hit != 0ULL) {
            return pos + (uint64_t)(__builtin_ctzll(hit) >> 3);
        }
        pos += 8;
    }
    while (pos < len) {
        uint8_t c = ptr[pos];
        if (c == '"' || c == '\\' || c < 0x20) break;
        pos++;
    }
    return pos;
}

static inline bool bm_jscan_init_obj(BmJsonScan* sc, BmStr raw) {
    const uint8_t* ptr = raw.ptr;
    uint64_t len = ptr ? raw.len : 0ULL;
    uint64_t i = 0;
    while (i + 8 <= len) {
        uint64_t w;
        memcpy(&w, ptr + i, 8);
        if (BM_UNLIKELY((w & 0x8080808080808080ULL) != 0ULL)) {
            return bm_jscan_init_obj_slow(sc, raw);
        }
        i += 8;
    }
    while (i < len) {
        if (BM_UNLIKELY(ptr[i] >= 0x80)) {
            return bm_jscan_init_obj_slow(sc, raw);
        }
        i++;
    }
    sc->ptr = ptr;
    sc->len = len;
    sc->pos = 0ULL;
    sc->arc = raw.arc;
    sc->zc_refs = 0ULL;
    sc->flags = 0ULL;
    sc->err = (BmStr){ NULL, 0ULL, NULL };
    bm_jscan_skip_ws(sc);
    if (BM_UNLIKELY(sc->pos >= len || ptr[sc->pos] != '{')) {
        sc->err = bm_str_lit("expected JSON object");
        return false;
    }
    sc->pos++;
    bm_jscan_skip_ws(sc);
    return true;
}

static inline bool bm_jscan_next_key(BmJsonScan* sc, BmStr* out_key, bool* out_done) {
    bm_jscan_skip_ws(sc);
    uint64_t pos = sc->pos;
    uint64_t n = sc->len;
    const uint8_t* ptr = sc->ptr;
    if (BM_UNLIKELY(pos >= n)) {
        sc->err = bm_str_lit("unterminated JSON object");
        return false;
    }
    if (sc->flags & 1ULL) {
        uint8_t c = ptr[pos];
        if (c == '}') {
            sc->pos = pos + 1;
            *out_done = true;
            return true;
        }
        if (BM_UNLIKELY(c != ',')) {
            sc->err = bm_str_lit("expected ',' or '}' in JSON object");
            return false;
        }
        sc->pos = pos + 1;
        bm_jscan_skip_ws(sc);
        pos = sc->pos;
        if (BM_UNLIKELY(pos >= n)) {
            sc->err = bm_str_lit("unterminated JSON object");
            return false;
        }
    } else {
        if (ptr[pos] == '}') {
            sc->pos = pos + 1;
            *out_done = true;
            return true;
        }
        sc->flags |= 1ULL;
    }
    if (BM_UNLIKELY(ptr[pos] != '"')) {
        sc->err = bm_str_lit("expected string key in JSON object");
        return false;
    }
    uint64_t start = pos + 1;
    uint64_t end = bm_jscan_scan_str_fast(ptr, start, n);
    if (BM_UNLIKELY(end >= n || ptr[end] != '"')) {
        sc->pos = pos;
        *out_done = false;
        return bm_jscan_key_slow(sc, out_key);
    }
    out_key->ptr = ptr + start;
    out_key->len = end - start;
    out_key->arc = NULL;
    sc->pos = end + 1;
    bm_jscan_skip_ws(sc);
    if (BM_UNLIKELY(sc->pos >= n || ptr[sc->pos] != ':')) {
        sc->err = bm_str_lit("expected ':' after object key");
        return false;
    }
    sc->pos++;
    bm_jscan_skip_ws(sc);
    *out_done = false;
    return true;
}

static inline bool bm_jscan_str(BmJsonScan* sc, BmStr* out_val) {
    uint64_t pos = sc->pos;
    uint64_t n = sc->len;
    const uint8_t* ptr = sc->ptr;
    if (BM_UNLIKELY(pos >= n || ptr[pos] != '"')) {
        sc->err = bm_str_lit("expected JSON string");
        return false;
    }
    uint64_t start = pos + 1;
    uint64_t end = bm_jscan_scan_str_fast(ptr, start, n);
    if (BM_UNLIKELY(end >= n || ptr[end] != '"')) {
        return bm_jscan_str_slow(sc, out_val);
    }
    uint64_t slen = end - start;
    sc->pos = end + 1;
    if (slen == 0ULL) {
        *out_val = (BmStr){ NULL, 0ULL, NULL };
        return true;
    }
    if (sc->arc != NULL && out_val->arc != sc->arc) {
        sc->zc_refs++;
    }
    out_val->ptr = ptr + start;
    out_val->len = slen;
    out_val->arc = sc->arc;
    return true;
}

static inline bool bm_jscan_i64(BmJsonScan* sc, int64_t* out_val) {
    uint64_t saved = sc->pos;
    uint64_t pos = saved;
    uint64_t n = sc->len;
    const uint8_t* ptr = sc->ptr;
    bool neg = false;
    if (pos < n && ptr[pos] == '-') {
        neg = true;
        pos++;
    }
    if (BM_UNLIKELY(pos >= n || ptr[pos] < '0' || ptr[pos] > '9')) {
        sc->pos = saved;
        return bm_jscan_i64_slow(sc, out_val);
    }
    if (ptr[pos] == '0') {
        if (BM_UNLIKELY(neg)) {
            sc->pos = saved;
            return bm_jscan_i64_slow(sc, out_val);
        }
        pos++;
        if (BM_UNLIKELY(pos < n && ((ptr[pos] >= '0' && ptr[pos] <= '9') || ptr[pos] == '.' || ptr[pos] == 'e' || ptr[pos] == 'E'))) {
            sc->pos = saved;
            return bm_jscan_i64_slow(sc, out_val);
        }
        *out_val = 0LL;
        sc->pos = pos;
        return true;
    }
    int64_t acc = (int64_t)(ptr[pos++] - '0');
    size_t digs = 1;
    while (pos < n && ptr[pos] >= '0' && ptr[pos] <= '9' && digs < 18) {
        acc = acc * 10LL + (int64_t)(ptr[pos++] - '0');
        digs++;
    }
    if (BM_UNLIKELY(pos < n && ((ptr[pos] >= '0' && ptr[pos] <= '9') || ptr[pos] == '.' || ptr[pos] == 'e' || ptr[pos] == 'E'))) {
        sc->pos = saved;
        return bm_jscan_i64_slow(sc, out_val);
    }
    *out_val = neg ? -acc : acc;
    sc->pos = pos;
    return true;
}

static inline bool bm_jscan_bool(BmJsonScan* sc, bool* out_val) {
    uint64_t pos = sc->pos;
    uint64_t n = sc->len;
    const uint8_t* ptr = sc->ptr;
    if (pos + 4 <= n && memcmp(ptr + pos, "true", 4) == 0) {
        *out_val = true;
        sc->pos = pos + 4;
        return true;
    }
    if (pos + 5 <= n && memcmp(ptr + pos, "false", 5) == 0) {
        *out_val = false;
        sc->pos = pos + 5;
        return true;
    }
    return bm_jscan_bool_slow(sc, out_val);
}

static inline bool bm_jscan_is_null(BmJsonScan* sc) {
    uint64_t pos = sc->pos;
    uint64_t n = sc->len;
    const uint8_t* ptr = sc->ptr;
    if (pos + 4 <= n && memcmp(ptr + pos, "null", 4) == 0) {
        sc->pos = pos + 4;
        return true;
    }
    return false;
}

static inline bool bm_jscan_end(BmJsonScan* sc) {
    bm_jscan_skip_ws(sc);
    if (BM_UNLIKELY(sc->pos != sc->len)) {
        sc->err = bm_str_lit("trailing characters after JSON value");
        return false;
    }
    if (sc->zc_refs > 0ULL && sc->arc != NULL) {
        bm_arc_retain_n(sc->arc, (size_t)sc->zc_refs);
    }
    return true;
}

/* ============================================================================
 * Hot-Path Inline Helpers & Optional Macro Aliases
 * ============================================================================ */

static inline uint64_t bm_str_len_inl(BmStr s) {
    return s.ptr ? s.len : 0;
}

static inline bool bm_str_eq_inl(BmStr a, BmStr b) {
    uint64_t al = a.ptr ? a.len : 0;
    uint64_t bl = b.ptr ? b.len : 0;
    if (al != bl) return false;
    if (al == 0) return true;
    if (a.ptr == b.ptr) return true;
    return memcmp(a.ptr, b.ptr, (size_t)al) == 0;
}

static inline bool bm_str_starts_with_inl(BmStr s, BmStr prefix) {
    uint64_t sl = s.ptr ? s.len : 0;
    uint64_t pl = prefix.ptr ? prefix.len : 0;
    if (pl == 0) return true;
    if (pl > sl) return false;
    return memcmp(s.ptr, prefix.ptr, (size_t)pl) == 0;
}

static inline bool bm_str_ends_with_inl(BmStr s, BmStr suffix) {
    uint64_t sl = s.ptr ? s.len : 0;
    uint64_t xl = suffix.ptr ? suffix.len : 0;
    if (xl == 0) return true;
    if (xl > sl) return false;
    return memcmp(s.ptr + (sl - xl), suffix.ptr, (size_t)xl) == 0;
}

static inline uint64_t bm_bytes_len_inl(BmBytes b) {
    return b.ptr ? b.len : 0;
}

static inline int64_t bm_bytes_byte_at_inl(BmBytes b, uint64_t idx) {
    if (!b.ptr || idx >= b.len) return -1;
    return (int64_t)b.ptr[idx];
}

static inline BmBytes bm_bytes_from_str_inl(BmStr s) {
    BmBytes b;
    if (!s.ptr || s.len == 0) {
        b.ptr = NULL;
        b.len = 0;
        b.arc = NULL;
        return b;
    }
    b.ptr = s.ptr;
    b.len = s.len;
    b.arc = s.arc ? bm_arc_retain(s.arc) : NULL;
    return b;
}

static inline uint64_t bm_list_len_inl(const BmList* list) {
    return list ? list->len : 0;
}

static inline bool bm_list_get_inl(const BmList* list, uint64_t idx, void* out_elem) {
    if (!list || idx >= list->len) return false;
    if (list->elem_size > 0 && out_elem) {
        memcpy(out_elem, list->data_ptr + idx * list->elem_size, (size_t)list->elem_size);
    }
    return true;
}

static inline void bm_list_push_inl(BmList** list_ptr, const void* elem) {
    if (BM_LIKELY(list_ptr != NULL)) {
        BmList* l = *list_ptr;
        if (BM_LIKELY(l != NULL
            && atomic_load_explicit(&l->rc, memory_order_acquire) == 1
            && l->len < l->cap_elems
            && elem != NULL)) {
            if (l->elem_size > 0) {
                memcpy(l->data_ptr + l->len * l->elem_size, elem, (size_t)l->elem_size);
            }
            l->len++;
            return;
        }
    }
    (bm_list_push)(list_ptr, elem);
}

static inline uint64_t bm_bytebuf_len_inl(const BmByteBuf* bb) {
    return bb ? bb->len : 0;
}

static inline void bm_bytebuf_push_byte_inl(BmByteBuf* bb, int64_t v) {
    if (!bb) return;
    if (bb->len < bb->cap) {
        bb->data[bb->len++] = (uint8_t)(v & 0xff);
    } else {
        (bm_bytebuf_push_byte)(bb, v);
    }
}

static inline void bm_bytebuf_push_str_inl(BmByteBuf* bb, BmStr s) {
    if (!bb || !s.ptr || s.len == 0) return;
    if (bb->len <= bb->cap && s.len <= bb->cap - bb->len) {
        memcpy(bb->data + bb->len, s.ptr, (size_t)s.len);
        bb->len += s.len;
    } else {
        (bm_bytebuf_push_str)(bb, s);
    }
}

static inline void bm_strbuf_push_str_inl(BmStrBuf* sb, BmStr s) {
    if (!sb || !s.ptr || s.len == 0) return;
    if (sb->len <= sb->cap && s.len <= sb->cap - sb->len) {
        memcpy(sb->data + sb->len, s.ptr, (size_t)s.len);
        sb->len += s.len;
    } else {
        (bm_strbuf_push_str)(sb, s);
    }
}

static inline void bm_strbuf_push_i64_inl(BmStrBuf* sb, int64_t v) {
    if (BM_UNLIKELY(!sb)) return;
    if (BM_LIKELY(sb->len <= sb->cap && sb->cap - sb->len >= 24)) {
        static const char bm_dig2[200] =
            "0001020304050607080910111213141516171819"
            "2021222324252627282930313233343536373839"
            "4041424344454647484950515253545556575859"
            "6061626364656667686970717273747576777879"
            "8081828384858687888990919293949596979899";
        uint8_t tmp[24];
        size_t pos = 24;
        bool neg = v < 0;
        uint64_t n = neg ? (uint64_t)(-(v + 1)) + 1ULL : (uint64_t)v;
        while (n >= 100ULL) {
            uint64_t q = n / 100ULL;
            size_t r = (size_t)(n - q * 100ULL) * 2;
            pos -= 2;
            tmp[pos] = (uint8_t)bm_dig2[r];
            tmp[pos + 1] = (uint8_t)bm_dig2[r + 1];
            n = q;
        }
        if (n >= 10ULL) {
            size_t r = (size_t)n * 2;
            pos -= 2;
            tmp[pos] = (uint8_t)bm_dig2[r];
            tmp[pos + 1] = (uint8_t)bm_dig2[r + 1];
        } else {
            pos -= 1;
            tmp[pos] = (uint8_t)('0' + n);
        }
        if (neg) {
            pos -= 1;
            tmp[pos] = (uint8_t)'-';
        }
        size_t nbytes = 24 - pos;
        memcpy(sb->data + sb->len, tmp + pos, nbytes);
        sb->len += (uint64_t)nbytes;
        return;
    }
    (bm_strbuf_push_i64)(sb, v);
}

static inline int64_t bm_str_byte_at_inl(BmStr s, uint64_t idx) {
    if (!s.ptr || idx >= s.len) return -1;
    return (int64_t)s.ptr[idx];
}

static inline bool bm_list_set_inl(BmList** list_ptr, uint64_t idx, const void* elem) {
    if (BM_LIKELY(list_ptr != NULL)) {
        BmList* l = *list_ptr;
        if (BM_LIKELY(l != NULL
            && atomic_load_explicit(&l->rc, memory_order_acquire) == 1
            && idx < l->len
            && elem != NULL)) {
            if (l->elem_size > 0) {
                memcpy(l->data_ptr + idx * l->elem_size, elem, (size_t)l->elem_size);
            }
            return true;
        }
    }
    return (bm_list_set)(list_ptr, idx, elem);
}

static inline int64_t bm_bytes_find_byte_inl(BmBytes b, int64_t byte, uint64_t start) {
    if (!b.ptr || byte < 0 || byte > 255 || start >= b.len) return -1;
    const void* p = memchr(b.ptr + start, (int)byte, (size_t)(b.len - start));
    return p ? (int64_t)((const uint8_t*)p - b.ptr) : -1;
}

static inline int64_t bm_str_find_byte_inl(BmStr s, int64_t byte, uint64_t start) {
    if (!s.ptr || byte < 0 || byte > 255 || start >= s.len) return -1;
    const void* p = memchr(s.ptr + start, (int)byte, (size_t)(s.len - start));
    return p ? (int64_t)((const uint8_t*)p - s.ptr) : -1;
}

/* ============================================================================
 * Concurrent Ordered In-Memory Cache (cache.*)
 * ============================================================================ */

bool bm_cache_get(BmStr table, BmStr key, BmStr* out_val);
bool bm_cache_contains(BmStr table, BmStr key);
int64_t bm_cache_len(BmStr table);
int64_t bm_cache_version(BmStr table);
void bm_cache_put(BmStr table, BmStr key, BmStr val);
void bm_cache_put_scored(BmStr table, BmStr key, int64_t score, BmStr val);
bool bm_cache_put_if_absent(BmStr table, BmStr key, BmStr val);
bool bm_cache_put_scored_if_absent(BmStr table, BmStr key, int64_t score, BmStr val);
bool bm_cache_remove(BmStr table, BmStr key);
void bm_cache_clear(BmStr table);
BmList* bm_cache_values(BmStr table);
BmList* bm_cache_keys(BmStr table);
int64_t bm_cache_lock_key(BmStr table, BmStr key);
void bm_cache_unlock_key(int64_t token);

/* ============================================================================
 * Firestore Streaming Wire Transcoder & Sort-Key Intrinsics (bm_fs_*)
 * ============================================================================ */

BmStr bm_fs_decimal_sort_key(BmStr raw_dec);
BmStr bm_fs_format_rfc3339_ms(int64_t unix_ms);
int64_t bm_fs_parse_rfc3339_ms(BmStr iso);
BmStr bm_fs_encode_fields(BmStr clean_json, BmStr ts_fields_csv, BmStr dec_fields_csv);
BmStr bm_fs_decode_doc(BmStr fs_doc_json, BmStr ts_fields_csv);
BmStr bm_fs_decode_batch(BmStr batch_json, BmStr ts_fields_csv);
BmStr bm_fs_decode_query(BmStr query_json, BmStr ts_fields_csv);

#ifndef BM_NO_INLINE_MACROS
#define bm_str_len(s) bm_str_len_inl(s)
#define bm_str_eq(a, b) bm_str_eq_inl(a, b)
#define bm_str_byte_at(s, idx) bm_str_byte_at_inl(s, idx)
#define bm_str_find_byte(s, byte, start) bm_str_find_byte_inl(s, byte, start)
#define bm_str_starts_with(s, prefix) bm_str_starts_with_inl(s, prefix)
#define bm_str_ends_with(s, suffix) bm_str_ends_with_inl(s, suffix)
#define bm_bytes_len(b) bm_bytes_len_inl(b)
#define bm_bytes_byte_at(b, idx) bm_bytes_byte_at_inl(b, idx)
#define bm_bytes_find_byte(b, byte, start) bm_bytes_find_byte_inl(b, byte, start)
#define bm_bytes_from_str(s) bm_bytes_from_str_inl(s)
#define bm_list_len(list) bm_list_len_inl(list)
#define bm_list_get(list, idx, out_elem) bm_list_get_inl(list, idx, out_elem)
#define bm_list_push(list_ptr, elem) bm_list_push_inl(list_ptr, elem)
#define bm_list_set(list_ptr, idx, elem) bm_list_set_inl(list_ptr, idx, elem)
#define bm_bytebuf_len(bb) bm_bytebuf_len_inl(bb)
#define bm_bytebuf_push_byte(bb, v) bm_bytebuf_push_byte_inl(bb, v)
#define bm_bytebuf_push_str(bb, s) bm_bytebuf_push_str_inl(bb, s)
#define bm_strbuf_push_str(sb, s) bm_strbuf_push_str_inl(sb, s)
#define bm_strbuf_push_i64(sb, v) bm_strbuf_push_i64_inl(sb, v)
#endif

#ifdef __cplusplus
}
#endif

#endif /* BITMUNK_CORE_H */
