#ifndef BITMUNK_OS_H
#define BITMUNK_OS_H

#include "bitmunk_core.h"

#ifdef __cplusplus
extern "C" {
#endif

/* ============================================================================
 * OS / CLI / Filesystem / Subprocess
 * ============================================================================ */

void bm_io_println(BmStr msg);
void bm_io_eprintln(BmStr msg);

bool bm_fs_read_to_str(BmStr path, BmStr* out_content, BmStr* out_err);
bool bm_fs_write_str(BmStr path, BmStr content, BmStr* out_err);
bool bm_fs_append_str(BmStr path, BmStr content, BmStr* out_err);
bool bm_fs_read_bytes(BmStr path, BmBytes* out_bytes, BmStr* out_err);
bool bm_fs_write_bytes(BmStr path, BmBytes data, BmStr* out_err);
bool bm_fs_mkdir_all(BmStr path, BmStr* out_err);
bool bm_fs_exists(BmStr path);
bool bm_fs_read_dir(BmStr path, BmList** out_entries, BmStr* out_err);
bool bm_fs_is_dir(BmStr path);
bool bm_fs_remove_file(BmStr path, BmStr* out_err);
bool bm_fs_rename(BmStr src, BmStr dst, BmStr* out_err);
bool bm_fs_hard_link(BmStr src, BmStr dst, BmStr* out_err);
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

#endif /* BITMUNK_OS_H */
