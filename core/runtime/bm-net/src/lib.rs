//! Structured concurrency scheduler and HTTP client/server runtime for Bitmunk.

pub mod scheduler;

pub use scheduler::*;

pub fn abi_version() -> u32 {
    1
}
