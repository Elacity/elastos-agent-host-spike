//! Temporary folders for programs that a test starts directly.
use std::io;
use std::path::Path;

pub struct ProgramDir {
    dir: tempfile::TempDir,
    #[cfg(target_os = "macos")]
    lease: Option<std::fs::File>,
}

impl ProgramDir {
    /// For the same fixture when it only inspects files.
    pub fn scratch() -> io::Result<Self> {
        Ok(Self {
            dir: tempfile::tempdir()?,
            #[cfg(target_os = "macos")]
            lease: None,
        })
    }

    #[cfg(not(target_os = "macos"))]
    pub fn new() -> io::Result<Self> {
        Self::scratch()
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use super::ProgramDir;
    use std::fs::{self, File};
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    use std::time::{Duration, SystemTime};
    use std::{io, path::Path};

    const GRACE: Duration = Duration::from_secs(60);
    // Bound live leases and folders that could not be cleaned up. A finished
    // program keeps its path for GRACE without holding a lease.
    const LIMIT: usize = 256;
    const SUFFIX: usize = 6;

    // macOS can look up the original path after exit. Create the fixture in
    // its final place. Even a rename on drop would lose that path.
    impl ProgramDir {
        pub fn new() -> io::Result<Self> {
            // SAFETY: geteuid takes no arguments and always returns the effective uid.
            let uid = unsafe { libc::geteuid() };
            let root = std::env::temp_dir().join(format!("elastos-p-{uid}"));
            match fs::DirBuilder::new().mode(0o700).create(&root) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
            let meta = root.symlink_metadata()?;
            if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
                return Err(io::Error::other("expected a private test program folder"));
            }
            Self::allocate(&root, LIMIT)
        }

        fn allocate(root: &Path, limit: usize) -> io::Result<Self> {
            // Serialize the sweep and reservation across test processes. The
            // per-folder lock stays held until the last possible start.
            let gate = File::open(root)?;
            gate.lock()?;
            let (occupied, retained) = sweep(root, SystemTime::now())?;
            // Leave room for several waves of short programs during GRACE,
            // but bound the total even when they finish immediately.
            if occupied >= limit || retained >= 4 * limit {
                return Err(io::Error::other("test program folder limit reached"));
            }
            let slot = tempfile::Builder::new()
                .prefix("p-")
                .rand_bytes(SUFFIX)
                .tempdir_in(root)?;
            let lease = File::open(slot.path())?;
            lease.lock()?;
            // Keep the fixture's Unix socket addresses within macOS sun_path.
            // The parent slot already supplies a unique name.
            let mut dir = tempfile::Builder::new()
                .prefix("w")
                .rand_bytes(0)
                .permissions(fs::Permissions::from_mode(0o700))
                .tempdir_in(slot.path())?;
            dir.disable_cleanup(true);
            let _ = slot.keep();
            Ok(Self {
                dir,
                lease: Some(lease),
            })
        }
    }

    impl Drop for ProgramDir {
        fn drop(&mut self) {
            // Start the minute at teardown, even for a long test or a restart.
            // If this fails, the next sweep starts the minute instead.
            if let Some(lease) = &self.lease {
                let _ = File::create_new(self.path().with_file_name("done"));
                // A program that another test starts in this moment has the open
                // file until it runs, so closing alone would not end the lock.
                let _ = lease.unlock();
            }
        }
    }

    // Count both occupied leases and all slot folders left on disk.
    fn sweep(root: &Path, now: SystemTime) -> io::Result<(usize, usize)> {
        let mut occupied = 0;
        let mut retained = 0;
        for entry in fs::read_dir(root)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(suffix) = name.as_encoded_bytes().strip_prefix(b"p-") else {
                continue;
            };
            if suffix.len() != SUFFIX
                || !suffix.iter().all(u8::is_ascii_alphanumeric)
                || !entry.file_type()?.is_dir()
            {
                continue;
            }
            retained += 1;
            let slot = entry.path();
            let lease = File::open(&slot)?;
            match lease.try_lock() {
                // As in drop: closing alone would not end this look, and the
                // next one would count a finished folder.
                Ok(()) => lease.unlock()?,
                Err(std::fs::TryLockError::WouldBlock) => {
                    occupied += 1;
                    continue;
                }
                Err(std::fs::TryLockError::Error(e)) => return Err(e),
            }
            let done = slot.join("done");
            match File::create_new(&done) {
                // Process exit without Drop, including a process-wide helper.
                Ok(_) => continue,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
            let finished = done.symlink_metadata()?.modified()?;
            if now.duration_since(finished).is_ok_and(|age| age >= GRACE) {
                // Keep the original finish time if cleanup of the work folder
                // fails. Otherwise the next sweep would grant a fresh minute.
                let work = slot.join("w");
                let cleanup = if work.try_exists()? {
                    fs::remove_dir_all(&work).and_then(|()| fs::remove_dir_all(&slot))
                } else {
                    fs::remove_dir_all(&slot)
                };
                match cleanup {
                    Ok(()) => retained -= 1,
                    // A read-only fixture still counts against the limit.
                    Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                        occupied += 1;
                        eprintln!("keeping test program folder {}: {e}", slot.display());
                    }
                    Err(e) => return Err(e),
                }
            }
        }
        Ok((occupied, retained))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_program_that_starts_meanwhile_does_not_hold_a_finished_slot() {
            let root = tempfile::tempdir().unwrap();
            let other = ProgramDir::allocate(root.path(), 1).unwrap();
            // What a child has between its start and its first instruction.
            let child = other.lease.as_ref().unwrap().try_clone().unwrap();
            drop(other);
            assert!(ProgramDir::allocate(root.path(), 1).is_ok());
            drop(child);
        }

        #[test]
        fn finished_programs_keep_their_paths_without_occupying_live_slots() {
            let root = tempfile::tempdir().unwrap();
            let live = ProgramDir::allocate(root.path(), 2).unwrap();
            let mut paths = Vec::new();
            for _ in 0..4 {
                let other = ProgramDir::allocate(root.path(), 2).unwrap();
                assert!(ProgramDir::allocate(root.path(), 2).is_err());
                let path = other.path().join("program");
                fs::write(&path, b"program").unwrap();
                paths.push(path);
            }
            for path in paths {
                assert_eq!(fs::read(path).unwrap(), b"program");
            }
            assert!(live.path().is_dir());
        }

        #[test]
        fn finished_programs_have_a_separate_folder_limit_until_cleanup() {
            let root = tempfile::tempdir().unwrap();
            let mut paths = Vec::new();
            for _ in 0..4 {
                let folder = ProgramDir::allocate(root.path(), 1).unwrap();
                paths.push(folder.path().to_owned());
            }
            assert!(ProgramDir::allocate(root.path(), 1).is_err());
            assert!(paths.iter().all(|path| path.is_dir()));
            File::open(paths[0].with_file_name("done"))
                .unwrap()
                .set_modified(SystemTime::now() - GRACE)
                .unwrap();
            let _next = ProgramDir::allocate(root.path(), 1).unwrap();
            assert!(!paths[0].exists());
            assert!(paths[1..].iter().all(|path| path.is_dir()));
        }

        #[test]
        fn ordinary_scratch_goes_at_once() {
            let folder = ProgramDir::scratch().unwrap();
            let path = folder.path().to_owned();
            drop(folder);
            assert!(!path.exists());
        }

        #[test]
        fn a_read_only_subfolder_does_not_block_other_slots() {
            struct RestorePermissions(File);
            impl Drop for RestorePermissions {
                fn drop(&mut self) {
                    self.0
                        .set_permissions(fs::Permissions::from_mode(0o700))
                        .unwrap();
                }
            }

            let root = tempfile::tempdir().unwrap();
            let folder = ProgramDir::allocate(root.path(), 2).unwrap();
            let other = ProgramDir::allocate(root.path(), 2).unwrap();
            let expired = other.path().parent().unwrap().to_owned();
            drop(other);
            let expired_at = SystemTime::now() - GRACE;
            File::open(expired.join("done"))
                .unwrap()
                .set_modified(expired_at)
                .unwrap();

            let done = folder.path().with_file_name("done");
            let locked = folder.path().join("locked");
            fs::create_dir(&locked).unwrap();
            fs::write(locked.join("program"), b"program").unwrap();
            let _restore = RestorePermissions(File::open(&locked).unwrap());
            fs::set_permissions(&locked, fs::Permissions::from_mode(0o500)).unwrap();
            drop(folder);
            File::open(done).unwrap().set_modified(expired_at).unwrap();

            assert_eq!(sweep(root.path(), SystemTime::now()).unwrap(), (1, 1));
            assert!(!expired.try_exists().unwrap());
            let _next = ProgramDir::allocate(root.path(), 2).unwrap();
            assert!(ProgramDir::allocate(root.path(), 2).is_err());
            assert_eq!(locked.metadata().unwrap().mode() & 0o777, 0o500);
        }

        #[test]
        fn a_process_that_exits_without_drop_gets_a_full_minute() {
            let root = tempfile::tempdir().unwrap();
            let mut folder = ProgramDir::allocate(root.path(), 1).unwrap();
            let done = folder.path().with_file_name("done");
            // The lock of a process ends with it. Closing alone would not end it
            // here while another test starts a program.
            folder.lease.take().unwrap().unlock().unwrap();
            drop(folder);
            assert!(!done.exists());
            assert_eq!(sweep(root.path(), SystemTime::now()).unwrap(), (0, 1));
            let end = done.metadata().unwrap().modified().unwrap();
            assert_eq!(
                sweep(root.path(), end + Duration::from_secs(59)).unwrap(),
                (0, 1)
            );
            assert!(done.exists());
            assert_eq!(sweep(root.path(), end + GRACE).unwrap(), (0, 0));
            assert!(!done.parent().unwrap().exists());
        }

        #[test]
        fn program_path_survives_fixture_drop() {
            let root = tempfile::tempdir().unwrap();
            let folder = ProgramDir::allocate(root.path(), 1).unwrap();
            let path = folder.path().join("program");
            // Exercise cleanup without starting a program that could lose its path.
            fs::write(&path, b"program").unwrap();
            assert_eq!(
                sweep(root.path(), SystemTime::now() + GRACE).unwrap(),
                (1, 1)
            );
            assert!(ProgramDir::allocate(root.path(), 1).is_err());
            drop(folder);
            let replacement = ProgramDir::allocate(root.path(), 1).unwrap();
            assert_ne!(replacement.path(), path.parent().unwrap());
            assert!(ProgramDir::allocate(root.path(), 1).is_err());
            let done = path.parent().unwrap().with_file_name("done");
            let end = done.metadata().unwrap().modified().unwrap();
            assert_eq!(
                sweep(root.path(), end + Duration::from_secs(59)).unwrap(),
                (1, 2)
            );
            assert_eq!(fs::read(&path).unwrap(), b"program");
            assert_eq!(
                sweep(root.path(), end + Duration::from_secs(60)).unwrap(),
                (1, 1)
            );
            assert!(!path.exists());
            assert!(replacement.path().is_dir());
        }
    }
}
