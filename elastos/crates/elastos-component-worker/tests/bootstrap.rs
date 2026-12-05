#![cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
use elastos_runtime::provider::{BridgeProviderConfig, CheckedExecutable, ProviderBridge};
use sha2::{Digest, Sha256};

#[tokio::test]
async fn checked_worker_reaches_ready_without_provider_init() {
    let binary = std::path::Path::new(env!("CARGO_BIN_EXE_elastos-component-worker"));
    let digest = format!(
        "sha256:{}",
        hex::encode(Sha256::digest(std::fs::read(binary).unwrap()))
    );
    let data = tempfile::tempdir().unwrap();
    let checked = CheckedExecutable::pinned(binary, &digest)
        .unwrap()
        .with_home_data_dir(data.path());
    let authority = serde_json::from_value(serde_json::json!({
        "reason":"isolated worker bootstrap", "capabilities":[], "audit_events":[], "rights":[]
    }))
    .unwrap();
    // A provider Init carrying this value would make the worker refuse Ready.
    let config = BridgeProviderConfig {
        base_path: "planted-private-config".into(),
        ..Default::default()
    };
    let worker = ProviderBridge::spawn_path_allow(
        "elastos-component-worker",
        &authority,
        &checked,
        data.path(),
        config,
    )
    .await
    .unwrap();
    // S1 settles cleanly on EOF, without sending a provider Shutdown.
    worker.bridge().shutdown().await.unwrap();
    worker.bridge().shutdown().await.unwrap();
}

#[tokio::test]
async fn checked_worker_replacement_is_refused() {
    let data = tempfile::tempdir().unwrap();
    let binary = data.path().join("replacement");
    std::fs::write(&binary, b"different executable").unwrap();
    let checked =
        CheckedExecutable::pinned(&binary, &format!("sha256:{}", "00".repeat(32))).unwrap();
    let authority = serde_json::from_value(serde_json::json!({
        "reason":"replacement plant", "capabilities":[], "audit_events":[], "rights":[]
    }))
    .unwrap();
    assert!(ProviderBridge::spawn_path_allow(
        "elastos-component-worker",
        &authority,
        &checked,
        data.path(),
        BridgeProviderConfig::default()
    )
    .await
    .is_err());
}

#[tokio::test]
async fn worker_refuses_post_ready_application_data() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_elastos-component-worker"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = child.stdout.take().unwrap();
    input
        .write_all(b"{\"op\":\"launch_verified\"}\n")
        .await
        .unwrap();
    let mut ready = [0; 15];
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        output.read_exact(&mut ready),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(&ready, b"{\"ready\":true}\n");
    input.write_all(b"L").await.unwrap();
    let status = tokio::time::timeout(std::time::Duration::from_secs(2), child.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(
        !status.success(),
        "S1 must refuse application data after Ready"
    );
}

#[cfg(target_os = "macos")]
mod parent_loss {
    use std::io::{self, Write};
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    const TEST: &str = "parent_loss::real_worker_dies_before_launch_input";
    const ROLE: &str = "ELASTOS_BOOTSTRAP_HOME_FIXTURE";
    const BOUND: Duration = Duration::from_secs(2);

    // On a failed assertion, settle Home and its worker group. Cleanup happens
    // after the measured verdict, so it cannot turn a surviving worker green.
    struct Cleanup {
        home: std::process::Child,
        worker: i32,
    }

    impl Drop for Cleanup {
        fn drop(&mut self) {
            if self.worker > 1 {
                unsafe { libc::kill(-self.worker, libc::SIGKILL) };
            }
            let _ = self.home.kill();
            let _ = self.home.wait();
            let deadline = Instant::now() + BOUND;
            while self.worker > 1 && !group_absent(self.worker) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    fn esrch(target: i32) -> bool {
        (unsafe { libc::kill(target, 0) }) == -1
            && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    }

    fn group_absent(worker: i32) -> bool {
        worker > 1 && esrch(worker) && esrch(-worker)
    }

    fn worker_pid(output: &mut impl AsRawFd) -> i32 {
        let deadline = Instant::now() + BOUND;
        let mut line = Vec::new();
        loop {
            assert!(Instant::now() < deadline, "Home PID handshake timed out");
            let mut poll = libc::pollfd {
                fd: output.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            assert!(unsafe { libc::poll(&mut poll, 1, 100) } >= 0);
            if poll.revents == 0 {
                continue;
            }
            let mut byte = 0u8;
            assert_eq!(
                unsafe { libc::read(output.as_raw_fd(), (&mut byte as *mut u8).cast(), 1) },
                1,
                "Home ended before publishing its worker PID"
            );
            if byte == b'\n' {
                let text = String::from_utf8(std::mem::take(&mut line)).unwrap();
                // The test harness can prefix its test name to this line.
                if let Some((_, pid)) = text.split_once("worker=") {
                    return pid.parse().unwrap();
                }
            } else {
                line.push(byte);
                assert!(line.len() < 256);
            }
        }
    }

    #[test]
    fn real_worker_dies_before_launch_input() {
        if std::env::var_os(ROLE).is_some() {
            // Home owns the real production executable, with the observer's
            // pipe as stdin. No launch_verified bytes are sent in this test.
            let mut worker = Command::new(env!("CARGO_BIN_EXE_elastos-component-worker"))
                .stdin(Stdio::inherit())
                .stdout(Stdio::null())
                .process_group(0)
                .spawn()
                .unwrap();
            println!("worker={}", worker.id());
            io::stdout().flush().unwrap();
            let _ = worker.wait();
            panic!("worker ended before Home loss");
        }
        let home = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", TEST, "--nocapture", "--test-threads=1"])
            .env(ROLE, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut cleanup = Cleanup { home, worker: 0 };
        // Keep this writer alive through the verdict. Home's death cannot
        // release the worker through EOF, even if main blocks on launch input.
        let writer = cleanup.home.stdin.take().unwrap();
        let mut output = cleanup.home.stdout.take().unwrap();
        let worker = worker_pid(&mut output);
        cleanup.worker = worker;
        assert!(worker > 1);
        assert_eq!(unsafe { libc::getpgid(worker) }, worker);
        assert_eq!(unsafe { libc::kill(worker, 0) }, 0);
        assert!(cleanup.home.try_wait().unwrap().is_none());
        let killed = Instant::now();
        cleanup.home.kill().unwrap(); // SIGKILL, before any launch input.
        cleanup.home.wait().unwrap();
        while !group_absent(worker) && killed.elapsed() < BOUND {
            std::thread::sleep(Duration::from_millis(5));
        }
        let gone = group_absent(worker);
        let elapsed = killed.elapsed();
        println!(
            "N04 real_worker pre_launch_input=true bound_ms={} elapsed_ms={} group_absent={gone}",
            BOUND.as_millis(),
            elapsed.as_millis()
        );
        if !gone {
            let mut info: libc::proc_bsdshortinfo = unsafe { std::mem::zeroed() };
            let bytes = unsafe {
                libc::proc_pidinfo(
                    worker,
                    libc::PROC_PIDT_SHORTBSDINFO,
                    0,
                    (&mut info as *mut libc::proc_bsdshortinfo).cast(),
                    std::mem::size_of_val(&info) as libc::c_int,
                )
            };
            eprintln!(
                "worker={worker} info_bytes={bytes} status={} parent={} group={}",
                info.pbsi_status, info.pbsi_ppid, info.pbsi_pgid
            );
        }
        assert!(
            gone && elapsed <= BOUND,
            "real worker group survived Home loss before launch input"
        );
        cleanup.worker = 0;
        drop(writer);
    }
}
