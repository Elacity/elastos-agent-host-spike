use std::path::{Path, PathBuf};

/// Frozen support proves byte preservation across this update window. Signed archive
/// qualification and complete installed acceptance remain with the release owner.
pub(crate) fn frozen_support_snapshot(
    data_dir: &Path,
    old: &[u8],
    new: &[u8],
    platform: &str,
    excluded: &std::collections::BTreeSet<PathBuf>,
) -> anyhow::Result<String> {
    let old_value: serde_json::Value = serde_json::from_slice(old)?;
    let new_value: serde_json::Value = serde_json::from_slice(new)?;
    if old_value["schema"] != "elastos.components/v1"
        || new_value["schema"] != "elastos.components/v1"
    {
        anyhow::bail!("unsupported components schema for offline update");
    }
    for field in [
        "external",
        "capsules",
        "profiles",
        "model_catalog",
        "collaboration_network",
    ] {
        if old_value.get(field) != new_value.get(field) {
            anyhow::bail!(
                "support change in {field} requires complete staging by the release owner"
            );
        }
    }
    support_snapshot(data_dir, old, new, platform, excluded)
}

pub(super) fn support_snapshot(
    data_dir: &Path,
    old: &[u8],
    new: &[u8],
    platform: &str,
    excluded: &std::collections::BTreeSet<PathBuf>,
) -> anyhow::Result<String> {
    support_paths_snapshot(data_dir, &support_paths(old, new, platform)?, excluded)
}

pub(super) fn support_paths(
    old: &[u8],
    new: &[u8],
    platform: &str,
) -> anyhow::Result<std::collections::BTreeSet<PathBuf>> {
    let manifest: crate::setup::ComponentsManifest = serde_json::from_slice(new)?;
    let old_manifest: crate::setup::ComponentsManifest = serde_json::from_slice(old)?;
    let mut paths = std::collections::BTreeSet::from([
        PathBuf::from("bin"),
        PathBuf::from("capsules"),
        PathBuf::from("libexec"),
        PathBuf::from("tools"),
        PathBuf::from("model-catalog.json"),
    ]);
    for (name, component) in manifest.external.iter().chain(old_manifest.external.iter()) {
        if crate::setup::excluded_from_update(name) {
            continue;
        }
        let info = crate::setup::resolve_platform_info(component, platform);
        if let Some(path) = crate::setup::resolve_install_path(component, info) {
            paths.insert(PathBuf::from(path));
        }
    }
    Ok(paths)
}

pub(crate) fn support_paths_snapshot(
    data_dir: &Path,
    paths: &std::collections::BTreeSet<PathBuf>,
    excluded: &std::collections::BTreeSet<PathBuf>,
) -> anyhow::Result<String> {
    use sha2::Digest;
    let mut digest = sha2::Sha256::new();
    for relative in paths {
        if relative.as_os_str().is_empty()
            || relative
                .components()
                .any(|part| !matches!(part, std::path::Component::Normal(_)))
        {
            anyhow::bail!("unsafe frozen support path");
        }
        // Directory ancestors stay within the owned data root; bundle symlinks are
        // fingerprinted as links, rather than followed into operator data.
        let mut parent = data_dir.to_path_buf();
        for part in relative.parent().unwrap().components() {
            parent.push(part);
            if let Ok(metadata) = std::fs::symlink_metadata(&parent) {
                if !metadata.is_dir() {
                    anyhow::bail!("frozen support parent is unsafe");
                }
            }
        }
        fingerprint_support_tree(&data_dir.join(relative), excluded, &mut digest)?;
    }
    Ok(hex::encode(digest.finalize()))
}

#[cfg(unix)]
pub(super) fn fingerprint_support_tree(
    path: &Path,
    excluded: &std::collections::BTreeSet<PathBuf>,
    digest: &mut sha2::Sha256,
) -> anyhow::Result<()> {
    use sha2::Digest;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    if excluded.iter().any(|excluded| path.starts_with(excluded)) {
        return Ok(());
    }
    let path_bytes = path.as_os_str().as_encoded_bytes();
    digest.update((path_bytes.len() as u64).to_le_bytes());
    digest.update(path_bytes);
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            digest.update([0]);
            return Ok(());
        }
        Err(error) => return Err(error.into()),
    };
    digest.update(metadata.mode().to_le_bytes());
    if metadata.is_dir() {
        digest.update([1]);
        let mut children = std::fs::read_dir(path)?
            .map(|item| item.map(|entry| entry.path()))
            .collect::<Result<Vec<_>, _>>()?;
        children.retain(|child| !excluded.contains(child));
        children.sort();
        digest.update((children.len() as u64).to_le_bytes());
        for child in children {
            fingerprint_support_tree(&child, excluded, digest)?;
        }
    } else if metadata.file_type().is_symlink() {
        digest.update([2]);
        let target = std::fs::read_link(path)?;
        let bytes = target.as_os_str().as_encoded_bytes();
        digest.update((bytes.len() as u64).to_le_bytes());
        digest.update(bytes);
    } else if metadata.is_file() {
        digest.update([3]);
        let mut file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)?;
        let before = file.metadata()?;
        if before.dev() != metadata.dev() || before.ino() != metadata.ino() {
            anyhow::bail!("frozen support changed while opening");
        }
        let content_hash = crate::running_executable::sha256_of_file(&mut file)?;
        digest.update(before.len().to_le_bytes());
        digest.update(hex::decode(content_hash)?);
        let after = file.metadata()?;
        if before.len() != after.len() || before.modified()? != after.modified()? {
            anyhow::bail!("frozen support changed while reading");
        }
    } else {
        anyhow::bail!("frozen support has unsupported file type");
    }
    Ok(())
}

#[cfg(windows)]
pub(super) fn fingerprint_support_tree(
    _path: &Path,
    _excluded: &std::collections::BTreeSet<PathBuf>,
    _digest: &mut sha2::Sha256,
) -> anyhow::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "update support tree no-follow fingerprint is unsupported on Windows",
    )
    .into())
}
