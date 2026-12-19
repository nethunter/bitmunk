#ifndef BITMUNK_RT_H
#define BITMUNK_RT_H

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

static inline int64_t bm_checked_add_i64(int64_t a, int64_t b, const char* file, int32_t line) {
    int64_t res = 0;
    if (__builtin_add_overflow(a, b, &res)) {
        bm_panic("integer overflow in addition", file, line);
    }
    return res;
}

static inline int64_t bm_checked_sub_i64(int64_t a, int64_t b, const char* file, int32_t line) {
    int64_t res = 0;
    if (__builtin_sub_overflow(a, b, &res)) {
        bm_panic("integer overflow in subtraction", file, line);
    }
    return res;
}

static inline int64_t bm_checked_mul_i64(int64_t a, int64_t b, const char* file, int32_t line) {
    int64_t res = 0;
    if (__builtin_mul_overflow(a, b, &res)) {
        bm_panic("integer overflow in multiplication", file, line);
    }
    return res;
}

static inline int64_t bm_checked_div_i64(int64_t a, int64_t b, const char* file, int32_t line) {
    if (b == 0) {
        bm_panic("integer division by zero", file, line);
    }
    if (a == INT64_MIN && b == -1) {
        bm_panic("integer overflow in division", file, line);
    }
    return a / b;
}

static inline int64_t bm_checked_mod_i64(int64_t a, int64_t b, const char* file, int32_t line) {
    if (b == 0) {
        bm_panic("integer modulo by zero", file, line);
    }
    if (a == INT64_MIN && b == -1) {
        bm_panic("integer overflow in modulo", file, line);
    }
    return a % b;
}

static inline int64_t bm_checked_neg_i64(int64_t a, const char* file, int32_t line) {
    if (a == INT64_MIN) {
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

/* ============================================================================
 * Byte Slices (BmBytes)
 * ============================================================================ */

typedef struct BmBytes {
    const uint8_t* ptr;
    uint64_t len;
    void* arc;
} BmBytes;

BmBytes bm_bytes_from_raw(const uint8_t* ptr, uint64_t len);
BmBytes bm_bytes_retain(BmBytes b);
void bm_bytes_release(BmBytes b);
bool bm_bytes_eq(BmBytes a, BmBytes b);
uint64_t bm_bytes_len(BmBytes b);
BmBytes bm_bytes_slice(BmBytes b, uint64_t start, uint64_t end);
int64_t bm_bytes_byte_at(BmBytes b, uint64_t idx);
BmBytes bm_bytes_concat(BmBytes a, BmBytes b);
BmStr bm_bytes_to_str(BmBytes b);
BmBytes bm_bytes_gzip(BmBytes data);

typedef struct BmByteBuf BmByteBuf;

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
void bm_sleep_ms(int64_t ms);

/* ============================================================================
 * String Builder (BmStrBuf)
 * ============================================================================ */

typedef struct BmStrBuf BmStrBuf;

BmStrBuf* bm_strbuf_new(void);
void bm_strbuf_push_str(BmStrBuf* sb, BmStr s);
void bm_strbuf_push_cstr(BmStrBuf* sb, const char* cstr);
void bm_strbuf_push_char(BmStrBuf* sb, uint32_t ch);
BmStr bm_strbuf_finish(BmStrBuf* sb);
void bm_strbuf_free(BmStrBuf* sb);

/* ============================================================================
 * Persistent / CoW Collections (BmList, BmMap, BmSet)
 * ============================================================================ */

typedef struct BmList BmList;

BmList* bm_list_new(size_t elem_size);
uint64_t bm_list_len(const BmList* list);
void bm_list_push(BmList** list_ptr, const void* elem);
bool bm_list_get(const BmList* list, uint64_t idx, void* out_elem);
bool bm_list_set(BmList** list_ptr, uint64_t idx, const void* elem);
BmList* bm_list_retain(BmList* list);
void bm_list_release(BmList* list);

typedef struct BmMap BmMap;

BmMap* bm_map_new(size_t val_size);
uint64_t bm_map_len(const BmMap* map);
void bm_map_insert(BmMap** map_ptr, BmStr key, const void* val);
bool bm_map_get(const BmMap* map, BmStr key, void* out_val);
bool bm_map_contains(const BmMap* map, BmStr key);
BmStr bm_map_key_at(const BmMap* map, uint64_t idx);
bool bm_map_val_at(const BmMap* map, uint64_t idx, void* out_val);
BmMap* bm_map_retain(BmMap* map);
void bm_map_release(BmMap* map);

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
 * Cryptography
 * ============================================================================ */

BmStr bm_crypto_sha256_hex(BmBytes data);
BmStr bm_crypto_hmac_sha256_hex(BmBytes key, BmBytes msg);
BmStr bm_crypto_argon2_hash(BmStr pwd);
bool bm_crypto_argon2_verify(BmStr pwd, BmStr hash);

/* ============================================================================
 * OS / CLI / Filesystem / Subprocess / HTTP
 * ============================================================================ */

void bm_io_println(BmStr msg);
void bm_io_eprintln(BmStr msg);

bool bm_fs_read_to_str(BmStr path, BmStr* out_content, BmStr* out_err);
bool bm_fs_write_str(BmStr path, BmStr content, BmStr* out_err);
bool bm_fs_read_bytes(BmStr path, BmBytes* out_bytes, BmStr* out_err);
bool bm_fs_write_bytes(BmStr path, BmBytes data, BmStr* out_err);
bool bm_fs_mkdir_all(BmStr path, BmStr* out_err);
bool bm_fs_exists(BmStr path);
bool bm_fs_read_dir(BmStr path, BmList** out_entries, BmStr* out_err);
bool bm_fs_is_dir(BmStr path);
bool bm_fs_remove_file(BmStr path, BmStr* out_err);
int64_t bm_fs_mtime_ms(BmStr path);
bool bm_fs_canonicalize(BmStr path, BmStr* out_val, BmStr* out_err);

bool bm_env_get(BmStr name, BmStr* out_val);
BmStr bm_env_cwd(void);
BmList* bm_cli_args(void);

bool bm_proc_run(
    BmStr cmd,
    const BmList* args,
    BmStr* out_stdout,
    BmStr* out_stderr,
    int32_t* out_code,
    BmStr* out_err
);

bool bm_proc_exec_inherit(
    BmStr cmd,
    const BmList* args,
    int64_t* out_code,
    BmStr* out_err
);

bool bm_http_get(
    BmStr url,
    int32_t* out_status,
    BmStr* out_body,
    BmStr* out_err
);

bool bm_http_post_json(
    BmStr url,
    BmStr body,
    const BmMap* headers,
    int32_t* out_status,
    BmStr* out_body,
    BmStr* out_err
);

bool bm_http_request(
    BmStr method,
    BmStr url,
    const BmList* headers,
    BmBytes body,
    BmStr* out_resp_json,
    BmStr* out_err
);

typedef BmStr (*BmHttpHandlerFn)(BmStr method, BmStr path, BmStr body, void* user_ctx);

bool bm_http_serve_once(
    uint16_t port,
    BmHttpHandlerFn handler,
    void* user_ctx,
    BmStr* out_err
);

bool bm_http_serve(
    BmStr host,
    uint16_t port,
    BmHttpHandlerFn handler,
    void* user_ctx,
    BmStr* out_err
);

/* ============================================================================
 * Structured Concurrency
 * ============================================================================ */

typedef void (*BmTaskFn)(void* env, void* out_result);

typedef struct BmParTask {
    BmTaskFn fn;
    void* env;
    void* out_result;
} BmParTask;

bool bm_par_run(BmParTask* tasks, uint64_t count, BmDuration timeout, BmStr* out_err);

bool bm_par_map_run(
    const void* items,
    uint64_t count,
    size_t item_size,
    void* out_results,
    size_t result_size,
    uint64_t limit,
    BmDuration timeout,
    void (*map_fn)(const void* item, void* env, void* out_result),
    void* env,
    BmStr* out_err
);

bool bm_race_run(
    BmParTask* tasks,
    uint64_t count,
    BmDuration timeout,
    uint64_t* out_winner_idx,
    BmStr* out_err
);

typedef struct BmChannel BmChannel;

BmChannel* bm_channel_new(size_t elem_size, uint64_t capacity);
bool bm_channel_send(BmChannel* ch, const void* elem);
bool bm_channel_recv(BmChannel* ch, void* out_elem);
void bm_channel_close(BmChannel* ch);
BmChannel* bm_channel_retain(BmChannel* ch);
void bm_channel_release(BmChannel* ch);

/* ============================================================================
 * Liveness Telemetry
 * ============================================================================ */

typedef struct BmCovSite {
    uint64_t id;
    const char* fn_name;
    const char* file;
    int32_t line;
} BmCovSite;

void bm_liveness_init(
    const char* path,
    const BmCovSite* sites,
    _Atomic uint64_t* counters,
    size_t count,
    int32_t is_test_run
);

void bm_liveness_flush(void);

#ifdef __cplusplus
}
#endif

#endif /* BITMUNK_RT_H */
