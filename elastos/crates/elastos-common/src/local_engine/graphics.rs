//! A Mac engine's compiled graphics code, kept between starts.
//!
//! macOS compiles an engine's graphics code when the engine starts, which takes
//! seconds. Runtime keeps one result, made by the boxed engine without a model or a
//! prompt, and gives every start its own copy. One file holds the whole result. Its
//! name is the key (engine, macOS build, chip) and the digest of its bytes, so a
//! damaged or cut-off file is seen before it is used. The digest does not protect
//! against somebody who can already write in this Home as its owner.
//!
//! Whatever is unexpected here means "nothing is kept", never a refusal to start.
use super::Offer;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Error, ErrorKind, Read, Result, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Component, Path, PathBuf},
};

const FOLDER: &str = "engine-graphics";
const MAX_FILES: usize = 32;
const MAX_BYTES: u64 = 64 * 1024 * 1024;

/// The Mac an engine runs on, as far as compiled graphics code depends on it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphicsHost {
    /// The owner's own macOS cache folder. An engine may only use a folder in it.
    pub cache: PathBuf,
    /// The macOS build and the chip.
    pub machine: String,
}

#[cfg(target_os = "macos")]
pub fn this_mac() -> Option<GraphicsHost> {
    use std::{ffi::CStr, os::unix::ffi::OsStrExt};
    let text = |name: &CStr| {
        let mut bytes = [0u8; 256];
        let mut len = bytes.len();
        // SAFETY: the buffer is writable for `len` bytes and outlives the call.
        let read = unsafe {
            libc::sysctlbyname(
                name.as_ptr(),
                bytes.as_mut_ptr().cast(),
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        let text = CStr::from_bytes_until_nul(&bytes).ok()?.to_str().ok()?;
        (read == 0 && !text.is_empty()).then(|| text.to_string())
    };
    let mut bytes = [0u8; libc::PATH_MAX as usize];
    // SAFETY: the buffer is writable for its whole length and outlives the call.
    let len = unsafe {
        libc::confstr(
            libc::_CS_DARWIN_USER_CACHE_DIR,
            bytes.as_mut_ptr().cast(),
            bytes.len(),
        )
    };
    if len == 0 || len > bytes.len() {
        return None;
    }
    let cache = CStr::from_bytes_until_nul(&bytes).ok()?;
    let cache = fs::canonicalize(std::ffi::OsStr::from_bytes(cache.to_bytes())).ok()?;
    let meta = fs::symlink_metadata(&cache).ok()?;
    (meta.is_dir() && owned(&meta) && meta.mode() & 0o022 == 0).then_some(())?;
    Some(GraphicsHost {
        cache,
        machine: format!(
            "{} {}",
            text(c"kern.osversion")?,
            text(c"machdep.cpu.brand_string")?
        ),
    })
}

#[cfg(not(target_os = "macos"))]
pub fn this_mac() -> Option<GraphicsHost> {
    None
}

/// The receipt names every library of the engine by digest.
pub fn key(offer: &Offer, host: &GraphicsHost) -> String {
    let named = (&offer.engine.digest, &offer.receipt.digest, &host.machine);
    let named = serde_json::to_vec(&named).expect("three strings are JSON");
    format!("{:x}", Sha256::digest(named))
}

/// A kept result whose digest was checked.
#[derive(Debug, PartialEq, Eq)]
pub struct Kept(Vec<(PathBuf, Vec<u8>)>);

fn owned(meta: &fs::Metadata) -> bool {
    // SAFETY: geteuid has no preconditions.
    meta.uid() == unsafe { libc::geteuid() }
}

fn unexpected(what: &str) -> Error {
    Error::new(ErrorKind::InvalidData, what)
}

fn folder(home: &Path) -> Result<PathBuf> {
    let folder = home.join(FOLDER);
    let meta = fs::symlink_metadata(&folder)?;
    if !meta.is_dir() || !owned(&meta) || meta.mode() & 0o7777 != 0o700 {
        return Err(unexpected("the folder is not the owner's alone"));
    }
    Ok(folder)
}

/// Read a regular file with one name that belongs to the owner, and never through a link.
fn read(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let file = fs::File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 || !owned(&meta) || meta.len() > limit {
        return Err(unexpected("a kept file is not a plain file of its owner"));
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != meta.len() {
        return Err(unexpected("a kept file changed while it was read"));
    }
    Ok(bytes)
}

fn plain(path: &Path) -> bool {
    path.components().count() <= 3
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

impl Kept {
    /// The kept result for `key`. A changed one is removed, so that a new one is made.
    pub fn load(home: &Path, key: &str) -> Option<Self> {
        let folder = folder(home).ok()?;
        let entry = fs::read_dir(&folder).ok()?.flatten().find(|entry| {
            let name = entry.file_name();
            name.to_str().is_some_and(|name| name.starts_with(key))
        })?;
        let checked = read(&entry.path(), MAX_BYTES + 64 * 1024).and_then(|bytes| {
            let named = format!("{key}-{:x}", Sha256::digest(&bytes));
            if entry.file_name() != *named {
                return Err(unexpected("the kept result has another digest"));
            }
            Self::unpack(&bytes)
        });
        checked
            .inspect_err(|_| drop(fs::remove_file(entry.path())))
            .ok()
    }

    /// Remove the kept result for `key`.
    pub fn forget(home: &Path, key: &str) {
        for entry in folder(home)
            .and_then(fs::read_dir)
            .into_iter()
            .flatten()
            .flatten()
        {
            if entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(key))
            {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    /// Take over what the boxed engine made in `made`. Only plain files in plain folders count.
    pub fn collect(made: &Path) -> Result<Self> {
        if !fs::symlink_metadata(made)?.is_dir() {
            return Err(unexpected("the engine's folder is not a folder"));
        }
        let (mut files, mut folders, mut room) = (Vec::new(), vec![PathBuf::new()], MAX_BYTES);
        while let Some(at) = folders.pop() {
            for entry in fs::read_dir(made.join(&at))? {
                let entry = entry?;
                let path = at.join(entry.file_name());
                if !plain(&path)
                    || path.to_str().is_none()
                    || files.len() + folders.len() >= MAX_FILES
                {
                    return Err(unexpected("the engine made something else"));
                }
                if entry.file_type()?.is_dir() {
                    folders.push(path);
                } else {
                    let bytes = read(&entry.path(), room)?;
                    room -= bytes.len() as u64;
                    files.push((path, bytes));
                }
            }
        }
        if files.iter().all(|(_, bytes)| bytes.is_empty()) {
            return Err(unexpected("the engine made nothing"));
        }
        files.sort();
        Ok(Self(files))
    }

    fn pack(&self) -> Result<Vec<u8>> {
        let list: Vec<_> = self
            .0
            .iter()
            .map(|(path, bytes)| (path, bytes.len()))
            .collect();
        let mut packed = serde_json::to_vec(&list)?;
        packed.push(b'\n');
        for (_, bytes) in &self.0 {
            packed.extend_from_slice(bytes);
        }
        Ok(packed)
    }

    fn unpack(packed: &[u8]) -> Result<Self> {
        let end = packed
            .iter()
            .position(|byte| *byte == b'\n')
            .ok_or_else(|| unexpected("no list of files"))?;
        let list: Vec<(PathBuf, usize)> = serde_json::from_slice(&packed[..end])?;
        let (mut files, mut rest) = (Vec::new(), &packed[end + 1..]);
        for (path, len) in list {
            if !plain(&path) || len > rest.len() || files.len() >= MAX_FILES {
                return Err(unexpected("a bad list of files"));
            }
            let (bytes, after) = rest.split_at(len);
            files.push((path, bytes.to_vec()));
            rest = after;
        }
        if !rest.is_empty() {
            return Err(unexpected("more bytes than files"));
        }
        Ok(Self(files))
    }

    /// Keep this result for `key` and nothing else: older ones belong to another engine or macOS.
    pub fn store(&self, home: &Path, key: &str) -> Result<()> {
        match fs::DirBuilder::new().mode(0o700).create(home.join(FOLDER)) {
            Err(error) if error.kind() != ErrorKind::AlreadyExists => return Err(error),
            _ => {}
        }
        let folder = folder(home)?;
        for entry in fs::read_dir(&folder)? {
            fs::remove_file(entry?.path())?;
        }
        let packed = self.pack()?;
        let new = folder.join(".new");
        let written = write(&new, &packed).and_then(|()| {
            let name = format!("{key}-{:x}", Sha256::digest(&packed));
            fs::rename(&new, folder.join(name))
        });
        written.inspect_err(|_| drop(fs::remove_file(&new)))
    }

    /// Write a copy for one start into its own empty folder.
    pub fn place(&self, into: &Path) -> Result<()> {
        for (path, bytes) in &self.0 {
            let path = into.join(path);
            let parent = path.parent().ok_or_else(|| unexpected("no folder"))?;
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)?;
            write(&path, bytes)?;
        }
        // The engine gets what was checked, or no copy.
        if Self::collect(into)? != *self {
            return Err(unexpected("the copy differs"));
        }
        Ok(())
    }
}

fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    fs::File::options()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)?
        .write_all(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    const KEY: &str = "0123";

    fn made() -> (tempfile::TempDir, Kept) {
        let made = tempfile::tempdir().unwrap();
        fs::create_dir(made.path().join("32024")).unwrap();
        fs::write(made.path().join("32024/libraries.data"), b"compiled").unwrap();
        fs::write(made.path().join("empty"), b"").unwrap();
        let kept = Kept::collect(made.path()).unwrap();
        (made, kept)
    }

    fn only_file(home: &Path) -> PathBuf {
        let mut files = fs::read_dir(home.join(FOLDER)).unwrap();
        let file = files.next().unwrap().unwrap().path();
        assert!(files.next().is_none());
        file
    }

    #[test]
    fn a_result_comes_back_as_it_was_and_only_for_its_key() {
        let (_made, kept) = made();
        let home = tempfile::tempdir().unwrap();
        assert_eq!(Kept::load(home.path(), KEY), None);
        kept.store(home.path(), KEY).unwrap();
        assert_eq!(Kept::load(home.path(), "4567"), None);
        assert_eq!(Kept::load(home.path(), KEY), Some(Kept(kept.0.clone())));
        let mode = |path: &Path| fs::symlink_metadata(path).unwrap().mode() & 0o7777;
        assert_eq!(mode(&home.path().join(FOLDER)), 0o700);
        assert_eq!(mode(&only_file(home.path())), 0o600);
        let start = tempfile::tempdir().unwrap();
        kept.place(start.path()).unwrap();
        assert_eq!(Kept::collect(start.path()).unwrap(), kept);
        // Anything else in the folder of a start makes the copy unusable.
        let other = tempfile::tempdir().unwrap();
        fs::write(other.path().join("other"), b"other").unwrap();
        assert!(kept.place(other.path()).is_err());
        // A result for another engine replaces it.
        kept.store(home.path(), "4567").unwrap();
        assert_eq!(Kept::load(home.path(), KEY), None);
        only_file(home.path());
    }

    #[test]
    fn a_changed_cut_or_linked_result_is_not_used_and_goes_away() {
        let (_made, kept) = made();
        for spoil in [
            (|file: &Path| fs::write(file, b"[]\n").unwrap()) as fn(&Path),
            |file| {
                let bytes = fs::read(file).unwrap();
                fs::write(file, &bytes[..bytes.len() - 1]).unwrap();
            },
            |file| {
                let real = file.with_file_name("real");
                fs::rename(file, &real).unwrap();
                symlink(&real, file).unwrap();
            },
            |file| fs::hard_link(file, file.with_file_name("second")).unwrap(),
        ] {
            let home = tempfile::tempdir().unwrap();
            kept.store(home.path(), KEY).unwrap();
            let file = only_file(home.path());
            spoil(&file);
            assert_eq!(Kept::load(home.path(), KEY), None);
            assert!(fs::symlink_metadata(&file).is_err(), "it is made again");
            kept.store(home.path(), KEY).unwrap();
            assert!(Kept::load(home.path(), KEY).is_some());
        }
    }

    #[test]
    fn an_open_or_linked_folder_keeps_nothing() {
        let (_made, kept) = made();
        let home = tempfile::tempdir().unwrap();
        kept.store(home.path(), KEY).unwrap();
        let folder = home.path().join(FOLDER);
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(Kept::load(home.path(), KEY), None);
        assert!(kept.store(home.path(), KEY).is_err());
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
        let moved = home.path().join("moved");
        fs::rename(&folder, &moved).unwrap();
        symlink(&moved, &folder).unwrap();
        assert_eq!(Kept::load(home.path(), KEY), None);
        assert!(kept.store(home.path(), KEY).is_err());
    }

    #[test]
    fn only_plain_files_are_taken_over() {
        for spoil in [
            (|made: &Path| symlink("/etc/passwd", made.join("link")).unwrap()) as fn(&Path),
            |made| fs::hard_link(made.join("empty"), made.join("second")).unwrap(),
            |made| fs::create_dir_all(made.join("a/b/c/d")).unwrap(),
            |made| {
                for name in 0..=MAX_FILES {
                    fs::write(made.join(name.to_string()), b"x").unwrap();
                }
            },
            |made| {
                let large = fs::File::create(made.join("large")).unwrap();
                large.set_len(MAX_BYTES + 1).unwrap();
            },
        ] {
            let (made, _) = made();
            spoil(made.path());
            assert!(Kept::collect(made.path()).is_err());
        }
        assert!(Kept::collect(tempfile::tempdir().unwrap().path()).is_err());
        let (made, _) = made();
        let link = made.path().join("empty").with_file_name("linked");
        symlink(made.path().join("32024"), &link).unwrap();
        assert!(Kept::collect(&link).is_err());
        assert!(Kept::unpack(b"[[\"../out\",0]]\n").is_err());
        assert!(Kept::unpack(b"[[\"/out\",0]]\n").is_err());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn this_mac_names_its_build_chip_and_cache() {
        let mac = this_mac().unwrap();
        let said = |name: &str| {
            let output = std::process::Command::new("/usr/sbin/sysctl")
                .args(["-n", name])
                .output()
                .unwrap();
            String::from_utf8(output.stdout).unwrap().trim().to_string()
        };
        let chip = said("machdep.cpu.brand_string");
        assert_eq!(mac.machine, format!("{} {chip}", said("kern.osversion")));
        assert!(mac.cache.starts_with("/private/var/folders"));
    }
}
