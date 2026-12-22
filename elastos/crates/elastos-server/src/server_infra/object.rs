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
    let mut config = object_config_for_did(data_dir, &did)?;
    config.extra = elastos_server::library::object_helper_init_extra(data_dir, &did)?;
    Ok(config)
}

/// Managed Home builds this itself, so it must not open a key file.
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
        extra: elastos_server::library::object_helper_public_extra(did),
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    // A key with these permissions is refused by every reader that opens it.
    #[test]
    fn managed_object_config_leaves_the_recovery_key_closed() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().canonicalize().unwrap();
        let key = elastos_identity::load_or_create_device_key(&root).unwrap();
        let did = elastos_identity::derive_did(&key).1;
        let archive = root.join("ElastOS/System/Auth/recovery-archive.key");
        std::fs::create_dir_all(archive.parent().unwrap()).unwrap();
        std::fs::write(&archive, [7; 32]).unwrap();
        std::fs::set_permissions(&archive, std::fs::Permissions::from_mode(0o640)).unwrap();
        assert!(object_provider_bridge_config(&root, &key).is_err());
        let config = object_config_for_did(&root, &did).unwrap();
        assert_eq!(config.extra["runtime_did"], did.as_str());
        assert!(config.encryption_key.is_empty());
    }
}
