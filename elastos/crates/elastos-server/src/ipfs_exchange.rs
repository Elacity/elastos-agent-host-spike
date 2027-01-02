//! The two Home folders through which files pass to and from ipfs-provider.
//!
//! Its confinement plan (`FencePlan::ipfs`) lets the provider read what is in
//! `ipfs-in` and write what is in `ipfs-out`, and list neither. Every
//! operation gets its own folder there, with a random name, for as long as it
//! runs. Files go in as copies, or as clones where the file system has them,
//! never as links to a file that something else trusts. What comes out is
//! copied to a place the provider cannot reach, and used only when that copy
//! has the content ID Home asked for.

use std::fs::{self, File};
use std::io::{self, Read, Seek};
use std::path::{Component, Path, PathBuf};
use tempfile::TempDir;

/// The most one operation may pass in either direction.
const MAX_BYTES: u64 = 16 * 1024 * 1024 * 1024;
/// Free space that an operation leaves on the disk.
const KEEP_FREE: u64 = 256 * 1024 * 1024;
const NO_SPACE: &str = say!("server.there_is_not_enough_free_disk_space_on_this");
const TOO_LARGE: &str = say!("server.this_is_too_large_to_share_the_most_is_16_gb");
const NOT_THE_CONTENT: &str = "the fetched content does not match its content ID";

/// One operation's folder. It is removed when this is dropped.
pub(crate) struct Exchange {
    pub(crate) path: PathBuf,
    _folder: TempDir,
    // The folder itself, whatever the provider puts at its name later.
    #[cfg(unix)]
    handle: File,
    // Held while the folder is in use, so a starting Home leaves it alone.
    _in_use: File,
}

/// Copies `files`, named relative to `root`, to where the provider may read.
pub(crate) fn hand_over(home: &Path, root: &Path, files: &[String]) -> io::Result<Exchange> {
    let mut sources = Vec::with_capacity(files.len());
    let mut total = 0_u64;
    for name in files {
        let (source, size) = checked_source(root, name)?;
        total = total.saturating_add(size);
        sources.push(source);
    }
    require_room(home, total)?;
    let exchange = open(home, "ipfs-in")?;
    for (name, source) in files.iter().zip(sources) {
        let target = exchange.path.join(name);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(source, target).map_err(no_space)?;
    }
    Ok(exchange)
}

/// An empty folder from which the provider may read what Home puts there.
pub(crate) fn receive(home: &Path, size: u64) -> io::Result<Exchange> {
    require_room(home, size)?;
    open(home, "ipfs-in")
}

/// An empty folder that the provider may write.
pub(crate) fn collect(home: &Path) -> io::Result<Exchange> {
    require_room(home, 0)?;
    open(home, "ipfs-out")
}

impl Exchange {
    /// Moves one fetched file to `dest` once Home's own copy of it is `cid`.
    pub(crate) fn take_file(&self, name: &str, cid: &str, dest: &Path) -> anyhow::Result<()> {
        let folder = dest
            .parent()
            .ok_or_else(|| invalid("no destination folder"))?;
        let mut copy = tempfile::NamedTempFile::new_in(folder)?;
        self.copy_out(name, copy.as_file_mut(), MAX_BYTES)?;
        copy.as_file_mut().rewind()?;
        anyhow::ensure!(
            crate::content::verify_content_cid(cid, copy.as_file_mut())?,
            NOT_THE_CONTENT
        );
        copy.persist(dest)?;
        Ok(())
    }

    /// Moves a fetched folder into `dest` once Home's own copy of it is `cid`.
    /// The copy lies in `dest`, so nothing needs room elsewhere or a second time.
    pub(crate) fn take_folder(
        &self,
        names: &[String],
        cid: &str,
        dest: &Path,
    ) -> anyhow::Result<()> {
        let private = tempfile::tempdir_in(dest)?;
        let mut left = MAX_BYTES;
        for name in names {
            let target = private.path().join(plain_name(name)?);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            left -= self.copy_out(name, &mut File::create_new(target)?, left)?;
        }
        let budget = elastos_bundle_identity::Budget {
            max_total_bytes: MAX_BYTES,
            ..elastos_bundle_identity::Budget::RELEASE
        };
        let found = elastos_bundle_identity::folder_cid_within(private.path(), budget)
            .map_err(|refusal| anyhow::anyhow!("{NOT_THE_CONTENT}: {refusal}"))?;
        anyhow::ensure!(found.to_string() == cid, NOT_THE_CONTENT);
        for name in names {
            let target = dest.join(name);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::rename(private.path().join(name), target)?;
        }
        Ok(())
    }

    fn copy_out(&self, name: &str, to: &mut File, limit: u64) -> io::Result<u64> {
        let from = self.open_file(plain_name(name)?)?;
        let meta = from.metadata()?;
        if !meta.is_file() {
            return Err(invalid("a file is not a regular file"));
        }
        if meta.len() > limit {
            return Err(invalid(TOO_LARGE));
        }
        let copied = io::copy(&mut from.take(limit + 1), to).map_err(no_space)?;
        if copied > limit {
            return Err(invalid(TOO_LARGE));
        }
        Ok(copied)
    }

    /// Opens each part of `name` from the folder before it and follows no link,
    /// so the provider cannot lead Home elsewhere while it opens the file.
    #[cfg(unix)]
    fn open_file(&self, name: &Path) -> io::Result<File> {
        use nix::fcntl::{openat, OFlag};
        let plain = OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
        let mut at = self.handle.try_clone()?;
        let mut parts = name.iter().peekable();
        while let Some(part) = parts.next() {
            // Without O_NONBLOCK a pipe at the file's name would hold Home up.
            let kind = match parts.peek() {
                Some(_) => OFlag::O_DIRECTORY,
                None => OFlag::O_NONBLOCK,
            };
            at = openat(&at, part, plain | kind, nix::sys::stat::Mode::empty())?.into();
        }
        Ok(at)
    }

    #[cfg(not(unix))]
    fn open_file(&self, name: &Path) -> io::Result<File> {
        File::open(checked_source(&self.path, &name.to_string_lossy())?.0)
    }
}

/// Removes what an earlier Home left here. Nothing is removed while an
/// operation of another process is still running.
pub(crate) fn clear(home: &Path) -> io::Result<()> {
    let lock = lock_file(home, "ipfs-exchange.lock")?;
    // A child that another thread is just starting can hold the lock a moment.
    let mut tries = 0;
    while lock.try_lock().is_err() {
        tries += 1;
        if tries > 40 {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    for name in ["ipfs-in", "ipfs-out"] {
        let parent = home.join(name);
        match fs::symlink_metadata(&parent) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Err(invalid("the storage exchange folder is not a folder")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        }
        for entry in fs::read_dir(&parent)? {
            let path = entry?.path();
            if fs::symlink_metadata(&path)?.is_dir() {
                fs::remove_dir_all(path)?;
            } else {
                fs::remove_file(path)?;
            }
        }
    }
    Ok(())
}

fn open(home: &Path, name: &str) -> io::Result<Exchange> {
    let in_use = lock_file(home, "ipfs-exchange.lock")?;
    in_use.lock_shared()?;
    let parent = home.join(name);
    match fs::create_dir(&parent) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
        _ => {}
    }
    if !fs::symlink_metadata(&parent)?.is_dir() {
        return Err(invalid("the storage exchange folder is not a folder"));
    }
    set_owner_only(&parent)?;
    let mut builder = tempfile::Builder::new();
    builder.prefix("x").rand_bytes(32);
    #[cfg(unix)]
    builder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700));
    let folder = builder.tempdir_in(&parent)?;
    #[cfg(unix)]
    let handle = {
        let mut options = File::options();
        options.read(true);
        let flags = libc::O_NOFOLLOW | libc::O_DIRECTORY;
        std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, flags);
        options.open(folder.path())?
    };
    Ok(Exchange {
        #[cfg(unix)]
        handle,
        path: folder.path().canonicalize()?,
        _folder: folder,
        _in_use: in_use,
    })
}

// An add and its pin are separate Kubo calls. Keep collection out of that
// interval, even after the exchange folder has been released.
pub(crate) fn staging_guard(home: &Path) -> io::Result<File> {
    let file = lock_file(home, "ipfs-gc.lock")?;
    once_free(|| file.try_lock_shared())?;
    Ok(file)
}

/// A child that another thread is just starting has the open files of Home for a
/// moment, and with them a lock that Home let go. That is no other user of it.
fn once_free(take: impl Fn() -> Result<(), fs::TryLockError>) -> io::Result<()> {
    for _ in 0..8 {
        match take() {
            Err(fs::TryLockError::WouldBlock) => {}
            taken => return Ok(taken?),
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    Ok(take()?)
}

#[cfg(unix)]
pub(crate) fn collection_guard(home: &Path) -> io::Result<File> {
    let file = lock_file(home, "ipfs-gc.lock")?;
    once_free(|| file.try_lock())?;
    Ok(file)
}

fn lock_file(home: &Path, name: &str) -> io::Result<File> {
    let mut options = File::options();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        #[cfg(test)]
        crate::install_transaction::room_for(&home.join(name))?;
    }
    options.open(home.join(name))
}

#[cfg(unix)]
fn set_owner_only(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
}

#[cfg(not(unix))]
fn set_owner_only(_path: &Path) -> io::Result<()> {
    Ok(())
}

fn require_room(home: &Path, bytes: u64) -> io::Result<()> {
    if bytes > MAX_BYTES {
        return Err(invalid(TOO_LARGE));
    }
    if free_bytes(home)? < bytes.saturating_add(KEEP_FREE) {
        return Err(io::Error::new(io::ErrorKind::StorageFull, NO_SPACE));
    }
    Ok(())
}

#[cfg(unix)]
fn free_bytes(path: &Path) -> io::Result<u64> {
    use std::os::fd::AsRawFd;
    let folder = File::open(path)?;
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    if unsafe { libc::fstatvfs(folder.as_raw_fd(), stats.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let stats = unsafe { stats.assume_init() };
    let bytes = u128::from(stats.f_bavail) * u128::from(stats.f_frsize);
    Ok(u64::try_from(bytes).unwrap_or(u64::MAX))
}

#[cfg(not(unix))]
fn free_bytes(_path: &Path) -> io::Result<u64> {
    Ok(u64::MAX)
}

fn no_space(error: io::Error) -> io::Error {
    use io::ErrorKind::{QuotaExceeded, StorageFull};
    if matches!(error.kind(), StorageFull | QuotaExceeded) {
        return io::Error::new(io::ErrorKind::StorageFull, NO_SPACE);
    }
    error
}

fn plain_name(name: &str) -> io::Result<&Path> {
    let path = Path::new(name);
    let plain = path
        .components()
        .all(|part| matches!(part, Component::Normal(_)));
    if name.is_empty() || !plain {
        return Err(invalid("a file name leaves its folder"));
    }
    Ok(path)
}

/// `name` below `root` and its size, with no link on the way and a regular
/// file at the end.
fn checked_source(root: &Path, name: &str) -> io::Result<(PathBuf, u64)> {
    let mut path = root.to_path_buf();
    let mut meta = fs::symlink_metadata(&path)?;
    for part in plain_name(name)? {
        if !meta.is_dir() {
            return Err(invalid("a file is not below real folders"));
        }
        path.push(part);
        meta = fs::symlink_metadata(&path)?;
    }
    if !meta.is_file() {
        return Err(invalid("a file is not a regular file"));
    }
    Ok((path, meta.len()))
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod box_tests;

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, MetadataExt};

    fn home() -> (TempDir, PathBuf) {
        let home = tempfile::tempdir().unwrap();
        let object = home.path().join("object");
        fs::create_dir_all(object.join("assets")).unwrap();
        fs::write(object.join("assets/a.bin"), b"abc").unwrap();
        fs::write(object.join("not-named"), b"x").unwrap();
        fs::write(home.path().join("private"), b"x").unwrap();
        (home, object)
    }

    #[test]
    fn a_hand_over_copies_the_named_files_and_leaves_nothing_behind() {
        let (home, object) = home();
        let files = ["assets/a.bin".to_string()];
        let exchange = hand_over(home.path(), &object, &files).unwrap();
        let copy = exchange.path.join("assets/a.bin");
        assert_eq!(fs::read(&copy).unwrap(), b"abc");
        assert_ne!(
            fs::metadata(&copy).unwrap().ino(),
            fs::metadata(object.join("assets/a.bin")).unwrap().ino()
        );
        assert!(!exchange.path.join("not-named").exists());
        let parent = home.path().join("ipfs-in");
        assert_eq!(fs::metadata(&parent).unwrap().mode() & 0o777, 0o700);
        let path = exchange.path.clone();
        // A Home that starts now leaves the running operation alone.
        clear(home.path()).unwrap();
        assert!(path.exists());
        drop(exchange);
        assert!(!path.exists());
    }

    #[test]
    fn a_starting_home_removes_what_was_left_behind() {
        let (home, object) = home();
        let files = ["assets/a.bin".to_string()];
        drop(hand_over(home.path(), &object, &files).unwrap());
        let left = home.path().join("ipfs-in/xleft");
        fs::create_dir(&left).unwrap();
        fs::write(left.join("a"), b"a").unwrap();
        clear(home.path()).unwrap();
        assert!(!left.exists());
    }

    #[test]
    fn links_and_names_outside_the_folder_are_refused() {
        let (home, object) = home();
        symlink(home.path().join("private"), object.join("file")).unwrap();
        symlink(home.path(), object.join("folder")).unwrap();
        for name in ["file", "folder/private", "../private", "/etc/hosts", ""] {
            let files = [name.to_string()];
            assert!(hand_over(home.path(), &object, &files).is_err(), "{name}");
        }
        let linked = object.join("folder");
        assert!(hand_over(home.path(), &linked, &["private".into()]).is_err());
    }

    #[test]
    fn only_the_content_that_was_asked_for_comes_out() {
        let (home, _) = home();
        let dest = home.path().join("dest");
        let cid = crate::content::file_cid(b"abc", cid::Version::V1, true).to_string();
        let exchange = collect(home.path()).unwrap();
        fs::write(exchange.path.join("content"), b"abd").unwrap();
        assert!(exchange.take_file("content", &cid, &dest).is_err());
        assert!(!dest.exists());
        fs::write(exchange.path.join("content"), b"abc").unwrap();
        exchange.take_file("content", &cid, &dest).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"abc");
        symlink(home.path().join("private"), exchange.path.join("link")).unwrap();
        assert!(exchange.take_file("link", &cid, &dest).is_err());

        let folder = home.path().join("folder");
        fs::create_dir(&folder).unwrap();
        let names = ["content".to_string()];
        let expected = home.path().join("expected");
        fs::create_dir(&expected).unwrap();
        fs::write(expected.join("content"), b"abc").unwrap();
        let budget = elastos_bundle_identity::Budget::RELEASE;
        let folder_cid = elastos_bundle_identity::folder_cid_within(&expected, budget)
            .unwrap()
            .to_string();
        assert!(exchange.take_folder(&names, &cid, &folder).is_err());
        assert!(!folder.join("content").exists());
        exchange.take_folder(&names, &folder_cid, &folder).unwrap();
        assert_eq!(fs::read(folder.join("content")).unwrap(), b"abc");
    }

    #[test]
    fn a_folder_comes_out_where_there_is_no_other_room() {
        let test = "ipfs_exchange::tests::a_folder_comes_out_where_there_is_no_other_room";
        if !crate::binaries::run_isolated(test) {
            return;
        }
        let (home, object) = home();
        fs::remove_file(object.join("not-named")).unwrap();
        let budget = elastos_bundle_identity::Budget::RELEASE;
        let cid = elastos_bundle_identity::folder_cid_within(&object, budget).unwrap();
        let exchange = collect(home.path()).unwrap();
        fs::create_dir(exchange.path.join("assets")).unwrap();
        fs::write(exchange.path.join("assets/a.bin"), b"abc").unwrap();
        let dest = home.path().join("dest");
        fs::create_dir(&dest).unwrap();
        let _full = crate::binaries::ReadonlyTemp::enter();
        let names = ["assets/a.bin".to_string()];
        exchange
            .take_folder(&names, &cid.to_string(), &dest)
            .unwrap();
        assert_eq!(fs::read(dest.join("assets/a.bin")).unwrap(), b"abc");
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 1);
    }

    /// The provider swaps a folder on the way for a link while Home reads.
    #[test]
    fn a_link_in_the_middle_never_leads_out_of_the_folder() {
        let (home, _) = home();
        let outside = home.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("a"), b"private").unwrap();
        let exchange = collect(home.path()).unwrap();
        let (sub, link) = (exchange.path.join("sub"), exchange.path.join("link"));
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join("a"), b"abc").unwrap();
        symlink(&outside, &link).unwrap();
        let read = |name: &str| {
            let mut copy = tempfile::tempfile().unwrap();
            exchange.copy_out(name, &mut copy, 100)?;
            copy.rewind()?;
            let mut bytes = Vec::new();
            copy.read_to_end(&mut bytes)?;
            io::Result::Ok(bytes)
        };
        assert_eq!(read("sub/a").unwrap(), b"abc");
        assert!(read("link/a").is_err());
        assert!(read("sub").is_err());

        let done = std::sync::atomic::AtomicBool::new(false);
        let seen = std::sync::atomic::Ordering::Relaxed;
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let kept = exchange.path.join("kept");
                while !done.load(seen) {
                    fs::rename(&sub, &kept).unwrap();
                    fs::rename(&link, &sub).unwrap();
                    fs::rename(&sub, &link).unwrap();
                    fs::rename(&kept, &sub).unwrap();
                }
            });
            let led_out = (0..5000).any(|_| read("sub/a").is_ok_and(|bytes| bytes != b"abc"));
            done.store(true, seen);
            assert!(!led_out);
        });

        // Its own folder is replaced as well: Home still reads the first one.
        let moved = home.path().join("moved");
        fs::rename(&exchange.path, &moved).unwrap();
        symlink(&outside, &exchange.path).unwrap();
        assert!(read("a").is_err());
        fs::remove_file(&exchange.path).unwrap();
        fs::rename(&moved, &exchange.path).unwrap();
    }

    #[test]
    fn a_size_past_the_limit_and_a_full_disk_are_said_plainly() {
        let (home, _) = home();
        let error = require_room(home.path(), MAX_BYTES + 1).unwrap_err();
        assert_eq!(error.to_string(), TOO_LARGE);
        for full in [io::ErrorKind::StorageFull, io::ErrorKind::QuotaExceeded] {
            assert_eq!(no_space(full.into()).to_string(), NO_SPACE);
        }
    }
}
