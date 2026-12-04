//! Worker-owned lifetime supervision, independent of launch input and guest work.
#[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
mod parent_watch;
#[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
pub use parent_watch::watch_home;
