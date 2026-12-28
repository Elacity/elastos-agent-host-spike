//! Windows provider bridge boundary. Windows has no confined provider launcher.
//! Keep protocol types available to callers and refuse every provider start.

use super::checked_executable::CheckedExecutable;
use super::registry::{Provider, ProviderError, ResourceRequest, ResourceResponse};
use elastos_common::ProviderAuthority;
use std::path::Path;
use std::sync::Arc;

const WINDOWS_PROVIDER_REFUSAL: &str =
    "provider start is refused: no confined provider launcher on Windows";

fn refuse_checked(binary_path: &CheckedExecutable) -> BridgeError {
    match binary_path.verify_at_spawn() {
        Err(reason) => BridgeError::Refused(reason),
        Ok(prepared) => {
            let _ = prepared.exec_path();
            BridgeError::Refused(super::checked_executable::WINDOWS_CHECKED_PROVIDER.into())
        }
    }
}

/// Keep registry request deadlines available when the Windows bridge refuses a start.
pub(super) const REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

pub use super::bridge_protocol::{
    is_bridge_transport_failure, BridgeError, ProviderConfig, ProviderRequest, ProviderResponse,
};

/// A confined provider handle. Windows cannot construct one through a start.
pub struct Confined {
    bridge: Arc<ProviderBridge>,
}

impl Confined {
    pub fn bridge(&self) -> &Arc<ProviderBridge> {
        &self.bridge
    }
}

/// Windows bridge has no process or transport handle.
pub struct ProviderBridge;

impl ProviderBridge {
    pub async fn spawn_stdio(
        binary_path: &CheckedExecutable,
        _config: ProviderConfig,
    ) -> Result<Self, BridgeError> {
        Err(refuse_checked(binary_path))
    }

    pub async fn spawn_webspace(
        binary_path: &CheckedExecutable,
        _config: ProviderConfig,
    ) -> Result<Self, BridgeError> {
        Err(refuse_checked(binary_path))
    }

    pub async fn spawn_exit(
        binary_path: &CheckedExecutable,
        _config: ProviderConfig,
    ) -> Result<Self, BridgeError> {
        Err(refuse_checked(binary_path))
    }

    pub async fn spawn_ipfs(
        binary_path: &CheckedExecutable,
        _config: ProviderConfig,
        _home: &Path,
    ) -> Result<Self, BridgeError> {
        Err(refuse_checked(binary_path))
    }

    pub async fn spawn_browser_engine(
        binary_path: &CheckedExecutable,
        _config: ProviderConfig,
    ) -> Result<Self, BridgeError> {
        Err(refuse_checked(binary_path))
    }

    pub async fn spawn_content_block_graph(
        binary_path: &CheckedExecutable,
        _config: ProviderConfig,
    ) -> Result<Self, BridgeError> {
        Err(refuse_checked(binary_path))
    }

    pub async fn spawn_media(
        binary_path: &CheckedExecutable,
        _config: ProviderConfig,
    ) -> Result<Self, BridgeError> {
        Err(refuse_checked(binary_path))
    }

    pub async fn spawn_availability(
        binary_path: &CheckedExecutable,
        _config: ProviderConfig,
    ) -> Result<Self, BridgeError> {
        Err(refuse_checked(binary_path))
    }

    pub async fn spawn_custody(
        binary_path: &CheckedExecutable,
        _config: ProviderConfig,
        _home: &Path,
    ) -> Result<Self, BridgeError> {
        Err(refuse_checked(binary_path))
    }

    pub async fn spawn_protect(
        binary_path: &CheckedExecutable,
        _config: ProviderConfig,
    ) -> Result<Self, BridgeError> {
        Err(refuse_checked(binary_path))
    }

    pub async fn spawn_tunnel(
        binary_path: &CheckedExecutable,
        _config: ProviderConfig,
    ) -> Result<Self, BridgeError> {
        Err(refuse_checked(binary_path))
    }

    pub async fn spawn_site(
        binary_path: &CheckedExecutable,
        _config: ProviderConfig,
    ) -> Result<Self, BridgeError> {
        Err(refuse_checked(binary_path))
    }

    pub fn inherited_data_dir() -> std::path::PathBuf {
        super::bridge_protocol::inherited_data_dir()
    }

    pub async fn spawn_confined(
        _component_key: &str,
        _authority: &ProviderAuthority,
        binary_path: &CheckedExecutable,
        _storage_root: &Path,
        _config: ProviderConfig,
    ) -> Result<Confined, BridgeError> {
        Err(refuse_checked(binary_path))
    }

    pub async fn spawn_path_allow(
        _component_key: &str,
        _authority: &ProviderAuthority,
        binary_path: &CheckedExecutable,
        _data_dir: &Path,
        _config: ProviderConfig,
    ) -> Result<Confined, BridgeError> {
        Err(refuse_checked(binary_path))
    }

    /// A test transport still has no provider execution path on Windows.
    pub fn from_io(
        _reader: impl tokio::io::AsyncBufRead + Unpin + Send + 'static,
        _writer: impl tokio::io::AsyncWrite + Unpin + Send + 'static,
    ) -> Self {
        Self
    }

    pub async fn request(&self, _req: ProviderRequest) -> Result<ProviderResponse, BridgeError> {
        Err(BridgeError::Refused(WINDOWS_PROVIDER_REFUSAL.into()))
    }

    pub async fn send_raw(
        &self,
        _request: &serde_json::Value,
    ) -> Result<serde_json::Value, BridgeError> {
        Err(BridgeError::Refused(WINDOWS_PROVIDER_REFUSAL.into()))
    }

    pub async fn exited(&self) -> Option<i32> {
        None
    }

    pub async fn clone_exit_watch(&self) -> Option<tokio::sync::watch::Receiver<Option<i32>>> {
        None
    }

    pub async fn shutdown(&self) -> Result<(), BridgeError> {
        Ok(())
    }
}

/// A provider adapter that can only report Windows refusal.
pub struct CapsuleProvider {
    bridge: Arc<ProviderBridge>,
    scheme: &'static str,
    refusal: Option<&'static str>,
    top_level: bool,
}

impl CapsuleProvider {
    pub fn new(bridge: Arc<ProviderBridge>) -> Self {
        Self::with_scheme(bridge, "localhost")
    }

    pub fn with_scheme(bridge: Arc<ProviderBridge>, scheme: impl Into<String>) -> Self {
        Self::with_scheme_routing(bridge, scheme, true)
    }

    pub fn with_elastos_namespace(bridge: Arc<ProviderBridge>, scheme: impl Into<String>) -> Self {
        Self::with_scheme_routing(bridge, scheme, false)
    }

    fn with_scheme_routing(
        bridge: Arc<ProviderBridge>,
        scheme: impl Into<String>,
        top_level: bool,
    ) -> Self {
        let (scheme, refusal) = match super::bridge_protocol::intern_scheme(scheme.into()) {
            Ok(scheme) => (scheme, None),
            Err(refusal) => ("", Some(refusal)),
        };
        Self {
            bridge,
            scheme,
            refusal,
            top_level,
        }
    }

    fn reject_uninterned_scheme(&self) -> Result<(), ProviderError> {
        match self.refusal {
            Some(refusal) => Err(ProviderError::PermissionDenied(refusal.to_string())),
            None => Ok(()),
        }
    }

    pub fn from_confined(confined: Confined, scheme: impl Into<String>) -> Self {
        Self::with_scheme(confined.bridge, scheme)
    }

    pub fn bridge(&self) -> &Arc<ProviderBridge> {
        &self.bridge
    }
}

#[async_trait::async_trait]
impl Provider for CapsuleProvider {
    async fn handle(&self, _request: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        self.reject_uninterned_scheme()?;
        Err(ProviderError::Provider(WINDOWS_PROVIDER_REFUSAL.into()))
    }

    fn schemes(&self) -> Vec<&'static str> {
        if self.refusal.is_some() {
            Vec::new()
        } else {
            vec![self.scheme]
        }
    }

    fn scheme_refusal(&self) -> Option<&'static str> {
        self.refusal
    }

    fn name(&self) -> &'static str {
        "capsule-provider"
    }

    fn top_level_scheme(&self) -> bool {
        self.top_level
    }

    async fn send_raw(
        &self,
        _request: &serde_json::Value,
    ) -> Result<serde_json::Value, ProviderError> {
        self.reject_uninterned_scheme()?;
        Err(ProviderError::Provider(WINDOWS_PROVIDER_REFUSAL.into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn windows_worker_path_allow_refuses_before_spawn() {
        let checked = CheckedExecutable::pinned(
            Path::new("missing-worker.exe"),
            "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        )
        .unwrap();
        let authority = serde_json::from_value(serde_json::json!({
            "reason":"Windows worker refusal", "capabilities":[], "audit_events":[], "rights":[]
        }))
        .unwrap();
        let error = ProviderBridge::spawn_path_allow(
            "elastos-component-worker",
            &authority,
            &checked,
            Path::new("."),
            ProviderConfig::default(),
        )
        .await
        .err()
        .expect("Windows refuses worker launch");
        assert!(matches!(error, BridgeError::Refused(reason)
            if reason == super::super::checked_executable::WINDOWS_CHECKED_PROVIDER));
    }

    #[tokio::test]
    async fn windows_provider_start_refuses_before_spawn() {
        let checked = CheckedExecutable::pinned(
            Path::new("missing-provider.exe"),
            "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        )
        .expect("pin");
        let error = ProviderBridge::spawn_stdio(&checked, ProviderConfig::default())
            .await
            .err()
            .expect("Windows must refuse provider start");
        assert!(matches!(
            error,
            BridgeError::Refused(reason)
                if reason == super::super::checked_executable::WINDOWS_CHECKED_PROVIDER
        ));
    }
}
