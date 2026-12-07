//! Process-verified seed identity carried in the Runtime launch request.

use std::{
    fs, io,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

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
            link: FileIdentity::from_metadata(&fs::symlink_metadata(path)?),
            target: FileIdentity::from_metadata(&target),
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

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
