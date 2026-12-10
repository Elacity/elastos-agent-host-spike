use std::fs::OpenOptions;
use std::io::Read;

use anyhow::Context as _;
use sha2::{Digest as _, Sha256};

/// Identity of the image executing this process, independent of its install path.
pub struct RunningExecutable {
    pub sha256: String,
    #[cfg(target_os = "linux")]
    pub sealed: bool,
    #[cfg(target_os = "macos")]
    pub(crate) private_copy: bool,
}

impl RunningExecutable {
    pub fn current() -> anyhow::Result<Self> {
        // Procfs opens the executing inode even after unlink or memfd exec.
        #[cfg(target_os = "linux")]
        let path = std::path::Path::new("/proc/self/exe");
        #[cfg(not(target_os = "linux"))]
        let path = std::env::current_exe()?;
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(target_os = "macos")]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.custom_flags(libc::O_NOFOLLOW);
        }
        let mut file = options
            .open(path.as_os_str())
            .context("open running Runtime image")?;
        let metadata = file.metadata()?;
        anyhow::ensure!(
            metadata.is_file(),
            "running Runtime image is not a regular file"
        );

        #[cfg(target_os = "linux")]
        let sealed = {
            use std::os::fd::AsRawFd as _;
            let required =
                libc::F_SEAL_SEAL | libc::F_SEAL_SHRINK | libc::F_SEAL_GROW | libc::F_SEAL_WRITE;
            // F_GET_SEALS takes no third argument and the file owns the fd.
            let seals = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GET_SEALS) };
            seals >= 0 && seals & required == required
        };
        #[cfg(target_os = "macos")]
        let private_copy = {
            use std::os::unix::fs::MetadataExt as _;
            metadata.mode() & 0o777 == 0o500
                && crate::setup::verified_executable::private_exec_dir(&path).is_some()
        };

        let mut hasher = Sha256::new();
        let mut buf = [0; 16 * 1024];
        loop {
            let count = file.read(&mut buf).context("read running Runtime image")?;
            if count == 0 {
                break;
            }
            hasher.update(&buf[..count]);
        }
        Ok(Self {
            sha256: hex::encode(hasher.finalize()),
            #[cfg(target_os = "linux")]
            sealed,
            #[cfg(target_os = "macos")]
            private_copy,
        })
    }

    pub(crate) fn is_held_copy(&self) -> bool {
        #[cfg(target_os = "linux")]
        {
            self.sealed
        }
        #[cfg(target_os = "macos")]
        {
            self.private_copy
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        false
    }
}
