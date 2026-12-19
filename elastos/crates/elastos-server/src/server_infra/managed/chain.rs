use super::super::{
    chain_provider_bridge_config_without_protected_network, chain_provider_protected_startup_config,
};
use super::ManagedStartup;
use anyhow::{ensure, Context, Result};
use elastos_protected_content_contracts::RuntimeOperationIssuerKeyV1;
use elastos_runtime::provider::{BridgeProviderConfig, CheckedExecutable};
use elastos_server::binaries::AdmittedProvider;
use elastos_server::protected_content_config::ensure_default_chain_provider_config;
use elastos_server::protected_content_runtime::{
    derive_protected_content_runtime_issuer, provisioned_chain_issuer,
};

struct ChainConfig {
    binary: CheckedExecutable,
    generic: BridgeProviderConfig,
    protected: Option<BridgeProviderConfig>,
}

impl ManagedStartup {
    fn local_chain_issuer(&self) -> Result<RuntimeOperationIssuerKeyV1> {
        let key = elastos_identity::load_existing_device_key(&self.root)?;
        let issuer = derive_protected_content_runtime_issuer(&key)?;
        ensure!(
            issuer.as_bytes() == elastos_identity::decode_did_key(&self.did)?.as_bytes(),
            "installed identity changed"
        );
        Ok(issuer)
    }

    fn chain_config(&self) -> Result<Option<ChainConfig>> {
        let path = self.root.join("bin/chain-provider");
        if !path.try_exists()? {
            return Ok(None);
        }
        let Some(helper) = AdmittedProvider::admit_path(&self.root, "chain-provider", &path)?
        else {
            return Ok(None);
        };
        let binary = helper
            .checked_executable(&self.root)
            .map_err(anyhow::Error::msg)?;
        let custody = provisioned_chain_issuer(&self.root);
        // Falsifier: restore the legacy fallback inside Runtime selection.
        #[cfg(test)]
        let custody = if std::env::var_os("ELASTOS_TEST_RESTORE_CHAIN_FALLBACK").is_some() {
            Ok(custody.unwrap_or(None))
        } else {
            custody
        };
        let issuer = match custody.context("Chain custody issuer is unavailable")? {
            Some(owner) => owner,
            None => self.local_chain_issuer()?,
        };
        if ensure_default_chain_provider_config(&self.root).is_err() {
            tracing::warn!("Default protected-content Chain configuration could not be installed");
        }
        Ok(Some(ChainConfig {
            binary,
            protected: chain_provider_protected_startup_config(&self.root, &issuer),
            generic: chain_provider_bridge_config_without_protected_network(&issuer),
        }))
    }

    #[cfg(all(test, feature = "product-bundle"))]
    pub(in crate::server_infra) const CHAIN_PROBE: Option<fn(Self) -> Result<()>> =
        Some(Self::serve_chain_config);

    #[cfg(all(test, feature = "product-bundle"))]
    fn serve_chain_config(self) -> Result<()> {
        self.verify_request()?;
        let config = self.chain_config()?.context("missing Chain fixture")?;
        assert_eq!(config.binary.path(), self.root.join("bin/chain-provider"));
        let protected = config.protected.expect("fixture has a protected network");
        assert!(config
            .generic
            .extra
            .get("protected_content_network")
            .is_none());
        assert_eq!(
            config.generic.extra["protected_content_runtime_issuer"],
            protected.extra["protected_content_runtime_issuer"]
        );
        self.reply()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server_infra::managed_tests::{admit, chain_fixture::install};
    use elastos_server::protected_content_runtime::inactive_custody_state_root;
    use std::fs;
    use std::os::unix::{fs::symlink, net::UnixStream};

    #[cfg(all(test, not(feature = "product-bundle")))]
    #[test]
    fn only_absent_custody_permits_local_issuer_without_product_bundle() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let did = install(root);
        let (runtime, _home) = UnixStream::pair().unwrap();
        let startup = admit(root, &did, runtime).unwrap();
        let config = startup.chain_config().unwrap().unwrap();
        let local = elastos_identity::decode_did_key(&did).unwrap();
        let expected = format!("0x{}", hex::encode(local.as_bytes()));
        assert_eq!(config.binary.path(), root.join("bin/chain-provider"));
        assert_eq!(
            config.generic.extra["protected_content_runtime_issuer"],
            expected
        );
        assert_eq!(
            config.protected.unwrap().extra["protected_content_runtime_issuer"],
            expected
        );

        fs::create_dir(inactive_custody_state_root(root)).unwrap();
        let Err(error) = startup.chain_config() else {
            panic!("present custody requires product-bundle");
        };
        assert_eq!(
            error.root_cause().to_string(),
            "runtime_issuer_unavailable: provisioned custody state requires product-bundle"
        );
    }

    #[test]
    fn custody_inspection_failure_is_not_absence() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let did = install(root);
        let (runtime, _home) = UnixStream::pair().unwrap();
        let startup = admit(root, &did, runtime).unwrap();
        let custody = inactive_custody_state_root(root);
        let parent = custody.parent().unwrap();
        fs::rename(parent, root.join("original")).unwrap();
        symlink("missing", parent).unwrap();
        assert!(startup.chain_config().is_err());
        assert!(!root.join("protected-content/chain-provider.json").exists());

        let looping = root.join("loop");
        symlink("loop", &looping).unwrap();
        assert_ne!(
            fs::symlink_metadata(looping.join("protected-content"))
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::NotFound
        );
        assert!(provisioned_chain_issuer(&looping).is_err());
    }

    #[test]
    fn absent_custody_requires_the_same_existing_identity() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let did = install(root);
        let (runtime, _home) = UnixStream::pair().unwrap();
        let startup = admit(root, &did, runtime).unwrap();
        let key = root.join("identity/device.key");
        fs::rename(&key, root.join("original")).unwrap();
        assert!(startup.chain_config().is_err());
        assert!(!key.exists());
        let (_, replacement) = elastos_identity::load_or_create_did(root).unwrap();
        assert_ne!(replacement, did);
        assert!(startup.chain_config().is_err());
    }
}
