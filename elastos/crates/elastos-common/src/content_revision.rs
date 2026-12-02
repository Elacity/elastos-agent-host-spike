//! Content revision for a unix file whose `stat` metadata can stay unchanged.
//!
//! Nanosecond ctime moves when a rewrite restores mtime. A rewrite inside one
//! timestamp tick can keep device, inode, size, mode, mtime, and ctime. This
//! revision adds a sha256 when the file is small enough to read cheaply, and
//! on macOS the filesystem generation count when that count is non-zero.
//!
//! Other unix systems expose no data-generation counter through `stat`. A file
//! above [`CHEAP_CONTENT_HASH_LIMIT`] on those systems still depends on the
//! caller's ctime. Windows does not compile this module.

use std::fs::File;
use std::io::{self, ErrorKind};
use std::os::unix::fs::FileExt;
use std::path::Path;

use sha2::{Digest, Sha256};

/// Largest regular file hashed into a verification cache key.
///
/// The installed components manifest is refused above 4 MiB, so every accepted
/// `components.json` is hashed. Hashing a virtual-machine image or a model
/// weight file is the verification those caches exist to avoid repeating.
pub const CHEAP_CONTENT_HASH_LIMIT: u64 = 4 * 1024 * 1024;

/// Bytes and, on macOS, the generation count that distinguish one file body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContentRevision {
    pub generation: Option<u32>,
    pub content_hash: Option<[u8; 32]>,
}

impl ContentRevision {
    /// No content discriminator. Callers still compare their own ctime stamp.
    pub fn metadata_only() -> Self {
        Self {
            generation: None,
            content_hash: None,
        }
    }

    /// Revision of an open file. The file offset is left where it was.
    pub fn of_file(file: &File) -> io::Result<Self> {
        let before = file.metadata()?;
        let generation = generation_of_fd(file);
        let content_hash = if before.is_file() && before.len() <= CHEAP_CONTENT_HASH_LIMIT {
            Some(hash_file(file, before.len())?)
        } else {
            None
        };
        let after = file.metadata()?;
        if !same_unix_metadata(&before, &after) || generation_of_fd(file) != generation {
            return Err(changed());
        }
        Ok(Self {
            generation,
            content_hash,
        })
    }

    /// Revision of a symlink's own text, not the file it points at.
    pub fn of_symlink(path: &Path) -> io::Result<Self> {
        let target = std::fs::read_link(path)?;
        let bytes = std::os::unix::ffi::OsStrExt::as_bytes(target.as_os_str());
        let content_hash = if bytes.len() as u64 <= CHEAP_CONTENT_HASH_LIMIT {
            Some(Sha256::digest(bytes).into())
        } else {
            None
        };
        Ok(Self {
            generation: generation_of_path(path),
            content_hash,
        })
    }
}

/// Device, inode, size, mode, and timestamps, including nanosecond ctime.
pub fn same_unix_metadata(before: &std::fs::Metadata, after: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    before.dev() == after.dev()
        && before.ino() == after.ino()
        && before.len() == after.len()
        && before.mode() == after.mode()
        && before.mtime() == after.mtime()
        && before.mtime_nsec() == after.mtime_nsec()
        && before.ctime() == after.ctime()
        && before.ctime_nsec() == after.ctime_nsec()
}

fn changed() -> io::Error {
    io::Error::other("file changed while reading its stamp")
}

fn hash_file(file: &File, len: u64) -> io::Result<[u8; 32]> {
    let mut hasher = Sha256::new();
    let mut offset = 0u64;
    let mut buf = [0u8; 64 * 1024];
    while offset < len {
        let want = usize::try_from((len - offset).min(buf.len() as u64))
            .map_err(|error| io::Error::new(ErrorKind::InvalidInput, error))?;
        let read = match file.read_at(&mut buf[..want], offset) {
            Ok(read) => read,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        if read == 0 {
            return Err(io::Error::new(
                ErrorKind::UnexpectedEof,
                "stamp read ended early",
            ));
        }
        hasher.update(&buf[..read]);
        offset += read as u64;
    }
    Ok(hasher.finalize().into())
}

#[cfg(target_os = "macos")]
fn generation_of_fd(file: &File) -> Option<u32> {
    use std::os::fd::AsRawFd;
    read_generation(|list, buf, size| {
        // SAFETY: `list` and `buf` are live for this call, and `size` is `buf`'s length.
        unsafe { fgetattrlist(file.as_raw_fd(), list, buf, size, FSOPT_ATTR_CMN_EXTENDED) }
    })
}

#[cfg(not(target_os = "macos"))]
fn generation_of_fd(_file: &File) -> Option<u32> {
    None
}

#[cfg(target_os = "macos")]
fn generation_of_path(path: &Path) -> Option<u32> {
    let Ok(path) = std::ffi::CString::new(std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str()))
    else {
        return None;
    };
    read_generation(|list, buf, size| {
        // SAFETY: `path` is a nul-terminated path, and `list` and `buf` are live for this call.
        unsafe {
            getattrlist(
                path.as_ptr(),
                list,
                buf,
                size,
                FSOPT_NOFOLLOW | FSOPT_ATTR_CMN_EXTENDED,
            )
        }
    })
}

#[cfg(not(target_os = "macos"))]
fn generation_of_path(_path: &Path) -> Option<u32> {
    None
}

#[cfg(target_os = "macos")]
const FSOPT_NOFOLLOW: libc::c_ulong = 0x0000_0001;
#[cfg(target_os = "macos")]
const FSOPT_ATTR_CMN_EXTENDED: libc::c_ulong = 0x0000_0020;
#[cfg(target_os = "macos")]
const ATTR_CMN_GEN_COUNT: u32 = 0x0008_0000;
#[cfg(target_os = "macos")]
const ATTR_BIT_MAP_COUNT: u16 = 5;

#[cfg(target_os = "macos")]
#[repr(C)]
struct Attrlist {
    bitmapcount: u16,
    reserved: u16,
    commonattr: u32,
    volattr: u32,
    dirattr: u32,
    fileattr: u32,
    forkattr: u32,
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn getattrlist(
        path: *const libc::c_char,
        attrlist: *mut Attrlist,
        buf: *mut libc::c_void,
        size: libc::size_t,
        options: libc::c_ulong,
    ) -> libc::c_int;
    fn fgetattrlist(
        fd: libc::c_int,
        attrlist: *mut Attrlist,
        buf: *mut libc::c_void,
        size: libc::size_t,
        options: libc::c_ulong,
    ) -> libc::c_int;
}

/// A generation count of 0 is invalid and cannot show that the bytes are unchanged.
#[cfg(target_os = "macos")]
fn read_generation(
    query: impl FnOnce(*mut Attrlist, *mut libc::c_void, libc::size_t) -> libc::c_int,
) -> Option<u32> {
    let mut list = Attrlist {
        bitmapcount: ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: ATTR_CMN_GEN_COUNT,
        volattr: 0,
        dirattr: 0,
        fileattr: 0,
        forkattr: 0,
    };
    let mut buf = [0u8; 8];
    let size = libc::size_t::try_from(buf.len()).ok()?;
    if query(&mut list, buf.as_mut_ptr().cast(), size) != 0 {
        return None;
    }
    let length = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]);
    if length < 8 {
        return None;
    }
    let generation = u32::from_ne_bytes([buf[4], buf[5], buf[6], buf[7]]);
    if generation == 0 {
        None
    } else {
        Some(generation)
    }
}

#[cfg(test)]
mod tests {
    use std::fs::{self, FileTimes, OpenOptions};
    use std::io::Write;

    use super::*;

    #[test]
    fn small_file_hash_changes_when_same_size_rewrite_restores_mtime() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("components.json");
        fs::write(&path, b"aaaaaaaaaa").unwrap();
        let before = ContentRevision::of_file(&File::open(&path).unwrap()).unwrap();
        let again = ContentRevision::of_file(&File::open(&path).unwrap()).unwrap();
        assert_eq!(before, again, "an unchanged file keeps its revision");
        assert!(before.content_hash.is_some());

        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        let mut file = OpenOptions::new().write(true).open(&path).unwrap();
        file.write_all(b"bbbbbbbbbb").unwrap();
        file.set_times(FileTimes::new().set_modified(modified))
            .unwrap();
        file.sync_all().unwrap();
        drop(file);

        let after_meta = fs::metadata(&path).unwrap();
        assert_eq!(after_meta.len(), 10);
        assert_eq!(after_meta.modified().unwrap(), modified);
        let after = ContentRevision::of_file(&File::open(&path).unwrap()).unwrap();
        assert_ne!(
            before.content_hash, after.content_hash,
            "same-size bytes must change the content hash when mtime is restored"
        );
        #[cfg(target_os = "macos")]
        assert_ne!(
            before.generation, after.generation,
            "macOS generation count must move on a same-size rewrite"
        );
    }

    /// Files above the cheap limit are not hashed. macOS still has a generation
    /// count. Other unix systems keep the caller's ctime for those files.
    #[cfg(target_os = "macos")]
    #[test]
    fn large_file_generation_changes_when_same_size_rewrite_restores_mtime() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rootfs.ext4");
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
            .unwrap();
        file.set_len(CHEAP_CONTENT_HASH_LIMIT + 1).unwrap();
        let before = ContentRevision::of_file(&file).unwrap();
        assert!(before.content_hash.is_none());
        assert!(before.generation.is_some());
        let modified = file.metadata().unwrap().modified().unwrap();
        file.write_all(&[0x5a]).unwrap();
        file.set_times(FileTimes::new().set_modified(modified))
            .unwrap();
        file.sync_all().unwrap();
        let after = ContentRevision::of_file(&file).unwrap();
        assert!(after.content_hash.is_none());
        assert_eq!(file.metadata().unwrap().len(), CHEAP_CONTENT_HASH_LIMIT + 1);
        assert_eq!(file.metadata().unwrap().modified().unwrap(), modified);
        assert_ne!(before.generation, after.generation);
    }
}
