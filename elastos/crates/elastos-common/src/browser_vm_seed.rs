//! Process-verified seed identity carried in the Runtime launch request.

use std::{
    fs, io,
    io::Read,
    os::unix::fs::OpenOptionsExt,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use sha2::{Digest, Sha256};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileIdentity {
    dev: u64,
    ino: u64,
    len: u64,
    mode: u32,
    mtime: (i64, i64),
    ctime: (i64, i64),
}

impl FileIdentity {
    pub fn byte_len(&self) -> u64 {
        self.len
    }

    /// Metadata within the filesystem clock's resolution cannot prove unchanged bytes.
    /// Future or invalid times also require a content check.
    pub fn is_racily_fresh(&self, now: SystemTime) -> bool {
        let Ok(elapsed) = now.duration_since(UNIX_EPOCH) else {
            return true;
        };
        let now_ns = elapsed.as_nanos() as i128;
        [self.mtime, self.ctime].into_iter().any(|(secs, nanos)| {
            if secs < 0 || !(0..1_000_000_000).contains(&nanos) {
                return true;
            }
            // Whole-second filesystems need their full tick; Linux's coarse
            // clock needs more than its longest usual (10 ms) tick.
            let margin = if nanos == 0 {
                2_000_000_000
            } else {
                100_000_000
            };
            now_ns - (i128::from(secs) * 1_000_000_000 + i128::from(nanos)) < margin
        })
    }

    pub fn from_metadata(metadata: &fs::Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        Self {
            dev: metadata.dev(),
            ino: metadata.ino(),
            len: metadata.len(),
            mode: metadata.mode(),
            mtime: (metadata.mtime(), metadata.mtime_nsec()),
            ctime: (metadata.ctime(), metadata.ctime_nsec()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserVmSeedIdentity {
    pub link: FileIdentity,
    pub target: FileIdentity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target_sha256: Option<String>,
}

impl BrowserVmSeedIdentity {
    pub fn read(path: &Path) -> io::Result<Self> {
        let mut identity = Self::read_metadata(path)?;
        if identity.target.is_racily_fresh(SystemTime::now()) {
            identity.target_sha256 = Some(identity.hash_target(path)?);
        }
        Ok(identity)
    }

    pub fn with_target_sha256(mut self, sha256: String) -> Self {
        self.target_sha256 = Some(sha256);
        self
    }

    pub fn read_metadata(path: &Path) -> io::Result<Self> {
        let target = fs::metadata(path)?;
        if !target.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Browser rootfs seed must be a regular file",
            ));
        }
        Ok(Self {
            link: FileIdentity::from_metadata(&fs::symlink_metadata(path)?),
            target: FileIdentity::from_metadata(&target),
            target_sha256: None,
        })
    }

    fn metadata_matches(&self, other: &Self) -> bool {
        self.link == other.link && self.target == other.target
    }

    fn hash_target(&self, path: &Path) -> io::Result<String> {
        let changed = || {
            io::Error::other(
                "Browser rootfs seed changed after Runtime admission; retry Browser open",
            )
        };
        // A swapped FIFO must fail fstat rather than block at open.
        let mut file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(path)?;
        if FileIdentity::from_metadata(&file.metadata()?) != self.target {
            return Err(changed());
        }
        let mut digest = Sha256::new();
        let mut buffer = [0u8; 64 * 1024];
        loop {
            let count = file.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            digest.update(&buffer[..count]);
        }
        if FileIdentity::from_metadata(&file.metadata()?) != self.target
            || !self.metadata_matches(&Self::read_metadata(path)?)
        {
            return Err(changed());
        }
        Ok(hex::encode(digest.finalize()))
    }

    pub fn check(&self, path: &Path) -> Result<(), String> {
        self.check_at(path, SystemTime::now())
    }

    fn check_at(&self, path: &Path, now: SystemTime) -> Result<(), String> {
        let changed = || {
            "Browser rootfs seed changed after Runtime admission; retry Browser open".to_string()
        };
        let current = Self::read_metadata(path).map_err(|_| changed())?;
        if !self.metadata_matches(&current) {
            return Err(changed());
        }
        if let Some(expected) = &self.target_sha256 {
            if self.hash_target(path).map_err(|_| changed())? != *expected {
                return Err(changed());
            }
        } else if self.target.is_racily_fresh(now) {
            return Err(changed());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn browser_vm_seed_checks_same_size_rewrite_after_racy_window() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("seed");
        fs::write(&path, b"working-image").unwrap();
        let future = SystemTime::now() + Duration::from_secs(3600);
        fs::File::open(&path)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(future))
            .unwrap();
        let mut identity = BrowserVmSeedIdentity::read(&path).unwrap();
        assert!(identity.target_sha256.is_some());
        identity = serde_json::from_value(serde_json::to_value(&identity).unwrap()).unwrap();
        let later = future + Duration::from_secs(10);
        identity.check_at(&path, later).unwrap();
        fs::write(&path, b"changed-image").unwrap();
        // Model an exact same-tick collision independently of the host clock.
        let current = BrowserVmSeedIdentity::read_metadata(&path).unwrap();
        identity.link = current.link;
        identity.target = current.target;
        assert!(identity
            .check_at(&path, later)
            .unwrap_err()
            .contains("changed after Runtime admission"));
    }

    #[test]
    fn browser_vm_seed_legacy_identity_requires_mature_metadata() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("seed");
        fs::write(&path, b"working-image").unwrap();
        let identity = BrowserVmSeedIdentity::read_metadata(&path).unwrap();
        let json = serde_json::to_value(&identity).unwrap();
        assert!(json.get("target_sha256").is_none());
        let legacy: BrowserVmSeedIdentity = serde_json::from_value(json).unwrap();
        legacy
            .check_at(&path, SystemTime::now() + Duration::from_secs(10))
            .unwrap();
        assert!(legacy.check_at(&path, UNIX_EPOCH).is_err());
    }

    #[test]
    fn file_identity_racy_times_fail_closed() {
        let mut identity = FileIdentity {
            dev: 0,
            ino: 0,
            len: 13,
            mode: 0,
            mtime: (100, 1),
            ctime: (100, 1),
        };
        let at = |secs, nanos| UNIX_EPOCH + Duration::new(secs, nanos);
        assert_eq!(identity.byte_len(), 13);
        assert!(!identity.is_racily_fresh(at(101, 1)));
        assert!(identity.is_racily_fresh(at(100, 99_000_001)));
        assert!(!identity.is_racily_fresh(at(100, 100_000_001)));
        assert!(identity.is_racily_fresh(at(99, 0)));
        assert!(identity.is_racily_fresh(UNIX_EPOCH - Duration::from_secs(1)));
        identity.ctime = (100, 0);
        assert!(identity.is_racily_fresh(at(101, 999_999_999)));
        assert!(!identity.is_racily_fresh(at(102, 0)));
        for timestamp in [(-1, 0), (100, -1), (100, 1_000_000_000)] {
            identity.mtime = timestamp;
            assert!(identity.is_racily_fresh(at(200, 0)));
        }
    }
}
