//! Host-side provider supervision.
#![cfg(unix)]

#[cfg(all(feature = "test-hooks", not(debug_assertions)))]
compile_error!("elastos-provider-fence feature `test-hooks` is forbidden in release builds");

mod process_end;
#[cfg(target_os = "macos")]
pub use process_end::ChildAndOwner;
pub use process_end::ProcessEnd;
pub mod process_group;
pub use process_group::{signal_provider_tree, ForkChild, ForkStartError, GroupChild, ProviderPid};

#[cfg(feature = "test-hooks")]
pub use process_group::test_hooks;
