#ifndef BITMUNK_CRYPTO_H
#define BITMUNK_CRYPTO_H

#include "bitmunk_core.h"

#ifdef __cplusplus
extern "C" {
#endif

/* ============================================================================
 * Cryptography
 * ============================================================================ */

BmStr bm_crypto_sha256_hex(BmBytes data);
BmStr bm_crypto_hmac_sha256_hex(BmBytes key, BmBytes msg);
BmStr bm_crypto_argon2_hash(BmStr pwd);
bool bm_crypto_argon2_verify(BmStr pwd, BmStr hash);

#ifdef __cplusplus
}
#endif

#endif /* BITMUNK_CRYPTO_H */
