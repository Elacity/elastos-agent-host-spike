//! Foreign-user enclave primitives: validated slot IDs, errors, and locked RAM keys.

pub mod key;
pub mod manager;
pub mod recovery;
pub mod store;
pub mod wipe;
pub use key::{EnclaveKey, EnclaveKeyId, ENCLAVE_KEY_BYTES};
pub use manager::{EnclaveHandle, EnclaveManager, ShutdownReceipt};
pub use recovery::{recover_abandoned_enclaves, RecoverySummary};
pub use store::{EnclaveRelPath, EnclaveStore};

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::{fmt, path::Path, sync::Arc};

static RECORD_HOST_ENCLAVES: AtomicBool = AtomicBool::new(false);
static HOST_ENCLAVE_SEAM: Mutex<Option<Option<Arc<EnclaveManager>>>> = Mutex::new(None);

/// The primary host owns this guard inside the lifetime of its host lock.
pub struct HostEnclaves {
    pub manager: Arc<EnclaveManager>,
}

/// Home can still run when enclave storage is unavailable.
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

/// Tests arm this before the host starts. Production leaves it off, so publish
/// keeps no extra manager reference.
pub fn arm_host_enclave_seam() {
    *HOST_ENCLAVE_SEAM
        .lock()
        .unwrap_or_else(|poison| poison.into_inner()) = None;
    RECORD_HOST_ENCLAVES.store(true, Ordering::Release);
}

/// Record the enclaves this host closes when its server returns.
pub fn publish_host_enclaves(enclaves: Option<&HostEnclaves>) {
    if !RECORD_HOST_ENCLAVES.load(Ordering::Acquire) {
        return;
    }
    let manager = enclaves.map(|enclaves| Arc::clone(&enclaves.manager));
    *HOST_ENCLAVE_SEAM
        .lock()
        .unwrap_or_else(|poison| poison.into_inner()) = Some(manager);
}

/// `None` before publish. `Some(None)` means the host started without enclaves.
pub fn published_host_enclaves() -> Option<Option<Arc<EnclaveManager>>> {
    HOST_ENCLAVE_SEAM
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone()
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
    MemoryLockFailed { detail: String },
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
