//! The one way to write a file that a later start reads.
//!
//! A machine can lose power at any moment. A file written in its own place can
//! then be empty or half written, and a Home that reads it stops at every start.
//! Both functions here write a second file beside the target, bring its bytes to
//! the disk and only then give it the final name. So the final name holds the
//! old bytes, the new bytes, or nothing where nothing was before.
//! [`crate::held_path::HeldName`] does the same for a name in a held folder.
//!
//! A stop can leave the second file behind. Its name starts with a dot and ends
//! in `.tmp`; nothing reads it. [`remove_leftovers`] clears a folder of them.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
#[cfg(unix)]
use std::os::fd::BorrowedFd;
use std::path::{Path, PathBuf};

/// Replace `path`, or create it. `mode` is the mode of the new file; `None`
/// keeps the mode of the file that is there and else takes the usual one.
pub fn replace(path: &Path, bytes: &[u8], mode: Option<u32>) -> io::Result<()> {
    publish(path, bytes, mode, |temporary| rename_over(temporary, path))
}

/// Create `path` with mode 0600. An existing file stays as it is, and the
/// answer is [`io::ErrorKind::AlreadyExists`].
#[cfg(unix)]
pub fn create_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    // The rename below decides. This only spares a write that cannot succeed.
    if fs::symlink_metadata(path).is_ok() {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    publish(path, bytes, Some(0o600), |temporary| {
        rename_new(temporary, path)
    })
}

/// Remove the second files that stops left in `folder`. The caller knows that
/// nothing writes there now. Every other file stays.
pub fn remove_leftovers(folder: &Path) -> io::Result<()> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name();
        let random = name
            .to_str()
            .and_then(|name| name.strip_prefix('.')?.strip_suffix(".tmp"))
            .and_then(|name| name.rsplit('.').next());
        let ours = random.is_some_and(|random| {
            random.len() == 16 && random.bytes().all(|byte| byte.is_ascii_hexdigit())
        });
        if ours && entry.file_type()?.is_file() {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

fn publish(
    path: &Path,
    bytes: &[u8],
    mode: Option<u32>,
    rename: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<()> {
    let temporary = beside(path)?;
    let written = (|| {
        let mut file = open_temporary(&temporary, path, mode)?;
        step()?;
        file.write_all(bytes)?;
        step()?;
        file.sync_all()?;
        step()?;
        rename(&temporary)
    })();
    if let Err(error) = written {
        if !stopped(&error) {
            let _ = fs::remove_file(&temporary);
        }
        return Err(error);
    }
    step()?;
    sync_parent(path)
}

/// A fresh name in the folder of `path`, for the file that will replace it.
fn beside(path: &Path) -> io::Result<PathBuf> {
    let target = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the path has no name"))?;
    Ok(path.with_file_name(name_beside(target)))
}

/// The name of the second file, for `target` in the same folder.
pub(crate) fn name_beside(target: &std::ffi::OsStr) -> std::ffi::OsString {
    use std::hash::{BuildHasher, Hasher};
    let random = std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish();
    let mut name = std::ffi::OsString::from(".");
    // A long name may fill all 255 bytes that a name can have.
    if target.len() <= 200 {
        name.push(target);
        name.push(".");
    }
    name.push(format!("{random:016x}.tmp"));
    name
}

#[cfg(unix)]
fn open_temporary(temporary: &Path, path: &Path, mode: Option<u32>) -> io::Result<File> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let mut options = OpenOptions::new();
    options
        .write(true)
        .create_new(true)
        .custom_flags(libc::O_NOFOLLOW);
    if let Some(mode) = mode {
        return options.mode(mode).open(temporary);
    }
    let Ok(present) = fs::metadata(path) else {
        return options.open(temporary);
    };
    // Closed to others from the first moment; the old rights come after that.
    let file = options.mode(0o600).open(temporary)?;
    step()?;
    let kept = fs::Permissions::from_mode(present.permissions().mode() & 0o777);
    file.set_permissions(kept)?;
    Ok(file)
}

#[cfg(not(unix))]
fn open_temporary(temporary: &Path, _path: &Path, _mode: Option<u32>) -> io::Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(temporary)
}

#[cfg(unix)]
fn rename_over(from: &Path, to: &Path) -> io::Result<()> {
    rename_over_at(rustix::fs::CWD, from, to)
}

#[cfg(not(unix))]
fn rename_over(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)
}

#[cfg(unix)]
fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    rename_new_at(rustix::fs::CWD, from, to)
}

/// Rename and replace, both names seen from `folder`. A confined helper on
/// Linux may make this one call; the standard library uses another one, which
/// its sandbox stops.
#[cfg(target_os = "linux")]
pub(crate) fn rename_over_at(folder: BorrowedFd<'_>, from: &Path, to: &Path) -> io::Result<()> {
    use rustix::fs::{renameat_with, RenameFlags};
    Ok(renameat_with(
        folder,
        from,
        folder,
        to,
        RenameFlags::empty(),
    )?)
}

#[cfg(all(unix, not(target_os = "linux")))]
pub(crate) fn rename_over_at(folder: BorrowedFd<'_>, from: &Path, to: &Path) -> io::Result<()> {
    Ok(rustix::fs::renameat(folder, from, folder, to)?)
}

/// Rename without replacing. A link and an unlink would leave the file with two
/// names after a stop between them, and readers of private files refuse that.
#[cfg(unix)]
pub(crate) fn rename_new_at(folder: BorrowedFd<'_>, from: &Path, to: &Path) -> io::Result<()> {
    use rustix::fs::{linkat, unlinkat, AtFlags};
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        use rustix::fs::{renameat_with, RenameFlags};
        use rustix::io::Errno;
        match renameat_with(folder, from, folder, to, RenameFlags::NOREPLACE) {
            Ok(()) => return Ok(()),
            // A file system without this call. The link below never replaces either.
            Err(Errno::INVAL | Errno::NOSYS | Errno::OPNOTSUPP) => {}
            Err(error) => return Err(error.into()),
        }
    }
    linkat(folder, from, folder, to, AtFlags::empty())?;
    Ok(unlinkat(folder, from, AtFlags::empty())?)
}

/// Bring the names in the folder of `path` to the disk.
#[cfg(unix)]
pub fn sync_parent(path: &Path) -> io::Result<()> {
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    File::open(parent)?.sync_all()
}

#[cfg(not(unix))]
pub fn sync_parent(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// A place where a test can stop the program. It does nothing in a build.
#[cfg(not(any(test, feature = "test-hooks")))]
#[inline(always)]
pub fn step() -> io::Result<()> {
    Ok(())
}

#[cfg(not(any(test, feature = "test-hooks")))]
#[inline(always)]
pub(crate) fn stopped(_error: &io::Error) -> bool {
    false
}

#[cfg(any(test, feature = "test-hooks"))]
pub(crate) use stop::stopped;
#[cfg(any(test, feature = "test-hooks"))]
pub use stop::{step, stop_after};

/// Stops the writes of one test thread after a number of steps, as a power cut
/// does: nothing is cleaned up.
#[cfg(any(test, feature = "test-hooks"))]
mod stop {
    use std::cell::Cell;
    use std::io;

    #[derive(Clone, Copy, PartialEq)]
    enum Plan {
        Run,
        StopAfter(u32),
        Stopped,
    }

    thread_local!(static PLAN: Cell<Plan> = const { Cell::new(Plan::Run) });

    #[derive(Debug)]
    struct Stopped;

    impl std::fmt::Display for Stopped {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("the test stopped the program here")
        }
    }

    impl std::error::Error for Stopped {}

    pub fn step() -> io::Result<()> {
        PLAN.with(|plan| match plan.get() {
            Plan::Run => Ok(()),
            Plan::StopAfter(steps) if steps > 0 => {
                plan.set(Plan::StopAfter(steps - 1));
                Ok(())
            }
            // Once stopped, every later write of this program is stopped too.
            _ => {
                plan.set(Plan::Stopped);
                Err(io::Error::other(Stopped))
            }
        })
    }

    pub(crate) fn stopped(error: &io::Error) -> bool {
        error.get_ref().is_some_and(|inner| inner.is::<Stopped>())
    }

    /// Run `body` and stop it at its step number `steps`, counted from 0.
    /// `None` says that it was stopped; its answer says that it had fewer steps.
    pub fn stop_after<T>(steps: u32, body: impl FnOnce() -> T) -> Option<T> {
        PLAN.with(|plan| plan.set(Plan::StopAfter(steps)));
        let answer = body();
        let plan = PLAN.with(|plan| plan.replace(Plan::Run));
        (plan != Plan::Stopped).then_some(answer)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().mode() & 0o777
    }

    #[test]
    fn a_stop_between_any_two_steps_leaves_the_old_or_the_new_file() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("record.json");
        for old in [None, Some(&b"old"[..])] {
            for steps in 0.. {
                let _ = fs::remove_file(&path);
                if let Some(old) = old {
                    fs::write(&path, old).unwrap();
                }
                let done = stop_after(steps, || replace(&path, b"new bytes", None));
                let now = fs::read(&path).ok();
                if let Some(done) = done {
                    done.unwrap();
                    assert_eq!(now.unwrap(), b"new bytes");
                    // One more where an old file hands over its rights.
                    assert_eq!(steps, if old.is_some() { 5 } else { 4 });
                    break;
                }
                assert!(
                    now.as_deref() == old || now.as_deref() == Some(b"new bytes"),
                    "step {steps}: {now:?}"
                );
            }
        }
    }

    #[test]
    fn a_new_file_is_whole_or_absent_and_has_one_name() {
        for steps in 0.. {
            let folder = tempfile::tempdir().unwrap();
            let path = folder.path().join("record.json");
            let done = stop_after(steps, || create_new(&path, b"new bytes"));
            if let Ok(bytes) = fs::read(&path) {
                assert_eq!(bytes, b"new bytes");
                assert_eq!(fs::metadata(&path).unwrap().nlink(), 1, "step {steps}");
                assert_eq!(mode(&path), 0o600);
            }
            if let Some(done) = done {
                done.unwrap();
                assert_eq!(steps, 4);
                break;
            }
            // The next start can write it, whatever the stop left.
            let again = create_new(&path, b"again");
            assert!(again.is_ok() || fs::read(&path).unwrap() == b"new bytes");
        }
    }

    #[test]
    fn create_new_never_replaces_a_file_or_a_link() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("record.json");
        fs::write(&path, b"").unwrap();
        let refused = |path: &Path| create_new(path, b"new").unwrap_err().kind();
        assert_eq!(refused(&path), io::ErrorKind::AlreadyExists);
        let link = folder.path().join("link");
        std::os::unix::fs::symlink(folder.path().join("nowhere"), &link).unwrap();
        assert_eq!(refused(&link), io::ErrorKind::AlreadyExists);
        // Also when the other file appears after the first look.
        let temporary = folder.path().join("temporary");
        fs::write(&temporary, b"new").unwrap();
        assert_eq!(
            rename_new(&temporary, &path).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(&path).unwrap(), b"");
    }

    #[test]
    fn only_the_files_that_a_stop_left_are_removed() {
        let folder = tempfile::tempdir().unwrap();
        for name in ["record.json".to_string(), "n".repeat(255)] {
            assert!(stop_after(2, || create_new(&folder.path().join(name), b"x")).is_none());
        }
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 2);
        let others = [
            ".notes.tmp",
            "a.0123456789abcdef.tmp",
            ".a.0123456789abcdef",
        ];
        for name in others {
            fs::write(folder.path().join(name), b"mine").unwrap();
        }
        remove_leftovers(folder.path()).unwrap();
        for name in others {
            assert_eq!(fs::read(folder.path().join(name)).unwrap(), b"mine");
        }
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 3);
    }

    #[test]
    fn a_name_of_every_allowed_length_can_be_written() {
        let folder = tempfile::tempdir().unwrap();
        for length in [200, 201, 255] {
            let path = folder.path().join("n".repeat(length));
            create_new(&path, b"first").unwrap();
            replace(&path, b"second", None).unwrap();
            assert_eq!(fs::read(&path).unwrap(), b"second");
        }
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 3);
    }

    #[test]
    fn replace_keeps_the_mode_of_the_file_or_sets_the_named_one() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("record.json");
        fs::write(&path, b"old").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        replace(&path, b"new", None).unwrap();
        assert_eq!(mode(&path), 0o640);
        // Before it gets the old rights the second file is closed to others.
        assert!(stop_after(0, || replace(&path, b"new", None)).is_none());
        let mut entries = fs::read_dir(folder.path())
            .unwrap()
            .map(|e| e.unwrap().path());
        let second = entries.find(|entry| *entry != path).unwrap();
        assert_eq!(mode(&second), 0o600);
        fs::remove_file(second).unwrap();
        replace(&path, b"new", Some(0o600)).unwrap();
        assert_eq!(mode(&path), 0o600);
        // A failed write leaves no second file.
        assert!(replace(&folder.path().join("missing/x"), b"new", None).is_err());
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 1);
    }
}
