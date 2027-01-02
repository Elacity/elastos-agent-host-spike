#![cfg(all(
    not(elastos_unsupported_os_check),
    any(target_arch = "x86_64", target_arch = "aarch64"),
    any(target_os = "linux", target_os = "macos")
))]

use elastos_server::{
    enclave::{EnclaveId, EnclaveManager, EnclaveRelPath},
    host_lock::acquire_host_process_lock,
};
use std::{
    env, fs,
    io::{self, BufRead, BufReader, Write},
    os::unix::process::ExitStatusExt,
    path::Path,
    process::{Child, ChildStdout, Command, Stdio},
};

const SECRET: &[u8] = b"foreign enclave plaintext sentinel";
fn subprocess(home: &Path, test: &str) -> anyhow::Result<Command> {
    let mut cmd = Command::new(env::current_exe()?);
    cmd.args(["--exact", test, "--nocapture"])
        .env("ENCLAVE_TEST_HOME", home);
    Ok(cmd)
}

struct Owner(Child, BufReader<ChildStdout>);
impl Drop for Owner {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
impl Owner {
    fn start(home: &Path, name: &str) -> anyhow::Result<Self> {
        let test = stringify!(killed_enclave_is_wiped_on_host_restart_while_live_enclave_survives);
        let mut child = subprocess(home, test)?
            .env("ENCLAVE_TEST_ID", name)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let output = BufReader::new(child.stdout.take().unwrap());
        let mut owner = Self(child, output);
        owner.ready()?;
        let slot = home.join("enclaves").join(name);
        for entry in fs::read_dir(slot)? {
            let bytes = fs::read(entry?.path())?;
            assert!(!bytes.windows(SECRET.len()).any(|w| w == SECRET));
        }
        Ok(owner)
    }
    fn ready(&mut self) -> io::Result<()> {
        for line in (&mut self.1).lines() {
            if line?.ends_with("enclave ready") {
                return Ok(());
            }
        }
        Err(io::Error::other("enclave child exited early"))
    }
    fn crash(mut self) -> io::Result<()> {
        self.0.kill()?;
        assert_eq!(self.0.wait()?.signal(), Some(libc::SIGKILL));
        Ok(())
    }
}

#[test]
fn killed_enclave_is_wiped_on_host_restart_while_live_enclave_survives() -> anyhow::Result<()> {
    if let Some(home) = env::var_os("ENCLAVE_TEST_HOME") {
        let manager = EnclaveManager::new(Path::new(&home))?;
        let handle = manager.create_enclave(EnclaveId::parse(&env::var("ENCLAVE_TEST_ID")?)?)?;
        let path = EnclaveRelPath::parse("data")?;
        handle.write_file(&path, SECRET)?;
        handle.write_file(&EnclaveRelPath::parse("other")?, SECRET)?;
        println!("enclave ready");
        for line in io::stdin().lock().lines() {
            assert_eq!(line?, "read");
            assert_eq!(handle.read_file(&path)?.as_slice(), SECRET);
            println!("enclave ready");
        }
        return Ok(());
    }
    let tmp = tempfile::tempdir()?;
    let home = tmp.path();
    // Some single-threaded runners call the test from a thread named "main".
    let crash = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("main".into())
            .spawn_scoped(scope, || Owner::start(home, "enc-crash"))?
            .join()
            .unwrap()
    })?;
    let mut live = Owner::start(home, "enc-live")?;
    let dead = home.join("enclaves/enc-crash");
    let survivor = home.join("enclaves/enc-live");
    let held = fs::File::open(dead.join("data"))?;
    assert!(held.metadata()?.len() > 0);
    crash.crash()?;
    let lock = acquire_host_process_lock(home, "serve", "fixture")?;
    assert_eq!(
        dead.symlink_metadata().unwrap_err().raw_os_error(),
        Some(libc::ENOENT)
    );
    assert_eq!(held.metadata()?.len(), 0);
    assert!(survivor.is_dir());
    writeln!(live.0.stdin.as_mut().unwrap(), "read")?;
    live.ready()?;
    live.crash()?;
    // A competing start cannot sweep until it owns the host lock.
    assert!(acquire_host_process_lock(home, "gateway", "fixture").is_err());
    assert!(survivor.is_dir());
    drop(lock);
    let _lock = acquire_host_process_lock(home, "serve", "fixture")?;
    assert_eq!(
        survivor.symlink_metadata().unwrap_err().raw_os_error(),
        Some(libc::ENOENT)
    );
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn rlimit_memlock_zero_refuses_enclave_creation_in_subprocess() -> anyhow::Result<()> {
    use elastos_common::test_process::TestCommand as _;
    if let Some(home) = env::var_os("ENCLAVE_TEST_HOME") {
        let zero = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: the limit is initialized and applies only to this child.
        assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_MEMLOCK, &zero) }, 0);
        let manager = EnclaveManager::new(Path::new(&home))?;
        assert!(matches!(
            manager.create_enclave(EnclaveId::parse("refused")?),
            Err(elastos_server::enclave::EnclaveError::MemoryLockFailed { .. })
        ));
        return Ok(());
    }
    let tmp = tempfile::tempdir()?;
    let test = stringify!(rlimit_memlock_zero_refuses_enclave_creation_in_subprocess);
    assert!(subprocess(tmp.path(), test)?.test_status()?.success());
    assert!(!tmp.path().join("enclaves").try_exists()?);
    Ok(())
}
