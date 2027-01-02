//! Foreign-user enclave primitives: validated slot IDs, errors, and locked RAM keys.

pub(crate) mod bridge;
pub mod key;
pub mod manager;
pub mod recovery;
pub mod store;
pub mod wipe;
#[cfg(all(
    test,
    not(elastos_unsupported_os_check),
    any(target_os = "linux", target_os = "macos")
))]
pub(crate) use key::imp::tests::KEY_TEST_LOCK;
pub use key::{EnclaveKey, EnclaveKeyId, ENCLAVE_KEY_BYTES};
pub use manager::{EnclaveHandle, EnclaveManager, ShutdownReceipt};
pub use recovery::{recover_abandoned_enclaves, RecoverySummary};
pub use store::{EnclaveRelPath, EnclaveStore};

use std::{fmt, path::Path, sync::Arc};

/// Serve pins the launch authority before serving requests. A managed child
/// keeps its own storage but uses the gateway's trust decision.
pub fn capture_launch_host_trust(data_dir: &Path) {
    crate::host_trust::capture_at_startup(&crate::api::gateway::home_launch_auth_data_dir(
        data_dir,
    ));
}

/// The primary host owns this guard inside the lifetime of its host lock.
pub struct HostEnclaves {
    pub manager: Arc<EnclaveManager>,
}

/// Home can still run when enclave storage is unavailable.
/// The caller owns the guard. The process has no global manager accessor.
///
/// ```compile_fail
/// let _ = elastos_server::enclave::published_host_enclaves();
/// ```
pub fn start_host_enclaves(data_dir: &Path) -> Option<HostEnclaves> {
    match EnclaveManager::new(data_dir) {
        Ok(manager) => Some(HostEnclaves {
            manager: Arc::new(manager),
        }),
        Err(e) => {
            tracing::warn!("enclaves unavailable: {e}");
            None
        }
    }
}

impl Drop for HostEnclaves {
    fn drop(&mut self) {
        shutdown_host_enclaves(Some(self));
    }
}

/// Close every slot this host still owns. A second call, including `Drop`, is empty.
pub fn shutdown_host_enclaves(enclaves: Option<&HostEnclaves>) {
    let Some(enclaves) = enclaves else {
        return;
    };
    for (_, result) in enclaves.manager.shutdown_all() {
        if let Err(error) = result {
            tracing::warn!("enclave shutdown failed: {error}");
        }
    }
}

/// Maximum length in bytes of a validated [`EnclaveId`].
pub const MAX_ENCLAVE_ID_BYTES: usize = 64;
/// Validated ASCII slug (`[a-z0-9_-]`, 1..=64 bytes) identifying a foreign-user enclave.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EnclaveId(String);
impl EnclaveId {
    pub fn parse(raw: &str) -> Result<Self, EnclaveError> {
        let ok = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_';
        let valid = !raw.is_empty() && raw.len() <= MAX_ENCLAVE_ID_BYTES && raw.bytes().all(ok);
        valid
            .then(|| Self(raw.to_string()))
            .ok_or(EnclaveError::InvalidEnclaveId)
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl fmt::Display for EnclaveId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Plain-words refusals returned by foreign-user enclave operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnclaveError {
    Closed,
    InvalidEnclaveId,
    InvalidPath,
    UnsupportedPlatform,
    WipeVerificationFailed,
    /// The slot is removed, but the disk did not confirm it.
    RemovalUnconfirmed,
    MemoryLockFailed {
        detail: String,
    },
    KeyEntropyInvalid,
    UnsafeSlot(&'static str),
    NotFound,
    AuthenticationFailed,
    LimitExceeded(String),
    OsCallFailed(&'static str, String),
}
impl fmt::Display for EnclaveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Closed => f.write_str("enclave is closed"),
            Self::InvalidEnclaveId => f.write_str("enclave id refused: must be 1..=64 [a-z0-9_-]"),
            Self::InvalidPath => f.write_str("enclave path refused: invalid relative path"),
            Self::UnsupportedPlatform => f.write_str("enclave refused: unsupported OS"),
            Self::WipeVerificationFailed => f.write_str("enclave wipe failed verification"),
            Self::RemovalUnconfirmed => f.write_str("enclave removal is not confirmed on disk"),
            Self::MemoryLockFailed { detail } => write!(
                f,
                "enclave key is refused: mlock failed ({detail}); raise the process memory-lock limit (RLIMIT_MEMLOCK / ulimit -l / LimitMEMLOCK)"
            ),
            Self::KeyEntropyInvalid => f.write_str("enclave key refused: generated key was zero"),
            Self::UnsafeSlot(why) => write!(f, "enclave slot refused: {why}"),
            Self::NotFound => f.write_str("enclave file not found"),
            Self::AuthenticationFailed => f.write_str("enclave file refused: auth failed"),
            Self::LimitExceeded(why) => write!(f, "enclave limit refused: {why}"),
            Self::OsCallFailed(op, d) => write!(f, "enclave refused: {op} failed ({d})"),
        }
    }
}
impl std::error::Error for EnclaveError {}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn enclave_id_accepts_valid_slugs_and_refuses_unsafe_inputs() {
        assert_eq!(EnclaveId::parse("enc-01_a").unwrap().as_str(), "enc-01_a");
        let max = "a".repeat(MAX_ENCLAVE_ID_BYTES);
        assert_eq!(EnclaveId::parse(&max).unwrap().as_str(), max);
        let over = "a".repeat(MAX_ENCLAVE_ID_BYTES + 1);
        assert_eq!(EnclaveId::parse(&over), Err(EnclaveError::InvalidEnclaveId));
        for bad in ["", ".", "..", "a.b", "a/b", "a\\b", "A", "a b", "a\0b"] {
            assert_eq!(EnclaveId::parse(bad), Err(EnclaveError::InvalidEnclaveId));
        }
    }
}
