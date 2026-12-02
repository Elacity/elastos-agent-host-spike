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
    /// sha256 of a regular file at or below the cheap-hash limit, or of a
    /// symlink's own text. `None` for a larger file.
    content_hash: Option<[u8; 32]>,
}

impl FileIdentity {
    /// Stat fields only. A verification cache uses [`Self::observe`], which
    /// also records a content hash or the macOS generation count.
    pub fn from_metadata(metadata: &fs::Metadata) -> Self {
        Self::from_parts(metadata, ContentRevision::metadata_only())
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
            return Ok(Self::from_parts(
                &metadata,
                ContentRevision::of_symlink(path)?,
            ));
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
        let target = fs::metadata(path)?;
        if !target.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Browser rootfs seed must be a regular file",
            ));
        }
        Ok(Self {
            link: FileIdentity::observe(path, false)?,
            target: FileIdentity::observe(path, true)?,
        })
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
