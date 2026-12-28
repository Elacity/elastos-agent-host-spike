//! The lock that lets one provider at a time start a Kubo.

use std::fs;
use std::ops::{Deref, DerefMut};
use std::path::Path;

#[cfg(unix)]
pub(crate) fn try_flock_exclusive(file: &fs::File) -> bool {
    use std::os::unix::io::AsRawFd;
    unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) == 0 }
}

#[cfg(not(unix))]
pub(crate) fn try_flock_exclusive(_file: &fs::File) -> bool {
    // On non-Unix, always "succeed" — coord file serves as coordination
    true
}

/// The open file of a start lock. Letting it go ends the lock itself: a program
/// that another thread is just starting has a copy of this open file until it
/// runs, and with a plain close the lock would last as long as that copy.
pub(crate) struct StartupLock(pub(crate) fs::File);

impl Deref for StartupLock {
    type Target = fs::File;
    fn deref(&self) -> &fs::File {
        &self.0
    }
}

impl DerefMut for StartupLock {
    fn deref_mut(&mut self) -> &mut fs::File {
        &mut self.0
    }
}

impl Drop for StartupLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

pub(crate) fn open_startup_lock(data_dir: &Path) -> Result<StartupLock, String> {
    fs::create_dir_all(data_dir).map_err(|e| format!("Failed to create data dir: {}", e))?;
    fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(data_dir.join("ipfs-startup.lock"))
        .map(StartupLock)
        .map_err(|e| format!("Failed to open lockfile: {}", e))
}
