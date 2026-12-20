//! Exercise the same worker with a short deadline and enough fuel to isolate epochs.
#[path = "../src/main.rs"]
pub mod worker;

#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
use elastos_compute::providers::run_v1_epoch_test as run_v1;

use worker::main;
