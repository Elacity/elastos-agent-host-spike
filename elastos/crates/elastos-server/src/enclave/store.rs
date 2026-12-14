//! Ciphertext-only, descriptor-pinned enclave file store (AES-256-GCM + `O_NOFOLLOW`).

use super::EnclaveError;

pub const ENCLAVE_LOCK_FILE_NAME: &str = ".enclave-live.lock";
pub const MAX_ENCLAVE_DIR_DEPTH: usize = 8;
pub const MAX_ENCLAVE_PATH_BYTES: usize = 512;
pub const MAX_ENCLAVE_FILE_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_ENCLAVE_TOTAL_BYTES: u64 = 256 * 1024 * 1024;
pub const MAX_ENCLAVE_FILES: usize = 4096;
pub const MAX_ENCLAVE_WRITES: u64 = 1 << 32;
const TEMP_PREFIX: &str = ".tmp-";

/// Validated canonical relative path inside an enclave slot.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EnclaveRelPath(String);
impl EnclaveRelPath {
    pub fn parse(raw: &str) -> Result<Self, EnclaveError> {
        let ok = (1..=MAX_ENCLAVE_PATH_BYTES).contains(&raw.len())
            && !raw.contains('\\')
            && !raw.bytes().any(|b| b < 0x20 || b == 0x7f)
            && raw.split('/').enumerate().all(|(i, s)| {
                i <= MAX_ENCLAVE_DIR_DEPTH
                    && (1..=255).contains(&s.len())
                    && !matches!(s, "." | ".." | ENCLAVE_LOCK_FILE_NAME)
                    && !s.starts_with(TEMP_PREFIX)
            });
        ok.then(|| Self(raw.to_string()))
            .ok_or(EnclaveError::InvalidPath)
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
pub use imp::EnclaveStore;

#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "linux", target_os = "macos")
))]
mod imp {
    use std::ffi::{CStr, CString};
    use std::fmt;
    use std::fs::File;
    use std::io::{self, Read as _, Write as _};
    use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd, RawFd};
    use std::os::unix::ffi::OsStrExt as _;
    use std::path::Path;
    use std::sync::atomic::{AtomicU64, Ordering};

    use aes_gcm::aead::{Aead as _, Payload};
    use aes_gcm::{Aes256Gcm, Key as AesKey, KeyInit as _, Nonce};
    use elastos_common::require_free_space;
    use zeroize::{Zeroize as _, Zeroizing};

    use super::{
        EnclaveRelPath as Rel, MAX_ENCLAVE_FILES, MAX_ENCLAVE_FILE_BYTES, MAX_ENCLAVE_TOTAL_BYTES,
        MAX_ENCLAVE_WRITES,
    };
    use crate::enclave::{EnclaveError as E, EnclaveId as Id, EnclaveKey as Key};

    type Res<T> = Result<T, E>;
    const MAGIC: [u8; 8] = *b"ELENCF01";
    const HDR: usize = 21;
    const TAG: usize = 16;
    const MAX_ENV: usize = HDR + MAX_ENCLAVE_FILE_BYTES + TAG;

    /// Descriptor-pinned ciphertext-only file store for one foreign-user enclave.
    pub struct EnclaveStore {
        id: Id,
        fd: OwnedFd,
        salt: [u8; 4],
        seq: AtomicU64,
        file_cap: usize,
        byte_cap: u64,
    }
    impl EnclaveStore {
        pub fn open(enclave_id: Id, slot_dir: &Path) -> Res<Self> {
            let fd = open_dir(libc::AT_FDCWD, &cstr(slot_dir.as_os_str().as_bytes())?)?;
            let mut salt = [0u8; 4];
            getrandom::getrandom(&mut salt)
                .map_err(|e| E::OsCallFailed("getrandom", e.to_string()))?;
            Ok(Self {
                id: enclave_id,
                fd,
                salt,
                seq: AtomicU64::new(0),
                file_cap: MAX_ENCLAVE_FILES,
                byte_cap: MAX_ENCLAVE_TOTAL_BYTES,
            })
        }
        pub fn write_file(&self, key: &Key, path: &Rel, pt: &[u8]) -> Res<()> {
            self.write_at(key, path, pt, None)
        }
        fn write_at(&self, key: &Key, path: &Rel, pt: &[u8], avail: Option<u128>) -> Res<()> {
            if pt.len() > MAX_ENCLAVE_FILE_BYTES {
                return Err(E::LimitExceeded("write exceeds max file size".into()));
            }
            let free = match avail {
                Some(n) => n,
                None => {
                    // SAFETY: `libc::statvfs` is POD; `self.fd` is a valid open descriptor.
                    let mut v: libc::statvfs = unsafe { std::mem::zeroed() };
                    if unsafe { libc::fstatvfs(self.fd.as_raw_fd(), &mut v) } != 0 {
                        return Err(os("fstatvfs"));
                    }
                    let u = v.f_frsize;
                    let u = if u > 0 { u } else { v.f_bsize };
                    u128::from(v.f_bavail).saturating_mul(u128::from(u))
                }
            };
            let need = (HDR + pt.len() + TAG) as u128;
            require_free_space(free, need).map_err(|e| E::LimitExceeded(e.to_string()))?;
            let seq = self
                .seq
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                    n.checked_add(1).filter(|&x| x <= MAX_ENCLAVE_WRITES)
                })
                .map_err(|_| E::LimitExceeded("enclave write limit reached".into()))?;
            let mut nonce = [0u8; 12];
            nonce[..4].copy_from_slice(&self.salt);
            nonce[4..].copy_from_slice(&seq.to_be_bytes());
            let ct = self.aead(key, path, &nonce, pt, true)?;
            let env = [MAGIC.as_slice(), &[1u8][..], &nonce[..], ct.as_slice()].concat();
            let (p, lf) = parent_of(&self.fd, path, true)?.ok_or(E::NotFound)?;
            let dir = p.as_ref().unwrap_or(&self.fd).as_raw_fd();
            if let Some(st) = stat_fd(dir, Some(&lf))? {
                reg_size(&st)?;
            }
            let env_len = (HDR + pt.len() + TAG) as u64;
            self.enforce_quota(dir, &lf, env_len)?;
            let tmp = format!("{}{}", super::TEMP_PREFIX, hex::encode(nonce));
            let tmp = cstr(tmp.as_bytes())?;
            let fl =
                libc::O_CREAT | libc::O_EXCL | libc::O_WRONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
            // SAFETY: `dir` is a valid dir fd, `tmp` is NUL-terminated, mode is `c_uint`.
            let fd = unsafe { libc::openat(dir, tmp.as_ptr(), fl, 0o600 as libc::c_uint) };
            if fd < 0 {
                return Err(os("openat"));
            }
            // SAFETY: `fd` is newly created and owned exclusively here.
            let mut f = unsafe { File::from_raw_fd(fd) };
            let wr = f.write_all(&env).and_then(|()| f.sync_all());
            drop(f);
            // SAFETY: `dir` is a valid dir fd and both names are NUL-terminated.
            if wr.is_ok() && unsafe { libc::renameat(dir, tmp.as_ptr(), dir, lf.as_ptr()) } == 0 {
                return fsync_fd(dir);
            }
            let err = match wr {
                Err(e) => E::OsCallFailed("write", e.to_string()),
                Ok(()) => os("renameat"),
            };
            // SAFETY: `dir` is a valid dir fd and `tmp` is NUL-terminated.
            let _ = unsafe { libc::unlinkat(dir, tmp.as_ptr(), 0) };
            Err(err)
        }
        pub fn read_file(&self, key: &Key, path: &Rel) -> Res<Zeroizing<Vec<u8>>> {
            let (p, leaf) = parent_of(&self.fd, path, false)?.ok_or(E::NotFound)?;
            let fl = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK;
            let fd = open_at(p.as_ref().unwrap_or(&self.fd).as_raw_fd(), &leaf, fl)?;
            let st = stat_fd(fd.as_raw_fd(), None)?.ok_or(E::NotFound)?;
            let sz = usize::try_from(reg_size(&st)?)
                .ok()
                .filter(|&n| n <= MAX_ENV)
                .ok_or_else(|| E::LimitExceeded("read exceeds max file size".into()))?;
            let mut raw = Vec::with_capacity(sz);
            File::from(fd)
                .take((MAX_ENV + 1) as u64)
                .read_to_end(&mut raw)
                .map_err(|e| E::OsCallFailed("read", e.to_string()))?;
            if raw.len() > MAX_ENV {
                return Err(E::LimitExceeded("read exceeds max file size".into()));
            }
            if raw.len() < HDR + TAG || raw[..8] != MAGIC || raw[8] != 1 {
                return Err(E::AuthenticationFailed);
            }
            let pt = self.aead(key, path, &raw[9..HDR], &raw[HDR..], false)?;
            Ok(Zeroizing::new(pt))
        }
        pub fn remove_file(&self, path: &Rel) -> Res<()> {
            let (p, leaf) = parent_of(&self.fd, path, false)?.ok_or(E::NotFound)?;
            let dir = p.as_ref().unwrap_or(&self.fd).as_raw_fd();
            let st = stat_fd(dir, Some(&leaf))?.ok_or(E::NotFound)?;
            reg_size(&st)?;
            // SAFETY: `dir` is a live directory fd and `leaf` is NUL-terminated.
            if unsafe { libc::unlinkat(dir, leaf.as_ptr(), 0) } != 0 {
                return Err(os("unlinkat"));
            }
            fsync_fd(dir)
        }
        pub fn list_files(&self) -> Res<Vec<Rel>> {
            let mut out = Vec::new();
            walk(self.fd.as_raw_fd(), 0, "", &mut |rel, _| {
                out.push(Rel::parse(rel)?);
                Ok(())
            })?;
            out.sort();
            Ok(out)
        }
        fn aead(&self, key: &Key, path: &Rel, nonce: &[u8], msg: &[u8], enc: bool) -> Res<Vec<u8>> {
            let kid = key.key_id();
            let aad = format!(
                "elastos.enclave.file.v1\0{}\0{}\0{}",
                self.id.as_str(),
                kid.as_str(),
                path.as_str()
            );
            key.with_locked_page(|k, page, len| seal(k, page, len, aad.as_bytes(), nonce, msg, enc))
        }
        fn enforce_quota(&self, dir: RawFd, leaf: &CStr, env_len: u64) -> Res<()> {
            let (mut files, mut bytes) = (0usize, 0u64);
            walk(self.fd.as_raw_fd(), 0, "", &mut |_, st| {
                files += 1;
                bytes = bytes.saturating_add(u64::try_from(st.st_size).unwrap_or(u64::MAX));
                Ok(())
            })?;
            if let Some(st) = stat_fd(dir, Some(leaf))? {
                if (st.st_mode & libc::S_IFMT) == libc::S_IFREG {
                    let old = u64::try_from(st.st_size).unwrap_or(0);
                    bytes = bytes.saturating_sub(old);
                } else {
                    files += 1;
                }
            } else {
                files += 1;
            }
            bytes = bytes.saturating_add(env_len);
            if files > self.file_cap {
                return Err(E::LimitExceeded("write exceeds max file count".into()));
            }
            if bytes > self.byte_cap {
                return Err(E::LimitExceeded("write exceeds max total bytes".into()));
            }
            Ok(())
        }
    }
    impl fmt::Debug for EnclaveStore {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("EnclaveStore")
                .field("id", &self.id)
                .finish_non_exhaustive()
        }
    }

    fn seal(
        k: &[u8; 32],
        page: *mut u8,
        page_len: usize,
        aad: &[u8],
        nonce: &[u8],
        msg: &[u8],
        enc: bool,
    ) -> Res<Vec<u8>> {
        let size = std::mem::size_of::<Aes256Gcm>();
        let addr = (page as usize).saturating_add(Key::cipher_off());
        if addr + size > (page as usize).saturating_add(page_len) {
            return Err(E::OsCallFailed("cipher-slot", "page too small".into()));
        }
        let slot = addr as *mut Aes256Gcm;
        // SAFETY: `slot` is aligned, inside the key's locked page, and past the hasher slot.
        unsafe { std::ptr::write(slot, Aes256Gcm::new(AesKey::<Aes256Gcm>::from_slice(k))) };
        #[cfg(test)]
        LAST_CIPHER.with(|cell| cell.set(Some((slot as usize, page as usize, page_len))));
        let n = Nonce::from_slice(nonce);
        let out = {
            // SAFETY: `slot` holds the cipher written above for this call only.
            let cipher = unsafe { &*slot };
            let p = Payload { msg, aad };
            if enc {
                cipher.encrypt(n, p)
            } else {
                cipher.decrypt(n, p)
            }
        };
        // SAFETY: the borrow ended. Drop the cipher, then wipe its bytes in the locked page.
        unsafe {
            std::ptr::drop_in_place(slot);
            std::slice::from_raw_parts_mut(slot.cast::<u8>(), size).zeroize();
        }
        out.map_err(|_| E::AuthenticationFailed)
    }
    fn names(dir: RawFd) -> Res<Vec<CString>> {
        // SAFETY: `dup` of a live directory descriptor.
        let fd = unsafe { libc::dup(dir) };
        if fd < 0 {
            return Err(os("dup"));
        }
        // SAFETY: `fdopendir` consumes `fd`.
        let dp = unsafe { libc::fdopendir(fd) };
        if dp.is_null() {
            // SAFETY: `fdopendir` failed, so `fd` is still open.
            unsafe { libc::close(fd) };
            return Err(os("fdopendir"));
        }
        // SAFETY: `dp` is a live DIR. Rewind it to the first entry.
        unsafe { libc::rewinddir(dp) };
        let mut out = Vec::new();
        loop {
            clear_errno();
            // SAFETY: `dp` is a live DIR from `fdopendir`.
            let ent = unsafe { libc::readdir(dp) };
            if ent.is_null() {
                let err = io::Error::last_os_error().raw_os_error().unwrap_or(0);
                // SAFETY: `dp` is a live DIR.
                unsafe { libc::closedir(dp) };
                if err != 0 {
                    return Err(E::OsCallFailed("readdir", format!("errno {err}")));
                }
                return Ok(out);
            }
            // SAFETY: `d_name` is a NUL-terminated name in this entry.
            let name = unsafe { CStr::from_ptr((*ent).d_name.as_ptr()) };
            let bytes = name.to_bytes();
            if bytes != b"." && bytes != b".." {
                out.push(name.to_owned());
            }
        }
    }
    fn walk(
        dir: RawFd,
        depth: usize,
        prefix: &str,
        f: &mut dyn FnMut(&str, &libc::stat) -> Res<()>,
    ) -> Res<()> {
        for name in names(dir)? {
            let label = std::str::from_utf8(name.to_bytes()).map_err(|_| E::InvalidPath)?;
            if label.starts_with(super::TEMP_PREFIX) || label == super::ENCLAVE_LOCK_FILE_NAME {
                continue;
            }
            let st = stat_fd(dir, Some(&name))?.ok_or(E::NotFound)?;
            let rel = if prefix.is_empty() {
                label.to_string()
            } else {
                format!("{prefix}/{label}")
            };
            let kind = st.st_mode & libc::S_IFMT;
            if kind == libc::S_IFDIR {
                if depth >= super::MAX_ENCLAVE_DIR_DEPTH {
                    return Err(E::LimitExceeded("read exceeds directory depth".into()));
                }
                let child = open_dir(dir, &name)?;
                walk(child.as_raw_fd(), depth + 1, &rel, f)?;
            } else if kind == libc::S_IFREG {
                f(&rel, &st)?;
            } else if kind != libc::S_IFLNK {
                return Err(E::UnsafeSlot("special file in slot"));
            }
        }
        Ok(())
    }
    fn clear_errno() {
        // SAFETY: the pointer is this thread's errno cell.
        #[cfg(target_os = "linux")]
        unsafe {
            *libc::__errno_location() = 0;
        }
        #[cfg(target_os = "macos")]
        unsafe {
            *libc::__error() = 0;
        }
    }
    #[cfg(test)]
    thread_local! {
        static LAST_CIPHER: std::cell::Cell<Option<(usize, usize, usize)>> =
            const { std::cell::Cell::new(None) };
    }
    fn open_at(at: RawFd, name: &CStr, fl: libc::c_int) -> Res<OwnedFd> {
        // SAFETY: `at` is `AT_FDCWD` or a valid dir fd; `name` is NUL-terminated; no `O_CREAT`.
        let fd = unsafe { libc::openat(at, name.as_ptr(), fl) };
        if fd < 0 {
            return Err(match io::Error::last_os_error().raw_os_error() {
                Some(libc::ENOENT) => E::NotFound,
                Some(libc::ELOOP | libc::ENOTDIR) => E::UnsafeSlot("symlink or non-dir"),
                _ => os("openat"),
            });
        }
        // SAFETY: `fd` is newly opened and owned exclusively here.
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }
    fn open_dir(at: RawFd, name: &CStr) -> Res<OwnedFd> {
        let fl = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        let fd = open_at(at, name, fl)?;
        let st = stat_fd(fd.as_raw_fd(), None)?.ok_or(E::NotFound)?;
        // SAFETY: `geteuid` takes no pointers and is always safe to call.
        let ok = (st.st_mode & libc::S_IFMT) == libc::S_IFDIR
            && st.st_uid == unsafe { libc::geteuid() }
            && (st.st_mode & 0o777) == 0o700;
        ok.then_some(fd)
            .ok_or(E::UnsafeSlot("directory must be owned 0700"))
    }
    fn parent_of(root: &OwnedFd, path: &Rel, mk: bool) -> Res<Option<(Option<OwnedFd>, CString)>> {
        let mut segs = path.as_str().split('/');
        let mut name = cstr(segs.next().ok_or(E::InvalidPath)?.as_bytes())?;
        let mut cur = None;
        for next in segs {
            let base = cur.as_ref().unwrap_or(root).as_raw_fd();
            if mk {
                // SAFETY: `base` is a valid dir fd and `name` is NUL-terminated.
                if unsafe { libc::mkdirat(base, name.as_ptr(), 0o700) } == 0 {
                    fsync_fd(base)?;
                } else if io::Error::last_os_error().kind() != io::ErrorKind::AlreadyExists {
                    return Err(os("mkdirat"));
                }
            }
            match open_dir(base, &name) {
                Ok(d) => cur = Some(d),
                Err(E::NotFound) if !mk => return Ok(None),
                Err(e) => return Err(e),
            }
            name = cstr(next.as_bytes())?;
        }
        Ok(Some((cur, name)))
    }
    fn reg_size(st: &libc::stat) -> Res<u64> {
        // SAFETY: `geteuid` takes no pointers and is always safe to call.
        let uid = unsafe { libc::geteuid() };
        let ok = (st.st_mode & libc::S_IFMT) == libc::S_IFREG && st.st_uid == uid;
        ok.then(|| u64::try_from(st.st_size).unwrap_or(0))
            .ok_or(E::UnsafeSlot("non-regular or foreign file"))
    }
    fn stat_fd(fd: RawFd, name: Option<&CStr>) -> Res<Option<libc::stat>> {
        // SAFETY: `libc::stat` is POD; `fd` is valid and `name` (if any) is NUL-terminated.
        let mut s: libc::stat = unsafe { std::mem::zeroed() };
        let rc = match name {
            Some(n) => unsafe { libc::fstatat(fd, n.as_ptr(), &mut s, libc::AT_SYMLINK_NOFOLLOW) },
            None => unsafe { libc::fstat(fd, &mut s) },
        };
        if rc == 0 {
            return Ok(Some(s));
        }
        (io::Error::last_os_error().kind() == io::ErrorKind::NotFound)
            .then_some(None)
            .ok_or_else(|| os("stat"))
    }
    fn fsync_fd(fd: RawFd) -> Res<()> {
        // SAFETY: `fd` is a valid open descriptor.
        while unsafe { libc::fsync(fd) } != 0 {
            if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                return Err(os("fsync"));
            }
        }
        Ok(())
    }
    fn cstr(bytes: &[u8]) -> Res<CString> {
        CString::new(bytes).map_err(|_| E::InvalidPath)
    }
    fn os(op: &'static str) -> E {
        E::OsCallFailed(op, io::Error::last_os_error().to_string())
    }

    #[cfg(test)]
    mod tests {
        use std::fs;
        use std::os::unix::fs::{symlink, PermissionsExt as _};
        use std::path::PathBuf;

        use super::*;

        fn guard() -> std::sync::MutexGuard<'static, ()> {
            crate::enclave::key::enclave_key_test_guard()
        }
        fn open_slot(root: &Path, name: &str) -> (PathBuf, EnclaveStore) {
            let p = root.join(name);
            fs::create_dir(&p).unwrap();
            fs::set_permissions(&p, fs::Permissions::from_mode(0o700)).unwrap();
            (
                p.clone(),
                EnclaveStore::open(Id::parse(name).unwrap(), &p).unwrap(),
            )
        }
        fn rp(s: &str) -> Rel {
            Rel::parse(s).unwrap()
        }
        #[test]
        fn disk_contains_no_plaintext_bytes() {
            fn assert_send_sync<T: Send + Sync>() {}
            assert_send_sync::<EnclaveStore>();
            let _g = guard();
            let tmp = tempfile::tempdir().unwrap();
            let (slot, store) = open_slot(tmp.path(), "enc-a");
            let (key, sentinel) = (
                Key::generate().unwrap(),
                b"SECRET-ENCLAVE-SENTINEL-9f3a7c21",
            );
            let (nested, empty) = (rp("nested/dir/secret.txt"), rp("empty.bin"));
            store.write_file(&key, &nested, sentinel).unwrap();
            store.write_file(&key, &empty, b"").unwrap();
            let first = fs::read(slot.join("nested/dir/secret.txt")).unwrap();
            store.write_file(&key, &nested, sentinel).unwrap();
            assert_ne!(first, fs::read(slot.join("nested/dir/secret.txt")).unwrap());
            let (mut dirs, mut count) = (vec![slot], 0usize);
            while let Some(d) = dirs.pop() {
                for p in fs::read_dir(d).unwrap().map(|e| e.unwrap().path()) {
                    if p.is_dir() {
                        dirs.push(p);
                        continue;
                    }
                    count += 1;
                    let raw = fs::read(&p).unwrap();
                    assert!(!raw.windows(sentinel.len()).any(|w| w == sentinel));
                }
            }
            assert_eq!(count, 2);
            assert_eq!(&*store.read_file(&key, &nested).unwrap(), sentinel);
            assert!(store.read_file(&key, &empty).unwrap().is_empty());
        }
        #[test]
        fn ciphertext_transplanted_to_other_path_or_enclave_fails_closed() {
            let _g = guard();
            let tmp = tempfile::tempdir().unwrap();
            let (sa, a) = open_slot(tmp.path(), "enc-a");
            let (sb, b) = open_slot(tmp.path(), "enc-b");
            let (ka, kb) = (Key::generate().unwrap(), Key::generate().unwrap());
            let (pa, pb) = (rp("a.txt"), rp("b.txt"));
            a.write_file(&ka, &pa, b"top-secret").unwrap();
            fs::copy(sa.join("a.txt"), sa.join("b.txt")).unwrap();
            fs::copy(sa.join("a.txt"), sb.join("a.txt")).unwrap();
            for r in [
                a.read_file(&ka, &pb),
                b.read_file(&ka, &pa),
                b.read_file(&kb, &pa),
                a.read_file(&kb, &pa),
            ] {
                assert_eq!(r.unwrap_err(), E::AuthenticationFailed);
            }
        }
        #[test]
        fn symlink_inside_slot_is_refused() {
            let _g = guard();
            let tmp = tempfile::tempdir().unwrap();
            let (slot, store) = open_slot(tmp.path(), "enc-sym");
            let (out_dir, key) = (tmp.path().join("outside"), Key::generate().unwrap());
            fs::create_dir(&out_dir).unwrap();
            let out_file = out_dir.join("target.txt");
            fs::write(&out_file, b"outside-original").unwrap();
            symlink(&out_file, slot.join("evil.txt")).unwrap();
            symlink(&out_dir, slot.join("evil-dir")).unwrap();
            for p in [rp("evil.txt"), rp("evil-dir/target.txt")] {
                assert!(matches!(store.read_file(&key, &p), Err(E::UnsafeSlot(_))));
                assert!(matches!(
                    store.write_file(&key, &p, b"x"),
                    Err(E::UnsafeSlot(_))
                ));
                assert!(matches!(store.remove_file(&p), Err(E::UnsafeSlot(_))));
            }
            assert!(store.list_files().unwrap().is_empty());
            assert_eq!(fs::read(&out_file).unwrap(), b"outside-original");
        }
        #[test]
        fn limits_slot_mode_and_free_space_fail_closed() {
            let _g = guard();
            let tmp = tempfile::tempdir().unwrap();
            let loose = tmp.path().join("loose");
            fs::create_dir(&loose).unwrap();
            fs::set_permissions(&loose, fs::Permissions::from_mode(0o755)).unwrap();
            let open_err = EnclaveStore::open(Id::parse("loose").unwrap(), &loose).unwrap_err();
            assert!(matches!(open_err, E::UnsafeSlot(_)));
            let (slot, store) = open_slot(tmp.path(), "enc-lim");
            let (key, p) = (Key::generate().unwrap(), rp("f.bin"));
            let huge = vec![0u8; super::MAX_ENCLAVE_FILE_BYTES + 1];
            assert!(matches!(
                store.write_file(&key, &p, &huge),
                Err(E::LimitExceeded(_))
            ));
            let reserve = u128::from(elastos_common::FREE_SPACE_RESERVE_BYTES);
            let err = store
                .write_at(&key, &p, b"data", Some(reserve))
                .unwrap_err();
            assert!(err.to_string().contains("not enough free space"));
            store
                .seq
                .store(super::MAX_ENCLAVE_WRITES, Ordering::Relaxed);
            assert!(matches!(
                store.write_file(&key, &p, b"data"),
                Err(E::LimitExceeded(_))
            ));
            assert_eq!(fs::read_dir(&slot).unwrap().count(), 0);
        }
        #[test]
        fn quotas_list_remove_and_locked_cipher_schedule() {
            let _g = guard();
            let tmp = tempfile::tempdir().unwrap();
            let (_slot, mut store) = open_slot(tmp.path(), "enc-q");
            assert_eq!(
                (store.file_cap, store.byte_cap),
                (MAX_ENCLAVE_FILES, MAX_ENCLAVE_TOTAL_BYTES)
            );
            let key = Key::generate().unwrap();
            let (one, two) = (rp("n/a.txt"), rp("b.txt"));
            store.write_file(&key, &one, b"aaa").unwrap();
            let (at, base, span) = LAST_CIPHER.with(|cell| cell.take()).expect("cipher");
            assert!(at >= base && at + std::mem::size_of::<Aes256Gcm>() <= base + span);
            store.write_file(&key, &two, b"bbb").unwrap();
            assert_eq!(store.list_files().unwrap(), vec![two.clone(), one.clone()]);
            store.remove_file(&one).unwrap();
            assert!(matches!(store.read_file(&key, &one), Err(E::NotFound)));
            store.file_cap = 1;
            assert!(store
                .write_file(&key, &one, b"z")
                .unwrap_err()
                .to_string()
                .contains("file count"));
            store.byte_cap = 1;
            assert!(store
                .write_file(&key, &two, b"bigger")
                .unwrap_err()
                .to_string()
                .contains("total bytes"));
            assert_eq!(&*store.read_file(&key, &two).unwrap(), b"bbb");
        }
    }
}

#[cfg(any(
    elastos_unsupported_os_check,
    not(any(target_os = "linux", target_os = "macos"))
))]
mod imp {
    use std::fmt;
    use std::path::Path;
    use zeroize::Zeroizing;

    use super::EnclaveRelPath as Rel;
    use crate::enclave::{EnclaveError as E, EnclaveId as Id, EnclaveKey as Key};

    enum Never {}
    pub struct EnclaveStore(Never);
    impl EnclaveStore {
        pub fn open(_id: Id, _slot_dir: &Path) -> Result<Self, E> {
            Err(E::UnsupportedPlatform)
        }
        pub fn write_file(&self, _k: &Key, _p: &Rel, _pt: &[u8]) -> Result<(), E> {
            match self.0 {}
        }
        pub fn read_file(&self, _k: &Key, _p: &Rel) -> Result<Zeroizing<Vec<u8>>, E> {
            match self.0 {}
        }
        pub fn remove_file(&self, _p: &Rel) -> Result<(), E> {
            match self.0 {}
        }
        pub fn list_files(&self) -> Result<Vec<Rel>, E> {
            match self.0 {}
        }
    }
    impl fmt::Debug for EnclaveStore {
        fn fmt(&self, _f: &mut fmt::Formatter<'_>) -> fmt::Result {
            match self.0 {}
        }
    }
    #[cfg(test)]
    #[test]
    fn unsupported_platform_refuses_store_open() {
        let err = EnclaveStore::open(Id::parse("enc-u").unwrap(), Path::new("x")).unwrap_err();
        assert_eq!(err, E::UnsupportedPlatform);
        assert!(err.to_string().contains("unsupported OS"));
    }
}

#[cfg(test)]
#[test]
fn rel_path_accepts_valid_and_refuses_unsafe_inputs() {
    let ok = "a/b/c/d/e/f/g/h/file.bin";
    assert_eq!(EnclaveRelPath::parse(ok).unwrap().as_str(), ok);
    let long = "a".repeat(MAX_ENCLAVE_PATH_BYTES + 1);
    let bad = "|/abs|dir/|a//b|.|..|a/../b|a\\b|a\0b|.enclave-live.lock|sub/.enclave-live.lock|.tmp-a|sub/.tmp-1|a/b/c/d/e/f/g/h/i/file.bin";
    for s in bad.split('|').chain([long.as_str()]) {
        assert_eq!(EnclaveRelPath::parse(s), Err(EnclaveError::InvalidPath));
    }
}
