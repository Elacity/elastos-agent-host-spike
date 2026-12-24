//! Isolated signal tests shared by the gateway and serve test binaries.
use super::enclave;
use std::path::{Path, PathBuf};

/// Declared after the host guard, so its check precedes both fallback drops.
pub(super) struct BeforeGuardDrop(PathBuf);

impl Drop for BeforeGuardDrop {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            assert!(
                !self.0.try_exists().unwrap(),
                "host left the slot for the guard to wipe"
            );
        }
    }
}

pub(super) fn activate(
    host: Option<&enclave::HostEnclaves>,
    data: &Path,
) -> Option<BeforeGuardDrop> {
    let report = PathBuf::from(std::env::var_os("ELASTOS_ENCLAVE_REPORT")?);
    let manager = &host.expect("primary host owns enclaves").manager;
    let id = enclave::EnclaveId::parse("stop-slot").unwrap();
    let handle = manager.create_enclave(id).unwrap();
    let path = enclave::EnclaveRelPath::parse("secret").unwrap();
    handle.write_file(&path, b"plaintext-sentinel").unwrap();
    std::fs::write(report.join("enclave-activated"), b"1").unwrap();
    Some(BeforeGuardDrop(data.join("enclaves/stop-slot")))
}

pub(super) async fn prove_enclave_shutdown(
    test_name: &str,
    kind: &str,
    signal: i32,
    ready_limit: std::time::Duration,
) {
    let home = tempfile::tempdir().unwrap();
    let report = home.path().join("report");
    std::fs::create_dir_all(&report).unwrap();
    let mut child = KillHost(
        std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test_name, "--nocapture"])
            .current_dir(home.path())
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", home.path())
            .env("XDG_DATA_HOME", home.path())
            .env("ELASTOS_ENCLAVE_SHUTDOWN_CHILD", "1")
            .env("ELASTOS_ENCLAVE_REPORT", &report)
            .stdin(std::process::Stdio::null())
            .stdout(std::fs::File::create(report.join("child-out")).unwrap())
            .stderr(std::fs::File::create(report.join("child-err")).unwrap())
            .spawn()
            .unwrap(),
    );
    let ready_deadline = std::time::Instant::now() + ready_limit;
    loop {
        // The host makes this file and then writes its address into it.
        let ready = std::fs::read(report.join("host-ready")).is_ok_and(|said| !said.is_empty());
        let activated = report.join("enclave-activated").is_file();
        if ready && activated {
            break;
        }
        if let Some(status) = child.0.try_wait().unwrap() {
            panic!(
                "host exited before it was ready ({status}): {}",
                child_tail(&report)
            );
        }
        if std::time::Instant::now() > ready_deadline {
            panic!("host was not ready: {}", child_tail(&report));
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_health(
        kind,
        &std::fs::read_to_string(report.join("host-ready")).unwrap(),
    );
    let data = std::path::PathBuf::from(
        std::fs::read_to_string(report.join("data-dir"))
            .unwrap()
            .trim(),
    );
    let slot = data.join("enclaves").join("stop-slot");
    assert!(
        slot.is_dir(),
        "enclave was not created at {}",
        slot.display()
    );
    assert!(
        child.0.try_wait().unwrap().is_none(),
        "host exited before the signal"
    );
    // Keep the request body outstanding until the child has exited.
    let _request = (kind == "serve" && signal == libc::SIGTERM).then(|| {
        let port = std::fs::read_to_string(report.join("host-ready")).unwrap();
        unfinished_request(port.trim())
    });
    let pid = child.0.id() as i32;
    assert_eq!(unsafe { libc::kill(pid, signal) }, 0, "signal the host");
    let stop_deadline = std::time::Instant::now()
        + std::time::Duration::from_secs(if kind == "serve" { 8 } else { 20 });
    let status = loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            break status;
        }
        if std::time::Instant::now() > stop_deadline {
            panic!("host stayed up after the signal: {}", child_tail(&report));
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    };
    assert!(
        status.success() && status.code() == Some(0),
        "host exit {status}: {}",
        child_tail(&report)
    );
    if kind != "serve" {
        assert!(
            report.join("control-plane").is_file(),
            "the host bypassed the control plane"
        );
    }
    let gone = std::fs::symlink_metadata(&slot).unwrap_err();
    assert_eq!(
        gone.raw_os_error(),
        Some(libc::ENOENT),
        "slot {} remained after shutdown",
        slot.display()
    );
}

fn unfinished_request(port: &str) -> std::net::TcpStream {
    use std::io::{Read, Write};
    let host = format!("127.0.0.1:{port}");
    let mut socket = std::net::TcpStream::connect(&host).unwrap();
    socket
        .set_read_timeout(Some(std::time::Duration::from_secs(3)))
        .unwrap();
    write!(socket, "POST /api/auth/attach HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: 64\r\nExpect: 100-continue\r\n\r\n").unwrap();
    let mut reply = [0; 12];
    socket.read_exact(&mut reply).unwrap();
    assert_eq!(
        &reply, b"HTTP/1.1 100",
        "the handler must be reading the body"
    );
    socket
}

fn assert_health(kind: &str, ready: &str) {
    if kind == "public" {
        return;
    }
    let (host, path) = if kind == "serve" {
        (format!("127.0.0.1:{}", ready.trim()), "/api/health")
    } else {
        let base = ready.trim().trim_end_matches('/');
        let base = base.strip_suffix("/home").unwrap_or(base);
        let host = base
            .trim_start_matches("http://")
            .trim_start_matches("https://");
        let host = host.split('/').next().unwrap_or(host);
        (host.to_string(), "/healthz")
    };
    let mut status = 0;
    for _ in 0..50 {
        if let Ok(mut stream) = std::net::TcpStream::connect(&host) {
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
            let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(2)));
            let request =
                format!("GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n");
            if std::io::Write::write_all(&mut stream, request.as_bytes()).is_ok() {
                let mut buf = Vec::new();
                let _ = std::io::Read::read_to_end(&mut stream, &mut buf);
                let text = String::from_utf8_lossy(&buf);
                status = text
                    .split_whitespace()
                    .nth(1)
                    .and_then(|code| code.parse().ok())
                    .unwrap_or(0);
                if status == 200 {
                    return;
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    panic!("health {host}{path} returned {status}");
}

fn child_tail(report: &std::path::Path) -> String {
    let mut text = String::new();
    for name in ["child-out", "child-err"] {
        if let Ok(bytes) = std::fs::read(report.join(name)) {
            let lossy = String::from_utf8_lossy(&bytes);
            let start = lossy.len().saturating_sub(2000);
            text.push_str(&lossy[lossy.ceil_char_boundary(start)..]);
        }
    }
    text
}

struct KillHost(std::process::Child);
impl Drop for KillHost {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}
