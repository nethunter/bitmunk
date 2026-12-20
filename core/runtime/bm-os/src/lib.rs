//! OS, filesystem, environment, CLI args, subprocess, and liveness telemetry runtime.

pub mod liveness;
pub mod os_rt;

pub use liveness::*;
pub use os_rt::*;

pub fn abi_version() -> u32 {
    1
}
