//! Verify executable contents before launch when a signed digest is required.
//! Linux holds the checked file by descriptor. macOS normally checks a private
//! copy and uses the installed path for legacy rollback. Neither makes the
//! checked bytes immutable. A process with the same UID can change the bytes
//! that exec reads after the digest check.

use anyhow::{Context, Result};
use sha2::Digest;
#[cfg(target_os = "macos")]
use std::fs;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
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
    _private_dir: Option<tempfile::TempDir>,
    exec_path: PathBuf,
    /// What the process list names, whatever copy runs. The installer finds
    /// the Home it has to stop by this name.
    installed_path: PathBuf,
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

    /// [`Self::prepare`], or the installed file in its place when the disk has no
    /// room for a private copy. Home and its updater start on a full disk too.
    pub(crate) fn prepare_with_any_room(path: &Path, checksum: &str) -> Result<Self> {
        match Self::prepare(path, checksum) {
            Err(error) if crate::update_controller::controller_space_error(&error) => {
                Self::prepare_in_place(path, checksum)
            }
            prepared => prepared,
        }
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
                expected.is_file() && std::os::unix::fs::MetadataExt::mode(&expected) & 0o7022 == 0,
                "installed executable has unsafe permissions"
            );
            let content_sha256 = sha256_hex(&mut file)?;
            anyhow::ensure!(
                held_matches(checksum, &content_sha256, &mut file)?,
                "installed executable differs from signed release digest"
            );
            Ok(Self {
                _copy_lock: None,
                _private_dir: None,
                installed_path: exec_path.clone(),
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
    pub fn prepare_for_probe(path: &Path, checksum: &str) -> Result<Self> {
        let mut probe = Self::hold(path, Some(checksum), false)?;
        // Like confined_command, attach_std must name the held probe, not an old updater's candidate.
        probe.installed_path.clone_from(&probe.exec_path);
        Ok(probe)
    }

    /// A source Home's `dev_mode = true` start: the same held bytes, no digest.
    pub(crate) fn unchecked(path: &Path) -> Result<Self> {
        Self::hold(path, None, true)
    }

    fn hold(path: &Path, checksum: Option<&str>, durable_copy: bool) -> Result<Self> {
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
                installed_path: path.to_path_buf(),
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
                    exec_path: path.to_path_buf(),
                    installed_path: path.to_path_buf(),
                    content_sha256,
                    checksum: None,
                });
            }
            if durable_copy {
                if let Some((exec_path, copy_lock)) = running_copy_of(&content_sha256) {
                    return Ok(Self {
                        _copy_lock: Some(copy_lock),
                        _private_dir: None,
                        exec_path,
                        installed_path: path.to_path_buf(),
                        content_sha256,
                        checksum: checksum.map(str::to_owned),
                    });
                }
            }
            let private_dir = tempfile::Builder::new()
                .prefix(EXEC_COPY_PREFIX)
                .tempdir()?;
            let mut directory_mode = fs::metadata(private_dir.path())?.permissions();
            directory_mode.set_mode(0o700);
            fs::set_permissions(private_dir.path(), directory_mode)?;
            // Lock before the byte copy so a crash mid-copy is reaped, and a
            // live copy cannot be reaped.
            let copy_lock = create_exec_copy_lock(private_dir.path())?;
            let exec_path = private_dir.path().join("executable");
            let mut copy = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&exec_path)?;
            file.seek(SeekFrom::Start(0))?;
            #[cfg(test)]
            crate::install_transaction::room_for(&exec_path)?;
            elastos_common::program_copy::copy_program(&mut file, &mut copy)?;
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
            anyhow::ensure!(
                sha256_hex(&mut copy)? == content_sha256,
                "private executable copy differs from the held executable"
            );
            copy.set_permissions(fs::Permissions::from_mode(0o500))?;
            // Age starts when the copy is ready, so a slow copy is not reaped.
            copy_lock.set_modified(std::time::SystemTime::now())?;
            Ok(Self {
                _copy_lock: Some(copy_lock),
                _private_dir: Some(private_dir),
                exec_path,
                installed_path: path.to_path_buf(),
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
            use std::os::unix::process::CommandExt;

            let mut argv = Vec::new();
            argv.push(CString::new(self.installed_path.as_os_str().as_bytes())?);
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
            let fd = self.file.as_raw_fd();
            unsafe {
                command.pre_exec(move || {
                    // Script interpreters reopen the descriptor after exec.
                    if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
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
            use std::os::unix::process::CommandExt;
            let _ = clear_env;
            command.arg0(&self.installed_path);
            // This value may go, with its copy, as soon as the program runs.
            elastos_common::first_check::let_macos_check([self.exec_path.clone()]);
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let _ = (command, clear_env);
        }
        Ok(())
    }

    /// The one way to start a helper program from these checked bytes. The
    /// plan's box is applied after fork and before exec; when it cannot be,
    /// this or the spawn fails and the helper never runs. The environment is
    /// empty: the caller adds only what the helper needs.
    pub fn confined_command(
        &self,
        plan: elastos_runtime::provider::FencePlan,
    ) -> Result<std::process::Command> {
        let command = plan.command(&self.exec_path).map_err(anyhow::Error::msg)?;
        // This value may go, with its copy, as soon as the program runs.
        #[cfg(target_os = "macos")]
        elastos_common::first_check::let_macos_check([self.exec_path.clone()]);
        #[cfg(target_os = "linux")]
        let command = {
            use std::os::fd::AsRawFd;
            use std::os::unix::process::CommandExt;
            let mut command = command;
            let fd = self.file.as_raw_fd();
            // A script interpreter reopens /proc/self/fd/N after exec.
            unsafe {
                command.pre_exec(move || {
                    if libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
            command
        };
        Ok(command)
    }

    pub fn attach_tokio(
        &self,
        command: &mut tokio::process::Command,
        clear_env: bool,
    ) -> Result<()> {
        self.attach_std(command.as_std_mut(), clear_env)
    }
}

/// A private copy that macOS still checks stays, with its lock, until the answer.
#[cfg(target_os = "macos")]
impl Drop for VerifiedExecutable {
    fn drop(&mut self) {
        if let Some(dir) = self._private_dir.take() {
            let folder = dir.path().to_path_buf();
            let held = (self._copy_lock.take(), dir);
            elastos_common::first_check::remove_after_check(&folder, held);
        }
    }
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
        private_dir_in(&std::env::temp_dir())
    }

    fn private_dir_in(temp: &Path) -> PathBuf {
        let dir = tempfile::Builder::new()
            .prefix(EXEC_COPY_PREFIX)
            .tempdir_in(temp)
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
    fn a_running_copy_whose_program_does_not_know_the_lock_is_kept_until_it_ends() {
        const RUNS: &str = "ELASTOS_TEST_RUNS_FROM_A_COPY";
        if std::env::var_os(RUNS).is_some() {
            std::thread::sleep(std::time::Duration::from_secs(120));
            return;
        }
        // This test's own program, started from a copy as an older updater is. It never takes the lock.
        let program = std::env::current_exe().unwrap();
        let checksum = sha256_hex(&mut File::open(&program).unwrap()).unwrap();
        let mut prepared =
            VerifiedExecutable::prepare(&program, &format!("sha256:{checksum}")).unwrap();
        let copy = prepared.exec_path().to_path_buf();
        let dir = copy.parent().unwrap().to_path_buf();
        // It is ended below, and must not be held by macOS any more by then.
        elastos_common::first_check::let_macos_check([copy.clone()]);
        let mut child = std::process::Command::new(&copy)
            .args(["--exact", "setup::verified_executable::tests::a_running_copy_whose_program_does_not_know_the_lock_is_kept_until_it_ends"])
            .env(RUNS, "1")
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        prepared.persist_private_copy();
        drop(prepared); // exec closes the lock of the program before it in the same way

        age(&dir);
        age(&dir.join(EXEC_COPY_LOCK));
        reap_dead_exec_copies();
        let kept = copy.exists();
        let running = child.try_wait().unwrap().is_none();
        child.kill().unwrap();
        child.wait().unwrap();
        let left = dir.exists();
        let _open = File::open(&copy); // a process that only reads it does not keep it
        reap_dead_exec_copies();
        if left {
            wait_until_reaped(
                &dir,
                "the copy of an updater that was killed was left behind",
            );
        }
        assert!(running, "the program did not run");
        assert!(kept, "the copy was removed under the running program");
    }

    #[test]
    fn a_running_lockless_copy_is_kept_until_the_program_ends() {
        const RUNS: &str = "ELASTOS_TEST_RUNS_FROM_A_LOCKLESS_COPY";
        if std::env::var_os(RUNS).is_some() {
            std::thread::sleep(std::time::Duration::from_secs(120));
            return;
        }
        struct RunningCopy {
            child: std::process::Child,
            dir: PathBuf,
        }
        impl Drop for RunningCopy {
            fn drop(&mut self) {
                let _ = self.child.kill();
                let _ = self.child.wait();
                let _ = fs::remove_dir_all(&self.dir);
            }
        }
        let dir = private_dir();
        let copy = dir.join("executable");
        fs::copy(std::env::current_exe().unwrap(), &copy).unwrap();
        fs::set_permissions(&copy, fs::Permissions::from_mode(0o500)).unwrap();
        assert!(
            fs::symlink_metadata(dir.join(EXEC_COPY_LOCK)).is_err(),
            "the lockless copy still has a lock file"
        );
        // It is ended below, and must not be held by macOS any more by then.
        elastos_common::first_check::let_macos_check([copy.clone()]);
        let child = std::process::Command::new(&copy)
            .args(["--exact", "setup::verified_executable::tests::a_running_lockless_copy_is_kept_until_the_program_ends"])
            .env(RUNS, "1")
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let mut running = RunningCopy {
            child,
            dir: dir.clone(),
        };
        let started = fs::canonicalize(&copy).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while running_programs().is_none_or(|programs| !programs.contains(&started)) {
            assert!(
                std::time::Instant::now() < deadline,
                "the program did not start from the lockless copy"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        age(&dir);
        reap_dead_exec_copies();
        let kept = copy.exists();
        let still = running.child.try_wait().unwrap().is_none();
        running.child.kill().unwrap();
        running.child.wait().unwrap();
        let left = dir.exists();
        reap_dead_exec_copies();
        if left {
            wait_until_reaped(
                &dir,
                "the lockless copy of a program that was killed was left behind",
            );
        }
        assert!(still, "the program did not run");
        assert!(
            kept,
            "the lockless copy was removed under the running program"
        );
    }

    #[test]
    fn the_program_list_is_read_once_only_when_an_old_copy_needs_it() {
        struct ReadableAgain;
        impl Drop for ReadableAgain {
            fn drop(&mut self) {
                PROGRAM_LIST_UNREADABLE.with(|flag| flag.set(false));
            }
        }
        let temp = tempfile::tempdir().unwrap();
        let young = private_dir_in(temp.path());
        PROGRAM_LIST_READS.with(|reads| reads.set(0));
        reap_dead_exec_copies_in(temp.path());
        assert_eq!(
            PROGRAM_LIST_READS.with(|reads| reads.get()),
            0,
            "the program list was read when no old copy needed it"
        );
        assert!(young.exists(), "a new lockless copy was reaped");

        age(&young);
        let old = private_dir_in(temp.path());
        fs::write(old.join("executable"), b"copy").unwrap();
        age(&old);
        PROGRAM_LIST_READS.with(|reads| reads.set(0));
        reap_dead_exec_copies_in(temp.path());
        assert_eq!(
            PROGRAM_LIST_READS.with(|reads| reads.get()),
            1,
            "the program list was not read once for the old copies"
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while young.exists() || old.exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "an old unused copy was left behind"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
            reap_dead_exec_copies_in(temp.path());
        }

        let kept = private_dir_in(temp.path());
        fs::write(kept.join("executable"), b"copy").unwrap();
        age(&kept);
        PROGRAM_LIST_UNREADABLE.with(|flag| flag.set(true));
        let _restore = ReadableAgain;
        PROGRAM_LIST_READS.with(|reads| reads.set(0));
        reap_dead_exec_copies_in(temp.path());
        assert_eq!(
            PROGRAM_LIST_READS.with(|reads| reads.get()),
            1,
            "an unreadable program list was not asked once"
        );
        assert!(
            kept.exists(),
            "a copy was removed when the program list could not be read"
        );
        drop(_restore);
        reap_dead_exec_copies_in(temp.path());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while kept.exists() {
            assert!(
                std::time::Instant::now() < deadline,
                "an old unused copy stayed after the program list could be read"
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
            reap_dead_exec_copies_in(temp.path());
        }
        let _ = fs::remove_dir_all(&young);
    }

    #[test]
    fn a_copy_stays_when_nobody_can_tell_what_runs() {
        let dir = private_dir();
        let copy = dir.join("executable");
        fs::write(&copy, b"copy").unwrap();
        assert!(is_running(&copy, None));
        let other = [dir.join("another")];
        assert!(!is_running(&copy, Some(&other)));
        let same = [fs::canonicalize(&copy).unwrap()];
        assert!(is_running(&copy, Some(&same)));
        fs::remove_dir_all(&dir).unwrap();
        // This process is one of them, so the list tells something.
        let own = fs::canonicalize(std::env::current_exe().unwrap()).unwrap();
        assert!(running_programs().is_some_and(|programs| programs.contains(&own)));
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

    /// Home may end a program right after its start and remove its copy. macOS
    /// must have checked the copy before that.
    #[test]
    fn a_program_from_its_private_copy_is_not_held_at_its_start() {
        use elastos_common::first_check::{new_program, starts_held};
        use elastos_runtime::provider::FencePlan;
        for boxed in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let installed = dir.path().join("installed");
            new_program(&installed);
            let digest = sha256_hex(&mut File::open(&installed).unwrap()).unwrap();
            let checksum = format!("sha256:{digest}");
            let image = VerifiedExecutable::prepare(&installed, &checksum).unwrap();
            assert_ne!(image.exec_path(), installed);
            let mut command = std::process::Command::new(image.exec_path());
            if boxed {
                // The start itself is without the box, whose own work before
                // the program would hide that macOS holds it.
                let plan = FencePlan::helper(None, Default::default()).unwrap();
                image.confined_command(plan).unwrap();
            } else {
                image.attach_std(&mut command, false).unwrap();
            }
            let held = starts_held(&mut command);
            assert!(!held, "macOS still had to check it, boxed: {boxed}");
        }
    }

    /// A copy that an ended process left behind goes when Home starts next.
    #[test]
    fn home_removes_left_copies_when_it_starts() {
        use elastos_common::test_process::TestCommand as _;
        const ALONE: &str = "ELASTOS_TEST_LEFT_COPY";
        if std::env::var_os(ALONE).is_none() {
            let temp = tempfile::tempdir().unwrap();
            let name = "setup::verified_executable::tests::home_removes_left_copies_when_it_starts";
            let ran = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", name])
                .env(ALONE, "1")
                .env("TMPDIR", temp.path())
                .test_output()
                .unwrap();
            let said = String::from_utf8_lossy(&ran.stdout);
            assert!(ran.status.success() && said.contains("1 passed"), "{said}");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let installed = dir.path().join("installed");
        fs::write(&installed, [0xcf, 0xfa, 0xed, 0xfe]).unwrap();
        let digest = sha256_hex(&mut File::open(&installed).unwrap()).unwrap();
        let probe = VerifiedExecutable::prepare_for_probe(&installed, &format!("sha256:{digest}"));
        let mut probe = probe.unwrap();
        let left = probe._private_dir.take().unwrap().keep();
        drop(probe);
        age(&left);
        age(&left.join(EXEC_COPY_LOCK));
        let home = dir.path().join("home");
        fs::create_dir(&home).unwrap();
        let young = private_dir();
        drop(create_exec_copy_lock(&young).unwrap());
        let host = crate::host_lock::start_host_for_agents(&home, "gateway", "fixture", |_| Ok(()));
        let _host = host.unwrap();
        assert!(!left.exists(), "the left copy stayed after Home started");
        assert!(young.exists(), "a young copy was removed");
        assert!(reap_dead_exec_copies_in(&std::env::temp_dir()));
        age(&young.join(EXEC_COPY_LOCK));
        assert!(!reap_dead_exec_copies_in(&std::env::temp_dir()));
        assert!(!young.exists(), "the young copy stayed once it was old");
    }

    /// When macOS has not answered its check, the start goes on, and the copy
    /// stays with its lock until that answer has come.
    #[test]
    fn a_copy_that_macos_still_checks_stays_until_the_answer() {
        use elastos_common::first_check::slow_check;
        use elastos_runtime::provider::FencePlan;
        for boxed in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let installed = dir.path().join("installed");
            fs::write(&installed, [0xcf, 0xfa, 0xed, 0xfe]).unwrap();
            let digest = sha256_hex(&mut File::open(&installed).unwrap()).unwrap();
            let image = VerifiedExecutable::prepare(&installed, &format!("sha256:{digest}"));
            let image = image.unwrap();
            let copy = image.exec_path().to_path_buf();
            let folder = copy.parent().unwrap().to_path_buf();
            let ((), slow) = slow_check(|| {
                if boxed {
                    let plan = FencePlan::helper(None, Default::default()).unwrap();
                    image.confined_command(plan).unwrap();
                } else {
                    let mut command = std::process::Command::new(&copy);
                    image.attach_std(&mut command, false).unwrap();
                }
            });
            drop(image);
            assert!(copy.exists(), "the copy went while macOS checked it");
            age(&folder);
            age(&folder.join(EXEC_COPY_LOCK));
            reap_dead_exec_copies();
            assert!(copy.exists(), "the copy was reaped while macOS checked it");
            drop(slow);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while folder.exists() {
                assert!(std::time::Instant::now() < deadline, "the copy stayed");
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
    }

    /// Without room for a private copy the installed file runs, and still only
    /// with the signed bytes.
    #[test]
    fn a_full_disk_starts_the_installed_file_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("elastos");
        fs::write(&path, b"signed").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        let digest = sha256_hex(&mut File::open(&path).unwrap()).unwrap();
        let checksum = format!("sha256:{digest}");
        let _full = crate::install_transaction::FullDisk::when(|path| {
            path.file_name().is_some_and(|name| name == "executable")
        });
        assert!(VerifiedExecutable::prepare(&path, &checksum).is_err());
        let held = VerifiedExecutable::prepare_with_any_room(&path, &checksum).unwrap();
        assert_eq!(held.exec_path(), path);
        fs::write(&path, b"changed").unwrap();
        assert!(VerifiedExecutable::prepare_with_any_room(&path, &checksum).is_err());
    }

    #[test]
    fn a_start_shares_the_running_copy_only_if_it_is_private_and_has_the_same_bytes() {
        use std::os::unix::fs::MetadataExt;
        let dir = private_dir();
        let exe = dir.join("executable");
        drop(create_exec_copy_lock(&dir).unwrap());
        let write = |bytes: &[u8]| {
            let _ = fs::remove_file(&exe);
            fs::write(&exe, bytes).unwrap();
            fs::set_permissions(&exe, fs::Permissions::from_mode(0o500)).unwrap();
            let meta = fs::metadata(&exe).unwrap();
            (meta.dev(), meta.ino())
        };
        let digest = hex::encode(sha2::Sha256::digest(b"program"));
        let image = write(b"program");
        age(&dir.join(EXEC_COPY_LOCK));
        let (path, lock) = checked_copy(&exe, image, &digest).unwrap();
        assert_eq!(path, exe);
        assert!(!copy_is_old(&lock.metadata().unwrap()));
        let other = File::open(dir.join(EXEC_COPY_LOCK)).unwrap();
        assert!(other.try_lock().is_err(), "the shared copy is not held");
        drop(lock);

        // Another file than the one that runs, even with the same bytes.
        assert!(checked_copy(&exe, (image.0, image.1 + 1), &digest).is_none());
        // Other bytes, in the program or asked for.
        assert!(checked_copy(&exe, image, &"0".repeat(64)).is_none());
        let changed = write(b"progrem");
        assert!(checked_copy(&exe, changed, &digest).is_none());
        // A file that others can write or reach under another name.
        let image = write(b"program");
        for mode in [0o700, 0o520, 0o502, 0o4500] {
            fs::set_permissions(&exe, fs::Permissions::from_mode(mode)).unwrap();
            assert!(checked_copy(&exe, image, &digest).is_none(), "{mode:o}");
        }
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o500)).unwrap();
        assert!(checked_copy(&exe, image, &digest).is_some());
        fs::hard_link(&exe, dir.join("second")).unwrap();
        assert!(checked_copy(&exe, image, &digest).is_none());
        fs::remove_file(dir.join("second")).unwrap();
        // A folder that others can open, and one without its lock.
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(checked_copy(&exe, image, &digest).is_none());
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        fs::remove_file(dir.join(EXEC_COPY_LOCK)).unwrap();
        assert!(checked_copy(&exe, image, &digest).is_none());
        // This program does not run from a private copy, so it shares none.
        assert!(running_copy_of(&digest).is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_the_last_program_that_runs_from_a_copy_removes_it() {
        const RUNS: &str = "ELASTOS_TEST_RUNS_FROM_A_SHARED_COPY";
        if std::env::var_os(RUNS).is_some() {
            let _ = std::io::stdin().read_to_end(&mut Vec::new());
            return;
        }
        let dir = private_dir();
        let exe = dir.join("executable");
        fs::write(&exe, b"copy").unwrap();
        let own = fs::canonicalize(&exe).unwrap();
        let another = PathBuf::from("/bin/sleep");
        assert!(shared(
            &exe,
            Some(vec![own.clone(), another.clone(), own.clone()])
        ));
        assert!(!shared(&exe, Some(vec![own.clone(), another])));
        assert!(shared(&exe, None), "nobody can tell what runs");
        // Two programs from one copy: it stays until the second has ended.
        fs::remove_file(&exe).unwrap();
        fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o500)).unwrap();
        // They are ended below, and must not be held by macOS any more by then.
        elastos_common::first_check::let_macos_check([exe.clone()]);
        let start = || {
            std::process::Command::new(&exe)
                .args(["--exact", "setup::verified_executable::tests::only_the_last_program_that_runs_from_a_copy_removes_it"])
                .env(RUNS, "1")
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap()
        };
        let (mut one, mut two) = (start(), start());
        remove_last_used_copy(&dir);
        let kept = exe.exists();
        for child in [&mut one, &mut two] {
            child.kill().unwrap();
            child.wait().unwrap();
        }
        assert!(kept, "the copy was removed under two running programs");
        remove_last_used_copy(&dir);
        assert!(!dir.exists());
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

/// The private copy this process runs from, if every byte of it is the program
/// that is to be started. macOS examines a new program file of this size for a
/// second before it runs; this one it has examined. The caller has the same
/// checked, private and read-only file as with a new copy of its own.
#[cfg(target_os = "macos")]
fn running_copy_of(content_sha256: &str) -> Option<(PathBuf, File)> {
    let exe = std::env::current_exe().ok()?;
    let image = crate::running_executable::mapped_executable_identity().ok()?;
    checked_copy(&exe, image, content_sha256)
}

#[cfg(target_os = "macos")]
fn checked_copy(exe: &Path, image: (u64, u64), content_sha256: &str) -> Option<(PathBuf, File)> {
    use std::os::unix::fs::MetadataExt;
    let copy_lock = open_exec_copy_lock(&private_exec_dir(exe)?).ok()?;
    let mut copy = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(exe)
        .ok()?;
    let meta = copy.metadata().ok()?;
    let private = meta.is_file()
        && meta.nlink() == 1
        && meta.uid() == unsafe { libc::geteuid() }
        && meta.mode() & 0o7777 == 0o500
        && (meta.dev(), meta.ino()) == image;
    if !private || sha256_hex(&mut copy).ok()? != content_sha256 {
        return None;
    }
    // The next program has the time of a new copy to take the lock.
    copy_lock.set_modified(std::time::SystemTime::now()).ok()?;
    Some((exe.to_path_buf(), copy_lock))
}

/// Holds the caller's private exec copy until drop, then removes it, unless
/// another process runs from it.
#[cfg(target_os = "macos")]
pub struct ExecCopyGuard {
    dir: PathBuf,
    _lock: File,
}

#[cfg(target_os = "macos")]
impl Drop for ExecCopyGuard {
    fn drop(&mut self) {
        remove_last_used_copy(&self.dir);
    }
}

/// The last process that runs from a copy removes it. If that cannot be told,
/// the copy stays for [`reap_dead_exec_copies`] of a later start.
#[cfg(target_os = "macos")]
fn remove_last_used_copy(dir: &Path) {
    if !shared(&dir.join("executable"), running_programs()) {
        let _ = fs::remove_dir_all(dir);
    }
}

/// Whether more than this process runs from its file. Not being able to tell
/// counts as yes.
#[cfg(target_os = "macos")]
fn shared(exe: &Path, programs: Option<Vec<PathBuf>>) -> bool {
    match (programs, fs::canonicalize(exe)) {
        (Some(programs), Ok(exe)) => programs.iter().filter(|other| **other == exe).count() > 1,
        (_, exe) => exe.is_ok(),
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
    remove_last_used_copy(&dir);
}

#[cfg(target_os = "macos")]
fn copy_is_old(meta: &fs::Metadata) -> bool {
    matches!(meta.modified().ok().and_then(|m| m.elapsed().ok()), Some(age) if age >= COPY_REAP_AFTER)
}

#[cfg(all(test, target_os = "macos"))]
thread_local! {
    static PROGRAM_LIST_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static PROGRAM_LIST_UNREADABLE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The program file of every process of this user. `None` when that cannot be told.
#[cfg(target_os = "macos")]
fn running_programs() -> Option<Vec<PathBuf>> {
    #[cfg(test)]
    {
        PROGRAM_LIST_READS.with(|reads| reads.set(reads.get() + 1));
        if PROGRAM_LIST_UNREADABLE.with(|flag| flag.get()) {
            return None;
        }
    }
    use std::os::unix::ffi::OsStrExt;
    // PROC_UID_ONLY from the SDK's sys/proc_info.h; libc exports the API.
    const PROC_UID_ONLY: u32 = 4;
    // SAFETY: a buffer of `size` bytes, or none when only the size is asked for.
    let list = |pids: *mut libc::pid_t, size: usize| unsafe {
        let user = libc::geteuid();
        libc::proc_listpids(PROC_UID_ONLY, user, pids.cast(), size as libc::c_int).max(0) as usize
    };
    // Room for processes that start between the two questions.
    let mut pids = vec![0; list(std::ptr::null_mut(), 0) / size_of::<libc::pid_t>() + 1024];
    let size = std::mem::size_of_val(pids.as_slice());
    let found = list(pids.as_mut_ptr(), size) / size_of::<libc::pid_t>();
    if found == 0 || found == pids.len() {
        return None;
    }
    let mut programs = Vec::new();
    for pid in &pids[..found] {
        let mut path = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        // SAFETY: the buffer is `path`, writable and exactly as long as stated.
        let length =
            unsafe { libc::proc_pidpath(*pid, path.as_mut_ptr().cast(), path.len() as u32) };
        if length > 0 {
            let path = std::ffi::OsStr::from_bytes(&path[..length as usize]);
            programs.push(PathBuf::from(path));
        } else if !matches!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH | libc::ENOENT) // it has ended, or its file is gone already
        ) {
            return None;
        }
    }
    Some(programs)
}

/// Whether a process runs from this file; one that only has it open does not count.
/// Not being able to tell counts as yes.
#[cfg(target_os = "macos")]
fn is_running(exe: &Path, programs: Option<&[PathBuf]>) -> bool {
    programs.is_none_or(|programs| match fs::canonicalize(exe) {
        Ok(exe) => programs.contains(&exe),
        Err(error) => error.kind() != std::io::ErrorKind::NotFound,
    })
}

/// An old copy that clean-up may remove once it knows what runs.
#[cfg(target_os = "macos")]
enum OldCopy {
    WithoutLock {
        dir: PathBuf,
        dir_meta: fs::Metadata,
    },
    WithLock {
        dir: PathBuf,
        dir_meta: fs::Metadata,
        lock_path: PathBuf,
        lock_meta: fs::Metadata,
        _lock: File,
    },
}

/// Deletes old unused copies. No lock: name and owner only. A young or held lock stays, and so
/// does a copy that runs, with or without a lock file: an updater from 2.0.2 does not know the
/// lock of the copy it was started from. The program list is read once, and only when an old
/// copy needs that answer. When the list cannot be read, every copy stays.
#[cfg(target_os = "macos")]
pub(crate) fn reap_dead_exec_copies() {
    reap_dead_exec_copies_in(&std::env::temp_dir());
}

/// As Home starts: removes the copies that ended processes left. A copy that
/// is still young is looked at again once it is old.
#[cfg(target_os = "macos")]
pub(crate) fn reap_left_exec_copies() {
    static LATER: std::sync::Once = std::sync::Once::new();
    if !reap_dead_exec_copies_in(&std::env::temp_dir()) {
        return;
    }
    LATER.call_once(|| {
        let later = std::thread::Builder::new()
            .name("exec-copy-cleanup".into())
            .spawn(|| {
                std::thread::sleep(COPY_REAP_AFTER + std::time::Duration::from_secs(1));
                reap_dead_exec_copies();
            });
        if let Err(error) = later {
            tracing::warn!("later clean-up of program copies did not start: {error}");
        }
    });
}

/// Answers whether a copy is still too young to be removed.
#[cfg(target_os = "macos")]
fn reap_dead_exec_copies_in(temp: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(entries) = fs::read_dir(temp) else {
        return false;
    };
    let mut young = false;
    let mut old_copies = Vec::new();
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
                old_copies.push(OldCopy::WithoutLock { dir, dir_meta });
                continue;
            }
            Err(error) => {
                young |= error.kind() == std::io::ErrorKind::NotFound;
                continue;
            }
        };
        if !copy_is_old(&lock_meta) {
            young = true;
            continue;
        }
        if !lock_meta.is_file()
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
        old_copies.push(OldCopy::WithLock {
            dir,
            dir_meta,
            lock_path,
            lock_meta,
            _lock: lock,
        });
    }
    if old_copies.is_empty() {
        return young;
    }
    let Some(programs) = running_programs() else {
        return young;
    };
    for copy in old_copies {
        match copy {
            OldCopy::WithoutLock { dir, dir_meta } => {
                if is_running(&dir.join("executable"), Some(programs.as_slice())) {
                    continue;
                }
                let lock_path = dir.join(EXEC_COPY_LOCK);
                if fs::symlink_metadata(&dir).is_ok_and(|again| {
                    (again.dev(), again.ino(), again.uid(), again.mode() & 0o777)
                        == (dir_meta.dev(), dir_meta.ino(), dir_meta.uid(), 0o700)
                }) && fs::symlink_metadata(&lock_path)
                    .is_err_and(|err| err.kind() == std::io::ErrorKind::NotFound)
                {
                    let _ = fs::remove_dir_all(&dir);
                }
            }
            OldCopy::WithLock {
                dir,
                dir_meta,
                lock_path,
                lock_meta,
                _lock,
            } => {
                if is_running(&dir.join("executable"), Some(programs.as_slice())) {
                    continue;
                }
                let Ok(current_dir) = fs::symlink_metadata(&dir) else {
                    continue;
                };
                let Ok(current_lock) = fs::symlink_metadata(&lock_path) else {
                    continue;
                };
                if (current_dir.dev(), current_dir.ino()) != (dir_meta.dev(), dir_meta.ino())
                    || (current_lock.dev(), current_lock.ino())
                        != (lock_meta.dev(), lock_meta.ino())
                {
                    continue;
                }
                let _ = fs::remove_dir_all(&dir);
            }
        }
    }
    young
}

fn sha256_hex(file: &mut File) -> Result<String> {
    crate::running_executable::sha256_of_file(file)
}

#[cfg(test)]
mod name_tests {
    use super::*;
    use std::process::{Command, Stdio};

    /// `install.sh` stops only a process whose command names the installed file.
    #[test]
    fn the_process_list_names_the_installed_file_not_the_checked_copy() {
        use elastos_common::test_process::TestCommand as _;
        const CHILD: &str = "ELASTOS_NAMED_CHILD";
        if std::env::var_os(CHILD).is_some() {
            // Until the test ends it. The end of its input could stay away, as a
            // program that another test starts at that moment holds a copy.
            loop {
                std::thread::park();
            }
        }
        let root = tempfile::tempdir().unwrap();
        let installed = root.path().join("elastos");
        let this = std::env::current_exe().unwrap();
        crate::test_support::copy_program(&this, &installed, 0o755);
        let checksum = format!(
            "sha256:{}",
            sha256_hex(&mut File::open(&installed).unwrap()).unwrap()
        );
        let image = VerifiedExecutable::prepare(&installed, &checksum).unwrap();
        assert_ne!(image.exec_path(), installed);
        let name = "setup::verified_executable::name_tests::the_process_list_names_the_installed_file_not_the_checked_copy";
        let mut command = Command::new(image.exec_path());
        command
            .args(["--exact", name])
            .env(CHILD, "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null());
        image.attach_std(&mut command, false).unwrap();
        let mut child = command.spawn().unwrap();
        let listed = Command::new("ps")
            .args(["-ww", "-p", &child.id().to_string(), "-o", "command="])
            .test_output()
            .unwrap();
        // It still ran when it was listed.
        assert!(child.try_wait().unwrap().is_none());
        child.kill().unwrap();
        child.wait().unwrap();
        let listed = String::from_utf8_lossy(&listed.stdout).into_owned();
        assert!(
            listed.starts_with(&format!("{} --exact ", installed.display())),
            "{listed}"
        );
    }
}
