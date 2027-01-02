//! Folder replacement for setup: stage beside the installed tree, then exchange.

use super::{
    local_model_engine_receipt, resolve_component_capsule_metadata_install_path,
    resolve_component_capsule_metadata_platform_info, resolve_install_path, resolve_platform_info,
    ComponentsManifest,
};
#[cfg(any(target_os = "macos", target_os = "linux"))]
use anyhow::Context as _;
use std::fs;
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;

#[cfg(windows)]
use super::windows_unsupported;
#[cfg(unix)]
use super::{sync_path, sync_tree};

pub(super) const REPLACEMENT_SUFFIX: &str = ".elastos-replace";

/// Beside an installed tree: its staged copy before the exchange, the previous tree
/// after it. One fixed name per target, so any later writer finds what a crash left.
#[cfg(unix)]
pub(crate) fn replacement_scratch(parent: &Path, name: &std::ffi::OsStr) -> PathBuf {
    let mut scratch = std::ffi::OsString::from(".");
    scratch.push(name);
    scratch.push(REPLACEMENT_SUFFIX);
    parent.join(scratch)
}

/// Deletes a folder. Home seals the local AI engine: its folders have no write
/// permission, and then nothing in them can be deleted. Such folders are opened first.
pub(crate) fn remove_tree(path: &Path) -> std::io::Result<()> {
    match fs::remove_dir_all(path) {
        #[cfg(unix)]
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            open_sealed_folders(path)?;
            fs::remove_dir_all(path)
        }
        removed => removed,
    }
}

/// Gives the owner every right on `path` and the folders in it. Links are not followed.
#[cfg(unix)]
fn open_sealed_folders(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = fs::symlink_metadata(path)?.permissions().mode();
    if mode & 0o700 != 0o700 {
        fs::set_permissions(path, fs::Permissions::from_mode(mode & 0o777 | 0o700))?;
    }
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            open_sealed_folders(&entry.path())?;
        }
    }
    Ok(())
}

/// Removes a leftover replacement only when it is a real directory owned by `owner`.
/// Anything else under that name is left in place and reported; returns whether the
/// name is free.
#[cfg(unix)]
pub(crate) fn remove_replacement_leftover(path: &Path, owner: u32) -> anyhow::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    local_model_engine_receipt::clear_tombstone(&local_model_engine_receipt::removal_tombstone(
        path,
    )?)?;
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(error) => Err(error.into()),
        Ok(metadata) if metadata.is_dir() && metadata.uid() == owner => {
            local_model_engine_receipt::remove_protected_tree(path)?;
            Ok(true)
        }
        Ok(_) => {
            tell_error!(
                "cli.left_in_place_path_is_not_an_interrupted",
                path = path.display()
            );
            Ok(false)
        }
    }
}

/// Publishes a complete copy of `src` at `dest`. The previous tree stays in place
/// until one atomic exchange, so an interruption leaves either tree, never neither.
#[cfg(unix)]
pub(crate) fn atomic_copy_dir(src: &Path, dest: &Path) -> anyhow::Result<()> {
    let (Some(parent), Some(name)) = (dest.parent(), dest.file_name()) else {
        anyhow::bail!(
            say!("cli.destination_has_no_parent_dest"),
            dest = dest.display()
        );
    };
    fs::create_dir_all(parent)?;
    let scratch = replacement_scratch(parent, name);
    anyhow::ensure!(
        remove_replacement_leftover(&scratch, unsafe { libc::geteuid() })?,
        "cannot stage {}: its replacement name is taken",
        dest.display()
    );
    let swapped = (|| {
        copy_dir_recursive(src, &scratch)?;
        sync_tree(&scratch)?;
        sync_path(parent)?;
        replace_directory(&scratch, dest)?;
        sync_path(parent)?;
        Ok::<_, anyhow::Error>(())
    })();
    // Before the exchange the scratch holds the staged copy, after it the previous tree.
    let removed = remove_path(&scratch);
    swapped.and(removed)
}

/// Copies a new engine beside the installed one. The installed tree stays until
/// the receipt is written and the two folders are exchanged.
#[cfg(unix)]
pub(super) fn stage_local_model_engine(src: &Path, dest: &Path) -> anyhow::Result<()> {
    let (Some(parent), Some(name)) = (dest.parent(), dest.file_name()) else {
        anyhow::bail!(
            say!("cli.destination_has_no_parent_dest"),
            dest = dest.display()
        );
    };
    fs::create_dir_all(parent)?;
    let scratch = replacement_scratch(parent, name);
    anyhow::ensure!(
        remove_replacement_leftover(&scratch, unsafe { libc::geteuid() })?,
        "cannot stage {}: its replacement name is taken",
        dest.display()
    );
    copy_dir_recursive(src, &scratch)?;
    sync_tree(&scratch)?;
    sync_path(parent)?;
    Ok(())
}

#[cfg(windows)]
pub(crate) fn atomic_copy_dir(_src: &Path, _dest: &Path) -> anyhow::Result<()> {
    Err(windows_unsupported("setup directory replacement ownership"))
}

/// Every installed path this manifest names on `platform`.
fn manifest_install_targets<'a>(manifest: &'a ComponentsManifest, platform: &str) -> Vec<&'a str> {
    let mut targets = Vec::new();
    for component in manifest.external.values() {
        targets.extend(resolve_install_path(
            component,
            resolve_platform_info(component, platform),
        ));
        targets.extend(component.capsule_metadata.as_ref().and_then(|metadata| {
            resolve_component_capsule_metadata_install_path(
                metadata,
                resolve_component_capsule_metadata_platform_info(metadata, platform),
            )
        }));
    }
    targets
}

/// Replacement scratch names are reserved; no installed target may take one.
pub(super) fn refuse_reserved_install_targets(
    manifest: &ComponentsManifest,
    platform: &str,
) -> anyhow::Result<()> {
    for target in manifest_install_targets(manifest, platform) {
        anyhow::ensure!(
            !Path::new(target).components().any(|part| {
                let name = part.as_os_str().to_string_lossy();
                name.ends_with(REPLACEMENT_SUFFIX)
                    || name.starts_with(local_model_engine_receipt::REMOVAL_PREFIX)
            }),
            "install path {target} uses a reserved replacement suffix or removal prefix"
        );
    }
    Ok(())
}

/// Removes what an interrupted replacement left beside the installed trees this
/// manifest names. Only owned real directories under the data root are visited
/// or removed, and never a path the manifest names or one that holds such a path.
/// The caller holds the installation writer.
#[cfg(unix)]
pub(super) fn remove_replacement_leftovers(
    data_dir: &Path,
    manifest: &ComponentsManifest,
    platform: &str,
) -> anyhow::Result<()> {
    let owner = unsafe { libc::geteuid() };
    for leftover in replacement_leftovers(data_dir, manifest, platform)? {
        remove_replacement_leftover(&leftover, owner)?;
    }
    Ok(())
}

/// What an interrupted replacement left beside the release's install targets.
#[cfg(unix)]
pub(super) fn replacement_leftovers(
    data_dir: &Path,
    manifest: &ComponentsManifest,
    platform: &str,
) -> anyhow::Result<Vec<PathBuf>> {
    refuse_reserved_install_targets(manifest, platform)?;
    let mut leftovers = Vec::new();
    let targets = manifest_install_targets(manifest, platform);
    let named: std::collections::BTreeSet<_> =
        targets.iter().map(|target| data_dir.join(target)).collect();
    let owner = unsafe { libc::geteuid() };
    for relative in targets {
        let relative = Path::new(relative);
        let (Some(parent), Some(name)) = (relative.parent(), relative.file_name()) else {
            continue;
        };
        let mut directory = data_dir.to_path_buf();
        let mut real = true;
        for part in parent.components() {
            let std::path::Component::Normal(part) = part else {
                real = false;
                break;
            };
            directory.push(part);
            // Owned real directories only; a symlinked or foreign parent is left alone.
            if !fs::symlink_metadata(&directory).is_ok_and(|meta| {
                use std::os::unix::fs::MetadataExt;
                meta.is_dir() && meta.uid() == owner
            }) {
                real = false;
                break;
            }
        }
        let leftover = replacement_scratch(&directory, name);
        if !real || named.iter().any(|target| target.starts_with(&leftover)) {
            continue;
        }
        match fs::symlink_metadata(&leftover) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
            Ok(_) => leftovers.push(leftover),
        }
    }
    Ok(leftovers)
}

#[cfg(windows)]
pub(super) fn remove_replacement_leftovers(
    _data_dir: &Path,
    _manifest: &ComponentsManifest,
    _platform: &str,
) -> anyhow::Result<()> {
    Err(windows_unsupported("setup replacement cleanup ownership"))
}

#[cfg(unix)]
pub(super) fn remove_path(path: &Path) -> anyhow::Result<()> {
    local_model_engine_receipt::remove_protected_tree(path)
}

/// Moves `staged` to `dest` in one step: a rename when `dest` is absent, else an
/// exchange that leaves the previous entry at `staged`.
#[cfg(unix)]
pub(super) fn replace_directory(staged: &Path, dest: &Path) -> anyhow::Result<()> {
    if fs::symlink_metadata(dest).is_err() {
        fs::rename(staged, dest)?;
        return Ok(());
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        use std::os::unix::ffi::OsStrExt;
        let staged = std::ffi::CString::new(staged.as_os_str().as_bytes())?;
        let dest = std::ffi::CString::new(dest.as_os_str().as_bytes())?;
        // Both paths name owned entries on the same filesystem. An unsupported
        // exchange fails with the previous installation still in place.
        #[cfg(target_os = "macos")]
        let result = unsafe {
            libc::renameatx_np(
                libc::AT_FDCWD,
                staged.as_ptr(),
                libc::AT_FDCWD,
                dest.as_ptr(),
                libc::RENAME_SWAP,
            )
        };
        #[cfg(target_os = "linux")]
        let result = unsafe {
            libc::syscall(
                libc::SYS_renameat2,
                libc::AT_FDCWD,
                staged.as_ptr(),
                libc::AT_FDCWD,
                dest.as_ptr(),
                libc::RENAME_EXCHANGE,
            )
        };
        if result != 0 {
            return Err(std::io::Error::last_os_error())
                .context("atomic replacement failed; previous files preserved");
        }
        Ok(())
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    anyhow::bail!("atomic replacement is unsupported on this host")
}

#[cfg(unix)]
pub(crate) fn copy_dir_recursive(src: &Path, dest: &Path) -> anyhow::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o755);
    }
    builder.create(dest)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let path = entry.path();
        let target = dest.join(entry.file_name());
        let metadata = fs::symlink_metadata(&path)?;
        if metadata.file_type().is_dir() {
            copy_dir_recursive(&path, &target)?;
        } else if metadata.file_type().is_symlink() {
            let link_target = fs::read_link(&path)?;
            if link_target.is_absolute()
                || link_target.components().any(|part| {
                    matches!(
                        part,
                        std::path::Component::ParentDir
                            | std::path::Component::RootDir
                            | std::path::Component::Prefix(_)
                    )
                })
            {
                anyhow::bail!("bundle symlink target is unsafe");
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::symlink;
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent)?;
                }
                symlink(&link_target, &target)?;
            }
            #[cfg(not(unix))]
            anyhow::bail!("bundle symlinks are unsupported on this platform");
        } else if metadata.file_type().is_file() {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(&path, &target)?;
        } else {
            anyhow::bail!("bundle contains a special file");
        }
    }
    Ok(())
}
