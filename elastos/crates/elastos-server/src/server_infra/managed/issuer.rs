use super::{Endpoint, ManagedStartup};
use anyhow::{ensure, Result};
use elastos_protected_content_contracts::RuntimeOperationIssuerKeyV1;
use elastos_runtime::provider::{CheckedExecutable, ProviderRegistry};
use elastos_server::managed::{DecryptRequest, DecryptTrust, Peer};
use elastos_server::protected_content_runtime::{
    protected_content_enabled, register_protected_content_decrypt_provider_checked,
};
use elastos_server::{setup, sources::default_data_dir};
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
        let (_, helper_cid) = setup::verify_signed_component_pin(&self.root, PROVIDER, &path)?;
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
            helper_cid,
        })
    }
}

impl Endpoint {
    fn decrypt_selection(
        self,
        home: Peer,
    ) -> Result<(CheckedExecutable, RuntimeOperationIssuerKeyV1)> {
        Peer::check_pair(self.peer, home)?;
        self.send(DecryptRequest::Trust { home })?;
        let trust: DecryptTrust = self.receive()?;
        ensure!(trust.runtime == self.peer, "wrong decrypt response");
        let issuer = RuntimeOperationIssuerKeyV1::new(trust.issuer)?;
        let root = default_data_dir();
        let path = root.join("bin").join(PROVIDER);
        // Runtime owns release admission. The bridge checks these bytes at spawn.
        let helper = CheckedExecutable::pinned(&path, &trust.helper_cid)
            .map_err(anyhow::Error::msg)?
            .with_home_data_dir(&root);
        Ok((helper, issuer))
    }

    pub(in crate::server_infra) async fn register_decrypt_provider(
        self,
        home: Peer,
        registry: &Arc<ProviderRegistry>,
    ) -> Result<()> {
        let (helper, issuer) =
            tokio::task::spawn_blocking(move || self.decrypt_selection(home)).await??;
        register_protected_content_decrypt_provider_checked(registry, helper, issuer).await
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
        admit, install_decrypt_probe, provider_digest, sign_probe, sign_probe_as, wait_child, HOME,
        LIMIT, RUNTIME,
    };
    use std::{fs, os::unix::net::UnixStream, path::Path, process::Command};

    fn request(root: &Path, did: &str) -> (ManagedStartup, Endpoint) {
        let (stream, client) = UnixStream::pair().unwrap();
        stream.set_read_timeout(Some(LIMIT)).unwrap();
        client.set_read_timeout(Some(LIMIT)).unwrap();
        let startup = admit(root, did, stream).unwrap();
        let channel = Endpoint {
            peer: RUNTIME,
            stream: client,
        };
        channel.send(DecryptRequest::Trust { home: HOME }).unwrap();
        (startup, channel)
    }

    fn runtime_refusal(change: impl FnOnce(&Path)) -> anyhow::Error {
        let runtime = tempfile::tempdir().unwrap();
        let root = runtime.path();
        install_decrypt_probe(root);
        let (_, did) = elastos_identity::load_or_create_did(root).unwrap();
        let (startup, channel) = request(root, &did);
        change(root);
        let error = startup.serve_decrypt().unwrap_err();
        assert!(channel.receive::<DecryptTrust>().is_err());
        error
    }

    #[test]
    fn decrypt_refuses_disabled_config() {
        let error = runtime_refusal(|root| {
            fs::write(root.join("config.toml"), "protected_content = false\n").unwrap();
        });
        assert_eq!(error.to_string(), "protected content is off");
    }

    #[test]
    fn decrypt_refuses_tampered_runtime_helper() {
        let error = runtime_refusal(|root| {
            fs::write(root.join("bin").join(PROVIDER), b"changed").unwrap();
        });
        assert_eq!(
            error.root_cause().to_string(),
            "installed executable differs from signed release digest"
        );
    }

    #[test]
    fn decrypt_refuses_tampered_runtime_binary() {
        let error = runtime_refusal(|root| {
            fs::write(root.join("runtime"), b"changed").unwrap();
        });
        assert_eq!(
            error.root_cause().to_string(),
            "Installed artifact differs from its signed checksum"
        );
    }

    // Give each test an isolated default_data_dir, even on a single test thread.
    fn home_trust(test_name: &str) -> Option<DecryptTrust> {
        let Some(home) = std::env::var_os("ELASTOS_TEST_DECRYPT_HOME") else {
            let home = tempfile::tempdir().unwrap();
            let child = Command::new(std::env::current_exe().unwrap())
                .arg("--exact")
                .arg(format!("server_infra::managed::issuer::tests::{test_name}"))
                .env_clear()
                .env("HOME", home.path())
                .env("XDG_DATA_HOME", home.path())
                .env("ELASTOS_TEST_DECRYPT_HOME", home.path())
                .current_dir(home.path())
                .spawn()
                .unwrap();
            wait_child(child);
            assert!(home.path().join("components-installed").exists());
            return None;
        };
        let root = default_data_dir();
        assert!(root.starts_with(home));
        assert!(!root.exists());
        install_decrypt_probe(&root);
        fs::File::create_new("components-installed").unwrap();
        let signer = ed25519_dalek::SigningKey::from_bytes(&rand::random());
        Some(DecryptTrust {
            runtime: RUNTIME,
            issuer: signer.verifying_key().to_bytes(),
            helper_cid: provider_digest(&fs::read(root.join("bin").join(PROVIDER)).unwrap()),
        })
    }

    fn response(trust: DecryptTrust) -> (Endpoint, Endpoint) {
        let (stream, client) = UnixStream::pair().unwrap();
        let sender = Endpoint { peer: HOME, stream };
        sender.send(trust).unwrap();
        let channel = Endpoint {
            peer: RUNTIME,
            stream: client,
        };
        (sender, channel)
    }

    #[tokio::test]
    async fn decrypt_refuses_mismatched_helper_cid() {
        let Some(mut trust) = home_trust("decrypt_refuses_mismatched_helper_cid") else {
            return;
        };
        trust.helper_cid = provider_digest(b"another release");
        let (_sender, channel) = response(trust);
        let (helper, issuer) = channel.decrypt_selection(HOME).unwrap();
        assert_pin_refused(helper, issuer).await;
    }

    #[test]
    fn decrypt_refuses_invalid_issuer() {
        let Some(mut trust) = home_trust("decrypt_refuses_invalid_issuer") else {
            return;
        };
        trust.issuer = [0; 32];
        let (_sender, channel) = response(trust);
        let error = channel.decrypt_selection(HOME).err().unwrap();
        assert_eq!(error.to_string(), "invalid field: runtime_operation_issuer");
    }

    #[tokio::test]
    async fn decrypt_refuses_signed_replacement_after_selection() {
        let Some(trust) = home_trust("decrypt_refuses_signed_replacement_after_selection") else {
            return;
        };
        let (_sender, channel) = response(trust);
        let (helper, issuer) = channel.decrypt_selection(HOME).unwrap();
        // A second valid release can pass fresh admission by path.
        let root = default_data_dir();
        let path = root.join("bin").join(PROVIDER);
        let replacement = root.join("replacement");
        let mut bytes = fs::read(&path).unwrap();
        bytes.extend_from_slice(b"\n# next release\n");
        fs::write(&replacement, bytes).unwrap();
        fs::set_permissions(&replacement, fs::metadata(&path).unwrap().permissions()).unwrap();
        fs::rename(replacement, &path).unwrap();
        sign_probe(&root, &path);
        let (_, pin) = setup::verify_signed_component_pin(&root, PROVIDER, &path).unwrap();
        // The bridge accepts only SHA-256, also for a row signed with SHA-512.
        let digest = <sha2::Sha512 as sha2::Digest>::digest(fs::read(&path).unwrap());
        sign_probe_as(&root, &path, format!("sha512:{digest:x}"));
        let (_, same) = setup::verify_signed_component_pin(&root, PROVIDER, &path).unwrap();
        assert_eq!(same, pin);
        assert_pin_refused(helper, issuer).await;
    }

    async fn assert_pin_refused(helper: CheckedExecutable, issuer: RuntimeOperationIssuerKeyV1) {
        let registry = Arc::new(ProviderRegistry::new());
        let result =
            register_protected_content_decrypt_provider_checked(&registry, helper, issuer).await;
        assert!(
            !Path::new("verifier").exists(),
            "untrusted helper received Init"
        );
        let error = result.unwrap_err();
        assert!(
            error
                .to_string()
                .contains("provider executable differs from verified release checksum"),
            "{error:#}"
        );
    }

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

        let (_sender, channel) = response(DecryptTrust {
            runtime: Peer {
                generation: other,
                ..RUNTIME
            },
            issuer: signer.verifying_key().to_bytes(),
            helper_cid: provider_digest(&fs::read(root.join("bin").join(PROVIDER)).unwrap()),
        });
        assert_eq!(
            channel.decrypt_selection(HOME).err().unwrap().to_string(),
            "wrong decrypt response"
        );
    }

    #[test]
    fn decrypt_refuses_identity_changes_after_admission() {
        let runtime = tempfile::tempdir().unwrap();
        let root = runtime.path();
        install_decrypt_probe(root);
        let (_, did) = elastos_identity::load_or_create_did(root).unwrap();
        let (missing, first) = request(root, &did);
        let (changed, second) = request(root, &did);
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
