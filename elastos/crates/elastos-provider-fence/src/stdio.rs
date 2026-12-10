//! Plain bridge policies. Each plan grants only the resources its role needs.

use crate::{check_test_confinement_available, CONFINEMENT_REFUSAL};
use std::{
    path::{Path, PathBuf},
    process::Command,
};

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
mod linux;
#[cfg(target_os = "macos")]
mod macos;

#[derive(Debug)]
pub enum FencePlan {
    StdioOnly,
    /// The canonical Home path also sent to the provider in Init.
    WebSpace(PathBuf),
}

impl FencePlan {
    /// Build a fresh command around the checked executable. The caller adds
    /// only stdio and process-group ownership after this step.
    pub fn command(self, executable: &Path) -> Result<Command, &'static str> {
        check_test_confinement_available()?;
        if !executable.is_absolute() {
            return Err(CONFINEMENT_REFUSAL);
        }
        let home = match &self {
            Self::StdioOnly => None,
            Self::WebSpace(home) => Some(home.as_path()),
        };
        self::platform::build(executable, home)
    }
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
use linux as platform;
#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(not(any(
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
)))]
mod platform {
    use super::*;

    pub(super) fn build(_: &Path, _: Option<&Path>) -> Result<Command, &'static str> {
        Err(CONFINEMENT_REFUSAL)
    }
}

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
fn prepare_storage<T>(
    home: Option<&Path>,
    preflight: impl FnOnce() -> Result<T, &'static str>,
) -> Result<(T, Option<WebSpaceRoot>), &'static str> {
    let ready = preflight()?;
    let root = home
        .map(WebSpaceRoot::open)
        .transpose()
        .map_err(|_| CONFINEMENT_REFUSAL)?;
    Ok((ready, root))
}

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
struct WebSpaceRoot {
    #[cfg(target_os = "macos")]
    path: PathBuf,
    #[cfg(target_os = "linux")]
    directory: std::fs::File,
}

#[cfg(any(
    test,
    target_os = "macos",
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
impl WebSpaceRoot {
    /// Walk from the canonical Home using directory descriptors. The Linux
    /// ruleset uses the same descriptor that passed the ownership check.
    fn open(home: &Path) -> std::io::Result<Self> {
        use std::{
            fs::{File, OpenOptions},
            os::{
                fd::{AsRawFd, FromRawFd},
                unix::fs::{MetadataExt, OpenOptionsExt},
            },
        };
        const FLAGS: libc::c_int = libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        // Refuse a changed path instead of resolving it separately from Init.
        if home.canonicalize()? != home {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        let mut directory = OpenOptions::new()
            .read(true)
            .custom_flags(FLAGS)
            .open(home)?;
        for (component, private) in [
            (c"ElastOS", false),
            (c"SystemServices", false),
            (c"WebSpaces", true),
        ] {
            let parent = directory.as_raw_fd();
            if unsafe { libc::mkdirat(parent, component.as_ptr(), 0o700) } < 0 {
                let error = std::io::Error::last_os_error();
                if error.kind() != std::io::ErrorKind::AlreadyExists {
                    return Err(error);
                }
            }
            let fd = unsafe { libc::openat(parent, component.as_ptr(), FLAGS | libc::O_RDONLY) };
            if fd < 0 {
                return Err(std::io::Error::last_os_error());
            }
            directory = unsafe { File::from_raw_fd(fd) };
            let metadata = directory.metadata()?;
            // Landlock uses this inode. Check ownership and reject world
            // writes. Seatbelt uses paths, so it also rejects group writes.
            let forbidden = if cfg!(target_os = "linux") {
                0o002
            } else {
                0o022
            };
            if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & forbidden != 0 {
                return Err(std::io::ErrorKind::PermissionDenied.into());
            }
            if cfg!(target_os = "linux") && private && metadata.mode() & 0o7777 != 0o700 {
                // Older Homes created this leaf with the user's umask.
                if unsafe { libc::fchmod(directory.as_raw_fd(), 0o700) } < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                directory.sync_all()?;
            }
        }
        Ok(Self {
            #[cfg(target_os = "macos")]
            path: home.join("ElastOS/SystemServices/WebSpaces"),
            #[cfg(target_os = "linux")]
            directory,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::{
        ffi::{OsStrExt, OsStringExt},
        fs::{MetadataExt, PermissionsExt},
    };

    struct TestHome(PathBuf);

    impl TestHome {
        fn new() -> Self {
            let template = std::env::temp_dir().join("elastos-webspace-XXXXXX");
            let mut template = std::ffi::CString::new(template.as_os_str().as_bytes())
                .unwrap()
                .into_bytes_with_nul();
            assert!(!unsafe { libc::mkdtemp(template.as_mut_ptr().cast()) }.is_null());
            template.pop();
            let path = PathBuf::from(std::ffi::OsString::from_vec(template));
            Self(path.canonicalize().unwrap())
        }
    }

    impl Drop for TestHome {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn webspace_preflight_refusal_leaves_home_unchanged() {
        let home = TestHome::new();
        let result = prepare_storage(Some(&home.0), || Err::<(), _>(CONFINEMENT_REFUSAL));
        assert!(matches!(result, Err(CONFINEMENT_REFUSAL)));
        assert!(!home.0.join("ElastOS").exists());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn webspace_tightens_the_legacy_leaf_in_place() {
        let home = TestHome::new();
        let root = WebSpaceRoot::open(&home.0).unwrap();
        let leaf = home.0.join("ElastOS/SystemServices/WebSpaces");
        let table = leaf.join("mounts.json");
        std::fs::write(&table, b"[]").unwrap();
        let inode = root.directory.metadata().unwrap().ino();
        for mode in [0o755, 0o775, 0o2775] {
            std::fs::set_permissions(&leaf, std::fs::Permissions::from_mode(mode)).unwrap();
            let upgraded = WebSpaceRoot::open(&home.0).unwrap();
            let metadata = upgraded.directory.metadata().unwrap();
            assert_eq!(metadata.mode() & 0o7777, 0o700, "legacy mode {mode:o}");
            assert_eq!(metadata.ino(), inode);
            assert_eq!(std::fs::read(&table).unwrap(), b"[]");
        }
    }

    #[test]
    fn webspace_keeps_shared_parent_modes_and_creates_private_leaf() {
        let home = TestHome::new();
        let shared = home.0.join("ElastOS/SystemServices");
        std::fs::create_dir_all(&shared).unwrap();
        let shared_mode = if cfg!(target_os = "linux") {
            0o775
        } else {
            0o755
        };
        for dir in [shared.as_path(), shared.parent().unwrap()] {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(shared_mode)).unwrap();
        }
        let _root = WebSpaceRoot::open(&home.0).unwrap();
        assert_eq!(shared.metadata().unwrap().mode() & 0o777, shared_mode);
        let leaf = shared.join("WebSpaces");
        assert_eq!(leaf.metadata().unwrap().mode() & 0o077, 0);
        #[cfg(target_os = "linux")]
        assert_eq!(
            _root.directory.metadata().unwrap().ino(),
            leaf.metadata().unwrap().ino()
        );
        let forbidden_mode = if cfg!(target_os = "linux") {
            0o777
        } else {
            0o770
        };
        std::fs::set_permissions(&leaf, std::fs::Permissions::from_mode(forbidden_mode)).unwrap();
        assert!(WebSpaceRoot::open(&home.0).is_err());
    }
}
