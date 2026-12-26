//! A machine starts from private copies of the files that were checked.
//!
//! The check of a folder and the copy read its files one after the other. The
//! change time of a file joins the two: read it before the check, compare it
//! after the copy, and the copy carries the bytes that were checked.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use elastos_common::browser_vm_seed::BrowserVmSeedIdentity;
use elastos_common::{CapsuleManifest, ElastosError, Result};
use elastos_compute::{CapsuleHandle, ComputeProvider};

/// The files of a machine as they were before their check.
#[derive(Default)]
pub struct BootFiles(Vec<(PathBuf, Before)>);

/// How a file was before the check.
#[derive(Default)]
struct Before {
    /// `None` is a file that could not be read, or that went on changing.
    identity: Option<BrowserVmSeedIdentity>,
    /// The link and its target: which has a date to which this computer's
    /// clock had yet to come.
    ahead: [bool; 2],
}

impl BootFiles {
    /// The manifest, the image and an own kernel of a machine's folder.
    pub async fn of_folder(folder: &Path, manifest: Option<&CapsuleManifest>) -> Self {
        let mut files = Self::default();
        files.add(folder.join("capsule.json")).await;
        files.add(folder.join("rootfs.ext4")).await;
        if let Some(manifest) = manifest {
            files.add(folder.join(&manifest.entrypoint)).await;
            let own = manifest.microvm.as_ref().and_then(|m| m.kernel.as_ref());
            if let Some(kernel) = own {
                files.add(folder.join(kernel)).await;
            }
        }
        files
    }

    /// Add one file, before its check.
    pub async fn add(&mut self, path: PathBuf) {
        if !self.0.iter().any(|(known, _)| *known == path) {
            let before = settled(&path, SystemTime::now).await;
            self.0.push((path, before));
        }
    }

    /// Refuse unless every file is still the one of before the check.
    pub fn check(&self) -> Result<()> {
        self.check_at(SystemTime::now)
    }

    fn check_at(&self, clock: fn() -> SystemTime) -> Result<()> {
        for (path, before) in &self.0 {
            let now = BrowserVmSeedIdentity::read(path).ok();
            if now != before.identity {
                return Err(ElastosError::Compute(format!(
                    "{} changed while this machine was checked; start the machine again",
                    path.display()
                )));
            }
            // A date ahead of the clock counts until the clock comes to it.
            // From then on the file has to be looked at anew.
            let ahead = now.map_or([false; 2], |now| {
                settles_in(&now, clock()).map(|left| left > LONGEST_STEP)
            });
            if before.ahead.iter().zip(ahead).any(|(was, is)| *was && !is) {
                return Err(ElastosError::Compute(format!(
                    "{} may have changed while this machine was checked, because its date was \
                     ahead of this computer's clock; start the machine again",
                    path.display()
                )));
            }
        }
        Ok(())
    }

    /// Give back a machine that was loaded from these files, or end it.
    pub async fn admit(
        &self,
        provider: &dyn ComputeProvider,
        machine: CapsuleHandle,
    ) -> Result<CapsuleHandle> {
        if let Err(changed) = self.check() {
            if let Err(error) = provider.stop(&machine).await {
                tracing::warn!("a refused machine was not cleaned up: {error}");
            }
            return Err(changed);
        }
        Ok(machine)
    }
}

/// The longest `settles_in` of a file that was written just now.
const LONGEST_STEP: Duration = Duration::from_secs(2);

/// For the link and for its target: neither date says anything of the other.
fn settles_in(identity: &BrowserVmSeedIdentity, now: SystemTime) -> [Duration; 2] {
    [&identity.link, &identity.target].map(|file| file.settles_in(now))
}

/// The identity of a file once a later write must change it. A clock that was
/// put back leaves files with a date ahead of it. A write changes that date,
/// too, so such a file counts once it stood still for the longest step.
async fn settled(path: &Path, clock: fn() -> SystemTime) -> Before {
    let mut last = None;
    for _ in 0..3 {
        let now = clock();
        let Ok(identity) = BrowserVmSeedIdentity::read(path) else {
            break;
        };
        let left = settles_in(&identity, now);
        let ahead = left.map(|left| left > LONGEST_STEP);
        let identity = Some(identity);
        let stood_still = identity == last;
        let counts = |left: &Duration| left.is_zero() || (stood_still && *left > LONGEST_STEP);
        if left.iter().all(counts) {
            return Before { identity, ahead };
        }
        last = identity;
        tokio::time::sleep(left[0].max(left[1]).min(LONGEST_STEP)).await;
    }
    Before::default()
}

/// Copy `source` into a new file that only this user can open. A file that is
/// already there is refused, so no machine starts from what an earlier one left.
pub async fn private_copy(source: &Path, copy: &Path) -> Result<()> {
    let (from, to) = (source.to_path_buf(), copy.to_path_buf());
    tokio::task::spawn_blocking(move || copy_now(&from, &to))
        .await
        .map_err(std::io::Error::other)
        .and_then(|copied| copied)
        .map_err(|error| {
            ElastosError::Storage(format!(
                "Failed to copy {} to {}: {error}",
                source.display(),
                copy.display()
            ))
        })
}

fn copy_now(source: &Path, copy: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    // A pipe in the place of the file is refused here, not waited for.
    let mut from = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(source)?;
    if !from.metadata()?.is_file() {
        return Err(std::io::Error::other("it is not a regular file"));
    }
    let mut to = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(copy)?;
    std::io::copy(&mut from, &mut to)
        .map(drop)
        .inspect_err(|_| drop(std::fs::remove_file(copy)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_file_that_changes_after_it_was_read_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        let image = folder.path().join("rootfs.ext4");
        std::fs::write(&image, b"checked image").unwrap();
        let files = BootFiles::of_folder(folder.path(), None).await;
        // The check of the folder comes next. By now a write shows in the date.
        let image_read = files.0[1].1.identity.as_ref().unwrap();
        assert!(image_read.target.settles_in(SystemTime::now()).is_zero());
        files.check().unwrap();

        // The same bytes in the same file, with the old modification time: the
        // folder is no longer the one that was read.
        let modified = std::fs::metadata(&image).unwrap().modified().unwrap();
        std::fs::write(&image, b"checked image").unwrap();
        std::fs::File::open(&image)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(modified))
            .unwrap();
        let error = files.check().unwrap_err().to_string();
        assert!(error.contains("rootfs.ext4 changed while"), "{error}");

        // A file that was not there before is a change, too.
        let files = BootFiles::of_folder(folder.path(), None).await;
        files.check().unwrap();
        std::fs::write(folder.path().join("capsule.json"), b"{}").unwrap();
        let error = files.check().unwrap_err().to_string();
        assert!(error.contains("capsule.json changed while"), "{error}");
    }

    #[tokio::test]
    async fn a_file_dated_ahead_of_the_clock_starts_and_still_shows_a_change() {
        fn an_hour_ago() -> SystemTime {
            SystemTime::now() - Duration::from_secs(3600)
        }
        let folder = tempfile::tempdir().unwrap();
        let image = folder.path().join("rootfs.ext4");
        std::fs::write(&image, b"checked image").unwrap();

        // The clock was put back by an hour after the file was written.
        let before = settled(&image, an_hour_ago).await;
        assert_eq!(before.ahead, [true; 2]);
        let files = BootFiles(vec![(image.clone(), before)]);
        files.check_at(an_hour_ago).unwrap();

        // When the clock has come to the date, the file is looked at anew.
        let error = files.check_at(SystemTime::now).unwrap_err().to_string();
        assert!(error.contains("rootfs.ext4 may have changed"), "{error}");
        // The next start finds the date in the past.
        let before = settled(&image, SystemTime::now).await;
        assert_eq!(before.ahead, [false; 2]);
        BootFiles(vec![(image.clone(), before)]).check().unwrap();

        std::fs::write(&image, b"checked image").unwrap();
        let error = files.check_at(an_hour_ago).unwrap_err().to_string();
        assert!(error.contains("rootfs.ext4 changed while"), "{error}");
    }

    #[tokio::test(start_paused = true)]
    async fn the_date_of_a_link_does_not_hide_the_date_of_its_target() {
        // A program of the system is older than the link that is made here.
        const TARGET: &str = "/bin/sh";
        fn date() -> SystemTime {
            use std::os::unix::fs::MetadataExt;
            let file = std::fs::metadata(TARGET).unwrap();
            SystemTime::UNIX_EPOCH + Duration::new(file.ctime() as u64, file.ctime_nsec() as u32)
        }
        fn an_hour_before() -> SystemTime {
            date() - Duration::from_secs(3600)
        }
        fn after() -> SystemTime {
            date() + LONGEST_STEP
        }
        let folder = tempfile::tempdir().unwrap();
        let kernel = folder.path().join("vmlinux");
        std::os::unix::fs::symlink(TARGET, &kernel).unwrap();

        let before = settled(&kernel, an_hour_before).await;
        assert_eq!(before.ahead, [true; 2]);
        let files = BootFiles(vec![(kernel.clone(), before)]);
        files.check_at(an_hour_before).unwrap();
        // The clock has come to the date of the target, not to that of the link.
        let error = files.check_at(after).unwrap_err().to_string();
        assert!(error.contains("vmlinux may have changed"), "{error}");

        // While the target is only just written, no look at the link ends the
        // wait. Once its date is past, a machine starts.
        assert!(settled(&kernel, date).await.identity.is_none());
        let before = settled(&kernel, after).await;
        assert_eq!(before.ahead, [true, false]);
        BootFiles(vec![(kernel, before)]).check_at(after).unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_file_ahead_of_the_clock_that_goes_on_changing_is_refused() {
        fn long_ago() -> SystemTime {
            SystemTime::UNIX_EPOCH
        }
        let folder = tempfile::tempdir().unwrap();
        let image = folder.path().join("rootfs.ext4");
        std::fs::write(&image, b"0").unwrap();
        // Each wait of the look meets a longer file.
        let writer = async {
            for size in 2..10 {
                tokio::time::sleep(LONGEST_STEP / 2).await;
                std::fs::write(&image, vec![b'0'; size]).unwrap();
            }
        };
        let (before, ()) = tokio::join!(settled(&image, long_ago), writer);
        assert!(before.identity.is_none());
        let files = BootFiles(vec![(image, before)]);
        let error = files.check_at(long_ago).unwrap_err().to_string();
        assert!(error.contains("rootfs.ext4 changed while"), "{error}");
    }

    #[tokio::test]
    async fn a_private_copy_is_new_and_of_a_regular_file() {
        use std::os::unix::fs::PermissionsExt;
        let folder = tempfile::tempdir().unwrap();
        let (source, copy) = (folder.path().join("source"), folder.path().join("copy"));
        std::fs::write(&source, b"image").unwrap();
        std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o444)).unwrap();
        private_copy(&source, &copy).await.unwrap();
        assert_eq!(std::fs::read(&copy).unwrap(), b"image");
        let mode = std::fs::metadata(&copy).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);

        std::fs::write(&copy, b"left by an earlier machine").unwrap();
        assert!(private_copy(&source, &copy).await.is_err());
        assert_eq!(std::fs::read(&copy).unwrap(), b"left by an earlier machine");

        let pipe = folder.path().join("pipe");
        let name = std::ffi::CString::new(pipe.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let none = folder.path().join("none");
        let error = private_copy(&pipe, &none).await.unwrap_err().to_string();
        assert!(error.contains("not a regular file"), "{error}");
        assert!(!none.exists());
    }
}
