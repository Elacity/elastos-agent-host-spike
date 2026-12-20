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
    any(target_arch = "x86_64", target_arch = "aarch64"),
    any(target_os = "linux", target_os = "macos")
))]
mod imp {
    use super::*;
    use aes_gcm::aead::{Aead, Payload};
    use nix::errno::Errno;
    use nix::fcntl::{openat, renameat, AtFlags, OFlag as F, AT_FDCWD};
    use nix::sys::stat::{fstat, fstatat, mkdirat, FileStat, Mode};
    use nix::unistd::{
        fsync, geteuid, unlinkat,
        UnlinkatFlags::{NoRemoveDir, RemoveDir},
    };
    use std::collections::BTreeMap;
    use std::sync::atomic::Ordering::Relaxed;
    use std::sync::{Arc, Mutex, Weak};
    use std::{fs::File, io::Read, io::Write, os::fd::OwnedFd};
    use E::{AuthenticationFailed as Auth, LimitExceeded as Limit};
    const MAGIC: &[u8; 9] = b"ELENCF01\x01";
    const HEADER: usize = MAGIC.len() + 12;
    const OVERHEAD: usize = HEADER + 16;
    const MAX_ENV: u64 = (MAX_ENCLAVE_FILE_BYTES + OVERHEAD) as u64;
    const SAFE: F = F::O_NOFOLLOW.union(F::O_CLOEXEC);
    // Include hidden temporary files and directory metadata in peak usage.
    const DIR_BYTES: u64 = 4096;
    type Files = BTreeMap<String, u64>;
    type SlotId = (libc::dev_t, libc::ino_t);
    fn slot_lock(fd: &OwnedFd) -> Res<Arc<Mutex<()>>> {
        // Only open touches the registry. Handles pin the directory and its lock together.
        static LOCKS: Mutex<BTreeMap<SlotId, Weak<Mutex<()>>>> = Mutex::new(BTreeMap::new());
        let stat = fstat(fd)?;
        let mut locks = LOCKS.lock().unwrap_or_else(|e| e.into_inner());
        locks.retain(|_, lock| lock.strong_count() != 0);
        let entry = locks.entry((stat.st_dev, stat.st_ino)).or_default();
        let lock = entry.upgrade().unwrap_or_default();
        *entry = Arc::downgrade(&lock);
        Ok(lock)
    }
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
            // The live lock belongs at the slot root. A nested copy is ordinary usage.
            let root_lock = prefix.is_empty() && name == ENCLAVE_LOCK_FILE_NAME;
            if matches!(name, "." | "..") || root_lock {
                continue;
            }
            let stat = fstatat(dir, name, AtFlags::AT_SYMLINK_NOFOLLOW)?;
            let path = format!("{prefix}{name}");
            let kind = stat.st_mode & libc::S_IFMT;
            // Temps and a nested lock are not rel paths. Count them; do not list them.
            let quota_only = kind != libc::S_IFDIR
                && (name.starts_with(TEMP_PREFIX) || name == ENCLAVE_LOCK_FILE_NAME);
            if !quota_only {
                Rel::parse(&path)?;
            }
            match kind {
                libc::S_IFLNK => continue,
                libc::S_IFDIR => {
                    let sub = path + "/";
                    files.insert(sub.clone(), DIR_BYTES.max(stat.st_size as u64));
                    walk(&directory(dir, name.as_ref())?, &sub, files)?;
                }
                _ => {
                    files.insert(path, size(stat)?);
                }
            }
            check(files.len() <= MAX_ENCLAVE_FILES, "file count")?;
        }
        Ok(())
    }
    fn reject_case_alias(parent: &OwnedFd, name: &str) -> Res<()> {
        match fstatat(parent, name, AtFlags::AT_SYMLINK_NOFOLLOW) {
            Err(Errno::ENOENT) => return Ok(()),
            Err(e) => return Err(e.into()),
            Ok(_) => {}
        }
        for entry in nix::dir::Dir::from_fd(directory(parent, ".".as_ref())?)? {
            if entry?.file_name().to_str() == Ok(name) {
                return Ok(());
            }
        }
        Err(E::InvalidPath)
    }
    #[derive(Debug)]
    pub struct EnclaveStore {
        id: EnclaveId,
        fd: OwnedFd,
        lock: Arc<Mutex<()>>,
        salt: [u8; 4],
        cap: (usize, u64),
    }
    impl EnclaveStore {
        pub fn open(id: EnclaveId, path: &Path) -> Res<Self> {
            let (fd, mut salt) = (directory(AT_FDCWD, path)?, [0; 4]);
            getrandom::getrandom(&mut salt).map_err(|e| E::OsCallFailed("salt", e.to_string()))?;
            let cap = (MAX_ENCLAVE_FILES, MAX_ENCLAVE_TOTAL_BYTES);
            let lock = slot_lock(&fd)?;
            Ok(Self {
                id,
                fd,
                lock,
                salt,
                cap,
            })
        }
        fn lock_slot(&self) -> std::sync::MutexGuard<'_, ()> {
            self.lock.lock().unwrap_or_else(|e| e.into_inner())
        }
        fn parent<'a>(
            &self,
            path: &'a Rel,
            create: bool,
            mut visit: impl FnMut(OwnedFd, &'a str),
        ) -> Res<(OwnedFd, &'a str)> {
            let mut dir = directory(&self.fd, ".".as_ref())?;
            let mut parts = path.as_str().split('/');
            let leaf = parts.next_back().ok_or(E::InvalidPath)?;
            for name in parts {
                if create {
                    match mkdirat(&dir, name, Mode::S_IRWXU) {
                        Ok(()) | Err(Errno::EEXIST) => (),
                        Err(e) => return Err(E::OsCallFailed("mkdirat", e.to_string())),
                    }
                }
                let next = directory(&dir, name.as_ref())?;
                reject_case_alias(&dir, name)?;
                visit(dir, name);
                dir = next;
            }
            reject_case_alias(&dir, leaf)?;
            Ok((dir, leaf))
        }
        fn ensure_spelling(&self, path: &Rel) -> Res<()> {
            let mut dir = directory(&self.fd, ".".as_ref())?;
            let mut parts = path.as_str().split('/').peekable();
            while let Some(name) = parts.next() {
                reject_case_alias(&dir, name)?;
                if parts.peek().is_none() {
                    return Ok(());
                }
                match directory(&dir, name.as_ref()) {
                    Ok(next) => dir = next,
                    Err(E::NotFound) => return Ok(()),
                    Err(e) => return Err(e),
                }
            }
            Ok(())
        }
        pub fn list_files(&self) -> Res<Vec<Rel>> {
            let _guard = self.lock_slot();
            let mut files = Files::new();
            walk(&self.fd, "", &mut files)?;
            Ok(files
                .into_keys()
                .filter_map(|p| Rel::parse(&p).ok())
                .collect())
        }
        pub fn remove_file(&self, path: &Rel) -> Res<()> {
            let _guard = self.lock_slot();
            let mut ancestors = Vec::new();
            let (dir, leaf) = self.parent(path, false, |dir, name| ancestors.push((dir, name)))?;
            size(fstatat(&dir, leaf, AtFlags::AT_SYMLINK_NOFOLLOW)?)?;
            unlinkat(&dir, leaf, NoRemoveDir)?;
            fsync(dir)?;
            // Reclaim both quota charges. The kernel checks emptiness at removal.
            for (parent, name) in ancestors.into_iter().rev() {
                match unlinkat(&parent, name, RemoveDir) {
                    Ok(()) => fsync(parent)?,
                    Err(Errno::ENOTEMPTY | Errno::EEXIST) => break,
                    Err(e) => return Err(e.into()),
                }
            }
            Ok(())
        }
        fn aad(&self, key: &Key, path: &Rel) -> String {
            let (id, kid, name) = (&self.id, key.key_id(), path.as_str());
            format!("elastos.enclave.file.v1\0{id}\0{}\0{name}", kid.as_str())
        }
        pub fn read_file(&self, key: &Key, path: &Rel) -> Res<Zeroizing<Vec<u8>>> {
            let _guard = self.lock_slot();
            let (dir, leaf) = self.parent(path, false, |_, _| {})?;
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
            let _guard = self.lock_slot();
            let v = nix::sys::statvfs::fstatvfs(&self.fd)?;
            let free = u128::from(v.blocks_available()) * u128::from(v.fragment_size());
            self.write_at(key, path, data, free)
        }
        fn write_at(&self, key: &Key, path: &Rel, msg: &[u8], free: u128) -> Res<()> {
            check(msg.len() <= MAX_ENCLAVE_FILE_BYTES, "file size")?;
            self.ensure_spelling(path)?;
            let needed = (msg.len() + OVERHEAD) as u64;
            let mut files = Files::new();
            walk(&self.fd, "", &mut files)?;
            let existing = files.len();
            for (i, _) in path.0.match_indices('/') {
                files.entry(path.0[..=i].into()).or_insert(DIR_BYTES);
            }
            let extra = needed + (files.len() - existing) as u64 * DIR_BYTES;
            elastos_common::require_free_space(free, extra.into())
                .map_err(|e| Limit(e.to_string()))?;
            // The new temp coexists with the old destination until rename.
            check(files.len() < self.cap.0, "file count")?;
            let total = files.values().copied().fold(needed, u64::saturating_add);
            check(total <= self.cap.1, "total bytes")?;
            let next = |n| (n < MAX_ENCLAVE_WRITES).then(|| n + 1);
            let seq = key.writes.fetch_update(Relaxed, Relaxed, next);
            let seq = seq.map_err(|_| Limit("write count".into()))?;
            let nonce = [&self.salt[..], &seq.to_be_bytes()].concat();
            let aad = self.aad(key, path);
            let (n, aad) = (nonce.as_slice().into(), aad.as_bytes());
            let seal = |c: &aes_gcm::Aes256Gcm| c.encrypt(n, Payload { msg, aad });
            let ct = key.with_cipher(seal).or(Err(Auth))?;
            let (dir, leaf) = self.parent(path, true, |_, _| {})?;
            match fstatat(&dir, leaf, AtFlags::AT_SYMLINK_NOFOLLOW) {
                Ok(s) => size(s)?,
                Err(Errno::ENOENT) => 0,
                Err(e) => return Err(e.into()),
            };
            let tmp: &str = &format!("{TEMP_PREFIX}{}", hex::encode(&nonce));
            Self::publish(dir, tmp, leaf, &[&MAGIC[..], &nonce, &ct].concat())
        }
        fn publish(dir: OwnedFd, tmp: &str, leaf: &str, env: &[u8]) -> Res<()> {
            let flags = SAFE | F::O_WRONLY | F::O_CREAT | F::O_EXCL;
            let mode = Mode::S_IRUSR | Mode::S_IWUSR;
            let mut f = File::from(openat(&dir, tmp, flags, mode)?);
            let write = f.write_all(env).and_then(|_| f.sync_all()).map_err(io);
            let result = write.and_then(|_| Ok(renameat(&dir, tmp, &dir, leaf)?));
            if let Err(e) = result {
                unlinkat(&dir, tmp, NoRemoveDir)?;
                fsync(dir)?;
                return Err(e);
            }
            Ok(fsync(dir)?)
        }
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::enclave::key::imp::tests::{cipher_source, wiped_cipher, KEY_TEST_LOCK};
        use std::fs;
        use std::os::unix::fs::{symlink, DirBuilderExt, PermissionsExt};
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
        slot_test! { handles_share_nonce_sequence_and_slot_access |root, s, k, p| {
            let dir = root.join("a");
            s.write_file(&k, &p, b"x")?;
            let first = fs::read(dir.join("x"))?;
            let mut other = EnclaveStore::open(s.id.clone(), &dir)?;
            {
                let independent = slot(root, "b")?;
                let _held = s.lock_slot();
                assert!(matches!(other.lock.try_lock(), Err(std::sync::TryLockError::WouldBlock)));
                assert!(independent.lock.try_lock().is_ok());
            }
            other.salt = s.salt; // Force a salt collision across handles.
            other.write_file(&k, &p, b"x")?;
            assert_ne!(first[MAGIC.len()..HEADER], fs::read(dir.join("x"))?[MAGIC.len()..HEADER]);
            let y = Rel::parse("y")?;
            std::thread::scope(|scope| -> Res<()> {
                let writer = scope.spawn(|| -> Res<()> {
                    for _ in 0..32 {
                        other.write_file(&k, &p, b"x")?;
                        other.write_file(&k, &y, b"")?;
                        other.remove_file(&y)?;
                    }
                    Ok(())
                });
                for _ in 0..64 {
                    assert_eq!(&*s.read_file(&k, &p)?, b"x");
                    assert!(s.list_files()?.contains(&p));
                }
                writer.join().unwrap()
            })?;
        }}
        slot_test! { directories_and_temps_consume_both_quotas |root, mut s, k, p| {
            let dir = root.join("a");
            s.cap.0 = 2;
            assert_eq!(s.write_file(&k, &Rel::parse("d/e/x")?, b""), Err(Limit("file count".into())));
            assert!(!dir.join("d").exists());
            let nested = Rel::parse("d/x")?;
            s.write_file(&k, &nested, b"")?;
            s.remove_file(&nested)?;
            assert!(!dir.join("d").exists());
            // A pre-existing empty directory still counts toward both quotas.
            fs::DirBuilder::new().mode(0o700).create(dir.join("d"))?;
            assert!(EnclaveStore::publish(s.fd.try_clone()?, ".tmp-failed", "d", b"test").is_err());
            assert!(!dir.join(".tmp-failed").exists());
            fs::write(dir.join(".tmp-old"), [1])?;
            assert!(s.list_files()?.is_empty());
            assert_eq!(s.write_file(&k, &p, b""), Err(Limit("file count".into())));
            s.cap = (3, DIR_BYTES + OVERHEAD as u64);
            assert_eq!(s.write_file(&k, &p, b""), Err(Limit("total bytes".into())));
            fs::remove_file(dir.join(".tmp-old"))?;
            s.cap.1 -= 1;
            assert_eq!(s.write_file(&k, &p, b""), Err(Limit("total bytes".into())));
        }}
        slot_test! { removal_reclaims_empty_ancestors_and_preserves_siblings |root, mut s, k, _p| {
            let (a, b) = (Rel::parse("d/e/a")?, Rel::parse("d/b")?);
            s.cap = (4, 2 * DIR_BYTES + 2 * (OVERHEAD as u64 + 1));
            s.write_file(&k, &a, b"a")?;
            s.write_file(&k, &b, b"b")?;
            s.remove_file(&a)?;
            assert!(!root.join("a/d/e").exists());
            assert_eq!(&*s.read_file(&k, &b)?, b"b");
            s.remove_file(&b)?;
            assert!(!root.join("a/d").exists());
            s.write_file(&k, &Rel::parse("f/g/c")?, b"c")?;
        }}
        slot_test! { nested_enclave_lock_file_is_counted |root, mut s, k, p| {
            let slot_dir = root.join("a");
            let nested = slot_dir.join("d");
            fs::create_dir(&nested)?;
            fs::set_permissions(&nested, fs::Permissions::from_mode(0o700))?;
            let lock = super::super::ENCLAVE_LOCK_FILE_NAME;
            fs::write(nested.join(lock), [1])?;
            fs::write(slot_dir.join(lock), [1])?;
            assert!(s.list_files()?.is_empty());
            // `d/` plus the nested lock fill the cap. The root lock stays uncounted.
            s.cap.0 = 2;
            assert_eq!(s.write_file(&k, &p, b""), Err(Limit("file count".into())));
            fs::remove_file(nested.join(lock))?;
            s.write_file(&k, &p, b"ok")?;
            assert_eq!(&*s.read_file(&k, &p)?, b"ok");
        }}
        slot_test! { ciphertext_transplanted_to_other_path_or_enclave_fails_closed |root, a, k, p| {
            let (b, other, y) = (slot(root, "b")?, Key::generate()?, Rel::parse("y")?);
            a.write_file(&k, &p, b"secret")?;
            for to in ["a/y", "b/x"] { fs::copy(root.join("a/x"), root.join(to))?; }
            for r in [a.read_file(&k, &y), b.read_file(&k, &p), b.read_file(&other, &p), a.read_file(&other, &p)] {
                assert_eq!(r.unwrap_err(), E::AuthenticationFailed);
            }
        }}
        slot_test! { malformed_envelopes_fail_authentication |root, s, k, p| {
            s.write_file(&k, &p, b"secret")?;
            let file = root.join("a/x");
            let original = fs::read(&file)?;
            for len in [0, MAGIC.len(), HEADER - 1, OVERHEAD - 1] {
                fs::write(&file, &original[..len])?;
                assert_eq!(s.read_file(&k, &p).unwrap_err(), Auth);
            }
            // Change only the magic, version, ciphertext or tag in a valid envelope.
            for index in [0, MAGIC.len() - 1, HEADER, original.len() - 1] {
                let mut altered = original.clone();
                altered[index] ^= 1;
                fs::write(&file, altered)?;
                assert_eq!(s.read_file(&k, &p).unwrap_err(), Auth);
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
            k.writes.store(MAX_ENCLAVE_WRITES, Relaxed);
            assert_eq!(s.write_file(&k, &p, b"a"), Err(Limit("write count".into())));
            let dir = root.join("a"); assert_eq!(fs::read_dir(&dir)?.count(), 0);
            let file = dir.join("x");
            File::create(&file)?.set_len(MAX_ENV + 1)?;
            assert_eq!(s.read_file(&k, &p).unwrap_err(), Limit("file size".into()));
            fs::hard_link(file, dir.join("link"))?;
            assert!(matches!(s.read_file(&k, &p), Err(E::UnsafeSlot(_))));
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o755))?;
            assert!(matches!(EnclaveStore::open(s.id, &dir), Err(E::UnsafeSlot(_))));
        }}
        slot_test! { quotas_list_and_remove |_root, mut s, k, p| {
            let a = Rel::parse("z/a")?;
            assert_eq!(s.cap, (MAX_ENCLAVE_FILES, MAX_ENCLAVE_TOTAL_BYTES));
            let base = k.with_key_bytes(|bytes| bytes.as_ptr() as usize);
            cipher_source();
            s.write_file(&k, &a, b"aaa")?;
            assert_eq!(cipher_source(), Some(base), "AES must read the locked key");
            s.write_file(&k, &p, b"bbb")?;
            assert_eq!(s.list_files()?, [p.clone(), a.clone()]);
            s.remove_file(&a)?;
            assert_eq!(s.read_file(&k, &a).unwrap_err(), E::NotFound);
            s.cap.0 = 1; assert_eq!(s.write_file(&k, &a, b"z"), Err(Limit("file count".into())));
            s.cap.0 = MAX_ENCLAVE_FILES; s.cap.1 = 1; assert_eq!(s.write_file(&k, &p, b"more"), Err(Limit("total bytes".into())));
            cipher_source();
            assert_eq!(&*s.read_file(&k, &p)?, b"bbb");
            assert_eq!(cipher_source(), Some(base));
        }}
        slot_test! { cipher_use_unwind_leaves_the_key_usable |_root, s, k, p| {
            let used = std::sync::atomic::AtomicUsize::new(0);
            wiped_cipher();
            let panicked = std::panic::catch_unwind(|| {
                k.with_cipher(|cipher| {
                    used.store(std::ptr::from_ref(cipher) as usize, Relaxed);
                    let _ = std::backtrace::Backtrace::force_capture();
                    panic!("in use");
                })
            });
            assert!(panicked.is_err());
            assert_ne!(used.load(Relaxed), 0);
            assert_eq!(wiped_cipher(), Some(used.load(Relaxed)), "cipher schedule survived unwind");
            s.write_file(&k, &p, b"after")?;
            assert!(wiped_cipher().is_some());
            assert_eq!(&*s.read_file(&k, &p)?, b"after");
        }}
        slot_test! { listed_spelling_reads_the_bytes_written_for_that_path |_root, s, k, _p| {
            let upper = Rel::parse("Docs/a")?;
            let lower = Rel::parse("docs/b")?;
            s.write_file(&k, &upper, b"A")?;
            let wrote_lower = s.write_file(&k, &lower, b"B");
            let listed = s.list_files()?;
            assert!(listed.iter().any(|p| p.as_str() == "Docs/a"));
            for path in &listed {
                let body = s.read_file(&k, path)?;
                let expect: &[u8] = if path.as_str().ends_with("/a") { b"A" } else { b"B" };
                assert_eq!(&body[..], expect);
            }
            if let Err(err) = wrote_lower {
                assert_eq!(err, E::InvalidPath);
                assert!(listed.iter().all(|p| !p.as_str().eq_ignore_ascii_case("docs/b")));
                let canonical = Rel::parse("Docs/b")?;
                s.write_file(&k, &canonical, b"B")?;
                let listed = s.list_files()?;
                assert!(listed.iter().any(|p| p.as_str() == "Docs/b"));
                assert_eq!(&*s.read_file(&k, &canonical)?, b"B");
            } else {
                assert!(listed.iter().any(|p| p.as_str() == "docs/b"));
            }
            assert_eq!(&*s.read_file(&k, &upper)?, b"A");
        }}
    }
}
#[cfg(any(
    elastos_unsupported_os_check,
    not(any(target_arch = "x86_64", target_arch = "aarch64")),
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
    #[cfg(test)]
    #[test]
    fn unsupported_platform_refuses_store_open() {
        let err = EnclaveStore::open(EnclaveId::parse("x").unwrap(), Path::new("x")).unwrap_err();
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
        assert_eq!(EnclaveRelPath::parse(s), Err(E::InvalidPath));
    }
}
