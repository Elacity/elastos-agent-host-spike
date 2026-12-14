//! Ciphertext-only, descriptor-pinned enclave file store (AES-256-GCM + `O_NOFOLLOW`).
use super::{EnclaveError as E, EnclaveId, EnclaveKey as Key};
use EnclaveRelPath as Rel;
pub const ENCLAVE_LOCK_FILE_NAME: &str = ".enclave-live.lock";
pub const MAX_ENCLAVE_DIR_DEPTH: usize = 8;
pub const MAX_ENCLAVE_PATH_BYTES: usize = 512;
pub const MAX_ENCLAVE_FILE_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_ENCLAVE_TOTAL_BYTES: u64 = 256 * 1024 * 1024;
pub const MAX_ENCLAVE_FILES: usize = 4096;
pub const MAX_ENCLAVE_WRITES: u64 = 1 << 32;
const TEMP_PREFIX: &str = ".tmp-";
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EnclaveRelPath(String);
impl EnclaveRelPath {
    pub fn parse(raw: &str) -> Result<Self, E> {
        let ok = (1..=MAX_ENCLAVE_PATH_BYTES).contains(&raw.len())
            && !raw.chars().any(|c| c == '\\' || c.is_control())
            && raw.split('/').enumerate().all(|(i, s)| {
                i <= MAX_ENCLAVE_DIR_DEPTH
                    && (1..=255).contains(&s.len())
                    && !matches!(s, "." | "..")
                    && !s.eq_ignore_ascii_case(ENCLAVE_LOCK_FILE_NAME)
                    && !s.to_ascii_lowercase().starts_with(TEMP_PREFIX)
            });
        ok.then(|| Self(raw.to_string())).ok_or(E::InvalidPath)
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
pub use imp::EnclaveStore;
use std::path::Path;
use zeroize::Zeroizing;
type Res<T> = Result<T, E>;
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "linux", target_os = "macos")
))]
mod imp {
    use super::*;
    use aes_gcm::aead::{Aead, Payload};
    use nix::errno::Errno;
    use nix::fcntl::{openat, renameat, AtFlags, OFlag as F, AT_FDCWD};
    use nix::sys::stat::{fstat, fstatat, mkdirat, FileStat, Mode};
    use nix::unistd::{fsync, geteuid, unlinkat, UnlinkatFlags::NoRemoveDir};
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    use std::{fs::File, io::Read, io::Write, os::fd::OwnedFd};
    use E::{AuthenticationFailed as Auth, LimitExceeded as Limit};
    const MAGIC: &[u8; 9] = b"ELENCF01\x01";
    const HEADER: usize = MAGIC.len() + 12;
    const OVERHEAD: usize = HEADER + 16;
    const MAX_ENV: u64 = (MAX_ENCLAVE_FILE_BYTES + OVERHEAD) as u64;
    const SAFE: F = F::O_NOFOLLOW.union(F::O_CLOEXEC);
    type Files = std::collections::BTreeMap<Rel, u64>;
    impl From<Errno> for E {
        fn from(e: Errno) -> E {
            match e {
                Errno::ENOENT => E::NotFound,
                Errno::ELOOP | Errno::ENOTDIR => E::UnsafeSlot("invalid path component"),
                _ => E::OsCallFailed("slot access", e.to_string()),
            }
        }
    }
    fn io(e: std::io::Error) -> E {
        E::OsCallFailed("file access", e.to_string())
    }
    fn check(ok: bool, why: &'static str) -> Res<()> {
        ok.then_some(()).ok_or_else(|| Limit(why.into()))
    }
    fn directory(at: impl std::os::fd::AsFd, path: &Path) -> Res<OwnedFd> {
        let dir = openat(at, path, SAFE | F::O_DIRECTORY, Mode::empty())?;
        let s = fstat(&dir)?;
        let ok = s.st_uid == geteuid().as_raw() && s.st_mode & 0o7777 == 0o700;
        ok.then_some(dir)
            .ok_or(E::UnsafeSlot("require owner and 0700"))
    }
    fn size(s: FileStat) -> Res<u64> {
        let owned = s.st_uid == geteuid().as_raw() && s.st_nlink == 1;
        let file = s.st_mode & libc::S_IFMT == libc::S_IFREG;
        let len = (owned && file).then_some(s.st_size as u64);
        len.ok_or(E::UnsafeSlot("expected private regular file"))
    }
    fn walk(dir: &OwnedFd, prefix: &str, files: &mut Files) -> Res<()> {
        for entry in nix::dir::Dir::from_fd(directory(dir, ".".as_ref())?)? {
            let entry = entry?;
            let name = entry.file_name().to_str().map_err(|_| E::InvalidPath)?;
            if matches!(name, "." | ".." | ENCLAVE_LOCK_FILE_NAME) || name.starts_with(".tmp-") {
                continue;
            }
            let stat = fstatat(dir, name, AtFlags::AT_SYMLINK_NOFOLLOW)?;
            let path = Rel::parse(&format!("{prefix}{name}"))?;
            match stat.st_mode & libc::S_IFMT {
                libc::S_IFLNK => continue,
                libc::S_IFDIR => walk(&directory(dir, name.as_ref())?, &(path.0 + "/"), files)?,
                _ => {
                    files.insert(path, size(stat)?);
                }
            }
            check(files.len() <= MAX_ENCLAVE_FILES, "file count")?;
        }
        Ok(())
    }
    #[derive(Debug)]
    pub struct EnclaveStore {
        id: EnclaveId,
        fd: OwnedFd,
        nonce: ([u8; 4], AtomicU64),
        cap: (usize, u64),
    }
    impl EnclaveStore {
        pub fn open(id: EnclaveId, path: &Path) -> Res<Self> {
            let (fd, mut salt) = (directory(AT_FDCWD, path)?, [0; 4]);
            getrandom::getrandom(&mut salt).map_err(|e| E::OsCallFailed("salt", e.to_string()))?;
            let nonce = (salt, AtomicU64::new(0));
            let cap = (MAX_ENCLAVE_FILES, MAX_ENCLAVE_TOTAL_BYTES);
            Ok(Self { id, fd, nonce, cap })
        }
        fn parent<'a>(&self, path: &'a Rel, create: bool) -> Res<(OwnedFd, &'a str)> {
            let mut dir = directory(&self.fd, ".".as_ref())?;
            let mut parts = path.as_str().split('/');
            let leaf = parts.next_back().ok_or(E::InvalidPath)?;
            for name in parts {
                if create {
                    let _ = mkdirat(&dir, name, Mode::S_IRWXU);
                }
                dir = directory(&dir, name.as_ref())?;
            }
            Ok((dir, leaf))
        }
        pub fn list_files(&self) -> Res<Vec<Rel>> {
            let mut files = Files::new();
            walk(&self.fd, "", &mut files)?;
            Ok(files.into_keys().collect())
        }
        pub fn remove_file(&self, path: &Rel) -> Res<()> {
            let (dir, leaf) = self.parent(path, false)?;
            size(fstatat(&dir, leaf, AtFlags::AT_SYMLINK_NOFOLLOW)?)?;
            unlinkat(&dir, leaf, NoRemoveDir)?;
            Ok(fsync(dir)?)
        }
        fn aad(&self, key: &Key, path: &Rel) -> String {
            let (id, kid, name) = (&self.id, key.key_id(), path.as_str());
            format!("elastos.enclave.file.v1\0{id}\0{}\0{name}", kid.as_str())
        }
        pub fn read_file(&self, key: &Key, path: &Rel) -> Res<Zeroizing<Vec<u8>>> {
            let (dir, leaf) = self.parent(path, false)?;
            let fd = openat(dir, leaf, SAFE | F::O_NONBLOCK, Mode::empty())?;
            let len = size(fstat(&fd)?)?;
            check(len <= MAX_ENV, "file size")?;
            let mut raw = vec![0; len as usize];
            File::from(fd).read_exact(&mut raw).map_err(io)?;
            if raw.len() < OVERHEAD || !raw.starts_with(MAGIC) {
                return Err(Auth);
            }
            let aad = self.aad(key, path);
            let (msg, aad) = (&raw[HEADER..], aad.as_bytes());
            let nonce = aes_gcm::Nonce::from_slice(&raw[MAGIC.len()..HEADER]);
            let open = |c: &aes_gcm::Aes256Gcm| c.decrypt(nonce, Payload { msg, aad });
            key.with_cipher(open).map(Zeroizing::new).or(Err(Auth))
        }
        pub fn write_file(&self, key: &Key, path: &Rel, data: &[u8]) -> Res<()> {
            // Hold the quota check through publication, including across handles.
            static WRITES: std::sync::Mutex<()> = std::sync::Mutex::new(());
            let _guard = WRITES.lock().unwrap_or_else(|e| e.into_inner());
            let v = nix::sys::statvfs::fstatvfs(&self.fd)?;
            let free = u128::from(v.blocks_available()) * u128::from(v.fragment_size());
            self.write_at(key, path, data, free)
        }
        fn write_at(&self, key: &Key, path: &Rel, msg: &[u8], free: u128) -> Res<()> {
            check(msg.len() <= MAX_ENCLAVE_FILE_BYTES, "file size")?;
            let needed = (msg.len() + OVERHEAD) as u64;
            elastos_common::require_free_space(free, needed.into())
                .map_err(|e| Limit(e.to_string()))?;
            let mut files = Files::new();
            walk(&self.fd, "", &mut files)?;
            files.insert(path.clone(), needed);
            check(files.len() <= self.cap.0, "file count")?;
            let total = files.values().copied().fold(0, u64::saturating_add);
            check(total <= self.cap.1, "total bytes")?;
            let next = |n| (n < MAX_ENCLAVE_WRITES).then(|| n + 1);
            let seq = self.nonce.1.fetch_update(Relaxed, Relaxed, next);
            let seq = seq.map_err(|_| Limit("write count".into()))?;
            let nonce = [&self.nonce.0[..], &seq.to_be_bytes()].concat();
            let aad = self.aad(key, path);
            let (n, aad) = (nonce.as_slice().into(), aad.as_bytes());
            let seal = |c: &aes_gcm::Aes256Gcm| c.encrypt(n, Payload { msg, aad });
            let ct = key.with_cipher(seal).or(Err(Auth))?;
            let (dir, leaf) = self.parent(path, true)?;
            match fstatat(&dir, leaf, AtFlags::AT_SYMLINK_NOFOLLOW) {
                Ok(s) => size(s)?,
                Err(Errno::ENOENT) => 0,
                Err(e) => return Err(e.into()),
            };
            let tmp: &str = &format!("{TEMP_PREFIX}{}", hex::encode(&nonce));
            let flags = SAFE | F::O_WRONLY | F::O_CREAT | F::O_EXCL;
            let mode = Mode::S_IRUSR | Mode::S_IWUSR;
            let mut f = File::from(openat(&dir, tmp, flags, mode)?);
            let env = [&MAGIC[..], &nonce, &ct].concat();
            let write = f.write_all(&env).and_then(|_| f.sync_all()).map_err(io);
            let result = write.and_then(|_| Ok(renameat(&dir, tmp, &dir, leaf)?));
            result.inspect_err(|_| {
                let _ = unlinkat(&dir, tmp, NoRemoveDir);
            })?;
            Ok(fsync(dir)?)
        }
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::enclave::key::imp::{tests::KEY_TEST_LOCK, CIPHER};
        use std::fs;
        use std::os::unix::fs::{symlink, DirBuilderExt, PermissionsExt};
        const SIZE: usize = size_of::<aes_gcm::Aes256Gcm>();
        fn slot(dir: &Path, name: &str) -> anyhow::Result<EnclaveStore> {
            let path = dir.join(name);
            fs::DirBuilder::new().mode(0o700).create(&path)?;
            Ok(EnclaveStore::open(EnclaveId::parse(name)?, &path)?)
        }
        macro_rules! slot_test {
            ($test:ident |$root:ident, $store:pat_param, $key:ident, $path:ident| $body:block) => {
                #[test]
                fn $test() -> anyhow::Result<()> {
                    let _guard = KEY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
                    let temp = tempfile::tempdir()?;
                    let $root = temp.path();
                    let $store = slot($root, "a")?;
                    let ($key, $path) = (Key::generate()?, Rel::parse("x")?);
                    $body
                    Ok(())
                }
            };
        }
        slot_test! { disk_contains_no_plaintext_bytes |root, s, k, p| {
            fn send_sync<T: Send + Sync>(_: &T) {} send_sync(&s);
            let (a, msg) = (Rel::parse("n/d/a")?, b"SECRET-ENCLAVE-SENTINEL-9f3a7c21");
            for (path, bytes) in [(&p, &b""[..]), (&a, msg)] { s.write_file(&k, path, bytes)?; }
            let first = fs::read(root.join("a/n/d/a"))?;
            s.write_file(&k, &a, msg)?;
            assert_ne!(first, fs::read(root.join("a/n/d/a"))?);
            for (dir, count) in [("a", 2), ("a/n", 1), ("a/n/d", 1)] {
                assert_eq!(fs::read_dir(root.join(dir))?.count(), count);
            }
            for file in ["a/x", "a/n/d/a"] {
                assert!(!fs::read(root.join(file))?.windows(msg.len()).any(|w| w == msg));
            }
            assert_eq!(&*s.read_file(&k, &a)?, msg);
            assert!(s.read_file(&k, &p)?.is_empty());
        }}
        slot_test! { ciphertext_transplanted_to_other_path_or_enclave_fails_closed |root, a, k, p| {
            let (b, other, y) = (slot(root, "b")?, Key::generate()?, Rel::parse("y")?);
            a.write_file(&k, &p, b"secret")?;
            for to in ["a/y", "b/x"] { fs::copy(root.join("a/x"), root.join(to))?; }
            for r in [a.read_file(&k, &y), b.read_file(&k, &p), b.read_file(&other, &p), a.read_file(&other, &p)] {
                assert_eq!(r.unwrap_err(), E::AuthenticationFailed);
            }
        }}
        slot_test! { symlink_inside_slot_is_refused |root, s, k, p| {
            let out = root.join("outside"); fs::write(&out, b"original")?;
            symlink(&out, root.join("a/x"))?; symlink(root, root.join("a/link"))?;
            for path in [p, Rel::parse("link/outside")?] {
                assert!(matches!(s.read_file(&k, &path), Err(E::UnsafeSlot(_))));
                assert!(matches!(s.write_file(&k, &path, b"x"), Err(E::UnsafeSlot(_))));
                assert!(matches!(s.remove_file(&path), Err(E::UnsafeSlot(_))));
            }
            assert!(s.list_files()?.is_empty());
            assert_eq!(fs::read(out)?, b"original");
        }}
        slot_test! { limits_slot_mode_and_free_space_fail_closed |root, s, k, p| {
            let free = elastos_common::FREE_SPACE_RESERVE_BYTES.into();
            assert!(s.write_at(&k, &p, b"x", free).unwrap_err().to_string().contains("not enough free space"));
            assert_eq!(s.write_file(&k, &p, &vec![0; MAX_ENCLAVE_FILE_BYTES + 1]), Err(Limit("file size".into())));
            s.nonce.1.store(MAX_ENCLAVE_WRITES, Relaxed);
            assert_eq!(s.write_file(&k, &p, b"a"), Err(Limit("write count".into())));
            let dir = root.join("a"); assert_eq!(fs::read_dir(&dir)?.count(), 0);
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o755))?;
            assert!(matches!(EnclaveStore::open(s.id, &dir), Err(E::UnsafeSlot(_))));
        }}
        slot_test! { quotas_list_remove_and_locked_cipher_schedule |_root, mut s, k, p| {
            let a = Rel::parse("z/a")?;
            assert_eq!(s.cap, (MAX_ENCLAVE_FILES, MAX_ENCLAVE_TOTAL_BYTES));
            s.write_file(&k, &a, b"aaa")?;
            let (src, base, at) = CIPHER.with(|c| c.take());
            assert!(src == base && at > base && at.wrapping_add(SIZE) == base.wrapping_add(k.locked_bytes()));
            s.write_file(&k, &p, b"bbb")?;
            assert_eq!(s.list_files()?, [p.clone(), a.clone()]);
            s.remove_file(&a)?;
            assert_eq!(s.read_file(&k, &a).unwrap_err(), E::NotFound);
            s.cap.0 = 1; assert_eq!(s.write_file(&k, &a, b"z"), Err(Limit("file count".into())));
            s.cap.1 = 1; assert_eq!(s.write_file(&k, &p, b"more"), Err(Limit("total bytes".into())));
            assert_eq!(&*s.read_file(&k, &p)?, b"bbb");
        }}
        slot_test! { cipher_slot_is_wiped_when_use_unwinds |_root, s, k, p| {
            assert!(std::panic::catch_unwind(|| k.with_cipher(|_| panic!("in use"))).is_err());
            let at = CIPHER.with(|c| c.take().2);
            assert!(!at.is_null());
            // SAFETY: the key is live and unshared. SlotWipe wrote every byte including padding.
            assert!(unsafe { std::slice::from_raw_parts(at, SIZE) } == [0; SIZE]);
            s.write_file(&k, &p, b"after")?; assert_eq!(&*s.read_file(&k, &p)?, b"after");
        }}
    }
}
#[cfg(any(
    elastos_unsupported_os_check,
    not(any(target_os = "linux", target_os = "macos"))
))]
mod imp {
    use super::*;
    #[derive(Debug)]
    pub struct EnclaveStore(std::convert::Infallible);
    impl EnclaveStore {
        pub fn open(_id: EnclaveId, _slot_dir: &Path) -> Res<Self> {
            Err(E::UnsupportedPlatform)
        }
        pub fn write_file(&self, _k: &Key, _p: &Rel, _pt: &[u8]) -> Res<()> {
            match self.0 {}
        }
        pub fn read_file(&self, _k: &Key, _p: &Rel) -> Res<Zeroizing<Vec<u8>>> {
            match self.0 {}
        }
        pub fn remove_file(&self, _p: &Rel) -> Res<()> {
            match self.0 {}
        }
        pub fn list_files(&self) -> Res<Vec<Rel>> {
            match self.0 {}
        }
    }
    #[test]
    fn unsupported_platform_refuses_store_open() {
        let err = EnclaveStore::open(EnclaveId::parse("x").unwrap(), Path::new("x")).unwrap_err();
        assert_eq!(err, E::UnsupportedPlatform);
        assert!(err.to_string().contains("unsupported OS"));
    }
}
#[test]
fn rel_path_accepts_valid_and_refuses_unsafe_inputs() {
    let ok = "a/b/c/d/e/f/g/h/file.bin";
    assert_eq!(EnclaveRelPath::parse(ok).unwrap().as_str(), ok);
    let long = "a".repeat(MAX_ENCLAVE_PATH_BYTES + 1);
    let bad = "|/abs|dir/|a//b|.|..|a/../b|a\\b|a\0b|.enclave-live.lock|sub/.enclave-live.lock|.tmp-a|sub/.tmp-1|a/b/c/d/e/f/g/h/i/file.bin";
    for s in bad.split('|').chain([long.as_str()]) {
        assert_eq!(EnclaveRelPath::parse(s), Err(E::InvalidPath));
    }
}
