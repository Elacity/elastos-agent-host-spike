//! Process-verified seed identity carried in the Runtime launch request.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

use crate::content_revision::{same_unix_metadata, ContentRevision};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileIdentity {
    dev: u64,
    ino: u64,
    len: u64,
    mode: u32,
    mtime: (i64, i64),
    ctime: (i64, i64),
    /// macOS filesystem generation count. `None` when the kernel does not
    /// report one, including other unix systems.
    generation: Option<u32>,
    /// sha256 of the whole regular file when no generation count is available,
    /// or of a file at or below the cheap-hash limit, or of a symlink's own
    /// text. `None` when a generation count covers a larger file.
    content_hash: Option<[u8; 32]>,
}

impl FileIdentity {
    /// Stat fields only. A verification cache uses [`Self::observe`], which
    /// records a content hash or the macOS generation count.
    pub fn from_metadata(metadata: &fs::Metadata) -> Self {
        Self::from_parts(metadata, ContentRevision::metadata_only())
    }

    /// Link and target identities. A regular file is opened and hashed once;
    /// the same identity is both ends. A symlink still records its own text
    /// and, separately, the file it points at.
    pub fn observe_both(path: &Path) -> io::Result<(Self, Self)> {
        let listed = fs::symlink_metadata(path)?;
        if listed.file_type().is_symlink() {
            return Ok((Self::observe(path, false)?, Self::observe(path, true)?));
        }
        if !listed.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "identity requires a regular file",
            ));
        }
        let identity = Self::observe(path, false)?;
        let after = fs::symlink_metadata(path)?;
        if !after.is_file()
            || after.file_type().is_symlink()
            || after.dev() != listed.dev()
            || after.ino() != listed.ino()
        {
            return Err(changed());
        }
        Ok((identity.clone(), identity))
    }

    /// Identity of `path`. `follow` selects the target of a symlink; otherwise
    /// the symlink itself is recorded.
    pub fn observe(path: &Path, follow: bool) -> io::Result<Self> {
        if follow {
            let file = File::open(path)?;
            if !file.metadata()?.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "identity requires a regular file",
                ));
            }
            return Self::from_file(file);
        }
        let metadata = fs::symlink_metadata(path)?;
        if metadata.file_type().is_symlink() {
            let revision = ContentRevision::of_symlink(path)?;
            let settled = fs::symlink_metadata(path)?;
            if !same_unix_metadata(&metadata, &settled) {
                return Err(changed());
            }
            return Ok(Self::from_parts(&settled, revision));
        }
        if metadata.is_file() {
            let mut options = OpenOptions::new();
            options.read(true);
            options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
            let file = options.open(path)?;
            let opened = file.metadata()?;
            if opened.dev() != metadata.dev() || opened.ino() != metadata.ino() {
                return Err(changed());
            }
            return Self::from_file(file);
        }
        Ok(Self::from_parts(
            &metadata,
            ContentRevision::metadata_only(),
        ))
    }

    fn from_file(file: File) -> io::Result<Self> {
        let before = file.metadata()?;
        let revision = ContentRevision::of_file(&file)?;
        let after = file.metadata()?;
        if !same_unix_metadata(&before, &after) {
            return Err(changed());
        }
        Ok(Self::from_parts(&after, revision))
    }

    fn from_parts(metadata: &fs::Metadata, revision: ContentRevision) -> Self {
        Self {
            dev: metadata.dev(),
            ino: metadata.ino(),
            len: metadata.len(),
            mode: metadata.mode(),
            mtime: (metadata.mtime(), metadata.mtime_nsec()),
            ctime: (metadata.ctime(), metadata.ctime_nsec()),
            generation: revision.generation,
            content_hash: revision.content_hash,
        }
    }
}

fn changed() -> io::Error {
    io::Error::other("file changed while reading its identity")
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserVmSeedIdentity {
    pub link: FileIdentity,
    pub target: FileIdentity,
}

impl BrowserVmSeedIdentity {
    pub fn read(path: &Path) -> io::Result<Self> {
        let listed = fs::symlink_metadata(path)?;
        let target_is_file = if listed.file_type().is_symlink() {
            fs::metadata(path)?.is_file()
        } else {
            listed.is_file()
        };
        if !target_is_file {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Browser rootfs seed must be a regular file",
            ));
        }
        let (link, target) = FileIdentity::observe_both(path)?;
        Ok(Self { link, target })
    }

    pub fn check(&self, path: &Path) -> Result<(), String> {
        let current =
            Self::read(path).map_err(|error| format!("Browser rootfs seed identity: {error}"))?;
        if &current != self {
            return Err(
                "Browser rootfs seed changed after Runtime admission; retry Browser open".into(),
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;

    use super::*;

    #[test]
    fn regular_file_link_and_target_are_one_identity() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rootfs.ext4");
        fs::write(&path, b"target-bytes").unwrap();
        let read = BrowserVmSeedIdentity::read(&path).unwrap();
        assert_eq!(read.link, read.target);
        assert!(read.target.content_hash.is_some());
    }

    #[test]
    fn symlink_keeps_link_text_separate_from_target_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("rootfs.ext4");
        fs::write(&target, b"target-bytes").unwrap();
        let link = dir.path().join("alias");
        symlink(&target, &link).unwrap();
        let read = BrowserVmSeedIdentity::read(&link).unwrap();
        assert_ne!(read.link, read.target);
        assert_eq!(read.target, FileIdentity::observe(&target, false).unwrap());
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn large_regular_file_without_generation_changes_hash_on_rewrite() {
        use std::fs::{FileTimes, OpenOptions};
        use std::io::Write;

        use crate::content_revision::CHEAP_CONTENT_HASH_LIMIT;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rootfs.ext4");
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&path)
            .unwrap();
        file.set_len(CHEAP_CONTENT_HASH_LIMIT + 1).unwrap();
        file.write_all(&[0x11]).unwrap();
        file.sync_all().unwrap();
        drop(file);
        let before = BrowserVmSeedIdentity::read(&path).unwrap();
        assert!(before.target.generation.is_none());
        assert!(before.target.content_hash.is_some());
        assert_eq!(before.link, before.target);
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        let mut file = OpenOptions::new().write(true).open(&path).unwrap();
        file.write_all(&[0x22]).unwrap();
        file.set_times(FileTimes::new().set_modified(modified))
            .unwrap();
        file.sync_all().unwrap();
        let after = BrowserVmSeedIdentity::read(&path).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().len(),
            CHEAP_CONTENT_HASH_LIMIT + 1
        );
        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), modified);
        assert_ne!(before.target.content_hash, after.target.content_hash);
    }
}
