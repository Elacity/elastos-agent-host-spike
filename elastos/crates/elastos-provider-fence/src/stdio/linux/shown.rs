//! The signed release of a Home, in the box of Browser's machine: read, never changed.
use super::super::CONFINEMENT_REFUSAL;
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// The signed release of an earlier Home. It lies in a folder that is covered, and the
/// machine checks its programs against it.
pub(super) struct ShownRelease {
    /// The covered folder, and each one in it on the way to the files.
    ways: Vec<CString>,
    files: Vec<CString>,
    /// Where this Home and the one around it keep the release of today.
    installed: Vec<CString>,
}

impl ShownRelease {
    pub(super) fn of(home: &Path) -> Result<Self, &'static str> {
        let named = |path: &Path| CString::new(path.as_os_str().as_bytes());
        let (folder, files) = crate::SIGNED_RELEASE;
        let release = home.join(folder);
        // A link would lead to something else than the release.
        let there =
            |file: &PathBuf| file.is_file() && file.canonicalize().is_ok_and(|real| real == *file);
        let files = files.map(|file| release.join(file));
        let ways = release
            .ancestors()
            .take(Path::new(folder).components().count());
        let mut ways: Vec<_> = ways
            .map(named)
            .collect::<Result<_, _>>()
            .map_err(|_| CONFINEMENT_REFUSAL)?;
        ways.reverse();
        let files = files
            .iter()
            .filter(|file| there(file))
            .map(|file| named(file));
        let files = files
            .collect::<Result<_, _>>()
            .map_err(|_| CONFINEMENT_REFUSAL)?;
        let installed = [Some(home), super::super::outer_home(home)];
        let installed = installed.into_iter().flatten();
        let installed = installed
            .map(|home| home.join(crate::INSTALLED_RELEASE))
            .filter(|folder| folder.exists())
            .map(|folder| named(&folder.canonicalize().unwrap_or(folder)))
            .collect::<Result<_, _>>()
            .map_err(|_| CONFINEMENT_REFUSAL)?;
        Ok(Self {
            ways,
            files,
            installed,
        })
    }

    /// Between fork and exec, before the covers: holds the files in this mount view.
    pub(super) unsafe fn take(&self) -> std::io::Result<[libc::c_int; 2]> {
        let mut held = [-1; 2];
        for (held, file) in held.iter_mut().zip(&self.files) {
            let how = OPEN_TREE_CLONE | libc::O_CLOEXEC;
            *held = done(libc::syscall(
                libc::SYS_open_tree,
                libc::AT_FDCWD,
                file.as_ptr(),
                how,
            ))?;
        }
        Ok(held)
    }

    /// After the covers: puts the files into the empty folder, which then takes nothing more.
    /// A mount is closed by itself: what closes the folder does not close a file put into it.
    pub(super) unsafe fn show(
        &self,
        held: [libc::c_int; 2],
        closed: libc::c_ulong,
    ) -> std::io::Result<()> {
        let none = std::ptr::null();
        // Of a disk of this computer nothing may be opened again, so all four are named. How
        // it keeps access times stays as it is only while no word is said about that.
        let close = |place: &CString| {
            let flags = libc::MS_REMOUNT | libc::MS_BIND | closed;
            done(libc::mount(none, place.as_ptr(), none, flags, none.cast()).into())
        };
        for folder in &self.installed {
            let place = folder.as_ptr();
            done(libc::mount(place, place, none, libc::MS_BIND, none.cast()).into())?;
            close(folder)?;
        }
        if self.files.is_empty() {
            return Ok(());
        }
        let cover = self.ways[0].as_ptr();
        let again = |flags| {
            let flags = libc::MS_REMOUNT | flags;
            done(libc::mount(none, cover, none, flags, none.cast()).into())
        };
        again(closed & !libc::MS_RDONLY)?;
        for way in &self.ways[1..] {
            done(libc::mkdir(way.as_ptr(), 0o755).into())?;
        }
        for (held, file) in held.iter().zip(&self.files) {
            let new = libc::O_CREAT | libc::O_EXCL | libc::O_WRONLY | libc::O_CLOEXEC;
            libc::close(done(libc::open(file.as_ptr(), new, 0o600).into())?);
            let (call, here) = (libc::SYS_move_mount, libc::AT_FDCWD);
            let empty = c"".as_ptr();
            done(libc::syscall(
                call,
                *held,
                empty,
                here,
                file.as_ptr(),
                MOVE_MOUNT_F_EMPTY_PATH,
            ))?;
            close(file)?;
        }
        again(closed).map(drop)
    }
}

const OPEN_TREE_CLONE: libc::c_int = 1;
const MOVE_MOUNT_F_EMPTY_PATH: libc::c_int = 4;

fn done(result: libc::c_long) -> std::io::Result<libc::c_int> {
    match result {
        0.. => Ok(result as libc::c_int),
        _ => Err(std::io::Error::last_os_error()),
    }
}
