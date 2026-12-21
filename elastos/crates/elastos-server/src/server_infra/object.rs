use elastos_common::localhost::file_backed_prefixes;
use elastos_runtime::provider;
use std::path::Path;

/// Object-provider init config. The encryption field is empty.
///
/// `init` reads `base_path` and the public runtime DID in `extra.runtime_did`.
/// Existing object bytes are not encrypted under Home's device key. The child
/// is confined to its file roots, so it cannot open `identity/device.key`.
/// Home passes that public DID in the init config. There is no runtime-did file.
/// The helper receives no signing key. A missing DID refuses the spawn.
pub(super) fn object_provider_bridge_config(
    data_dir: &Path,
    device_key: &[u8; 32],
) -> anyhow::Result<provider::BridgeProviderConfig> {
    #[cfg(all(test, unix))]
    super::managed_tests::observe_object_key(device_key);
    let (_, did) = elastos_identity::derive_did(device_key);
    object_config_for_did(data_dir, &did)
}

pub(super) fn object_config_for_did(
    data_dir: &Path,
    did: &str,
) -> anyhow::Result<provider::BridgeProviderConfig> {
    if elastos_identity::decode_did_key(did).is_err() {
        anyhow::bail!("no public runtime DID");
    }
    Ok(provider::BridgeProviderConfig {
        base_path: data_dir.to_string_lossy().to_string(),
        allowed_paths: file_backed_prefixes(),
        read_only: false,
        encryption_key: Default::default(),
        extra: elastos_server::library::object_helper_init_extra(data_dir, did)?,
    })
}
