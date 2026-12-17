use anyhow::Context as _;
use elastos_common::localhost::file_backed_prefixes;
use elastos_runtime::provider;
use elastos_server::binaries;
use std::path::Path;
use std::sync::Arc;

/// The helper receives the signing seed and the existing DID storage key.
pub(crate) fn did_provider_bridge_config(
    data_dir: &Path,
    device_key: &[u8; 32],
) -> provider::BridgeProviderConfig {
    let signing_seed = elastos_identity::derive_did_seed(device_key);
    let storage_key = elastos_identity::derive_storage_key(device_key);
    #[cfg(all(test, unix))]
    super::managed_tests::did::derived(&signing_seed, &storage_key);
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

pub(super) async fn start_did_provider(
    data_dir: &Path,
    provider_registry: &provider::ProviderRegistry,
    device_key: &[u8; 32],
) -> anyhow::Result<Option<Arc<provider::ProviderBridge>>> {
    let Some(provider) = spawn_did_provider(data_dir, device_key).await? else {
        return Ok(None);
    };
    register_did_provider(provider_registry, provider)
        .await
        .map(Some)
}

/// Keep the helper private until the caller is ready to publish its route.
pub(super) async fn spawn_did_provider(
    data_dir: &Path,
    device_key: &[u8; 32],
) -> anyhow::Result<Option<provider::CapsuleProvider>> {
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
    #[cfg(all(test, unix))]
    super::managed_tests::did::launched();
    tracing::info!("did-provider capsule from {}", admitted.path().display());
    let provider = provider::CapsuleProvider::from_confined(confined, "did");
    Ok(Some(provider))
}

pub(super) async fn register_did_provider(
    provider_registry: &provider::ProviderRegistry,
    provider: provider::CapsuleProvider,
) -> anyhow::Result<Arc<provider::ProviderBridge>> {
    let bridge = Arc::clone(provider.bridge());
    if let Err(registration_error) = provider_registry
        .register_sub_provider("did", Arc::new(provider))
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
    Ok(bridge)
}
