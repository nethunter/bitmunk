//! Core Bitmunk runtime types, ARC, strings, bytes, gzip, collections, and JSON.

pub mod gzip;
pub mod types_rt;

pub use gzip::*;
pub use types_rt::*;

pub fn abi_version() -> u32 {
    1
}
