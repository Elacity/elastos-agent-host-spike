//! Library tests for managed startup and per-Home spend recovery.
use crate::sources::{default_data_dir, local_session_owner};
use elastos_runtime::{primitives, provider, session};

use std::path::Path;

macro_rules! cli_only {
    ($($item:item)*) => {};
}
mod managed;
include!("chain_config.rs");

// Replacement requires the real resolver and native launcher in both test targets.
#[cfg(feature = "product-bundle")]
async fn spawn_allow_listed_provider(
    name: &str,
    binary: &provider::CheckedExecutable,
    root: &Path,
    config: provider::BridgeProviderConfig,
) -> anyhow::Result<std::sync::Arc<provider::ProviderBridge>> {
    let admitted = crate::binaries::AdmittedProvider::admit(root, name)?
        .ok_or_else(|| anyhow::anyhow!("missing probe authority"))?;
    let confined = provider::ProviderBridge::spawn_path_allow(
        name,
        admitted.authority(),
        binary,
        root,
        config,
    )
    .await?;
    Ok(confined.bridge().clone())
}

const LOCALHOST_UPDATE_TICK: std::time::Duration = std::time::Duration::from_secs(1);

mod managed_tests {
    use super::managed::PreparedStartup;
    use crate::agents::{self, tests as fixture};
    use crate::managed::StartupRequest;
    use std::io::Write;

    include!("managed_tests.rs");

    // Like the localhost ownership test, exercise signed stdio and real PIDs
    // here. The CLI test runs this same probe under the OS path allow-list.
    pub(super) async fn launch_chain(
        helper: &super::provider::CheckedExecutable,
        root: &Path,
        mut config: super::provider::BridgeProviderConfig,
    ) -> anyhow::Result<Arc<super::provider::ProviderBridge>> {
        use std::os::unix::fs::DirBuilderExt;
        let probe =
            crate::binaries::AdmittedProvider::admit_path(root, "chain-provider", helper.path())?
                .ok_or_else(|| anyhow::anyhow!("missing signed Chain probe"))?;
        assert_eq!(probe.path(), root.join("bin/chain-provider"));
        fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(root.join("chain-provider"))?;
        config.base_path = root.to_string_lossy().into_owned();
        Ok(Arc::new(
            super::provider::ProviderBridge::spawn(helper, config).await?,
        ))
    }

    // The library has no CLI startup. Launch the same signed helper in the
    // Home process and send both Inits before making its local claim.
    #[cfg(feature = "product-bundle")]
    async fn legacy_chain_control() -> anyhow::Result<()> {
        use crate::protected_content_runtime::chain_plane_runtime_issuer;
        let root = super::default_data_dir();
        crate::protected_content_config::ensure_default_chain_provider_config(&root)?;
        let issuer = chain_plane_runtime_issuer(&root)?;
        let binary = crate::binaries::resolve_verified_native_provider_binary("chain-provider")?
            .ok_or_else(|| anyhow::anyhow!("missing Chain control"))?;
        let generic = super::chain_provider_bridge_config_without_protected_network(&issuer);
        let bridge = launch_chain(&binary, &root, generic).await?;
        let protected = super::chain_provider_protected_startup_config(&root, &issuer).unwrap();
        let reply = bridge.accept_following_init(protected).await?;
        assert!(matches!(
            reply,
            super::provider::bridge::ProviderResponse::Ok { .. }
        ));
        let registry = ProviderRegistry::new();
        let provider = super::provider::CapsuleProvider::with_scheme(bridge, "chain");
        registry
            .register_sub_provider("chain", Arc::new(provider))
            .await?;
        registration::observe(&registry).await;
        registry.unregister_sub_provider("chain").await?;
        Ok(())
    }

    // Exercise Init and child lifetime with the signed stdio fixture.
    // The binary target also runs this suite through the OS launcher.
    pub(super) async fn launch_probe(
        helper: &super::provider::CheckedExecutable,
        root: &Path,
        config: super::provider::BridgeProviderConfig,
    ) -> anyhow::Result<Arc<super::provider::ProviderBridge>> {
        let admitted = crate::binaries::AdmittedProvider::admit_path(
            root,
            "localhost-provider",
            helper.path(),
        )?
        .ok_or_else(|| anyhow::anyhow!("missing fixture provider"))?;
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

// Exercise both consumers of the same resolver failure. A mined creator
// transaction needs another receipt read, never an automatic second mint.
#[tokio::test]
async fn chain_creator_mint_across_resolver_change() {
    use crate::managed::ChainOpen;
    use crate::protected_content_runtime::{
        invoke_json_provider_classified, ProviderInvocationFailure,
    };
    use managed::Endpoint;
    use managed_tests::{HOME, LIMIT, RUNTIME};
    use provider::{
        Provider, ProviderError, ProviderInvocationTransport, ProviderRegistry, ResourceRequest,
        ResourceResponse,
    };
    use serde_json::{json, Value};
    use std::os::unix::net::UnixStream;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    use tokio::time::timeout;

    struct Receipts(AtomicUsize);

    #[async_trait::async_trait]
    impl Provider for Receipts {
        fn schemes(&self) -> Vec<&'static str> {
            vec!["chain"]
        }
        fn name(&self) -> &'static str {
            "chain"
        }
        async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
            unreachable!()
        }
        async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
            assert_eq!(request["op"], "resolve_protected_content_mint_receipt");
            assert_eq!(request["hash"], "0x1234");
            match self.0.fetch_add(1, Ordering::SeqCst) {
                0 | 1 => Err(ProviderError::Provider("chain_resolver_changed".into())),
                2 => Err(ProviderError::Provider("private fixture detail".into())),
                3 => {
                    Ok(json!({"status":"error","code":"invalid_receipt","message":"wrong creator"}))
                }
                4 => Ok(json!({"status":"ok","data":{"minted":true}})),
                _ => panic!("request replayed"),
            }
        }
    }
    let (stream, peer) = UnixStream::pair().unwrap();
    let close = stream.try_clone().unwrap();
    let client = Endpoint {
        peer: RUNTIME,
        stream,
    };
    let mut wire = Endpoint {
        peer: HOME,
        stream: peer,
    }
    .chain_stream()
    .unwrap();
    let home = Arc::new(ProviderRegistry::new());
    let runtime = ProviderRegistry::new();
    let provider = Arc::new(Receipts(AtomicUsize::new(0)));
    runtime
        .register_sub_provider("chain", provider.clone())
        .await
        .unwrap();
    let serve = async {
        let ChainOpen::Chain { home } =
            serde_json::from_slice(&managed::proxy::line(&mut wire).await.unwrap()).unwrap();
        assert_eq!(home, HOME);
        managed::proxy::relay_chain(&mut wire, HOME, RUNTIME, &runtime)
            .await
            .unwrap_err();
    };
    let caller = async {
        while home.sub_provider_schemes().await.is_empty() {
            tokio::task::yield_now().await;
        }
        let op = "resolve_protected_content_mint_receipt";
        let receipt = json!({"op":op,"network":"base","hash":"0x1234","creator":"a","ledger":"b","token_uri":"ipfs://token","op_type_code":1});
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
        assert_eq!(provider.0.load(Ordering::SeqCst), 5);
        close.shutdown(std::net::Shutdown::Both).unwrap();
    };
    let ((), result, ()) = timeout(LIMIT, async {
        tokio::join!(serve, client.follow_chain(HOME, &home), caller)
    })
    .await
    .unwrap();
    assert!(result.is_err());
    assert!(home.sub_provider_schemes().await.is_empty());
}
