//! The lock that lets one provider at a time start a Kubo.

use std::fs;
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};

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
        .truncate(false)
        .open(data_dir.join("ipfs-startup.lock"))
        .map(StartupLock)
        .map_err(|e| format!("Failed to open lockfile: {}", e))
}

/// The file in which a copy to `dest` grows. The name is ours alone, so a file
/// of somebody else is never touched. The lock says whether a copy still
/// writes there: what a helper left when the computer went off is free, and
/// the next copy begins it anew.
pub(crate) fn open_partial(dest: &Path) -> Result<(PathBuf, StartupLock), String> {
    let mut name = dest.as_os_str().to_os_string();
    name.push(".elastos-part");
    let path = PathBuf::from(name);
    let mut open = fs::OpenOptions::new();
    open.create(true).write(true).truncate(false);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut open, libc::O_NOFOLLOW);
    let file = open
        .open(&path)
        .map_err(|e| format!("create dest -> {e}"))?;
    // The copy before us may have given this very file its final name just now.
    if !try_flock_exclusive(&file) || !still_named(&file, &path) {
        return Err("another copy to this place is still running".into());
    }
    let file = StartupLock(file);
    begin_anew(&file).map_err(|e| format!("begin dest anew -> {e}"))?;
    Ok((path, file))
}

/// Empties the file that we hold, whatever has its name by now.
pub(crate) fn begin_anew(file: &fs::File) -> std::io::Result<()> {
    if file.metadata()?.len() == 0 {
        return Ok(());
    }
    // On Linux the box of this helper refuses to shorten an open file
    // (ftruncate). It allows to open the same file once more, and empty.
    #[cfg(target_os = "linux")]
    {
        let held = std::os::fd::AsRawFd::as_raw_fd(file);
        let mut again = fs::OpenOptions::new();
        again.write(true).truncate(true);
        again.open(format!("/proc/self/fd/{held}")).map(drop)
    }
    #[cfg(not(target_os = "linux"))]
    file.set_len(0)
}

#[cfg(unix)]
pub(crate) fn still_named(file: &fs::File, path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let of = |found: std::io::Result<fs::Metadata>| found.map(|it| (it.dev(), it.ino())).ok();
    let open = of(file.metadata());
    open.is_some() && open == of(fs::symlink_metadata(path))
}

#[cfg(not(unix))]
pub(crate) fn still_named(_file: &fs::File, _path: &Path) -> bool {
    true
}
