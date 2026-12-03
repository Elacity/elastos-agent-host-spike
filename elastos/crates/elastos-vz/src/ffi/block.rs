//! `VZVirtioBlockDeviceConfiguration` wrapper.
//!
//! Vz attaches raw disk images via
//! `VZDiskImageStorageDeviceAttachment`, and the
//! `cachingMode` / `synchronizationMode` knobs both matter:
//!
//! - `cachingMode = Cached` — the macOS unified buffer cache
//!   handles writes. Lima uses this in
//!   `pkg/hostagent/vmnet/vmnet_darwin.go` and so does UTM after
//!   they hit #4840. The alternative (`Uncached`) bypasses the
//!   page cache and produces tearing on host crash.
//! - `synchronizationMode = Fsync` — every guest flush translates
//!   to a host `fsync`. Without it, a host crash with un-flushed
//!   pages leaves the rootfs in an ambiguous state.
//!
//! The selected enum values are present in `objc2-virtualization 0.3`.

#![cfg(target_os = "macos")]

use std::path::Path;

use objc2::rc::Retained;
use objc2::AnyThread;
use objc2_foundation::{NSString, NSURL};
use objc2_virtualization::{
    VZDiskImageCachingMode, VZDiskImageStorageDeviceAttachment, VZDiskImageSynchronizationMode,
    VZVirtioBlockDeviceConfiguration,
};

use super::error::ns_error_to_string;
use super::held_fd;

/// Build a virtio-block device from a raw disk image on disk.
///
/// Returns `Err(String)` if the file is missing, has an invalid
/// UTF-8 path, or Vz rejects the attachment (Vz documents that
/// the file length must be a 512-byte multiple; that failure
/// surfaces here as an NSError with `localizedDescription`).
pub(crate) fn build_block_device(
    disk_path: &Path,
    read_only: bool,
) -> Result<Retained<VZVirtioBlockDeviceConfiguration>, String> {
    if !disk_path.exists() {
        return Err(format!(
            "block device: disk image not found at {}",
            disk_path.display()
        ));
    }

    let path_str = disk_path.to_str().ok_or_else(|| {
        format!(
            "block device: disk path is not valid UTF-8 ({})",
            disk_path.display()
        )
    })?;

    let url = NSURL::fileURLWithPath(&NSString::from_str(path_str));

    // SAFETY: the URL was just constructed from a valid UTF-8 path
    // that points at an existing regular file. Apple's
    // `init…readOnly:cachingMode:synchronizationMode:error:` runs
    // entirely on the calling thread.
    let attachment = unsafe {
        VZDiskImageStorageDeviceAttachment::initWithURL_readOnly_cachingMode_synchronizationMode_error(
            VZDiskImageStorageDeviceAttachment::alloc(),
            &url,
            read_only,
            VZDiskImageCachingMode::Cached,
            VZDiskImageSynchronizationMode::Fsync,
        )
    }
  .map_err(|err| {
        format!(
            "block device: Vz rejected attachment for {} ({})",
            disk_path.display(),
            ns_error_to_string(&err)
        )
    })?;

    // SAFETY: `initWithAttachment` wraps the attachment in a
    // VZVirtioBlockDeviceConfiguration. Apple retains the
    // attachment internally so dropping our `Retained<>` is fine.
    let block = unsafe {
        VZVirtioBlockDeviceConfiguration::initWithAttachment(
            VZVirtioBlockDeviceConfiguration::alloc(),
            &attachment,
        )
    };

    Ok(block)
}

/// Hand VZ the supervisor's rootfs descriptor. The attachment URL is
/// `/dev/fd/N` for that descriptor, checked again immediately before VZ
/// receives it.
pub(crate) fn build_block_device_from_held(
    fd: i32,
    len: u64,
    sha256_hex: &[u8; 64],
    read_only: bool,
) -> Result<Retained<VZVirtioBlockDeviceConfiguration>, String> {
    held_fd::reverify_unlinked(fd, len, sha256_hex)?;
    if !read_only {
        // VZ opens `/dev/fd/N` itself. macOS applies the inode mode to that
        // open, so mode 0400 makes a writable attachment fail at start.
        // reverify already required 0400 and nlink 0. The name stays absent.
        if unsafe { libc::fchmod(fd, 0o600) } != 0 {
            return Err(format!(
                "block device: writable held rootfs mode: {}",
                std::io::Error::last_os_error()
            ));
        }
    }
    let url = held_fd::fd_url(fd);
    // SAFETY: the URL names this process's held descriptor. The initializer
    // runs on the calling thread.
    let attachment = unsafe {
        VZDiskImageStorageDeviceAttachment::initWithURL_readOnly_cachingMode_synchronizationMode_error(
            VZDiskImageStorageDeviceAttachment::alloc(),
            &url,
            read_only,
            VZDiskImageCachingMode::Cached,
            VZDiskImageSynchronizationMode::Fsync,
        )
    }
    .map_err(|err| {
        format!(
            "block device: Vz rejected the held rootfs descriptor ({})",
            ns_error_to_string(&err)
        )
    })?;
    let stored = unsafe { attachment.URL() };
    held_fd::require_stored_fd_url(&stored, fd)?;
    held_fd::rewind(fd)?;
    let block = unsafe {
        VZVirtioBlockDeviceConfiguration::initWithAttachment(
            VZVirtioBlockDeviceConfiguration::alloc(),
            &attachment,
        )
    };
    Ok(block)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, OpenOptions};
    use tempfile::TempDir;

    /// 1 MiB is the smallest Vz-acceptable raw image (size must be
    /// a multiple of 512; 1 MiB is comfortably above that). Used
    /// only for tests; production capsules ship pre-sized rootfs
    /// images.
    const TEST_IMAGE_SIZE: u64 = 1024 * 1024;

    fn write_fake_image(dir: &Path) -> std::path::PathBuf {
        let path = dir.join("rootfs.img");
        let f = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)
            .unwrap();
        f.set_len(TEST_IMAGE_SIZE).unwrap();
        path
    }

    #[test]
    fn rejects_missing_file_with_clear_message() {
        let err = build_block_device(Path::new("/nonexistent/disk.img"), false).unwrap_err();
        assert!(
            err.contains("not found"),
            "expected not-found error, got: {err}"
        );
        assert!(err.contains("/nonexistent/disk.img"));
    }

    #[test]
    fn accepts_512_aligned_file_read_write() {
        let tmp = TempDir::new().unwrap();
        let img = write_fake_image(tmp.path());
        // The Retained pointer being non-null is enough proof of
        // construction; the deeper Vz validation lives in
        // `VZVirtualMachineConfiguration::validateWithError`.
        let _block = build_block_device(&img, false).expect("attachment + block device construct");
    }

    #[test]
    fn accepts_512_aligned_file_read_only() {
        let tmp = TempDir::new().unwrap();
        let img = write_fake_image(tmp.path());
        let _block =
            build_block_device(&img, true).expect("read-only attachment + block device construct");
    }

    #[test]
    fn held_block_device_reads_the_unlinked_descriptor_after_a_path_swap() {
        use std::io::Write;
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::OpenOptionsExt;

        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("rootfs.img");
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path)
            .unwrap();
        file.write_all(b"DISKORIG").unwrap();
        file.set_len(TEST_IMAGE_SIZE).unwrap();
        file.sync_all().unwrap();
        assert_eq!(unsafe { libc::fchmod(file.as_raw_fd(), 0o400) }, 0);
        let bytes = fs::read(&path).unwrap();
        let sha = digest(&bytes);
        let named = build_block_device_from_held(file.as_raw_fd(), bytes.len() as u64, &sha, false)
            .unwrap_err();
        assert!(named.contains("unlinked read-only file"), "{named}");

        fs::remove_file(&path).unwrap();
        let mut swapped = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        swapped.write_all(b"DISKSWAP").unwrap();
        swapped.set_len(TEST_IMAGE_SIZE).unwrap();
        drop(swapped);

        let block = build_block_device_from_held(file.as_raw_fd(), bytes.len() as u64, &sha, false)
            .expect("held rootfs attachment");
        // The configuration retains the attachment. Re-read through the same
        // descriptor URL the attachment stored: it is the unlinked inode.
        let stored = format!("/dev/fd/{}", file.as_raw_fd());
        assert_eq!(fs::read(&stored).unwrap(), bytes);
        assert_eq!(&fs::read(&path).unwrap()[..8], b"DISKSWAP");
        let _ = block;
    }

    fn digest(bytes: &[u8]) -> [u8; 64] {
        use sha2::{Digest, Sha256};
        let hex = format!("{:x}", Sha256::digest(bytes));
        let mut out = [0u8; 64];
        out.copy_from_slice(hex.as_bytes());
        out
    }
}
