use super::{Endpoint, ManagedStartup};
use anyhow::{ensure, Result};
use elastos_protected_content_contracts::RuntimeOperationIssuerKeyV1;
use elastos_runtime::provider::ProviderRegistry;
use elastos_server::managed::{DecryptRequest, DecryptTrust, Peer};
use elastos_server::protected_content_runtime::{
    protected_content_enabled, register_protected_content_decrypt_provider,
};
use elastos_server::{setup, sources::default_data_dir};
use std::path::PathBuf;
use std::sync::Arc;

const PROVIDER: &str = "protected-content-decrypt-provider";

impl ManagedStartup {
    pub(in crate::server_infra) fn serve_decrypt(self) -> Result<()> {
        let DecryptRequest::Trust { home } = self.endpoint.receive()?;
        ensure!(home == self.endpoint.peer, "wrong decrypt request");
        ensure!(
            protected_content_enabled(&self.root),
            "protected content is off"
        );
        let path = self.root.join("bin").join(PROVIDER);
        let helper = setup::verify_installed_component_start(&self.root, PROVIDER, &path)?;
        let key = elastos_identity::load_existing_device_key(&self.root)?;
        let issuer = super::super::derive_protected_content_runtime_issuer(&key)?;
        drop(key);
        ensure!(
            issuer.as_bytes() == elastos_identity::decode_did_key(&self.did)?.as_bytes(),
            "installed identity changed"
        );
        self.endpoint.send(DecryptTrust {
            runtime: self.runtime,
            issuer: *issuer.as_bytes(),
            helper_cid: helper.signed_checksum()?.to_owned(),
        })
    }
}

impl Endpoint {
    fn decrypt_selection(self, home: Peer) -> Result<(PathBuf, RuntimeOperationIssuerKeyV1)> {
        Peer::check_pair(self.peer, home)?;
        self.send(DecryptRequest::Trust { home })?;
        let trust: DecryptTrust = self.receive()?;
        ensure!(trust.runtime == self.peer, "wrong decrypt response");
        let issuer = RuntimeOperationIssuerKeyV1::new(trust.issuer)?;
        let root = default_data_dir();
        let path = root.join("bin").join(PROVIDER);
        let helper = setup::verify_installed_component_start(&root, PROVIDER, &path)?;
        ensure!(
            helper.signed_checksum()? == trust.helper_cid,
            "decrypt helper changed"
        );
        Ok((path, issuer))
    }

    pub(in crate::server_infra) async fn register_decrypt_provider(
        self,
        home: Peer,
        registry: &Arc<ProviderRegistry>,
    ) -> Result<()> {
        let (path, issuer) =
            tokio::task::spawn_blocking(move || self.decrypt_selection(home)).await??;
        register_protected_content_decrypt_provider(registry, &path, issuer).await
    }

    #[cfg(test)]
    pub(in crate::server_infra) async fn register_decrypt(
        self,
        home: Peer,
    ) -> Result<Arc<ProviderRegistry>> {
        let registry = Arc::new(ProviderRegistry::new());
        self.register_decrypt_provider(home, &registry).await?;
        Ok(registry)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server_infra::managed_tests::{
        admit, install_decrypt_probe, provider_digest, HOME, LIMIT, RUNTIME,
    };
    use std::{fs, os::unix::net::UnixStream};

    #[test]
    fn decrypt_rejects_a_stale_peer_on_either_end() {
        let runtime = tempfile::tempdir().unwrap();
        let root = runtime.path();
        install_decrypt_probe(root);
        let (signer, did) = elastos_identity::load_or_create_did(root).unwrap();
        let other = std::num::NonZeroU64::new(2).unwrap();
        let (stream, client) = UnixStream::pair().unwrap();
        let startup = admit(root, &did, stream).unwrap();
        let channel = Endpoint {
            peer: RUNTIME,
            stream: client,
        };
        channel
            .send(DecryptRequest::Trust {
                home: Peer {
                    generation: other,
                    ..HOME
                },
            })
            .unwrap();
        assert_eq!(
            startup.serve_decrypt().unwrap_err().to_string(),
            "wrong decrypt request"
        );

        let (stream, client) = UnixStream::pair().unwrap();
        let sender = Endpoint { peer: HOME, stream };
        sender
            .send(DecryptTrust {
                runtime: Peer {
                    generation: other,
                    ..RUNTIME
                },
                issuer: signer.verifying_key().to_bytes(),
                helper_cid: provider_digest(&fs::read(root.join("bin").join(PROVIDER)).unwrap()),
            })
            .unwrap();
        let channel = Endpoint {
            peer: RUNTIME,
            stream: client,
        };
        assert_eq!(
            channel.decrypt_selection(HOME).unwrap_err().to_string(),
            "wrong decrypt response"
        );
    }

    #[test]
    fn decrypt_refuses_identity_changes_after_admission() {
        let runtime = tempfile::tempdir().unwrap();
        let root = runtime.path();
        install_decrypt_probe(root);
        let (_, did) = elastos_identity::load_or_create_did(root).unwrap();
        let request = || {
            let (stream, client) = UnixStream::pair().unwrap();
            stream.set_read_timeout(Some(LIMIT)).unwrap();
            client.set_read_timeout(Some(LIMIT)).unwrap();
            let startup = admit(root, &did, stream).unwrap();
            let channel = Endpoint {
                peer: RUNTIME,
                stream: client,
            };
            channel.send(DecryptRequest::Trust { home: HOME }).unwrap();
            (startup, channel)
        };
        let (missing, first) = request();
        let (changed, second) = request();
        let path = root.join("identity/device.key");
        fs::rename(&path, root.join("original")).unwrap();
        assert!(missing.serve_decrypt().is_err());
        assert!(!path.exists());
        assert!(first.receive::<DecryptTrust>().is_err());
        let (_, other) = elastos_identity::load_or_create_did(root).unwrap();
        assert_ne!(other, did);
        assert_eq!(
            changed.serve_decrypt().unwrap_err().to_string(),
            "installed identity changed"
        );
        assert!(second.receive::<DecryptTrust>().is_err());
    }
}
