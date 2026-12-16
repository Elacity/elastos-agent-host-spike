//! Library tests for managed startup and per-Home spend recovery.
use crate::sources::{default_data_dir, local_session_owner};
use anyhow::Context as _;
use elastos_common::localhost::file_backed_prefixes;
use elastos_runtime::{primitives, provider, session};
use elastos_server::binaries;
use managed_tests::derive_protected_content_runtime_issuer;
use std::path::Path;
use std::sync::Arc;

mod chain_config;
mod managed;
mod object;
use chain_config::{
    chain_provider_bridge_config_without_protected_network, chain_provider_protected_startup_config,
};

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

    macro_rules! cli_only {
        ($($item:item)*) => {};
    }
    include!("managed_tests.rs");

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

// The library test target compiles this file in place of server_infra.rs.
// Both targets count the same private inputs and the same confined DID launch.
pub(crate) fn did_provider_bridge_config(
    data_dir: &Path,
    device_key: &[u8; 32],
) -> provider::BridgeProviderConfig {
    let signing_seed = elastos_identity::derive_did_seed(device_key);
    let storage_key = elastos_identity::derive_storage_key(device_key);
    #[cfg(all(test, unix))]
    managed_tests::did::derived(&signing_seed, &storage_key);
    let device_key_hex = hex::encode(storage_key);
    provider::BridgeProviderConfig {
        base_path: data_dir.to_string_lossy().to_string(),
        allowed_paths: file_backed_prefixes(),
        read_only: false,
        encryption_key: device_key_hex.into(),
        extra: serde_json::json!({
            "signing_seed": hex::encode(signing_seed),
        }),
    }
}

async fn start_did_provider(
    data_dir: &Path,
    provider_registry: &provider::ProviderRegistry,
    device_key: &[u8; 32],
) -> anyhow::Result<Option<Arc<provider::ProviderBridge>>> {
    // Refuse a symlink root before admission reads the signed release through it.
    if std::fs::symlink_metadata(data_dir).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
        anyhow::bail!("provider start is refused: the storage root's parent is a symlink");
    }
    let Some(admitted) = binaries::AdmittedProvider::admit(data_dir, "did-provider")? else {
        return Ok(None);
    };
    let data_dir_metadata = std::fs::symlink_metadata(data_dir).with_context(|| {
        format!(
            "failed to inspect DID provider data root {}",
            data_dir.display()
        )
    })?;
    if data_dir_metadata.file_type().is_symlink() {
        anyhow::bail!("provider start is refused: the storage root's parent is a symlink");
    }
    let confined_data_dir = std::fs::canonicalize(data_dir).with_context(|| {
        format!(
            "failed to resolve DID provider data root {}",
            data_dir.display()
        )
    })?;
    let did_config = did_provider_bridge_config(&confined_data_dir, device_key);
    // The bridge re-checks the admitted signed digest at spawn and starts the
    // bytes it checked.
    let checked = admitted
        .checked_executable(data_dir)
        .map_err(anyhow::Error::msg)?;
    let confined = provider::ProviderBridge::spawn_confined(
        admitted.key(),
        admitted.authority(),
        &checked,
        &confined_data_dir.join("did"),
        did_config,
    )
    .await
    .map_err(|err| anyhow::anyhow!("Failed to spawn did-provider: {err}"))?;
    let bridge = Arc::clone(confined.bridge());
    let provider: Arc<dyn provider::Provider> =
        Arc::new(provider::CapsuleProvider::from_confined(confined, "did"));
    #[cfg(all(test, unix))]
    managed_tests::did::launched();
    if let Err(registration_error) = provider_registry
        .register_sub_provider("did", provider)
        .await
    {
        let shutdown_error = bridge.shutdown().await.err();
        if let Some(shutdown_error) = shutdown_error {
            anyhow::bail!(
                "Failed to register elastos://did sub-provider: {registration_error}; shutdown failed: {shutdown_error}"
            );
        }
        anyhow::bail!("Failed to register elastos://did sub-provider: {registration_error}");
    }
    tracing::info!("did-provider capsule from {}", admitted.path().display());
    Ok(Some(bridge))
}

mod tests {
    use std::fs;
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use tempfile::TempDir;

    pub(super) fn did_fixture(
        _heavy: &crate::test_support::HeavyTestPermit,
    ) -> (TempDir, PathBuf, PathBuf) {
        let temp = TempDir::new().unwrap();
        let data_dir = temp.path().join("data");
        fs::create_dir_all(&data_dir).unwrap();
        // The signed source names this path. Canonicalize it so the release
        // record and the start-time check name the same file.
        let data_dir = fs::canonicalize(&data_dir).unwrap();
        let bin = data_dir.join("bin");
        fs::create_dir_all(&bin).unwrap();
        let binary = bin.join("did-provider");
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            let source = temp.path().join("did-probe.rs");
            let text = include_str!("../../tests/fixtures/did_confined_probe.rs").replace(
                "@@ROOT@@",
                &fs::canonicalize(&data_dir)
                    .unwrap()
                    .join("did")
                    .to_string_lossy(),
            );
            fs::write(&source, text).unwrap();
            let output = Command::new("rustc")
                .args(["--edition", "2021", "-o"])
                .arg(&binary)
                .arg(&source)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            fs::write(
                &binary,
                format!("#!/bin/sh\ntouch '{}'\n", data_dir.join("marker").display()),
            )
            .unwrap();
            fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
        }
        sign_did_fixture(&data_dir, &binary);
        (temp, data_dir, binary)
    }

    pub(super) fn sign_did_fixture(data_dir: &Path, binary: &Path) {
        use sha2::Digest as _;
        let checksum = format!(
            "sha256:{}",
            hex::encode(sha2::Sha256::digest(fs::read(binary).unwrap()))
        );
        let row = serde_json::json!({"external": {"did-provider": {
            "install_path": "bin/did-provider",
            "provider_runtime": {"role": "provider", "substrate": "native",
                "runtime_abi": "elastos.provider-stdio/v1", "execution": "native-provider",
                "provides": "elastos://did/*"},
            "platforms": {elastos_server::setup::detect_platform(): {
                "checksum": checksum, "install_path": "bin/did-provider"}}
        }}, "capsules": {}, "profiles": {}});
        fs::write(
            data_dir.join("components.json"),
            serde_json::to_vec(&row).unwrap(),
        )
        .unwrap();
        let manifest_dir = data_dir.join("capsules/did-provider");
        fs::create_dir_all(&manifest_dir).unwrap();
        fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../capsules/did-provider/capsule.json"),
            manifest_dir.join("capsule.json"),
        )
        .unwrap();
        #[cfg(unix)]
        sign_test_home(data_dir);
    }

    /// Sign this Home's current components.json into a publisher-signed
    /// release with a trusted source, as an installed Home has. Native
    /// provider starts admit their executable against this release.
    #[cfg(unix)]
    fn sign_test_home(data_dir: &Path) {
        use elastos_common::localhost::{
            publisher_release_head_path, publisher_release_manifest_path,
        };
        use sha2::{Digest as _, Sha256};
        let components_path = data_dir.join("components.json");
        let mut components: serde_json::Value =
            serde_json::from_slice(&fs::read(&components_path).unwrap()).unwrap();
        let cid = |bytes: &[u8]| {
            cid::Cid::new_v1(
                0x55,
                cid::multihash::Multihash::<64>::wrap(0x12, &Sha256::digest(bytes)).unwrap(),
            )
            .to_string()
        };
        let descriptor = |bytes: &[u8]| {
            serde_json::json!({
                "cid": cid(bytes), "sha256": hex::encode(Sha256::digest(bytes)), "size": bytes.len()
            })
        };
        let key = ed25519_dalek::SigningKey::from_bytes(&[0x71; 32]);
        let signed = |payload: serde_json::Value, domain: &str| {
            let (signature, signer_did) = elastos_server::crypto::domain_separated_sign(
                &key,
                domain,
                &serde_json::to_vec(&payload).unwrap(),
            );
            serde_json::to_vec(&serde_json::json!({
                "payload": payload, "signature": signature, "signer_did": signer_did
            }))
            .unwrap()
        };
        let runtime = data_dir.join("runtime");
        let runtime_bytes = b"fixture runtime";
        fs::write(&runtime, runtime_bytes).unwrap();
        // These native rows use fixture bytes in place of published artifacts.
        // Sign their exact release descriptions without requiring capsule roots
        // in the Home before startup.
        let platform = elastos_server::setup::detect_platform();
        let (mut v1, mut v2) = (Vec::new(), Vec::new());
        for name in ["object-provider", "did-provider", "wallet-provider"] {
            let Some(component) = components
                .get_mut("external")
                .and_then(|rows| rows.get_mut(name))
            else {
                continue;
            };
            let version = component["version"].clone();
            let row = &mut component["platforms"][&platform];
            let bytes = fs::read(data_dir.join("bin").join(name)).unwrap();
            row["release_path"] = serde_json::json!(format!("{name}-{platform}"));
            row["cid"] = serde_json::json!(cid(&bytes));
            row["size"] = serde_json::json!(bytes.len());
            let payload = serde_json::json!({
                "schema": "elastos.capsule.record/v1",
                "name": name, "platform": platform, "capsule_version": version,
                "sha256": row["checksum"].as_str().unwrap().strip_prefix("sha256:").unwrap(),
                "cid": row["cid"], "size": row["size"], "release_path": row["release_path"],
                "signer_did": elastos_server::crypto::encode_signing_key_did(&key)
            });
            v1.push(
                serde_json::from_slice::<serde_json::Value>(&signed(
                    payload.clone(),
                    "elastos.capsule.record.v1",
                ))
                .unwrap(),
            );
            let mut payload = payload;
            payload["schema"] = serde_json::json!("elastos.capsule.record/v2");
            payload["bundle_cid"] = row["cid"].clone();
            v2.push(
                serde_json::from_slice::<serde_json::Value>(&signed(
                    payload,
                    "elastos.capsule.record.v2",
                ))
                .unwrap(),
            );
        }
        let components = serde_json::to_vec(&components).unwrap();
        fs::write(components_path, &components).unwrap();
        let release = signed(
            serde_json::json!({
                "schema": "elastos.release/v1", "version": "0.7.0", "channel": "stable",
                "capsule_records": v1, "capsule_records_v2": v2,
                "platforms": {(elastos_server::update::detect_release_platform()): {
                    "binary": descriptor(runtime_bytes), "components": descriptor(&components)
                }}
            }),
            "elastos.release.v1",
        );
        let head = signed(
            serde_json::json!({
                "schema": "elastos.release.head/v1", "version": "0.7.0", "channel": "stable",
                "latest_release_cid": cid(&release),
                "release_sha256": hex::encode(Sha256::digest(&release))
            }),
            "elastos.release.head.v1",
        );
        let head_path = publisher_release_head_path(data_dir);
        fs::create_dir_all(head_path.parent().unwrap()).unwrap();
        fs::write(head_path, &head).unwrap();
        fs::write(publisher_release_manifest_path(data_dir), &release).unwrap();
        fs::write(
            data_dir.join("sources.json"),
            serde_json::to_vec(&serde_json::json!({
                "schema": "elastos.trusted-sources/v1", "default_source": "fixture", "sources": [{
                    "name": "fixture",
                    "publisher_dids": [elastos_server::crypto::encode_signing_key_did(&key)],
                    "channel": "stable", "installed_version": "0.7.0",
                    "install_path": runtime, "head_cid": cid(&head)
                }]
            }))
            .unwrap(),
        )
        .unwrap();
    }
}
include!("chain_receipt_tests.rs");
