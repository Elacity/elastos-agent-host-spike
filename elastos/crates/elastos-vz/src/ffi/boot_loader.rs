//! `VZLinuxBootLoader` wrapper.
//!
//! Vz's only Linux boot path on Apple Silicon: feed it the kernel
//! `Image` (ARM64 raw) and the command line; optionally an
//! `initramfs`. The key constraints are:
//!
//! - Pitfall #3: Vz exposes the kernel console **only** as
//!   virtio-console; `console=ttyS0` produces a silent boot. The
//!   caller must hand us a command line that includes
//!   `console=hvc0`. `VmConfig::vz_boot_args()` already enforces
//!   this; we re-assert it via a debug-only check so a misuse
//!   doesn't slip through.
//! - Pitfall #6: initrd compression matters but is the caller's
//!   problem — Vz reads whatever bytes the file contains. We
//!   accept the path verbatim.
//!
//! The builder wires `setInitialRamdiskURL:` for distro kernels that
//! require an initramfs to reach `/sbin/init`; every Ubuntu /
//! Debian / Alpine arm64 cloud-image kernel we know of depends on
//! one.

#![cfg(target_os = "macos")]

use std::path::Path;

use objc2::rc::Retained;
use objc2::AnyThread;
use objc2_foundation::{NSString, NSURL};
use objc2_virtualization::VZLinuxBootLoader;

use super::held_fd;
use crate::config::HeldBrowserBoot;

/// Build a `VZLinuxBootLoader` for the given kernel path,
/// command line, and optional initial ramdisk.
///
/// Returns `Err(String)` only for inputs that would corrupt the
/// configuration — non-existent kernel file, non-existent initramfs
/// when one was supplied, or invalid UTF-8 paths. All Vz-side
/// failures (kernel format, command-line length, initramfs format)
/// are reported by `VZVirtualMachineConfiguration::validate()`, not
/// here.
///
/// Passing `initramfs_path = None` leaves Vz's `initialRamdiskURL`
/// at its default `nil`, which is the correct boot path for
/// kernels with a baked-in initramfs (rare on stock distro kernels
/// for arm64 but common for hand-built kernels).
///
/// The caller owns the returned `Retained<VZLinuxBootLoader>` and
/// is expected to hand it to `VZVirtualMachineConfiguration::setBootLoader`.
pub(crate) fn build_boot_loader(
    kernel_path: &Path,
    command_line: &str,
    initramfs_path: Option<&Path>,
) -> Result<Retained<VZLinuxBootLoader>, String> {
    if !kernel_path.exists() {
        return Err(format!(
            "boot loader: kernel file does not exist at {}",
            kernel_path.display()
        ));
    }

    let path_str = kernel_path.to_str().ok_or_else(|| {
        format!(
            "boot loader: kernel path is not valid UTF-8 ({})",
            kernel_path.display()
        )
    })?;

    // Validate the initramfs path BEFORE any Vz object is built so
    // a misconfigured invocation doesn't leave a half-assembled
    // boot loader behind. The matching contract for kernels is to
    // surface "does not exist" exactly — that's what the
    // `build_boot_loader_rejects_missing_kernel` test asserts —
    // so we keep the same shape here.
    let initramfs_path_str: Option<&str> = if let Some(path) = initramfs_path {
        if !path.exists() {
            return Err(format!(
                "boot loader: initramfs file does not exist at {}",
                path.display()
            ));
        }
        Some(path.to_str().ok_or_else(|| {
            format!(
                "boot loader: initramfs path is not valid UTF-8 ({})",
                path.display()
            )
        })?)
    } else {
        None
    };

    debug_assert!(
        command_line.contains("console=hvc0"),
        "boot loader command line must use console=hvc0 on Vz (got: {command_line})",
    );

    let url = NSURL::fileURLWithPath(&NSString::from_str(path_str));

    // SAFETY: `VZLinuxBootLoader::alloc` is the standard objc2
    // `AnyThread::alloc()` (uninitialised instance); we hand it to
    // `initWithKernelURL:` immediately. The URL has been freshly
    // created from a valid UTF-8 path on the local filesystem.
    let bl = unsafe { VZLinuxBootLoader::initWithKernelURL(VZLinuxBootLoader::alloc(), &url) };

    // SAFETY: `setCommandLine:` is a copy-property setter; Apple's
    // doc guarantees it copies the NSString contents and does not
    // retain the Rust-side reference.
    let cmdline_ns = NSString::from_str(command_line);
    unsafe { bl.setCommandLine(&cmdline_ns) };

    if let Some(initramfs_str) = initramfs_path_str {
        // SAFETY: `setInitialRamdiskURL:` is a copy-property setter
        // accepting an optional `NSURL`. We pass `Some(&url)` for a
        // fresh URL built from a validated UTF-8 path on the local
        // filesystem; Vz copies the URL before returning.
        let initramfs_url = NSURL::fileURLWithPath(&NSString::from_str(initramfs_str));
        unsafe { bl.setInitialRamdiskURL(Some(&initramfs_url)) };
    }

    Ok(bl)
}

/// Hand VZ the supervisor's kernel and initrd descriptors. The URLs are
/// `/dev/fd/N` for those descriptors, checked again immediately before VZ
/// receives them.
pub(crate) fn build_boot_loader_from_held(
    held: &HeldBrowserBoot,
    command_line: &str,
) -> Result<Retained<VZLinuxBootLoader>, String> {
    held_fd::reverify_unlinked(held.kernel_fd, held.kernel_len, &held.kernel_sha256)?;
    held_fd::reverify_unlinked(held.initrd_fd, held.initrd_len, &held.initrd_sha256)?;
    debug_assert!(
        command_line.contains("console=hvc0"),
        "boot loader command line must use console=hvc0 on Vz (got: {command_line})",
    );
    let kernel_url = held_fd::fd_url(held.kernel_fd);
    let initrd_url = held_fd::fd_url(held.initrd_fd);

    // SAFETY: the URLs name this process's held descriptors. `initWithKernelURL:`
    // and `setInitialRamdiskURL:` run on the calling thread.
    let bl =
        unsafe { VZLinuxBootLoader::initWithKernelURL(VZLinuxBootLoader::alloc(), &kernel_url) };
    let cmdline_ns = NSString::from_str(command_line);
    unsafe { bl.setCommandLine(&cmdline_ns) };
    unsafe { bl.setInitialRamdiskURL(Some(&initrd_url)) };

    let stored_kernel = unsafe { bl.kernelURL() };
    held_fd::require_stored_fd_url(&stored_kernel, held.kernel_fd)?;
    let stored_initrd = unsafe { bl.initialRamdiskURL() }
        .ok_or_else(|| "VZ boot loader dropped the held initrd descriptor".to_string())?;
    held_fd::require_stored_fd_url(&stored_initrd, held.initrd_fd)?;
    // VZ's URL open shares the descriptor offset and seeks to the end.
    held_fd::rewind(held.kernel_fd)?;
    held_fd::rewind(held.initrd_fd)?;
    Ok(bl)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn write_fake_kernel(dir: &Path) -> std::path::PathBuf {
        let path = dir.join("vmlinux");
        fs::write(&path, b"# test kernel\n").unwrap();
        path
    }

    fn write_fake_initramfs(dir: &Path) -> std::path::PathBuf {
        let path = dir.join("initramfs.img");
        fs::write(&path, b"# test initramfs\n").unwrap();
        path
    }

    #[test]
    fn build_boot_loader_rejects_missing_kernel() {
        let err = build_boot_loader(
            Path::new("/nonexistent/kernel/path/vmlinux"),
            "console=hvc0 init=/init",
            None,
        )
        .unwrap_err();
        assert!(
            err.contains("does not exist"),
            "expected missing-file error, got: {err}"
        );
    }

    #[test]
    fn build_boot_loader_accepts_existing_kernel_with_hvc0() {
        let tmp = TempDir::new().unwrap();
        let kernel = write_fake_kernel(tmp.path());
        let bl =
            build_boot_loader(&kernel, "console=hvc0 reboot=k panic=1 init=/init", None).unwrap();
        // The constructor succeeded; Vz will validate kernel
        // contents in `VZVirtualMachineConfiguration::validate()`.
        // Sanity-check the command line round-tripped through the
        // NSString boundary.
        let got = unsafe { bl.commandLine() }.to_string();
        assert!(
            got.contains("console=hvc0"),
            "expected console=hvc0 in stored command line, got: {got}"
        );
        assert!(got.contains("init=/init"));
    }

    #[test]
    fn build_boot_loader_with_none_initramfs_leaves_ramdisk_unset() {
        // Guard against accidentally setting an empty
        // initramfs URL — Apple treats nil as "no initramfs" and any
        // non-nil value as a real file path Vz will try to mmap.
        let tmp = TempDir::new().unwrap();
        let kernel = write_fake_kernel(tmp.path());
        let bl = build_boot_loader(&kernel, "console=hvc0 init=/init", None).unwrap();
        let ramdisk = unsafe { bl.initialRamdiskURL() };
        assert!(
            ramdisk.is_none(),
            "expected nil initialRamdiskURL when None was passed; got {:?}",
            ramdisk.map(|u| u.path().map(|s| s.to_string()))
        );
    }

    #[test]
    fn build_boot_loader_attaches_initramfs_when_present() {
        let tmp = TempDir::new().unwrap();
        let kernel = write_fake_kernel(tmp.path());
        let initramfs = write_fake_initramfs(tmp.path());
        let bl = build_boot_loader(&kernel, "console=hvc0 init=/init", Some(&initramfs)).unwrap();
        let ramdisk = unsafe { bl.initialRamdiskURL() }
            .expect("initialRamdiskURL must be set when initramfs path was supplied");
        let stored_path = ramdisk
            .path()
            .expect("file URL must round-trip back to a path")
            .to_string();
        assert!(
            stored_path.ends_with("initramfs.img"),
            "expected stored path to end with initramfs.img, got: {stored_path}"
        );
    }

    #[test]
    fn build_boot_loader_rejects_missing_initramfs_path_with_typed_error() {
        let tmp = TempDir::new().unwrap();
        let kernel = write_fake_kernel(tmp.path());
        let bogus = tmp.path().join("does-not-exist-initramfs.img");
        let err = build_boot_loader(&kernel, "console=hvc0 init=/init", Some(&bogus)).unwrap_err();
        assert!(
            err.contains("initramfs file does not exist"),
            "expected initramfs-not-found error shape, got: {err}"
        );
    }

    #[test]
    fn held_boot_loader_reads_the_unlinked_descriptor_after_a_path_swap() {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::OpenOptionsExt;

        let tmp = TempDir::new().unwrap();
        let kernel_path = tmp.path().join("vmlinux");
        let initrd_path = tmp.path().join("initrd");
        let kernel_bytes = b"admitted-kernel";
        let initrd_bytes = b"admitted-initrd";
        fs::write(&kernel_path, kernel_bytes).unwrap();
        fs::write(&initrd_path, initrd_bytes).unwrap();
        let kernel = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&kernel_path)
            .unwrap();
        let initrd = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&initrd_path)
            .unwrap();
        assert_eq!(
            unsafe { libc::fchmod(kernel.as_raw_fd(), 0o400) },
            0,
            "fchmod kernel"
        );
        assert_eq!(
            unsafe { libc::fchmod(initrd.as_raw_fd(), 0o400) },
            0,
            "fchmod initrd"
        );
        let held = crate::config::HeldBrowserBoot {
            kernel_fd: kernel.as_raw_fd(),
            kernel_len: kernel_bytes.len() as u64,
            kernel_sha256: digest(kernel_bytes),
            initrd_fd: initrd.as_raw_fd(),
            initrd_len: initrd_bytes.len() as u64,
            initrd_sha256: digest(initrd_bytes),
            rootfs_fd: kernel.as_raw_fd(),
            rootfs_len: 0,
            rootfs_sha256: [0; 64],
        };
        let named = build_boot_loader_from_held(&held, "console=hvc0 reboot=k panic=1 init=/init")
            .unwrap_err();
        assert!(named.contains("unlinked read-only file"), "{named}");

        fs::remove_file(&kernel_path).unwrap();
        fs::remove_file(&initrd_path).unwrap();
        fs::write(&kernel_path, b"swapped-kernel-bytes").unwrap();
        fs::write(&initrd_path, b"swapped-initrd-bytes").unwrap();
        let bl =
            build_boot_loader_from_held(&held, "console=hvc0 reboot=k panic=1 init=/init").unwrap();
        let stored = unsafe { bl.kernelURL() };
        let stored_path = stored.path().unwrap().to_string();
        assert_eq!(stored_path, format!("/dev/fd/{}", kernel.as_raw_fd()));
        assert_eq!(fs::read(&stored_path).unwrap(), kernel_bytes);
        let ramdisk = unsafe { bl.initialRamdiskURL() }.unwrap();
        let ramdisk_path = ramdisk.path().unwrap().to_string();
        assert_eq!(ramdisk_path, format!("/dev/fd/{}", initrd.as_raw_fd()));
        assert_eq!(fs::read(&ramdisk_path).unwrap(), initrd_bytes);
        assert_eq!(fs::read(&kernel_path).unwrap(), b"swapped-kernel-bytes");
    }

    fn digest(bytes: &[u8]) -> [u8; 64] {
        use sha2::{Digest, Sha256};
        let hex = format!("{:x}", Sha256::digest(bytes));
        let mut out = [0u8; 64];
        out.copy_from_slice(hex.as_bytes());
        out
    }
}
