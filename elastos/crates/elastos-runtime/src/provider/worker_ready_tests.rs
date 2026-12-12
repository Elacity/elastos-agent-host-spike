use super::*;
use std::time::Duration;

async fn ready_failure(reply: &'static [u8], expected: &str, hang: bool) {
    use super::super::os_entry::WorkerStderr;
    use std::io::Write;
    let (home, mut worker) = tokio::io::duplex(128);
    let (read, write) = tokio::io::split(home);
    let bridge = ProviderBridge::from_io(tokio::io::BufReader::new(read), write);
    let (stderr, mut stderr_write) = std::io::pipe().unwrap();
    *bridge.worker_stderr.lock().unwrap() =
        Some(WorkerStderr::spawn(OwnedFd::from(stderr)).unwrap());
    stderr_write
        .write_all(b"fenced worker stderr sentinel")
        .unwrap();
    drop(stderr_write);
    *bridge.omitted_libraries.lock().unwrap() = vec!["optional loader plant".into()];
    let task = tokio::spawn(async move {
        use tokio::io::AsyncReadExt;
        let mut verified = [0; 25];
        worker.read_exact(&mut verified).await.unwrap();
        assert_eq!(&verified, b"{\"op\":\"launch_verified\"}\n");
        worker.write_all(reply).await.unwrap();
        if hang {
            std::future::pending::<()>().await;
        }
    });
    let error = bridge
        .worker_ready(Duration::from_millis(50))
        .await
        .unwrap_err();
    assert!(
        matches!(&error, BridgeError::InitFailed(detail) if detail.contains(expected)),
        "{error}"
    );
    assert!(
        error.to_string().contains("worker stderr sentinel"),
        "{error}"
    );
    task.abort();
    assert!(match task.await {
        Ok(()) => true,
        Err(error) => error.is_cancelled(),
    });
}

#[tokio::test]
async fn worker_ready_refusal_names_cause() {
    ready_failure(b"{\"ready\":false}\n", "was refused", false).await;
}
#[tokio::test]
async fn worker_ready_timeout_names_cause() {
    ready_failure(b"", "timed out", true).await;
}
#[tokio::test]
async fn worker_ready_wrong_reply_names_cause() {
    ready_failure(b"{\"other\":true}\n", "wrong reply", false).await;
    ready_failure(b"x\n", "wrong reply", false).await;
    ready_failure(b"0123456789abcdef", "wrong reply", false).await;
}
#[tokio::test]
async fn worker_ready_early_exit_names_cause_and_loader() {
    ready_failure(b"", "exited early", false).await;
    ready_failure(b"", "optional loader plant", false).await;
}

#[tokio::test]
async fn worker_ready_stderr_is_bounded_without_pipe_eof() {
    use super::super::os_entry::WorkerStderr;
    use std::io::Write;
    for length in [32, 17 * 1024, 80 * 1024] {
        let (home, mut worker) = tokio::io::duplex(128);
        let (read, write) = tokio::io::split(home);
        let bridge = ProviderBridge::from_io(tokio::io::BufReader::new(read), write);
        let (stderr, mut writer) = std::io::pipe().unwrap();
        *bridge.worker_stderr.lock().unwrap() =
            Some(WorkerStderr::spawn(OwnedFd::from(stderr)).unwrap());
        writer.write_all(&vec![b'x'; length]).unwrap();
        let task = tokio::spawn(async move {
            use tokio::io::AsyncReadExt;
            let mut verified = [0; 25];
            worker.read_exact(&mut verified).await.unwrap();
        });
        let error = bridge
            .worker_ready(Duration::from_millis(50))
            .await
            .unwrap_err();
        let text = error.to_string();
        assert!(text.contains("exited early"), "{text}");
        let captured = text.split("worker stderr (up to 16 KiB): ").nth(1).unwrap();
        assert_eq!(captured.len(), length.min(16 * 1024));
        assert!(bridge.worker_stderr.lock().unwrap().is_none());
        // Keep the pipe writer alive until after worker_ready: an unbounded or
        // blocking EOF wait would hang here.
        drop(writer);
        task.await.unwrap();
    }
}

// Exercise the drainer without OS launch timing or the async blocking pool.
#[test]
fn worker_stderr_drains_large_output_with_capture_kept_or_dropped() {
    use super::super::os_entry::WorkerStderr;
    use std::io::Write;
    for keep_capture in [true, false] {
        let (read, mut write) = std::io::pipe().unwrap();
        let mut capture = Some(WorkerStderr::spawn(OwnedFd::from(read)).unwrap());
        if !keep_capture {
            drop(capture.take());
        }
        let (done, finished) = std::sync::mpsc::sync_channel(1);
        let writer = std::thread::spawn(move || {
            write.write_all(&vec![b'A'; 16 * 1024]).unwrap();
            write.write_all(&vec![b'B'; 80 * 1024]).unwrap();
            // Return the open writer so capture collection also proves that
            // reaching the cap is sufficient while EOF is still pending.
            done.send(write).unwrap();
        });
        let write = finished
            .recv_timeout(Duration::from_secs(5))
            .expect("the drainer must consume all output even after capture is dropped");
        writer.join().unwrap();
        if let Some(capture) = capture {
            let (bytes, error) = capture.take_bounded(Duration::from_millis(250));
            assert_eq!(bytes, vec![b'A'; 16 * 1024]);
            assert_eq!(error, None);
        }
        drop(write);
    }
}

#[cfg(all(
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
mod native {
    use super::*;
    // Native replacement rows also prove ownership of the failed child and the
    // macOS copy. They require sandbox-exec on Mac or Landlock/seccomp on Linux.
    async fn native_ready_failure(body: &str, expected: &str) {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("replacement.c");
        let binary = temp.path().join("replacement");
        std::fs::write(&source, format!(
        "#include <unistd.h>\nint main(void) {{ write(1, \"B\", 1); char b[25]; unsigned n=0; while(n<25) {{ int r=read(0,b+n,25-n); if(r<=0)return 2; n+=r; }} {body} }}"
    )).unwrap();
        let result = std::process::Command::new("cc")
            .args(["-Wall", "-Werror", "-o"])
            .arg(&binary)
            .arg(&source)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let authority = serde_json::from_value(serde_json::json!({
            "reason":"worker Ready replacement", "capabilities":[], "audit_events":[], "rights":[]
        }))
        .unwrap();
        let stdio = ProviderBridge::protocol_pipes().unwrap();
        use crate::provider::os_entry;
        let admission = os_entry::admit_path_allow("elastos-component-worker", &authority).unwrap();
        let checked = CheckedExecutable::for_test(&binary);
        let prepared = os_entry::prepare_executable(&checked).await.unwrap();
        let launched =
            os_entry::start_path_allow(admission, &checked, prepared, temp.path(), stdio).unwrap();
        let pid = launched.pid;
        let bridge = ProviderBridge::bridge_from_launch(launched).unwrap();
        #[cfg(target_os = "macos")]
        let copy = bridge
            .executable_copy
            .lock()
            .await
            .as_ref()
            .unwrap()
            .exec_path()
            .to_path_buf();
        // Require execution of the planted replacement, rather than accepting
        // an earlier sandbox-exec refusal as the planted early-exit cause.
        let mut booted = [0];
        tokio::time::timeout(INIT_TIMEOUT, async {
            use tokio::io::AsyncReadExt;
            bridge.io.lock().await.reader.read_exact(&mut booted).await
        })
        .await
        .unwrap()
        .expect("the replacement must execute under its OS fence before the Ready fault");
        assert_eq!(&booted, b"B");
        let error = bridge
            .worker_ready(Duration::from_millis(100))
            .await
            .unwrap_err();
        assert!(
            matches!(&error, BridgeError::InitFailed(detail) if detail.contains(expected)),
            "{error}"
        );
        assert!(bridge.fork.lock().await.is_none());
        let mut status = 0;
        assert_eq!(
            unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) },
            -1
        );
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ECHILD)
        );
        #[cfg(target_os = "macos")]
        {
            assert!(bridge.executable_copy.lock().await.is_none());
            assert!(!copy.exists());
        }
    }
    #[tokio::test]
    async fn worker_ready_native_refusal_reaps_and_removes_copy() {
        native_ready_failure(
            r#"write(1, "{\"ready\":false}\n", 16); for(;;) pause();"#,
            "was refused",
        )
        .await;
    }
    #[tokio::test]
    async fn worker_ready_native_timeout_reaps_and_removes_copy() {
        native_ready_failure("for(;;) pause();", "timed out").await;
    }
    #[tokio::test]
    async fn worker_ready_native_wrong_reply_reaps_and_removes_copy() {
        native_ready_failure(
            r#"write(1, "{\"other\":true}\n", 15); for(;;) pause();"#,
            "wrong reply",
        )
        .await;
    }
    #[tokio::test]
    async fn worker_ready_native_early_exit_reaps_and_removes_copy() {
        native_ready_failure(
            r#"write(2, "native stderr sentinel", 22); return 3;"#,
            "native stderr sentinel",
        )
        .await;
    }

    #[tokio::test]
    async fn worker_ready_native_large_stderr_before_and_after_ready_does_not_hang() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("large_stderr_ready.c");
        let binary = temp.path().join("large_stderr_ready");
        std::fs::write(
            &source,
            r#"#include <errno.h>
#include <stddef.h>
#include <unistd.h>
static int write_all(int fd, const char *buf, size_t len) {
    size_t sent = 0;
    while (sent < len) {
        ssize_t n = write(fd, buf + sent, len - sent);
        if (n < 0 && errno == EINTR) continue;
        if (n <= 0) return -1;
        sent += (size_t)n;
    }
    return 0;
}
int main(void) {
    if (write_all(1, "B", 1) != 0) return 1;
    char verified[25];
    size_t got = 0;
    while (got < sizeof(verified)) {
        ssize_t r = read(0, verified + got, sizeof(verified) - got);
        if (r < 0 && errno == EINTR) continue;
        if (r <= 0) return 2;
        got += (size_t)r;
    }
    char chunk[4096];
    for (size_t i = 0; i < sizeof(chunk); i++) chunk[i] = 'E';
    for (int i = 0; i < 20; i++) {
        if (write_all(2, chunk, sizeof(chunk)) != 0) return 3;
    }
    if (write_all(1, "{\"ready\":true}\n", 15) != 0) return 4;
    for (int i = 0; i < 20; i++) {
        if (write_all(2, chunk, sizeof(chunk)) != 0) return 5;
    }
    if (write_all(1, "D", 1) != 0) return 6;
    char eof;
    return read(0, &eof, 1) == 0 ? 0 : 7;
}
"#,
        )
        .unwrap();
        let compiled = std::process::Command::new("cc")
            .args(["-Wall", "-Werror", "-o"])
            .arg(&binary)
            .arg(&source)
            .output()
            .unwrap();
        assert!(
            compiled.status.success(),
            "{}",
            String::from_utf8_lossy(&compiled.stderr)
        );
        let authority = serde_json::from_value(serde_json::json!({
            "reason":"worker large stderr", "capabilities":[], "audit_events":[], "rights":[]
        }))
        .unwrap();
        // Launch includes synchronous OS setup. Start the pipe-progress deadline
        // after the fenced replacement has executed, as in the failure rows.
        let stdio = ProviderBridge::protocol_pipes().unwrap();
        use crate::provider::os_entry;
        let admission = os_entry::admit_path_allow("elastos-component-worker", &authority).unwrap();
        let checked = CheckedExecutable::for_test(&binary);
        let prepared = os_entry::prepare_executable(&checked).await.unwrap();
        let launched =
            os_entry::start_path_allow(admission, &checked, prepared, temp.path(), stdio).unwrap();
        let mut bridge = ProviderBridge::bridge_from_launch(launched).unwrap();
        bridge.tail.worker = true;
        let mut booted = [0];
        tokio::time::timeout(INIT_TIMEOUT, async {
            use tokio::io::AsyncReadExt;
            bridge.io.lock().await.reader.read_exact(&mut booted).await
        })
        .await
        .expect("the fenced replacement must start")
        .unwrap();
        assert_eq!(&booted, b"B");
        bridge
            .worker_ready(Duration::from_secs(5))
            .await
            .expect("writing more than 64 KiB to stderr before Ready must reach Ready");
        assert!(bridge.worker_stderr.lock().unwrap().is_none());
        #[cfg(target_os = "macos")]
        let copy = bridge
            .executable_copy
            .lock()
            .await
            .as_ref()
            .unwrap()
            .exec_path()
            .to_path_buf();
        let mut done = [0];
        tokio::time::timeout(Duration::from_secs(5), async {
            use tokio::io::AsyncReadExt;
            bridge.io.lock().await.reader.read_exact(&mut done).await
        })
        .await
        .expect("writing more than 64 KiB to stderr after Ready must not hang")
        .expect("worker must finish writing stderr after Ready without EPIPE");
        assert_eq!(&done, b"D");
        bridge.shutdown().await.unwrap();
        #[cfg(target_os = "macos")]
        assert!(!copy.exists());
    }

    #[tokio::test]
    async fn worker_ready_native_large_stderr_before_exit_is_bounded() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("large_stderr_exit.c");
        let binary = temp.path().join("large_stderr_exit");
        std::fs::write(
            &source,
            r#"#include <errno.h>
#include <stddef.h>
#include <unistd.h>
static int write_all(int fd, const char *buf, size_t len) {
    size_t sent = 0;
    while (sent < len) {
        ssize_t n = write(fd, buf + sent, len - sent);
        if (n < 0 && errno == EINTR) continue;
        if (n <= 0) return -1;
        sent += (size_t)n;
    }
    return 0;
}
int main(void) {
    if (write_all(1, "B", 1) != 0) return 1;
    char verified[25];
    size_t got = 0;
    while (got < sizeof(verified)) {
        ssize_t r = read(0, verified + got, sizeof(verified) - got);
        if (r < 0 && errno == EINTR) continue;
        if (r <= 0) return 2;
        got += (size_t)r;
    }
    if (write_all(2, "large stderr sentinel:", 22) != 0) return 3;
    char chunk[4096];
    for (size_t i = 0; i < sizeof(chunk); i++) chunk[i] = 'x';
    for (int i = 0; i < 20; i++) {
        if (write_all(2, chunk, sizeof(chunk)) != 0) return 4;
    }
    return 5;
}
"#,
        )
        .unwrap();
        let compiled = std::process::Command::new("cc")
            .args(["-Wall", "-Werror", "-o"])
            .arg(&binary)
            .arg(&source)
            .output()
            .unwrap();
        assert!(
            compiled.status.success(),
            "{}",
            String::from_utf8_lossy(&compiled.stderr)
        );
        let authority = serde_json::from_value(serde_json::json!({
            "reason":"worker large stderr exit", "capabilities":[], "audit_events":[], "rights":[]
        }))
        .unwrap();
        let stdio = ProviderBridge::protocol_pipes().unwrap();
        use crate::provider::os_entry;
        let admission = os_entry::admit_path_allow("elastos-component-worker", &authority).unwrap();
        let checked = CheckedExecutable::for_test(&binary);
        let prepared = os_entry::prepare_executable(&checked).await.unwrap();
        let launched =
            os_entry::start_path_allow(admission, &checked, prepared, temp.path(), stdio).unwrap();
        let pid = launched.pid;
        let bridge = ProviderBridge::bridge_from_launch(launched).unwrap();
        #[cfg(target_os = "macos")]
        let copy = bridge
            .executable_copy
            .lock()
            .await
            .as_ref()
            .unwrap()
            .exec_path()
            .to_path_buf();
        let mut booted = [0];
        tokio::time::timeout(INIT_TIMEOUT, async {
            use tokio::io::AsyncReadExt;
            bridge.io.lock().await.reader.read_exact(&mut booted).await
        })
        .await
        .unwrap()
        .expect("worker must execute under its OS fence");
        assert_eq!(&booted, b"B");
        let error = bridge
            .worker_ready(Duration::from_secs(5))
            .await
            .unwrap_err();
        let text = error.to_string();
        assert!(text.contains("exited early"), "{text}");
        assert!(text.contains("large stderr sentinel:"), "{text}");
        let captured = text.split("worker stderr (up to 16 KiB): ").nth(1).unwrap();
        assert_eq!(captured.len(), 16 * 1024);
        assert!(bridge.fork.lock().await.is_none());
        let mut status = 0;
        assert_eq!(
            unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) },
            -1
        );
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ECHILD)
        );
        #[cfg(target_os = "macos")]
        {
            assert!(bridge.executable_copy.lock().await.is_none());
            assert!(!copy.exists());
        }
    }
}

#[cfg(any(
    elastos_unsupported_os_check,
    not(any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    ))
))]
#[tokio::test]
async fn unsupported_os_worker_path_allow_refuses_before_spawn() {
    let temp = tempfile::tempdir().unwrap();
    let binary = temp.path().join("worker");
    std::fs::copy(std::env::current_exe().unwrap(), &binary).unwrap();
    let authority = serde_json::from_value(serde_json::json!({
        "reason":"unsupported OS worker refusal", "capabilities":[], "audit_events":[], "rights":[]
    }))
    .unwrap();
    let error = ProviderBridge::spawn_path_allow(
        "elastos-component-worker",
        &authority,
        &CheckedExecutable::for_test(&binary),
        temp.path(),
        ProviderConfig::default(),
    )
    .await
    .err()
    .expect("unsupported OS refuses worker launch");
    assert!(matches!(error, BridgeError::Refused(reason)
        if reason == "provider start is refused: this operating system has no confinement, so the provider binary does not start"));
}
