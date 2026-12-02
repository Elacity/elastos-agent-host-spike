use super::*;
use std::time::Duration;

async fn ready_failure(reply: &'static [u8], expected: &str, hang: bool) {
    let (home, mut worker) = tokio::io::duplex(128);
    let (read, write) = tokio::io::split(home);
    let bridge = ProviderBridge::from_io(tokio::io::BufReader::new(read), write);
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
    let (input, output, stdio) = ProviderBridge::protocol_pipes().unwrap();
    let launched = super::super::os_entry::start_path_allow(
        "elastos-component-worker",
        &authority,
        &CheckedExecutable::for_test(&binary),
        temp.path(),
        stdio,
    )
    .unwrap();
    drop((input, output));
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
    native_ready_failure("return 3;", "exited early").await;
}
