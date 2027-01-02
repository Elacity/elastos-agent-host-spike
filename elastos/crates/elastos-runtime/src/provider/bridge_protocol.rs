//! Shared provider wire types and typed bridge errors.

use serde::{Deserialize, Serialize};

use super::registry::{ProviderError, ProviderTransfer};

// === Wire protocol types (mirror capsules/localhost-provider/src/main.rs) ===

/// Only a successful shared file lock can construct a content guard.
#[cfg(unix)]
pub struct LifecycleReader(std::fs::File);

#[cfg(unix)]
impl LifecycleReader {
    pub fn try_shared(file: std::fs::File) -> std::io::Result<Self> {
        file.try_lock_shared()?;
        Ok(Self(file))
    }
}

#[cfg(unix)]
impl Drop for LifecycleReader {
    fn drop(&mut self) {
        // Release even if another process inherited the descriptor.
        let _ = self.0.unlock();
    }
}

/// Metadata carries no content authority. Content holds both applicable
/// lifecycle locks until the helper replies or the transport closes.
#[cfg(unix)]
pub enum ObjectLifecycle {
    Metadata,
    Content {
        local: LifecycleReader,
        parent: Option<LifecycleReader>,
    },
}

#[cfg(unix)]
pub struct ObjectLine {
    pub wire: Box<dyn std::ops::Deref<Target = String> + Send>,
    pub lifecycle: ObjectLifecycle,
}

impl ProviderTransfer {
    pub fn as_str(self) -> &'static str {
        match self {
            ProviderTransfer::Json => "json",
            ProviderTransfer::Bytes => "bytes",
            ProviderTransfer::Stream => "stream",
        }
    }
}

/// Request from runtime to provider capsule
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum ProviderRequest {
    /// Initialize the provider
    Init { config: ProviderConfig },

    /// Read file contents
    Read {
        path: String,
        token: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        offset: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        length: Option<u64>,
    },

    /// Write file contents
    Write {
        path: String,
        token: String,
        content: Vec<u8>,
        #[serde(default)]
        append: bool,
    },

    /// List directory contents
    List { path: String, token: String },

    /// Delete file or directory
    Delete {
        path: String,
        token: String,
        #[serde(default)]
        recursive: bool,
    },

    /// Get file/directory metadata
    Stat { path: String, token: String },

    /// Create directory
    Mkdir {
        path: String,
        token: String,
        #[serde(default)]
        parents: bool,
    },

    /// Check if path exists
    Exists { path: String, token: String },

    /// Shutdown the provider
    Shutdown,
}

/// Response from provider capsule to runtime
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ProviderResponse {
    /// Operation succeeded
    Ok {
        #[serde(default)]
        data: Option<serde_json::Value>,
    },

    /// Operation failed
    Error { code: String, message: String },
}

/// Provider configuration
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProviderConfig {
    /// Base path for all operations (sandbox root)
    #[serde(default)]
    pub base_path: String,

    /// Allowed path prefixes (relative to base_path)
    #[serde(default)]
    pub allowed_paths: Vec<String>,

    /// Read-only mode
    #[serde(default)]
    pub read_only: bool,

    /// Hex-encoded AES-256 encryption key (empty = no encryption)
    #[serde(default)]
    pub encryption_key: String,

    /// Provider-specific configuration (passed through to provider init)
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub extra: serde_json::Value,
}

/// The data directory ipfs-provider would choose from this process environment
/// before a confined start clears that environment.
pub(crate) fn inherited_data_dir() -> std::path::PathBuf {
    if let Ok(dir) = std::env::var("ELASTOS_DATA_DIR") {
        let dir = dir.trim();
        if !dir.is_empty() {
            return std::path::PathBuf::from(dir);
        }
    }
    if let Ok(parent) = std::env::var("ELASTOS_HOME_LAUNCH_TRUSTED_AUTH_DATA_DIR") {
        let parent = std::path::PathBuf::from(parent);
        if parent.is_absolute() && parent.join("ipfs-repo").join("config").is_file() {
            return parent;
        }
    }
    if let Ok(dir) = std::env::var("XDG_DATA_HOME") {
        let dir = dir.trim();
        if !dir.is_empty() {
            return std::path::PathBuf::from(dir).join("elastos");
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        let home = std::path::PathBuf::from(home);
        if cfg!(target_os = "macos") {
            return home.join("Library/Application Support/elastos");
        }
        return home.join(".local/share/elastos");
    }
    std::path::PathBuf::from("/tmp/elastos")
}

// === Bridge errors ===

/// Errors from provider bridge operations
#[derive(Debug)]
pub enum BridgeError {
    /// Failed to spawn provider process
    Spawn(std::io::Error),
    /// Provider initialization failed
    InitFailed(String),
    /// Request timed out
    Timeout,
    /// Provider process exited unexpectedly
    ProcessExited,
    /// Failed to serialize/deserialize
    Serde(serde_json::Error),
    /// I/O error
    Io(std::io::Error),
    /// Provider returned an error
    Provider { code: String, message: String },
    /// Background provider I/O task failed
    TaskJoin(String),
    /// The Runtime refused to start a provider; it names the reason verbatim.
    Refused(String),
    /// The object helper was not given a public runtime DID.
    NoPublicRuntimeDid,
    /// The request's dispatch fence refused it before any byte was written.
    /// The provider process is untouched, so this is no transport failure.
    DispatchRefused(String),
}

/// The text of [`BridgeError::ProcessExited`] and the prefix of
/// [`BridgeError::Io`], which a capsule provider carries as a provider
/// error's message.
const BRIDGE_PROCESS_EXITED: &str = "provider process exited unexpectedly";
const BRIDGE_IO_ERROR_PREFIX: &str = "I/O error: ";

impl std::fmt::Display for BridgeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BridgeError::Spawn(e) => write!(f, "failed to spawn provider: {}", e),
            BridgeError::InitFailed(msg) => write!(f, "provider init failed: {}", msg),
            BridgeError::Timeout => write!(f, "provider request timed out"),
            BridgeError::ProcessExited => f.write_str(BRIDGE_PROCESS_EXITED),
            BridgeError::Serde(e) => write!(f, "serialization error: {}", e),
            BridgeError::Io(e) => write!(f, "{BRIDGE_IO_ERROR_PREFIX}{}", e),
            BridgeError::Provider { code, message } => {
                write!(f, "provider error [{}]: {}", code, message)
            }
            BridgeError::TaskJoin(message) => {
                write!(f, "provider bridge task failed: {}", message)
            }
            BridgeError::Refused(message) => write!(f, "{}", message),
            BridgeError::NoPublicRuntimeDid => {
                write!(f, "object helper spawn refused: no public runtime DID")
            }
            BridgeError::DispatchRefused(message) => {
                write!(f, "provider dispatch refused: {message}")
            }
        }
    }
}

impl std::error::Error for BridgeError {}

/// Whether a capsule provider's error is its bridge's transport failure:
/// the provider process exited, or its pipe I/O failed. Such a provider
/// answers nothing more, so its registration is dead.
pub fn is_bridge_transport_failure(error: &ProviderError) -> bool {
    matches!(
        error,
        ProviderError::Provider(message)
            if message == BRIDGE_PROCESS_EXITED || message.starts_with(BRIDGE_IO_ERROR_PREFIX)
    )
}

static SCHEMES: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<&'static str>>> =
    std::sync::OnceLock::new();

pub(super) const PROVIDER_SCHEME_INTERNER_FULL: &str = "provider_scheme_interner_full";
pub(super) const EMPTY_SCHEME_CLAIM: &str = "empty scheme claim";

/// Each scheme has one process-lifetime allocation; exhausted capacity refuses a claim.
pub(super) fn intern_scheme(scheme: String) -> Result<&'static str, &'static str> {
    if scheme.is_empty() {
        return Err(EMPTY_SCHEME_CLAIM);
    }
    let mut schemes = SCHEMES
        .get_or_init(Default::default)
        .lock()
        .expect("scheme interner lock");
    if let Some(existing) = schemes.get(scheme.as_str()) {
        return Ok(*existing);
    }
    if schemes.len() == 256 {
        return Err(PROVIDER_SCHEME_INTERNER_FULL);
    }
    let scheme = Box::leak(scheme.into_boxed_str());
    schemes.insert(scheme);
    Ok(scheme)
}

/// Reserve one interned scheme before a provider process is created.
/// A full table refuses the claim and does not allocate another entry.
pub fn reserve_provider_scheme(scheme: &str) -> Result<&'static str, &'static str> {
    intern_scheme(scheme.to_string())
}

/// Whether this process has already reserved `scheme`.
pub fn provider_scheme_interned(scheme: &str) -> bool {
    SCHEMES.get().is_some_and(|schemes| {
        schemes
            .lock()
            .expect("scheme interner lock")
            .contains(scheme)
    })
}

#[cfg(test)]
mod scheme_tests {
    use super::*;
    #[test]
    fn schemes_are_reused_and_bounded() {
        use elastos_common::test_process::TestCommand as _;
        const MARKER: &str = "ELASTOS_INTERNER_LIMIT_TEST";
        if std::env::var_os(MARKER).is_none() {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "provider::bridge_protocol::scheme_tests::schemes_are_reused_and_bounded",
                ])
                .env(MARKER, "1")
                .test_status()
                .unwrap();
            assert!(status.success());
            return;
        }
        assert_eq!(intern_scheme(String::new()), Err(EMPTY_SCHEME_CLAIM));
        assert_ne!(EMPTY_SCHEME_CLAIM, PROVIDER_SCHEME_INTERNER_FULL);
        let first = intern_scheme("example".into()).expect("example");
        assert!(std::ptr::eq(
            first,
            intern_scheme("example".into()).expect("example again")
        ));
        for index in 1..256 {
            assert!(intern_scheme(format!("fixture-{index}")).is_ok());
        }
        assert_eq!(
            intern_scheme("over-capacity".into()),
            Err(PROVIDER_SCHEME_INTERNER_FULL)
        );
        assert!(std::ptr::eq(
            first,
            intern_scheme("example".into()).expect("example stays")
        ));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            use super::super::bridge::CapsuleProvider;
            use super::super::registry::{Provider as _, ProviderRegistry};
            let registry = ProviderRegistry::new();
            let bridge = std::sync::Arc::new(super::super::bridge::ProviderBridge::from_io(
                tokio::io::empty(),
                tokio::io::sink(),
            ));
            let provider = CapsuleProvider::with_scheme(bridge, "over-capacity");
            assert!(provider.schemes().is_empty());
            assert_eq!(
                provider.scheme_refusal(),
                Some(PROVIDER_SCHEME_INTERNER_FULL)
            );
            let error = registry
                .register("builtin:overflow", std::sync::Arc::new(provider), false)
                .await
                .expect_err("a full interner still registered");
            let text = error.to_string();
            assert!(text.contains(PROVIDER_SCHEME_INTERNER_FULL), "{text}");
            assert!(!text.contains("invalid claim"), "{text}");
        });
    }
}
