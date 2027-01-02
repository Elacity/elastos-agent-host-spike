use crate::setup::{read_artifact_sha256_receipt, CapsuleEntry};
use anyhow::Result;
use elastos_crosvm::VmConfig;
use elastos_runtime::capsule::check_entrypoint_file;
use std::path::{Path, PathBuf};

/// Remove the image and the kernel that a launch copied for its machine.
pub(super) async fn remove_launch_copies(overlay: &Path) -> std::io::Result<()> {
    let mut result = Ok(());
    for copy in [overlay.to_path_buf(), overlay.with_extension("kernel")] {
        match tokio::fs::remove_file(&copy).await {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => result = Err(error),
            _ => {}
        }
    }
    result
}

/// Give a machine an image and a kernel of its own, and keep them only when
/// `files` are still those of before their check.
pub(super) async fn copy_boot_files(
    vm_config: &mut VmConfig,
    image: &Path,
    overlay: &Path,
    files: &elastos_crosvm::BootFiles,
) -> Result<()> {
    let kernel = overlay.with_extension("kernel");
    remove_launch_copies(overlay).await?;
    let copied = async {
        elastos_crosvm::private_copy(image, overlay).await?;
        elastos_crosvm::private_copy(&vm_config.kernel_path, &kernel).await?;
        files.check()
    };
    if let Err(error) = copied.await {
        remove_launch_copies(overlay).await?;
        return Err(error.into());
    }
    vm_config.rootfs_path = overlay.to_path_buf();
    vm_config.kernel_path = kernel;
    Ok(())
}

/// TCP port used by VM provider capsules for raw JSON request/response over the
/// Carrier-managed control network.
pub(super) const VM_PROVIDER_PORT: u16 = 7000;
pub(super) const CACHED_CID_FILE: &str = ".elastos-cid";

pub(super) async fn checked_vm_rootfs_base(
    capsule_dir: &Path,
    manifest: &elastos_common::CapsuleManifest,
) -> Result<PathBuf> {
    check_entrypoint_file(capsule_dir, &manifest.entrypoint).await?;
    if manifest.entrypoint != "rootfs.ext4" {
        check_entrypoint_file(capsule_dir, "rootfs.ext4").await?;
    }
    Ok(capsule_dir.join("rootfs.ext4"))
}

// Complete the refused launch even when VM shutdown reports an error.
pub(super) async fn refuse_vm_claim(
    mut error: anyhow::Error,
    stop: impl std::future::Future<Output = elastos_common::Result<()>>,
    overlay: Option<&Path>,
) -> anyhow::Error {
    if let Err(stop_error) = stop.await {
        let message = format!("{error}; VM stop failed: {stop_error}");
        error = error.context(message);
    }
    if let Some(overlay) = overlay {
        if let Err(cleanup_error) = remove_launch_copies(overlay).await {
            let message = format!("{error}; overlay cleanup failed: {cleanup_error}");
            error = error.context(message);
        }
    }
    error
}

pub(super) fn vm_provider_bridge_enabled() -> bool {
    std::env::var("ELASTOS_VM_PROVIDER_BRIDGE")
        .map(|v| {
            let n = v.to_ascii_lowercase();
            !(n == "0" || n == "false" || n == "no" || n == "off")
        })
        .unwrap_or(true)
}

/// The cached capsule at `dir` holds exactly `entry`'s bytes.
pub(super) fn cached_capsule_matches(dir: &Path, entry: &CapsuleEntry) -> bool {
    if !dir.join("capsule.json").is_file() {
        return false;
    }
    let cached_cid = std::fs::read_to_string(dir.join(CACHED_CID_FILE))
        .map(|cid| cid.trim().to_string())
        .unwrap_or_default();
    let cached_sha = read_artifact_sha256_receipt(dir).unwrap_or_default();
    cached_cid == entry.cid && (entry.sha256.is_empty() || cached_sha == entry.sha256)
}
