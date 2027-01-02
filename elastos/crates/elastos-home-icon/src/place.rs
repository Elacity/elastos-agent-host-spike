//! Where everything lies: Home's program and data (the same places as the
//! installer's), and the few files of the icon itself.

use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// What a person reads as the name of the program. Apple's own "Home" is a
/// different app, so the full name stands everywhere outside Home's pages.
pub const NAME: &str = "ElastOS Home";
/// The name that the system knows the program by, on both systems.
pub const ID: &str = "com.elacitylabs.elastos.home";
/// The same program as a part of Home: Home's update renews and restores it.
pub const PART: &str = "elastos-home-icon";
pub const HOME_URL: &str = "http://localhost:8090/home/";

#[derive(Clone, Debug)]
pub struct Place {
    pub home: PathBuf,
    /// Home's data and parts.
    pub data: PathBuf,
    /// Holds this program's log, lock and door.
    pub own: PathBuf,
    pub config: PathBuf,
    pub apps: PathBuf,
    pub cache: PathBuf,
    /// The program that starts at sign-in: the app on a Mac, one file on Linux.
    pub exe: PathBuf,
}

impl Place {
    pub fn of_this_person(exe: PathBuf) -> Result<Self, String> {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|home| home.is_absolute())
            .ok_or("This account has no home folder.")?;
        let absolute = |name: &str| {
            std::env::var_os(name)
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
        };
        Ok(Self::under(home, absolute, exe))
    }

    pub fn under(home: PathBuf, set: impl Fn(&str) -> Option<PathBuf>, exe: PathBuf) -> Self {
        if cfg!(target_os = "macos") {
            let library = home.join("Library");
            let support = library.join("Application Support");
            Self {
                data: support.join("elastos"),
                own: support.join(PART),
                config: library.join("LaunchAgents"),
                apps: home.join("Applications"),
                cache: library.join("Caches/elastos"),
                exe,
                home,
            }
        } else {
            let shared = set("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share"));
            let config = set("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config"));
            let cache = set("XDG_CACHE_HOME").unwrap_or_else(|| home.join(".cache"));
            Self {
                data: shared.join("elastos"),
                own: shared.join(PART),
                config: config.join("autostart"),
                apps: shared.join("applications"),
                cache: cache.join("elastos"),
                exe,
                home,
            }
        }
    }

    /// Home's program. The installation names its own place.
    pub fn program(&self) -> PathBuf {
        self.source()
            .and_then(|source| Some(PathBuf::from(source["install_path"].as_str()?)))
            .filter(|path| path.is_absolute())
            .unwrap_or_else(|| self.home.join(".local/bin/elastos"))
    }

    /// The default entry of `sources.json`, which the installer wrote.
    pub fn source(&self) -> Option<serde_json::Value> {
        source(&self.data)
    }

    pub fn setup_pending(&self) -> PathBuf {
        self.own.join("setup-pending")
    }

    pub fn log(&self) -> PathBuf {
        self.own.join("home.log")
    }

    /// The app that holds this program, on a Mac.
    pub fn bundle(&self) -> Option<PathBuf> {
        let contents = self.exe.parent()?.parent()?;
        let bundle = contents.parent()?;
        (contents.file_name()? == "Contents" && bundle.extension()? == "app")
            .then(|| bundle.to_path_buf())
    }

    /// The person's own folder for this program; nobody else can read it.
    pub fn make_own(&self) -> io::Result<()> {
        if !self.own.is_dir() {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&self.own)?;
        }
        let found = fs::symlink_metadata(&self.own)?;
        if !found.is_dir() || found.uid() != me() || found.mode() & 0o022 != 0 {
            return Err(io::Error::other(format!(
                "{} is not a private folder of this account",
                self.own.display()
            )));
        }
        Ok(())
    }
}

/// `Place::source` of the Home in the folder `data`.
pub fn source(data: &Path) -> Option<serde_json::Value> {
    let all: serde_json::Value =
        serde_json::from_slice(&read_at_most(&data.join("sources.json"), 1 << 20).ok()?).ok()?;
    let name = all["default_source"].as_str()?;
    all["sources"]
        .as_array()?
        .iter()
        .find(|source| source["name"].as_str() == Some(name))
        .cloned()
}

/// What is installed on this computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Installation {
    None,
    /// The program is there, its parts are not yet.
    Unfinished,
    Ready {
        version: String,
    },
    /// A system service owns this Home, set up by an administrator.
    Managed,
}

pub fn installation(place: &Place) -> Installation {
    if fs::symlink_metadata(place.data.join("managed-install")).is_ok() {
        return Installation::Managed;
    }
    if !place.program().is_file() {
        return Installation::None;
    }
    let parts = ["components.json", "capsules/home"];
    if place.setup_pending().try_exists().unwrap_or(true)
        || parts.iter().any(|part| !place.data.join(part).exists())
    {
        return Installation::Unfinished;
    }
    let version = place
        .source()
        .and_then(|source| Some(source["installed_version"].as_str()?.to_owned()))
        .unwrap_or_default();
    Installation::Ready { version }
}

pub fn me() -> u32 {
    // SAFETY: takes no argument and cannot fail.
    unsafe { libc::geteuid() }
}

/// Reads a plain file of this person, never through a link and never more than
/// `limit` bytes.
pub fn read_at_most(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let found = file.metadata()?;
    if !found.is_file() || found.uid() != me() {
        return Err(io::Error::other("not a plain file of this account"));
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::Error::other("larger than expected"));
    }
    Ok(bytes)
}

/// Writes a whole file or leaves the old one as it was.
pub fn write_whole(path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    let parent = path.parent().ok_or_else(|| io::Error::other("no folder"))?;
    fs::create_dir_all(parent)?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let fresh = parent.join(format!(".{name}.{}", std::process::id()));
    let _ = fs::remove_file(&fresh);
    let written = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&fresh)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&fresh, path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&fresh);
    }
    written
}

/// The installer's rule for a folder that will hold Home: it and everything
/// above it belongs to this person or to the system, and not everybody may
/// write there.
pub fn safe_folder(folder: &Path) -> Result<(), String> {
    let mut dir = folder;
    while !dir.exists() {
        dir = dir.parent().ok_or("The folder for Home has no place.")?;
    }
    if dir == folder && fs::metadata(dir).map_err(|e| e.to_string())?.uid() != me() {
        return Err(format!("{} belongs to somebody else.", folder.display()));
    }
    let real = fs::canonicalize(dir).map_err(|error| error.to_string())?;
    for part in real.ancestors() {
        let found = fs::metadata(part).map_err(|error| error.to_string())?;
        if found.uid() != 0 && found.uid() != me() {
            return Err(format!("{} belongs to somebody else.", part.display()));
        }
        if found.mode() & 0o002 != 0 {
            return Err(format!("Everybody can write to {}.", part.display()));
        }
    }
    Ok(())
}

/// The installer keeps this much free on top of what it writes.
pub const KEPT_FREE: u64 = 2_147_483_648;

pub fn free_bytes(folder: &Path) -> io::Result<u64> {
    let mut dir = folder;
    while !dir.exists() {
        dir = dir
            .parent()
            .ok_or_else(|| io::Error::other("no such place"))?;
    }
    let path = std::ffi::CString::new(dir.as_os_str().as_encoded_bytes())?;
    let mut found = std::mem::MaybeUninit::<libc::statvfs>::zeroed();
    // SAFETY: `path` ends in a zero byte and `found` has the right type.
    if unsafe { libc::statvfs(path.as_ptr(), found.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call above succeeded and filled it.
    let found = unsafe { found.assume_init() };
    // The two systems count in numbers of different size.
    let bytes = found.f_bavail as u128 * found.f_frsize as u128;
    Ok(u64::try_from(bytes).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    pub fn place(root: &Path) -> Place {
        Place::under(root.to_path_buf(), |_| None, root.join("icon"))
    }

    #[test]
    fn an_installation_is_none_unfinished_ready_or_managed() {
        let root = tempfile::tempdir().unwrap();
        let place = place(root.path());
        assert_eq!(installation(&place), Installation::None);
        write_whole(&place.home.join(".local/bin/elastos"), b"x", 0o755).unwrap();
        assert_eq!(installation(&place), Installation::Unfinished);
        fs::create_dir_all(place.data.join("capsules/home")).unwrap();
        assert_eq!(installation(&place), Installation::Unfinished);
        write_whole(&place.data.join("components.json"), b"{}", 0o644).unwrap();
        let elsewhere = place.home.join("elsewhere/elastos");
        write_whole(&elsewhere, b"x", 0o755).unwrap();
        let source = serde_json::json!({"default_source": "default", "sources": [
            {"name": "other", "install_path": "/nowhere", "installed_version": "9.9.9"},
            {"name": "default", "install_path": elsewhere, "installed_version": "3.1.0"}]});
        let source = serde_json::to_vec(&source).unwrap();
        write_whole(&place.data.join("sources.json"), &source, 0o644).unwrap();
        assert_eq!(place.program(), elsewhere);
        let version = "3.1.0".into();
        assert_eq!(installation(&place), Installation::Ready { version });
        fs::create_dir(place.data.join("managed-install")).unwrap();
        assert_eq!(installation(&place), Installation::Managed);
    }

    #[test]
    fn home_goes_only_into_a_folder_that_others_cannot_write_to() {
        let root = tempfile::tempdir_in(std::env::var_os("HOME").unwrap()).unwrap();
        let folder = root.path().join("a");
        safe_folder(&folder.join("b/c")).unwrap();
        fs::create_dir(&folder).unwrap();
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o777)).unwrap();
        for refused in [folder.clone(), folder.join("b/c")] {
            assert!(safe_folder(&refused).unwrap_err().contains("Everybody"));
        }
        assert!(safe_folder(Path::new("/")).unwrap_err().contains("else") || me() == 0);
    }

    #[test]
    fn a_link_is_not_read_and_a_file_is_written_whole() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("deep/file");
        write_whole(&file, b"one", 0o600).unwrap();
        write_whole(&file, b"two", 0o600).unwrap();
        assert_eq!(read_at_most(&file, 3).unwrap(), b"two");
        assert!(read_at_most(&file, 2).is_err());
        assert_eq!(fs::metadata(&file).unwrap().mode() & 0o777, 0o600);
        let link = root.path().join("link");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert!(read_at_most(&link, 9).is_err());
        assert_eq!(fs::read_dir(file.parent().unwrap()).unwrap().count(), 1);
    }
}
