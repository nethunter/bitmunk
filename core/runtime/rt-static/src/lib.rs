//! Full runtime static library (`libbitmunk_rt.a`) for Bitmunk (.bm).
//! Combines `bm-core`, `bm-os`, `bm-crypto`, and `bm-net`.

pub use bm_core::{cache_rt, firestore_rt, gzip, types_rt};
pub use bm_core::cache_rt::*;
pub use bm_core::firestore_rt::*;
pub use bm_core::gzip::*;
pub use bm_core::types_rt::*;
pub use bm_crypto::{
    bm_crypto_argon2_hash, bm_crypto_argon2_verify, bm_crypto_hmac_sha256_hex,
    bm_crypto_sha256_hex,
};
pub use bm_net::scheduler;
pub use bm_net::scheduler::*;
pub use bm_os::{liveness, os_rt};
pub use bm_os::liveness::*;
pub use bm_os::os_rt::*;

#[no_mangle]
pub extern "C" fn bm_rt_abi_version() -> u32 {
    bm_core::abi_version()
        + bm_os::abi_version()
        + bm_crypto::abi_version()
        + bm_net::abi_version()
}
