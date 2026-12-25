//! Core Bitmunk runtime types, ARC, request arena, strings, bytes, gzip,
//! collections, and fast strict RFC 8259 JSON.

pub mod cache_rt;
pub mod firestore_rt;
pub mod gzip;
pub mod json_rt;
pub mod types_rt;

pub use cache_rt::*;
pub use firestore_rt::*;
pub use gzip::*;
pub use types_rt::*;

pub fn abi_version() -> u32 {
    1
}
