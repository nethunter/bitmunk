#ifndef BITMUNK_NET_H
#define BITMUNK_NET_H

#include "bitmunk_core.h"

#ifdef __cplusplus
extern "C" {
#endif

/* ============================================================================
 * HTTP Client / Server
 * ============================================================================ */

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

bool bm_http_call_raw(
    BmStr method,
    BmStr url,
    const BmList* headers,
    BmStr body,
    int32_t* out_status,
    BmStr* out_body,
    BmStr* out_err
);

bool bm_gcp_metadata_project_id(
    BmStr* out_proj,
    BmStr* out_err
);

bool bm_gcp_firestore_request(
    BmStr method,
    BmStr url,
    BmStr project_id,
    BmStr database_id,
    BmStr auth_mode,
    BmStr explicit_bearer,
    BmStr body,
    int32_t* out_status,
    BmStr* out_body,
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

#ifdef __cplusplus
}
#endif

#endif /* BITMUNK_NET_H */
