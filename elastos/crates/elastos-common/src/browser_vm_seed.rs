//! Process-verified seed identity carried in the Runtime launch request.

use std::{
    fs, io,
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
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

    /// How long from `now` until every later write shows in this file's change
    /// time. Kernels stamp files from a clock that moves in steps (10 ms at
    /// most on Linux), and a filesystem without fractions keeps whole seconds.
    /// Bytes read after this time has passed belong to this identity alone.
    pub fn settles_in(&self, now: SystemTime) -> Duration {
        let now = now.duration_since(UNIX_EPOCH).unwrap_or_default();
        let (seconds, nanos) = self.ctime;
        let step = if nanos == 0 {
            Duration::from_secs(2)
        } else {
            Duration::from_millis(100)
        };
        let left =
            i128::from(seconds) * 1_000_000_000 + i128::from(nanos) + step.as_nanos() as i128
                - now.as_nanos() as i128;
        Duration::from_nanos(u64::try_from(left.max(0)).unwrap_or(u64::MAX))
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

/// A Linux Home can also own a separate capsule kernel in bin. Prefer the
/// Browser alias even when broken, so only an absent alias uses the old layout.
pub fn boot_path(data: &Path, platform: &str, file: &str) -> std::path::PathBuf {
    let alias = data.join("browser-vm").join(file);
    if platform.starts_with("linux")
        && !matches!(alias.symlink_metadata(), Err(e) if e.kind() == io::ErrorKind::NotFound)
    {
        alias
    } else {
        data.join("bin").join(file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_time_settles_after_one_step_of_the_file_clock() {
        let left = |ctime, now: Duration| {
            FileIdentity {
                dev: 0,
                ino: 0,
                len: 1,
                mode: 0,
                // The writer can set this one, so it decides nothing.
                mtime: (0, 1),
                ctime,
            }
            .settles_in(UNIX_EPOCH + now)
        };
        let ms = Duration::from_millis;
        assert_eq!(left((100, 1), Duration::new(100, 1)), ms(100));
        assert_eq!(left((100, 1), Duration::new(100, 60_000_001)), ms(40));
        assert_eq!(left((100, 1), Duration::new(100, 100_000_001)), ms(0));
        assert_eq!(left((100, 0), Duration::from_secs(101)), ms(1000));
        assert_eq!(left((100, 0), Duration::from_secs(102)), ms(0));
        // A clock that was set back does not make a later date old.
        assert_eq!(left((100, 1), Duration::new(40, 1)), ms(60_100));
        assert_eq!(left((i64::MAX, 1), ms(0)), Duration::from_nanos(u64::MAX));
        assert_eq!(left((-5, 1), ms(0)), ms(0));
    }
}
