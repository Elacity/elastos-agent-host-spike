//! What the setup of this computer left behind as root, and how Browser's
//! machine makes sure that nobody else wrote it.
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// The number of the user that root's files show here. The box of this machine
/// knows one user, the one who runs Home, and shows everybody else's files with
/// the overflow number. That number alone does not say whose a file is. But the
/// places asked for lie in folders that only their owner may write, from `/` on,
/// so nobody but root can have put anything there. Home's own look at this
/// computer runs in a box that keeps all numbers and cannot read that table.
fn root_number() -> u32 {
    let known = fs::read_to_string("/proc/self/uid_map").unwrap_or_default();
    let mut rows = known.lines().map(str::trim_start);
    if known.is_empty() || rows.any(|row| row.starts_with("0 ")) {
        return 0;
    }
    let shown = fs::read_to_string("/proc/sys/kernel/overflowuid").unwrap_or_default();
    shown.trim().parse().unwrap_or(0)
}

pub(super) fn trusted_root_path(path: &Path) -> Result<(), String> {
    let root = root_number();
    for entry in path.ancestors() {
        let metadata = fs::symlink_metadata(entry).map_err(|e| e.to_string())?;
        if metadata.uid() != root
            || metadata.mode() & 0o022 != 0
            || metadata.file_type().is_symlink()
        {
            return Err("Browser host setup requires an intact root-owned path".into());
        }
    }
    Ok(())
}

pub(super) fn executable(path: &Path) -> Result<(), String> {
    let metadata = fs::metadata(path).map_err(|e| e.to_string())?;
    if !metadata.is_file() || metadata.mode() & 0o111 == 0 {
        return Err("Browser host program must be an executable regular file".into());
    }
    Ok(())
}

pub(super) fn trusted_program(path: &Path) -> Result<PathBuf, String> {
    // Distribution Python and bwrap may have a root-owned symlink at the leaf.
    if let Some(parent) = path.parent() {
        trusted_root_path(parent)?;
    }
    let metadata = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if metadata.uid() != root_number()
        || (!metadata.file_type().is_symlink() && metadata.mode() & 0o022 != 0)
    {
        return Err("Browser host setup program requires root ownership".into());
    }
    let resolved = fs::canonicalize(path).map_err(|e| e.to_string())?;
    trusted_root_path(&resolved)?;
    executable(&resolved)?;
    Ok(resolved)
}

pub(super) fn setup_json(path: &Path) -> Result<serde_json::Value, String> {
    trusted_root_path(path)?;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .map_err(|e| e.to_string())?;
    let metadata = file.metadata().map_err(|e| e.to_string())?;
    if !metadata.is_file()
        || metadata.nlink() != 1
        || metadata.uid() != root_number()
        || metadata.mode() & 0o022 != 0
    {
        return Err("Browser host setup receipt must be a root-owned regular file".into());
    }
    let mut bytes = Vec::new();
    file.take(65537)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > 65536 {
        return Err("Browser host setup receipt is too large".into());
    }
    serde_json::from_slice(&bytes).map_err(|_| "Browser host setup receipt is invalid".into())
}
