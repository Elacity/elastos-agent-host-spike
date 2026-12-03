//! Re-verify a boot file the supervisor already holds, then hand VZ a
//! `/dev/fd` URL for that descriptor. A directory entry can be replaced by
//! another process of the same user. `/dev/fd/N` cannot: it is this process's
//! open file.

use objc2::rc::Retained;
use objc2_foundation::{NSString, NSURL};
use sha2::{Digest, Sha256};

/// Check the descriptor, hash it, and leave it at offset 0 for VZ.
pub(crate) fn reverify_unlinked(fd: i32, len: u64, sha256_hex: &[u8; 64]) -> Result<(), String> {
    let stat = fstat(fd)?;
    let kind = stat.st_mode & libc::S_IFMT;
    let mode = u32::from(stat.st_mode) & 0o777;
    if kind != libc::S_IFREG || stat.st_nlink != 0 || mode != 0o400 || stat.st_size < 0 {
        return Err("Browser boot artifact must be an unlinked read-only file".into());
    }
    if stat.st_size as u64 != len {
        return Err(
            "Browser boot artifact changed after Runtime admission; retry Browser open".into(),
        );
    }
    let actual = hash_fd(fd, len)?;
    if actual.as_bytes() != sha256_hex {
        return Err(
            "Browser boot artifact changed after Runtime admission; retry Browser open".into(),
        );
    }
    rewind(fd)
}

pub(crate) fn fd_url(fd: i32) -> Retained<NSURL> {
    let path = fd_path(fd);
    NSURL::fileURLWithPath(&NSString::from_str(&path))
}

pub(crate) fn fd_path(fd: i32) -> String {
    format!("/dev/fd/{fd}")
}

/// VZ must keep the descriptor URL. A resolved session path can be replaced
/// before `start`.
pub(crate) fn require_stored_fd_url(url: &NSURL, fd: i32) -> Result<(), String> {
    let stored = url.path().map(|path| path.to_string()).unwrap_or_default();
    if stored != fd_path(fd) {
        return Err(format!("VZ boot URL is not the held descriptor ({stored})"));
    }
    Ok(())
}

pub(crate) fn rewind(fd: i32) -> Result<(), String> {
    if unsafe { libc::lseek(fd, 0, libc::SEEK_SET) } < 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(())
}

fn fstat(fd: i32) -> Result<libc::stat, String> {
    // SAFETY: `fd` is a supervisor-held descriptor. `stat` is written by fstat.
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    if unsafe { libc::fstat(fd, stat.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(unsafe { stat.assume_init() })
}

fn hash_fd(fd: i32, len: u64) -> Result<String, String> {
    let mut digest = Sha256::new();
    let mut offset = 0u64;
    let limit = len.saturating_add(1);
    let mut buffer = [0u8; 64 * 1024];
    while offset < limit {
        let want = (limit - offset).min(buffer.len() as u64) as usize;
        let read_offset = libc::off_t::try_from(offset)
            .map_err(|_| "Browser boot artifact offset exceeds file limit".to_string())?;
        // SAFETY: `fd` is the supervisor-held descriptor just fstat'd. `buffer`
        // is a writable stack array of `want` bytes. `pread` does not move the
        // shared offset VZ later uses.
        let read = unsafe {
            libc::pread(
                fd,
                buffer.as_mut_ptr().cast::<libc::c_void>(),
                want,
                read_offset,
            )
        };
        if read < 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error.to_string());
        }
        if read == 0 {
            break;
        }
        let count = read as usize;
        if offset.saturating_add(count as u64) > len {
            return Err("Browser boot artifact is larger than the signed entry".into());
        }
        digest.update(&buffer[..count]);
        offset += count as u64;
    }
    if offset != len {
        return Err("Browser boot artifact is smaller than the signed entry".into());
    }
    Ok(format!("{:x}", digest.finalize()))
}
