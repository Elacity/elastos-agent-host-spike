//! Ciphertext-only, descriptor-pinned enclave file store (AES-256-GCM + `O_NOFOLLOW`).

use super::EnclaveError;

pub const ENCLAVE_LOCK_FILE_NAME: &str = ".enclave-live.lock";
pub const MAX_ENCLAVE_DIR_DEPTH: usize = 8;
pub const MAX_ENCLAVE_PATH_BYTES: usize = 512;
pub const MAX_ENCLAVE_FILE_BYTES: usize = 16 * 1024 * 1024;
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
    use aes_gcm::{Aes256Gcm, KeyInit as _, Nonce};
    use elastos_common::require_free_space;
    use zeroize::Zeroizing;

    use super::{EnclaveRelPath as Rel, MAX_ENCLAVE_FILE_BYTES, MAX_ENCLAVE_WRITES};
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
            })
        }
        pub fn write_file(&self, key: &Key, path: &Rel, pt: &[u8]) -> Res<()> {
            self.write_at(key, path, pt, None)
        }
        fn write_at(&self, key: &Key, path: &Rel, pt: &[u8], avail: Option<u128>) -> Res<()> {
            if pt.len() > MAX_ENCLAVE_FILE_BYTES {
                return Err(E::LimitExceeded("file exceeds max size".into()));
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
            let ct = aead(&self.id, key, path, &nonce, pt, true)?;
            let env = [MAGIC.as_slice(), &[1u8][..], &nonce[..], ct.as_slice()].concat();
            let (p, lf) = parent_of(&self.fd, path, true)?.ok_or(E::NotFound)?;
            let dir = p.as_ref().unwrap_or(&self.fd).as_raw_fd();
            if let Some(st) = stat_fd(dir, Some(&lf))? {
                reg_size(&st)?;
            }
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
                .ok_or_else(|| E::LimitExceeded("file exceeds max size".into()))?;
            let mut raw = Vec::with_capacity(sz);
            File::from(fd)
                .take((MAX_ENV + 1) as u64)
                .read_to_end(&mut raw)
                .map_err(|e| E::OsCallFailed("read", e.to_string()))?;
            if raw.len() > MAX_ENV {
                return Err(E::LimitExceeded("file exceeds max size".into()));
            }
            if raw.len() < HDR + TAG || raw[..8] != MAGIC || raw[8] != 1 {
                return Err(E::AuthenticationFailed);
            }
            let pt = aead(&self.id, key, path, &raw[9..HDR], &raw[HDR..], false)?;
            Ok(Zeroizing::new(pt))
        }
    }
    impl fmt::Debug for EnclaveStore {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("EnclaveStore")
                .field("id", &self.id)
                .finish_non_exhaustive()
        }
    }

    fn aead(eid: &Id, key: &Key, path: &Rel, nonce: &[u8], msg: &[u8], e: bool) -> Res<Vec<u8>> {
        let (kid, rel) = (key.key_id(), path.as_str());
        let aad = format!("elastos.enclave.file.v1\0{eid}\0{kid}\0{rel}");
        let p = Payload {
            msg,
            aad: aad.as_bytes(),
        };
        key.with_key_bytes(|k| {
            let c = Aes256Gcm::new_from_slice(k).map_err(|_| E::AuthenticationFailed)?;
            let n = Nonce::from_slice(nonce);
            let out = if e { c.encrypt(n, p) } else { c.decrypt(n, p) };
            out.map_err(|_| E::AuthenticationFailed)
        })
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
            }
            assert_eq!(fs::read(&out_file).unwrap(), b"outside-original");
        }
        #[test]
        fn limits_slot_mode_and_free_space_fail_closed() {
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
