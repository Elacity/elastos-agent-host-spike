//! Library tests for managed startup and per-Home spend recovery.
#[cfg(feature = "passphrase-unlock")]
pub(crate) use crate::home_startup::setup_home_services;
use crate::sources::{default_data_dir, local_session_owner};
use elastos_runtime::{primitives, provider, session};
use managed_tests::derive_protected_content_runtime_issuer;

mod carrier_start;
mod chain_config;
mod did_start;
mod managed;
mod object;
use carrier_start::{carrier_peer_attestation_exchange_config_from_env, start_owned_carrier_plane};
use chain_config::{
    chain_provider_bridge_config_without_protected_network, chain_provider_protected_startup_config,
};
use did_start::{did_provider_bridge_config, start_did_provider};

// The library has no OS launcher. Run the signed stdio fixture instead.
async fn spawn_allow_listed_provider(
    component_key: &str,
    helper: &provider::CheckedExecutable,
    root: &std::path::Path,
    config: provider::BridgeProviderConfig,
) -> Result<std::sync::Arc<provider::ProviderBridge>, provider::bridge::BridgeError> {
    assert_eq!(component_key, "localhost-provider");
    managed_tests::launch_probe(helper, root, config).await
}

const LOCALHOST_UPDATE_TICK: std::time::Duration = std::time::Duration::from_secs(1);

mod managed_tests {
    use super::managed::PreparedStartup;
    use crate::agents::{self, tests as fixture};
    use crate::managed::StartupRequest;
    use std::io::Write;

    macro_rules! cli_only {
        ($($item:item)*) => {};
    }
    include!("managed_tests.rs");

    // The library has no CLI control plane. Bind the native listener here
    // in the child Home and publish its local gossip provider for observation.
    async fn legacy_carrier_home() -> anyhow::Result<()> {
        use crate::carrier::{
            configured_carrier_bind_addr, CarrierGossipProvider, CarrierRuntimeService,
        };
        use crate::collaboration_startup::load_and_accept_collaboration_startup_configuration;
        let root = std::env::current_dir()?;
        let (signer, did) = elastos_identity::load_existing_did(&root)?;
        let config = load_and_accept_collaboration_startup_configuration(&root)?;
        let registry = Arc::new(ProviderRegistry::new());
        let (node, _) = super::start_owned_carrier_plane(
            &registry,
            &signer,
            &did,
            &root,
            configured_carrier_bind_addr(&root)?,
            &config.community_bootstrap_node_ids(),
        )
        .await?;
        let gossip = Arc::new(CarrierGossipProvider::new(node.gossip_state.clone()));
        registry
            .register_sub_provider("peer", gossip.clone())
            .await?;
        let mut service = CarrierRuntimeService::new(node);
        carrier::observe(&service, &registry).await;
        #[cfg(test)]
        if root
            .join(crate::collaboration_startup::COLLABORATION_STARTUP_CONFIG_FILE)
            .exists()
        {
            let mut worker = crate::collaboration_startup::start_collaboration_runtime_service(
                &root,
                signer,
                config,
                Some(gossip),
                registry.clone(),
                Some(fixture_capabilities()),
            )
            .await?
            .unwrap();
            worker.configure_browser_exit_carrier(&service).await;
            collaboration::observe_home(&registry, &worker, service.endpoint().unwrap()).await;
            worker.shutdown().await?;
        }
        service.shutdown().await
    }

    pub(super) async fn assert_mint_receipts(
        home: Arc<ProviderRegistry>,
        receipt: serde_json::Value,
    ) {
        use crate::protected_content_runtime::{
            invoke_json_provider_classified, ProviderInvocationFailure,
        };
        use elastos_runtime::provider::ProviderInvocationTransport;

        let op = receipt["op"].as_str().unwrap();
        crate::api::gateway::seams::assert_mint_receipt_unavailable(home.clone(), receipt.clone())
            .await;
        let read = || {
            invoke_json_provider_classified(
                &home,
                "chain",
                op,
                receipt.clone(),
                ProviderInvocationTransport::Local,
            )
        };
        for expected in ["chain_resolver_changed", "chain_call_failed"] {
            let Err(ProviderInvocationFailure::NotCompleted { detail }) = read().await else {
                panic!("expected an incomplete receipt read");
            };
            assert!(detail.contains(expected), "{detail}");
            assert!(!detail.contains("private fixture detail"));
        }
        assert!(
            matches!(read().await, Err(ProviderInvocationFailure::Refused {code, message}) if code == "invalid_receipt" && message == "wrong creator")
        );
        assert_eq!(read().await.unwrap()["minted"], true);
    }

    // The library selects the same Chain issuer as server startup, without
    // the rest of the control plane. Both config builders record that issuer.
    #[cfg(feature = "product-bundle")]
    async fn legacy_chain_home() {
        let root = super::default_data_dir();
        let admitted =
            elastos_server::binaries::resolve_verified_native_provider_binary("chain-provider");
        if admitted.ok().flatten().is_none() {
            return;
        }
        let _ =
            elastos_server::protected_content_config::ensure_default_chain_provider_config(&root);
        let device_key = elastos_identity::load_existing_device_key(&root).unwrap();
        let local =
            elastos_server::protected_content_runtime::derive_protected_content_runtime_issuer(
                &device_key,
            )
            .unwrap();
        drop(device_key);
        let issuer = elastos_server::protected_content_runtime::chain_plane_runtime_issuer(&root)
            .unwrap_or_else(|error| {
                tracing::warn!(
                    error = %format!("{error:#}"),
                    "Chain plane trusts this Home's own issuer; its custody state is unreadable"
                );
                local
            });
        let _protected = super::chain_provider_protected_startup_config(&root, &issuer);
        let _generic = super::chain_provider_bridge_config_without_protected_network(&issuer);
    }

    // The library control uses the same local issuer and verified helper
    // as CLI startup, without starting the rest of the control plane.
    async fn legacy_decrypt_registry() -> anyhow::Result<Arc<ProviderRegistry>> {
        let root = super::default_data_dir();
        let key = elastos_identity::load_existing_device_key(&root)?;
        let issuer = derive_protected_content_runtime_issuer(&key)?;
        drop(key);
        let path = root.join("bin").join(DECRYPT_HELPER);
        crate::setup::verify_installed_component_binary(&root, DECRYPT_HELPER, &path)?;
        let registry = Arc::new(ProviderRegistry::new());
        crate::protected_content_runtime::register_protected_content_decrypt_provider(
            &registry, &path, issuer,
        )
        .await?;
        Ok(registry)
    }

    // Exercise Init and child lifetime with the signed stdio fixture.
    // The binary target also runs this suite through the OS launcher.
    pub(super) async fn launch_probe(
        helper: &super::provider::CheckedExecutable,
        root: &Path,
        config: super::provider::BridgeProviderConfig,
    ) -> Result<Arc<super::provider::ProviderBridge>, super::provider::bridge::BridgeError> {
        let admitted = crate::binaries::AdmittedProvider::admit_path(
            root,
            "localhost-provider",
            helper.path(),
        )
        .unwrap()
        .expect("missing fixture provider");
        assert_eq!(admitted.path(), root.join("bin/localhost-provider"));
        Ok(Arc::new(
            super::provider::ProviderBridge::spawn(helper, config).await?,
        ))
    }

    // The Home control loads its own key and starts the same signed probe.
    async fn home_spawn(root: &Path) -> Arc<ProviderRegistry> {
        let helper = crate::binaries::resolve_verified_native_provider_binary("localhost-provider")
            .unwrap()
            .unwrap();
        let key = elastos_identity::load_existing_device_key(root).unwrap();
        let config =
            crate::localhost_file_migration::localhost_provider_bridge_config(root, &key).unwrap();
        drop(key);
        let bridge = launch_probe(&helper, root, config).await.unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        let claim = super::provider::CapsuleProvider::new(bridge);
        crate::provider_claims::register_builtin(&registry, "localhost", Arc::new(claim))
            .await
            .unwrap();
        registry
    }

    pub(super) async fn restore_check() -> Option<Arc<ProviderRegistry>> {
        None
    }

    fn prepare(root: &Path) -> (PreparedStartup, UnixStream) {
        let (_, did) = elastos_identity::load_or_create_did(root).unwrap();
        let (stream, mut client) = UnixStream::pair().unwrap();
        let startup = admit(root, &did, stream).unwrap();
        client
            .write_all(&serde_json::to_vec(&StartupRequest::Identity { home: HOME }).unwrap())
            .unwrap();
        client.shutdown(std::net::Shutdown::Write).unwrap();
        (startup.prepare("fixture").unwrap(), client)
    }

    fn recheck(root: &Path) -> anyhow::Result<LocalRoots> {
        let (prepared, _client) = prepare(root);
        Ok(prepared.serve_identity()?.1)
    }

    #[test]
    fn matching_marker_keeps_spend_and_auth_closed_until_recheck() {
        for remove_marker in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().canonicalize().unwrap();
            fixture::allow_dispatch_spend(&root);
            // Publish the marker and roots without proceeding to Auth.
            drop(prepare(&root));
            let marker = root.join("identity/localhost-file-key-v1");
            assert!(marker.is_file());
            let auth = root.join("ElastOS/System/Auth");
            crate::model_budget::take_spend_audit_loads();
            let (prepared, _client) = prepare(&root);
            assert!(!auth.try_exists().unwrap());
            fs::remove_dir(root.join("Local")).unwrap();
            if remove_marker {
                fs::remove_file(&marker).unwrap();
            }
            assert!(prepared.serve_identity().is_err());
            assert!(!root.join("Local").try_exists().unwrap());
            assert!(!auth.try_exists().unwrap());
            assert_eq!(crate::model_budget::take_spend_audit_loads(), 0);
            assert_eq!(marker.try_exists().unwrap(), !remove_marker);
        }
    }

    #[test]
    fn spend_recovery_waits_for_ready_roots() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let owner = "person:local:file-owner";
        crate::auth::store_test_human_principal(&root, owner);
        let agent = fixture::plant_for_dispatch(&root, owner, owner);
        let (_, floor) = {
            let _fault = fixture::stop_before_spend_file();
            agents::charge_model_spend(&root, owner, &agent, (0, 0), 40, 100, None).unwrap()
        };
        assert!(floor >= 40);
        assert_eq!(fixture::file_spent(&root, &agent), 0);
        crate::model_budget::take_spend_audit_loads();
        // With an existing Auth folder an early recovery would actually write.
        fs::write(root.join("Local"), b"busy").unwrap();
        assert!(recheck(&root).is_err());
        assert_eq!(fixture::file_spent(&root, &agent), 0);
        assert_eq!(crate::model_budget::take_spend_audit_loads(), 0);
        fs::remove_file(root.join("Local")).unwrap();
        assert!(matches!(recheck(&root).unwrap(), LocalRoots::Ready(_)));
        assert_eq!(fixture::file_spent(&root, &agent), floor);
        assert_eq!(crate::model_budget::take_spend_audit_loads(), 1);
    }

    #[test]
    fn deferred_roots_skip_spend_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fixture::allow_dispatch_spend(&root);
        elastos_identity::load_or_create_did(&root).unwrap();
        fs::write(
            root.join("identity/localhost-file-key-v1"),
            crate::localhost_file_migration::localhost_marker_record(&[7; 32]),
        )
        .unwrap();
        let lease = crate::update_controller::claim_file_move_for_update(&root).unwrap();
        // An early call can hit the host's second guard without opening Auth.
        let warnings = fixture::capture_warns(|| {
            assert!(matches!(recheck(&root).unwrap(), LocalRoots::Deferred));
        });
        assert!(!warnings.contains("agent spend heal skipped"), "{warnings}");
        assert_eq!(crate::model_budget::take_spend_audit_loads(), 0);
        assert!(!root.join("ElastOS/System/Auth").try_exists().unwrap());

        // Prove the same Home can open the spend audit once the move is free.
        drop(lease);
        assert!(matches!(recheck(&root).unwrap(), LocalRoots::Ready(_)));
        assert_eq!(crate::model_budget::take_spend_audit_loads(), 1);
    }
}

include!("chain_receipt_tests.rs");
