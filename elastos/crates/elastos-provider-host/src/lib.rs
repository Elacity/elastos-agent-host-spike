//! Host lifecycle adapters. Runtime owns admission, fences, transport, and audit.
#[cfg(unix)]
pub mod chain_restart;
