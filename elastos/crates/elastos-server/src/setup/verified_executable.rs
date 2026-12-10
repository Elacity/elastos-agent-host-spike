//! Keep the verified executable bytes selected until process creation.

use anyhow::{Context, Result};
use sha2::Digest;
#[cfg(target_os = "macos")]
use std::fs;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
#[cfg(target_os = "macos")]
use std::os::unix::fs::MetadataExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub struct VerifiedExecutable {
    #[cfg(target_os = "linux")]
    file: File,
    /// Shared lock on the private copy. Drop releases it. None on a dev Home.
    #[cfg(target_os = "macos")]
    _copy_lock: Option<File>,
    #[cfg(target_os = "macos")]
    held_file: Option<(File, fs::Metadata)>,
    #[cfg(target_os = "macos")]
    _private_dir: Option<tempfile::TempDir>,
    exec_path: PathBuf,
    content_sha256: String,
    /// The signed release digest these held bytes matched (none for a source
    /// Home's `dev_mode = true` start). A native provider start pins its
    /// spawn-time check to this same digest.
    checksum: Option<String>,
}

impl VerifiedExecutable {
    pub fn prepare(path: &Path, checksum: &str) -> Result<Self> {
        Self::hold(path, Some(checksum), true)
    }

    /// The retained update controller verifies its running image through procfs.
    /// Other Runtime starts may require the installed executable identity.
    pub(crate) fn prepare_controller(path: &Path, checksum: &str) -> Result<Self> {
        Self::hold_with_policy(path, Some(checksum), true, true)
    }

    /// Older releases admit a recovery start only at their installed path.
    pub(crate) fn prepare_in_place(path: &Path, checksum: &str) -> Result<Self> {
        #[cfg(not(target_os = "macos"))]
        {
            Self::prepare(path, checksum)
        }
        #[cfg(target_os = "macos")]
        {
            let exec_path = std::path::absolute(path)?;
            let mut file = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
                .open(&exec_path)?;
            let expected = file.metadata()?;
            anyhow::ensure!(
                expected.is_file() && expected.mode() & 0o7022 == 0,
                "installed executable has unsafe permissions"
            );
            let content_sha256 = sha256_hex(&mut file)?;
            anyhow::ensure!(
                held_matches(checksum, &content_sha256, &mut file)?,
                "installed executable differs from signed release digest"
            );
            check_held_path(&exec_path, &file, &expected)?;
            Ok(Self {
                _copy_lock: None,
                _private_dir: None,
                held_file: Some((file, expected)),
                exec_path,
                content_sha256,
                checksum: Some(checksum.to_owned()),
            })
        }
    }

    /// Checked bytes for one version probe.
    ///
    /// A durable start reaps old private copies and syncs its copy before exec.
    /// The probe skips both. They would run before binary activation, and a
    /// busy temp directory or a second fsync can finish after the online
    /// host's activation window. The probe still hashes the open file, copies
    /// those bytes, hashes the copy, and execs the copy.
    pub(crate) fn prepare_for_probe(path: &Path, checksum: &str) -> Result<Self> {
        Self::hold(path, Some(checksum), false)
    }

    /// A source Home's `dev_mode = true` start: the same held bytes, no digest.
    pub(crate) fn unchecked(path: &Path) -> Result<Self> {
        Self::hold(path, None, true)
    }

    fn hold(path: &Path, checksum: Option<&str>, durable_copy: bool) -> Result<Self> {
        Self::hold_with_policy(path, checksum, durable_copy, false)
    }

    fn hold_with_policy(
        path: &Path,
        checksum: Option<&str>,
        durable_copy: bool,
        seal_controller: bool,
    ) -> Result<Self> {
        #[cfg(not(target_os = "linux"))]
        let _ = seal_controller;
        #[cfg(target_os = "macos")]
        if durable_copy {
            reap_dead_exec_copies();
        }
        #[cfg(not(target_os = "macos"))]
        let _ = durable_copy;
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)
            .with_context(|| format!("cannot open installed executable {}", path.display()))?;
        anyhow::ensure!(
            file.metadata()?.is_file(),
            "installed executable is not a regular file"
        );
        #[cfg(target_os = "linux")]
        if seal_controller {
            file = sealed_controller_image(&mut file)?;
        }
        let content_sha256 = sha256_hex(&mut file)?;
        if let Some(checksum) = checksum {
            anyhow::ensure!(
                held_matches(checksum, &content_sha256, &mut file)?,
                "installed executable differs from signed release digest"
            );
        }

        #[cfg(target_os = "linux")]
        {
            use std::os::fd::{AsRawFd, FromRawFd};
            // Standard I/O setup owns descriptors 0..2 in the child.
            let fd = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 3) };
            if fd < 0 {
                return Err(std::io::Error::last_os_error())
                    .context("cannot hold installed executable");
            }
            Ok(Self {
                file: unsafe { File::from_raw_fd(fd) },
                exec_path: format!("/proc/self/fd/{fd}").into(),
                content_sha256,
                checksum: checksum.map(str::to_owned),
            })
        }
        #[cfg(target_os = "macos")]
        {
            use std::os::unix::fs::PermissionsExt;
            // No signed digest: exec the source path so the watch follows that file.
            if checksum.is_none() {
                return Ok(Self {
                    _copy_lock: None,
                    _private_dir: None,
                    held_file: None,
                    exec_path: path.to_path_buf(),
                    content_sha256,
                    checksum: None,
                });
            }
            let private_dir = tempfile::Builder::new()
                .prefix(EXEC_COPY_PREFIX)
                .permissions(fs::Permissions::from_mode(0o700))
                .tempdir()?;
            let directory = fs::symlink_metadata(private_dir.path())?;
            anyhow::ensure!(
                directory.is_dir()
                    && directory.uid() == unsafe { libc::geteuid() }
                    && directory.mode() & 0o7777 == 0o700,
                "private executable directory has unsafe permissions"
            );
            // Lock before the byte copy so a crash mid-copy is reaped, and a
            // live copy cannot be reaped.
            let copy_lock = create_exec_copy_lock(private_dir.path())?;
            let exec_path = private_dir.path().join("executable");
            let mut copy = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
                .open(&exec_path)?;
            file.seek(SeekFrom::Start(0))?;
            std::io::copy(&mut file, &mut copy)?;
            copy.set_permissions(fs::Permissions::from_mode(0o500))?;
            let written = copy.metadata()?;
            // A version probe drops this copy when the check returns. Syncing
            // it here is a second fsync in front of binary activation.
            if durable_copy {
                copy.sync_all()?;
            }
            drop(copy);
            let mut copy = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
                .open(&exec_path)?;
            let expected = copy.metadata()?;
            anyhow::ensure!(
                expected.is_file()
                    && expected.mode() & 0o7777 == 0o500
                    && (expected.dev(), expected.ino()) == (written.dev(), written.ino()),
                "private executable copy changed before verification"
            );
            anyhow::ensure!(
                sha256_hex(&mut copy)? == content_sha256,
                "private executable copy differs from the held executable"
            );
            check_held_path(&exec_path, &copy, &expected)?;
            // Age starts when the copy is ready, so a slow copy is not reaped.
            copy_lock.set_modified(std::time::SystemTime::now())?;
            Ok(Self {
                _copy_lock: Some(copy_lock),
                _private_dir: Some(private_dir),
                held_file: Some((copy, expected)),
                exec_path,
                content_sha256,
                checksum: checksum.map(str::to_owned),
            })
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        anyhow::bail!("installed executable launch is unsupported on this platform")
    }

    pub fn exec_path(&self) -> &Path {
        &self.exec_path
    }

    /// The detached child keeps this private directory after the parent returns.
    /// Short-lived commands leave cleanup on and delete the copy with this value.
    pub(crate) fn persist_private_copy(&mut self) {
        #[cfg(target_os = "macos")]
        if let Some(dir) = &mut self._private_dir {
            dir.disable_cleanup(true);
        }
    }

    /// Digest of the bytes read into this hold, not a later read of the caller path.
    pub(crate) fn held_content_sha256(&self) -> &str {
        &self.content_sha256
    }

    /// Native providers require a signed digest even in a source Home's
    /// `dev_mode`; refuse an unchecked executable before process creation.
    pub fn signed_checksum(&self) -> Result<&str> {
        self.checksum.as_deref().ok_or_else(|| {
            anyhow::anyhow!("no signed release digest (dev_mode start is unchecked)")
        })
    }

    /// Attach after the caller has set all arguments and environment changes.
    /// Linux executes the held descriptor; the visible command path is only a
    /// fallback for std's command construction and is never the exec target.
    pub fn attach_std(&self, command: &mut std::process::Command, clear_env: bool) -> Result<()> {
        #[cfg(target_os = "linux")]
        {
            use std::collections::BTreeMap;
            use std::ffi::{CString, OsString};
            use std::os::fd::AsRawFd;
            use std::os::unix::ffi::OsStrExt;
            use std::os::unix::fs::FileExt;
            use std::os::unix::process::CommandExt;

            let mut argv = Vec::new();
            argv.push(CString::new(command.get_program().as_bytes())?);
            for arg in command.get_args() {
                argv.push(CString::new(arg.as_bytes())?);
            }
            let mut env: BTreeMap<OsString, OsString> = if clear_env {
                BTreeMap::new()
            } else {
                std::env::vars_os().collect()
            };
            for (key, value) in command.get_envs() {
                match value {
                    Some(value) => {
                        env.insert(key.to_os_string(), value.to_os_string());
                    }
                    None => {
                        env.remove(key);
                    }
                }
            }
            let env: Vec<CString> = env
                .into_iter()
                .map(|(key, value)| {
                    let mut bytes = key.as_bytes().to_vec();
                    bytes.push(b'=');
                    bytes.extend_from_slice(value.as_bytes());
                    CString::new(bytes)
                })
                .collect::<std::result::Result<_, _>>()?;
            let mut argv_ptrs: Vec<usize> =
                argv.iter().map(|value| value.as_ptr() as usize).collect();
            argv_ptrs.push(0);
            let mut env_ptrs: Vec<usize> =
                env.iter().map(|value| value.as_ptr() as usize).collect();
            env_ptrs.push(0);
            let mut prefix = [0; 2];
            let script = self.file.read_at(&mut prefix, 0)? == 2 && prefix == *b"#!";
            let fd = self.file.as_raw_fd();
            unsafe {
                command.pre_exec(move || {
                    // Script interpreters reopen the descriptor after exec.
                    if script && libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    libc::fexecve(fd, argv_ptrs.as_ptr().cast(), env_ptrs.as_ptr().cast());
                    let _keep_alive = (&argv, &env);
                    Err(std::io::Error::last_os_error())
                });
            }
        }
        #[cfg(target_os = "macos")]
        {
            use std::os::fd::AsRawFd;
            use std::os::unix::{ffi::OsStrExt, process::CommandExt};

            let _ = clear_env;
            if let Some((file, expected)) = &self.held_file {
                anyhow::ensure!(
                    command.get_program() == self.exec_path.as_os_str(),
                    "launch path differs from verified executable"
                );
                let path = std::ffi::CString::new(self.exec_path.as_os_str().as_bytes())?;
                let file = file.try_clone()?;
                let expected = expected.clone();
                let mut digest = [0u8; 32];
                hex::decode_to_slice(&self.content_sha256, &mut digest)?;
                unsafe {
                    command.pre_exec(move || {
                        check_launch_digest(file.as_raw_fd(), expected.size(), &digest)?;
                        let mut held = std::mem::MaybeUninit::uninit();
                        let mut named = std::mem::MaybeUninit::uninit();
                        if libc::fstat(file.as_raw_fd(), held.as_mut_ptr()) != 0
                            || libc::lstat(path.as_ptr(), named.as_mut_ptr()) != 0
                        {
                            return Err(std::io::Error::last_os_error());
                        }
                        if !stat_matches(&held.assume_init(), &expected)
                            || !stat_matches(&named.assume_init(), &expected)
                        {
                            return Err(std::io::Error::from_raw_os_error(libc::EACCES));
                        }
                        // Darwin exec still resolves the path after this hook.
                        // A same-UID process can rewrite that inode or replace
                        // the path after the last check and before kernel lookup.
                        Ok(())
                    });
                }
            }
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let _ = (command, clear_env);
        Ok(())
    }

    pub fn attach_tokio(
        &self,
        command: &mut tokio::process::Command,
        clear_env: bool,
    ) -> Result<()> {
        self.attach_std(command.as_std_mut(), clear_env)
    }
}

#[cfg(target_os = "linux")]
fn sealed_controller_image(source: &mut File) -> Result<File> {
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::fs::PermissionsExt;

    let fd = unsafe {
        libc::memfd_create(
            c"elastos-update-controller".as_ptr(),
            libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error()).context("memfd_create for update controller");
    }
    let mut image = unsafe { File::from_raw_fd(fd) };
    std::io::copy(source, &mut image).context("copy update controller into memfd")?;
    image
        .set_permissions(std::fs::Permissions::from_mode(0o500))
        .context("set update controller memfd permissions")?;
    const SEALS: libc::c_int =
        libc::F_SEAL_WRITE | libc::F_SEAL_GROW | libc::F_SEAL_SHRINK | libc::F_SEAL_SEAL;
    // Seal before hashing so digest admission observes the final immutable bytes.
    if unsafe { libc::fcntl(image.as_raw_fd(), libc::F_ADD_SEALS, SEALS) } < 0 {
        return Err(std::io::Error::last_os_error())
            .context("F_ADD_SEALS for update controller memfd");
    }
    Ok(image)
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn sealed_controller_executes_the_checked_bytes_after_a_rewrite() {
    use std::fs;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("controller");
    let original = b"#!/bin/sh\nexit 17\n";
    fs::write(&path, original).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    let inode = fs::metadata(&path).unwrap().ino();
    let checksum = format!("sha256:{}", hex::encode(sha2::Sha256::digest(original)));
    let held = VerifiedExecutable::prepare_controller(&path, &checksum).unwrap();
    let mut command = std::process::Command::new(held.exec_path());
    held.attach_std(&mut command, false).unwrap();
    fs::write(&path, b"#!/bin/sh\nexit 23\n").unwrap();
    assert_eq!(fs::metadata(&path).unwrap().ino(), inode);
    assert_eq!(command.status().unwrap().code(), Some(17));
    let seals = unsafe { libc::fcntl(held.file.as_raw_fd(), libc::F_GET_SEALS) };
    let required = libc::F_SEAL_WRITE | libc::F_SEAL_GROW | libc::F_SEAL_SHRINK | libc::F_SEAL_SEAL;
    assert!(seals >= 0);
    assert_eq!(seals & required, required);
}

#[cfg(target_os = "macos")]
fn check_held_path(path: &Path, file: &File, expected: &fs::Metadata) -> Result<()> {
    fn matches(actual: &fs::Metadata, expected: &fs::Metadata) -> bool {
        actual.is_file()
            && actual.nlink() == 1
            && actual.uid() == expected.uid()
            && actual.dev() == expected.dev()
            && actual.ino() == expected.ino()
            && actual.mode() == expected.mode()
            && actual.size() == expected.size()
            && actual.mtime() == expected.mtime()
            && actual.mtime_nsec() == expected.mtime_nsec()
            && actual.ctime() == expected.ctime()
            && actual.ctime_nsec() == expected.ctime_nsec()
    }

    anyhow::ensure!(
        expected.nlink() == 1
            && expected.uid() == unsafe { libc::geteuid() }
            && matches(&file.metadata()?, expected)
            && matches(&fs::symlink_metadata(path)?, expected),
        "verified executable identity changed"
    );
    Ok(())
}

// Called after fork. Use stack buffers and positional reads so the child
// neither allocates nor changes the parent file description's read offset.
#[cfg(target_os = "macos")]
fn check_launch_digest(fd: libc::c_int, size: u64, expected: &[u8; 32]) -> std::io::Result<()> {
    let mut hash = sha2::Sha256::new();
    let mut buffer = [0u8; 8192];
    let mut offset = 0;
    while offset < size {
        let len = (size - offset).min(buffer.len() as u64) as usize;
        let count =
            unsafe { libc::pread(fd, buffer.as_mut_ptr().cast(), len, offset as libc::off_t) };
        if count < 0 {
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Err(error);
        }
        if count == 0 {
            return Err(std::io::Error::from_raw_os_error(libc::EACCES));
        }
        hash.update(&buffer[..count as usize]);
        offset += count as u64;
    }
    let actual: [u8; 32] = hash.finalize().into();
    if actual != *expected {
        return Err(std::io::Error::from_raw_os_error(libc::EACCES));
    }
    Ok(())
}

// Called after fork. Compare only the captured metadata and the two stat results.
#[cfg(target_os = "macos")]
fn stat_matches(actual: &libc::stat, expected: &fs::Metadata) -> bool {
    actual.st_nlink == 1
        && actual.st_uid == expected.uid()
        && actual.st_dev as u64 == expected.dev()
        && actual.st_ino == expected.ino()
        && u32::from(actual.st_mode) == expected.mode()
        && actual.st_size as u64 == expected.size()
        && actual.st_mtime == expected.mtime()
        && actual.st_mtime_nsec == expected.mtime_nsec()
        && actual.st_ctime == expected.ctime()
        && actual.st_ctime_nsec == expected.ctime_nsec()
}

fn held_matches(checksum: &str, held_sha256: &str, file: &mut File) -> Result<bool> {
    let (algorithm, expected) = checksum
        .split_once(':')
        .context("signed executable digest is malformed")?;
    match algorithm {
        "sha256" if expected.len() == 64 => Ok(held_sha256.eq_ignore_ascii_case(expected)),
        "sha512" if expected.len() == 128 => {
            file.seek(SeekFrom::Start(0))?;
            let mut buffer = [0u8; 8192];
            let mut digest = sha2::Sha512::new();
            loop {
                let n = file.read(&mut buffer)?;
                if n == 0 {
                    break;
                }
                digest.update(&buffer[..n]);
            }
            Ok(hex::encode(digest.finalize()) == expected.to_ascii_lowercase())
        }
        _ => anyhow::bail!("signed executable digest is unsupported"),
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn age(path: &Path) {
        let file = File::open(path).unwrap();
        file.set_modified(
            std::time::SystemTime::now() - COPY_REAP_AFTER - std::time::Duration::from_secs(1),
        )
        .unwrap();
    }

    fn private_dir() -> PathBuf {
        let dir = tempfile::Builder::new()
            .prefix(EXEC_COPY_PREFIX)
            .tempdir()
            .unwrap();
        let mut mode = fs::metadata(dir.path()).unwrap().permissions();
        mode.set_mode(0o700);
        fs::set_permissions(dir.path(), mode).unwrap();
        dir.keep()
    }

    /// Reaping is best-effort and concurrent: every `hold` and every test
    /// sweep walks the shared temp directory, so another reaper may hold the
    /// copy's lock and sit between acquiring it and removing the directory
    /// when this test's own sweep finds the lock contended. A sibling test's
    /// forked child can also inherit that lock until it execs, so a sweep may
    /// skip a copy whose lock is already free in this process. Wait bounded
    /// for the removal to land instead of assuming this process did the
    /// reaping, re-running the sweep each poll so the copy is reaped once the
    /// inherited lock is gone.
    fn wait_until_reaped(path: &Path, message: &str) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while path.exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "{message}: {} still present after 10s",
                path.display()
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
            reap_dead_exec_copies();
        }
    }

    #[test]
    fn a_dropped_exec_copy_is_reaped_and_a_held_lock_is_kept() {
        let path = private_dir();
        let lock = create_exec_copy_lock(&path).unwrap();
        fs::write(path.join("executable"), b"copy").unwrap();
        let suffix = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_prefix(EXEC_COPY_PREFIX))
            .unwrap();
        assert_eq!(suffix.len(), 6);
        age(&path);
        age(&path.join(EXEC_COPY_LOCK));
        reap_dead_exec_copies();
        assert!(path.exists(), "a held private copy was reaped");
        drop(lock);
        reap_dead_exec_copies();
        wait_until_reaped(&path, "an old unlocked copy was left behind");
    }

    #[test]
    fn a_young_unlocked_copy_is_kept_and_an_old_one_is_reaped() {
        let path = private_dir();
        let lock = create_exec_copy_lock(&path).unwrap();
        drop(lock);
        reap_dead_exec_copies();
        assert!(
            path.exists(),
            "a copy whose lock just became free was reaped"
        );
        age(&path.join(EXEC_COPY_LOCK));
        reap_dead_exec_copies();
        wait_until_reaped(&path, "an old unlocked copy was left behind");
    }

    #[test]
    fn a_lockless_copy_is_reaped_only_once_it_is_old() {
        let young = private_dir();
        reap_dead_exec_copies();
        assert!(young.exists(), "a new lockless copy was reaped");
        let old = private_dir();
        age(&old);
        let wrong_mode = private_dir();
        let mut mode = fs::metadata(&wrong_mode).unwrap().permissions();
        mode.set_mode(0o755);
        fs::set_permissions(&wrong_mode, mode).unwrap();
        age(&wrong_mode);
        let wrong_name =
            std::env::temp_dir().join(format!("elastos-exec-not-{}", std::process::id()));
        fs::create_dir(&wrong_name).unwrap();
        let mut mode = fs::metadata(&wrong_name).unwrap().permissions();
        mode.set_mode(0o700);
        fs::set_permissions(&wrong_name, mode).unwrap();
        age(&wrong_name);
        reap_dead_exec_copies();
        wait_until_reaped(&old, "an old lockless copy was left behind");
        assert!(young.exists(), "a new lockless copy was reaped");
        assert!(
            wrong_mode.exists(),
            "a directory with the wrong mode was reaped"
        );
        assert!(
            wrong_name.exists(),
            "a directory with the wrong name was reaped"
        );
        let _ = fs::remove_dir_all(&young);
        let _ = fs::remove_dir_all(&wrong_mode);
        let _ = fs::remove_dir_all(&wrong_name);
    }

    #[test]
    fn checked_launch_refuses_a_mode_change() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtime");
        fs::write(&path, b"#!/bin/sh\nexit 0\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        let checksum = format!(
            "sha256:{}",
            sha256_hex(&mut File::open(&path).unwrap()).unwrap()
        );
        for prepare in [
            VerifiedExecutable::prepare,
            VerifiedExecutable::prepare_in_place,
        ] {
            let held = prepare(&path, &checksum).unwrap();
            let mut command = std::process::Command::new(held.exec_path());
            held.attach_std(&mut command, false).unwrap();
            assert!(command.status().unwrap().success());
            fs::set_permissions(held.exec_path(), fs::Permissions::from_mode(0o700)).unwrap();
            assert_eq!(
                command.status().unwrap_err().raw_os_error(),
                Some(libc::EACCES)
            );
        }
    }

    #[test]
    fn launch_digest_recheck_rejects_changed_contents() {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::FileExt;

        let file = tempfile::tempfile().unwrap();
        file.write_at(b"first", 0).unwrap();
        let digest: [u8; 32] = sha2::Sha256::digest(b"first").into();
        check_launch_digest(file.as_raw_fd(), 5, &digest).unwrap();
        file.write_at(b"later", 0).unwrap();
        assert_eq!(
            check_launch_digest(file.as_raw_fd(), 5, &digest)
                .unwrap_err()
                .raw_os_error(),
            Some(libc::EACCES)
        );
    }

    #[test]
    fn checked_rollback_refuses_an_edit_after_preparation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtime");
        let original = b"#!/bin/sh\n# first\nexit 0\n";
        fs::write(&path, original).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        let checksum = format!("sha256:{}", hex::encode(sha2::Sha256::digest(original)));
        let held = VerifiedExecutable::prepare_in_place(&path, &checksum).unwrap();
        let mut command = std::process::Command::new(held.exec_path());
        held.attach_std(&mut command, false).unwrap();
        assert!(command.status().unwrap().success());
        fs::write(&path, b"#!/bin/sh\n# later\nexit 0\n").unwrap();
        assert_eq!(
            command.status().unwrap_err().raw_os_error(),
            Some(libc::EACCES)
        );
    }

    #[test]
    fn dev_unchecked_start_execs_the_source_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("elastos");
        fs::write(&path, b"dev-runtime").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        let held = VerifiedExecutable::unchecked(&path).unwrap();
        assert_eq!(held.exec_path(), path.as_path());
    }

    #[test]
    fn private_copy_recognition_is_name_and_owner_only() {
        let path = private_dir();
        let exe = path.join("executable");
        fs::write(&exe, b"x").unwrap();
        assert!(private_exec_dir(&exe).is_some());
        let mut mode = fs::metadata(&path).unwrap().permissions();
        mode.set_mode(0o755);
        fs::set_permissions(&path, mode).unwrap();
        assert!(private_exec_dir(&exe).is_none());
        assert!(private_exec_dir(&std::env::current_exe().unwrap()).is_none());
        let _ = fs::remove_dir_all(&path);
    }
}

#[cfg(all(test, target_os = "linux"))]
mod linux_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn native_exec_closes_the_held_fd_but_shebang_exec_keeps_working() {
        let shell = std::fs::canonicalize("/bin/sh").unwrap();
        let held = VerifiedExecutable::unchecked(&shell).unwrap();
        // Preserve the applet name on systems where /bin/sh is BusyBox.
        let mut command = std::process::Command::new("/bin/sh");
        command.args(["-c", "test ! -e \"$1\"", "sh"]);
        command.arg(held.exec_path());
        held.attach_std(&mut command, false).unwrap();
        assert!(command.status().unwrap().success());

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("runtime");
        std::fs::write(&path, b"#!/bin/sh\nexit 42\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        let held = VerifiedExecutable::unchecked(&path).unwrap();
        let mut command = std::process::Command::new(held.exec_path());
        held.attach_std(&mut command, false).unwrap();
        assert_eq!(command.status().unwrap().code(), Some(42));
    }
}

#[cfg(target_os = "macos")]
const EXEC_COPY_PREFIX: &str = "elastos-exec-";
#[cfg(target_os = "macos")]
const EXEC_COPY_LOCK: &str = ".exec-copy.lock";
#[cfg(target_os = "macos")]
const COPY_REAP_AFTER: std::time::Duration = std::time::Duration::from_secs(60);

/// The private directory of the running image, when this process was exec'd
/// from one. The path is the kernel's executable path, not an environment value.
#[cfg(target_os = "macos")]
pub(crate) fn private_exec_dir(exe: &Path) -> Option<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    if exe.file_name().and_then(|name| name.to_str()) != Some("executable") {
        return None;
    }
    let dir = exe.parent()?;
    let suffix = dir
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix(EXEC_COPY_PREFIX))?;
    if suffix.len() != 6 || !suffix.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        return None;
    }
    let meta = fs::symlink_metadata(dir).ok()?;
    if !meta.is_dir() || meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o777 != 0o700 {
        return None;
    }
    Some(dir.to_path_buf())
}

#[cfg(target_os = "macos")]
fn create_exec_copy_lock(dir: &Path) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(dir.join(EXEC_COPY_LOCK))
        .with_context(|| format!("cannot create private exec copy lock in {}", dir.display()))?;
    use std::os::unix::fs::PermissionsExt;
    file.set_permissions(fs::Permissions::from_mode(0o600))
        .context("cannot set private exec copy lock permissions")?;
    file.lock_shared()
        .context("cannot hold private exec copy lock")?;
    Ok(file)
}

#[cfg(target_os = "macos")]
fn open_exec_copy_lock(dir: &Path) -> Result<File> {
    use std::os::unix::fs::MetadataExt;
    let path = dir.join(EXEC_COPY_LOCK);
    let listed = fs::symlink_metadata(&path)
        .with_context(|| format!("private exec copy lock {}", path.display()))?;
    anyhow::ensure!(
        listed.is_file()
            && listed.nlink() == 1
            && listed.uid() == unsafe { libc::geteuid() }
            && listed.mode() & 0o777 == 0o600,
        "private exec copy lock has unsafe ownership or permissions"
    );
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&path)?;
    let opened = file.metadata()?;
    anyhow::ensure!(
        (opened.dev(), opened.ino()) == (listed.dev(), listed.ino()),
        "private exec copy lock changed"
    );
    file.lock_shared()
        .context("cannot hold private exec copy lock")?;
    Ok(file)
}

/// Holds the caller's private exec copy until drop, then removes it.
#[cfg(target_os = "macos")]
pub struct ExecCopyGuard {
    dir: PathBuf,
    _lock: File,
}

#[cfg(target_os = "macos")]
impl Drop for ExecCopyGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// `Ok(None)` when this process was not started from a private exec copy.
#[cfg(target_os = "macos")]
pub(crate) fn adopt_running_exec_copy() -> Result<Option<ExecCopyGuard>> {
    let Ok(exe) = std::env::current_exe() else {
        return Ok(None);
    };
    let Some(dir) = private_exec_dir(&exe) else {
        return Ok(None);
    };
    let lock = open_exec_copy_lock(&dir)?;
    Ok(Some(ExecCopyGuard { dir, _lock: lock }))
}

/// Removes this process's private exec copy. `process::exit` skips destructors,
/// so the supersession watch calls this before it exits.
#[cfg(target_os = "macos")]
pub(crate) fn release_running_exec_copy() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let Some(dir) = private_exec_dir(&exe) else {
        return;
    };
    let _ = fs::remove_dir_all(dir);
}

#[cfg(target_os = "macos")]
fn copy_is_old(meta: &fs::Metadata) -> bool {
    matches!(meta.modified().ok().and_then(|m| m.elapsed().ok()), Some(age) if age >= COPY_REAP_AFTER)
}

/// Deletes old unused copies. No lock: name and owner only. A young or held lock stays.
#[cfg(target_os = "macos")]
pub(crate) fn reap_dead_exec_copies() {
    use std::os::unix::fs::MetadataExt;
    let Ok(entries) = fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(text) = name.to_str() else {
            continue;
        };
        let Some(suffix) = text.strip_prefix(EXEC_COPY_PREFIX) else {
            continue;
        };
        if suffix.len() != 6 || !suffix.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
            continue;
        }
        let dir = entry.path();
        let Ok(dir_meta) = fs::symlink_metadata(&dir) else {
            continue;
        };
        if !dir_meta.is_dir()
            || dir_meta.uid() != unsafe { libc::geteuid() }
            || dir_meta.mode() & 0o777 != 0o700
        {
            continue;
        }
        let lock_path = dir.join(EXEC_COPY_LOCK);
        let lock_meta = match fs::symlink_metadata(&lock_path) {
            Ok(meta) => meta,
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound && copy_is_old(&dir_meta) =>
            {
                if fs::symlink_metadata(&dir).is_ok_and(|again| {
                    (again.dev(), again.ino(), again.uid(), again.mode() & 0o777)
                        == (dir_meta.dev(), dir_meta.ino(), dir_meta.uid(), 0o700)
                }) && fs::symlink_metadata(&lock_path)
                    .is_err_and(|err| err.kind() == std::io::ErrorKind::NotFound)
                {
                    let _ = fs::remove_dir_all(&dir);
                }
                continue;
            }
            Err(_) => continue,
        };
        if !copy_is_old(&lock_meta)
            || !lock_meta.is_file()
            || lock_meta.nlink() != 1
            || lock_meta.uid() != unsafe { libc::geteuid() }
            || lock_meta.mode() & 0o777 != 0o600
        {
            continue;
        }
        let Ok(lock) = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&lock_path)
        else {
            continue;
        };
        let Ok(opened) = lock.metadata() else {
            continue;
        };
        if (opened.dev(), opened.ino()) != (lock_meta.dev(), lock_meta.ino()) {
            continue;
        }
        if lock.try_lock().is_err() {
            continue;
        }
        let Ok(current_dir) = fs::symlink_metadata(&dir) else {
            continue;
        };
        let Ok(current_lock) = fs::symlink_metadata(&lock_path) else {
            continue;
        };
        if (current_dir.dev(), current_dir.ino()) != (dir_meta.dev(), dir_meta.ino())
            || (current_lock.dev(), current_lock.ino()) != (lock_meta.dev(), lock_meta.ino())
        {
            continue;
        }
        let _ = fs::remove_dir_all(&dir);
    }
}

fn sha256_hex(file: &mut File) -> Result<String> {
    file.seek(SeekFrom::Start(0))?;
    let mut digest = sha2::Sha256::new();
    let mut buffer = [0u8; 8192];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        digest.update(&buffer[..n]);
    }
    Ok(hex::encode(digest.finalize()))
}
