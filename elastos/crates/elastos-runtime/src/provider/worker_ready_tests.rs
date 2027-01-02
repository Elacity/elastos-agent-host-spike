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

#[tokio::test]
async fn p213_channel_refuses_writes_after_shutdown() {
    let mut bridge = ProviderBridge::from_io(tokio::io::empty(), tokio::io::sink());
    bridge.tail.worker = true;
    let mut channel = Confined::from_ready_worker(bridge)
        .into_worker_channel()
        .unwrap();
    channel.write_all(b"before shutdown").await.unwrap();
    channel.shutdown().await.unwrap();
    channel.shutdown().await.unwrap();
    let error = channel.write_all(b"after shutdown").await.unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
}

#[tokio::test]
async fn p213_stopped_worker_refuses_channel_transfer() {
    let mut bridge = ProviderBridge::from_io(
        tokio::io::BufReader::new(&b"{\"status\":\"ok\"}\n"[..]),
        tokio::io::sink(),
    );
    bridge.tail.worker = true;
    let confined = Confined::from_ready_worker(bridge);
    confined.bridge().shutdown().await.unwrap();
    assert!(matches!(
        confined.into_worker_channel(),
        Err(BridgeError::Refused(_))
    ));
}

#[tokio::test]
async fn p213_non_worker_refuses_channel_transfer() {
    let bridge = ProviderBridge::from_io(tokio::io::empty(), tokio::io::sink());
    let confined = Confined::from_ready_worker(bridge);
    assert!(matches!(
        confined.into_worker_channel(),
        Err(BridgeError::Refused(detail)) if detail.contains("channel requires a ready worker")
    ));
}

#[tokio::test]
async fn p213_shared_pipes_refuse_channel_transfer() {
    let mut bridge = ProviderBridge::from_io(tokio::io::empty(), tokio::io::sink());
    bridge.tail.worker = true;
    let confined = Confined::from_ready_worker(bridge);
    let held = Arc::clone(&confined.bridge().io);
    assert!(matches!(confined.into_worker_channel(),
        Err(BridgeError::Refused(detail)) if detail == "worker pipes are shared"));
    drop(held);
}

// Hold the transport lock so each shutdown has started and remains pending.
// Dropping the future models cancellation at an await before completion.
#[tokio::test]
async fn p213_cancelled_shutdown_refuses_channel_transfer() {
    for protocol_only in [false, true] {
        let mut bridge = ProviderBridge::from_io(tokio::io::empty(), tokio::io::sink());
        bridge.tail.worker = true;
        let confined = Confined::from_ready_worker(bridge);
        let held = confined.bridge().io.lock().await;
        {
            let shutdown = async {
                if protocol_only {
                    confined.bridge().protocol_shutdown().await
                } else {
                    confined.bridge().shutdown().await
                }
            };
            tokio::pin!(shutdown);
            assert!(
                std::future::poll_fn(|cx| Poll::Ready(std::future::Future::poll(
                    shutdown.as_mut(),
                    cx
                )))
                .await
                .is_pending()
            );
        }
        assert!(!confined
            .bridge()
            .shutdown_completed
            .load(std::sync::atomic::Ordering::Acquire));
        drop(held);
        assert!(matches!(confined.into_worker_channel(),
            Err(BridgeError::Refused(detail)) if detail == "channel requires a ready worker"));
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
    use elastos_common::test_process::TestCommand as _;
    struct PipeEndId {
        dev: libc::dev_t,
        ino: libc::ino_t,
        mark: libc::c_int,
    }

    fn pipe_stat(fd: i32) -> Option<(libc::dev_t, libc::ino_t)> {
        let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
        if unsafe { libc::fstat(fd, stat.as_mut_ptr()) } != 0 {
            return None;
        }
        let stat = unsafe { stat.assume_init() };
        Some((stat.st_dev, stat.st_ino))
    }

    /// Mark this open-file description so a later `pipe` that reuses the inode
    /// is not counted. macOS recycles pipe inodes while other tests run.
    /// `F_SETNOSIGPIPE` is 73 and `F_GETNOSIGPIPE` is 74; this libc does not
    /// export them for macOS. A dup shares the mark. A new pipe does not.
    fn claim_pipe_end(fd: i32) -> libc::c_int {
        #[cfg(target_os = "macos")]
        unsafe {
            const SET_NOSIGPIPE: libc::c_int = 73;
            assert_eq!(libc::fcntl(fd, SET_NOSIGPIPE, 1), 0);
            1
        }
        #[cfg(target_os = "linux")]
        unsafe {
            let size = libc::fcntl(fd, libc::F_SETPIPE_SZ, 8192);
            assert!(size > 0, "the pipe end could not be marked");
            size
        }
    }

    fn pipe_mark(fd: i32) -> libc::c_int {
        #[cfg(target_os = "macos")]
        unsafe {
            const GET_NOSIGPIPE: libc::c_int = 74;
            libc::fcntl(fd, GET_NOSIGPIPE)
        }
        #[cfg(target_os = "linux")]
        unsafe {
            libc::fcntl(fd, libc::F_GETPIPE_SZ)
        }
    }

    fn capture_pipe_end(fd: i32) -> PipeEndId {
        let mark = claim_pipe_end(fd);
        let (dev, ino) = pipe_stat(fd).unwrap();
        PipeEndId { dev, ino, mark }
    }

    fn pipe_end_counts(ids: &[PipeEndId; 2]) -> [usize; 2] {
        let mut counts = [0; 2];
        for entry in std::fs::read_dir("/dev/fd").unwrap() {
            let name = entry.unwrap().file_name();
            let Some(fd) = name.to_str().and_then(|name| name.parse().ok()) else {
                continue;
            };
            let Some((dev, ino)) = pipe_stat(fd) else {
                continue;
            };
            let mark = pipe_mark(fd);
            for (index, id) in ids.iter().enumerate() {
                if id.dev == dev && id.ino == ino && id.mark == mark {
                    counts[index] += 1;
                }
            }
        }
        counts
    }

    fn build_channel(folder: &std::path::Path) -> CheckedExecutable {
        let source = folder.join("channel.c");
        let binary = folder.join("channel");
        std::fs::write(
            &source,
            r#"#include <unistd.h>
#include <string.h>
int main(void) {
    char verified[25];
    size_t got = 0;
    while (got < sizeof(verified)) {
        ssize_t n = read(0, verified + got, sizeof(verified) - got);
        if (n <= 0) return 1;
        got += (size_t)n;
    }
    if (memcmp(verified, "{\"op\":\"launch_verified\"}\n", 25)) return 2;
    if (write(1, "{\"ready\":true}\n", 15) != 15) return 3;
    char byte;
    while (read(0, &byte, 1) == 1) {
        if (write(1, &byte, 1) != 1) return 4;
    }
    return 0;
}
"#,
        )
        .unwrap();
        let compiled = std::process::Command::new("cc")
            .args(["-Wall", "-Werror", "-o"])
            .arg(&binary)
            .arg(&source)
            .test_output()
            .unwrap();
        assert!(
            compiled.status.success(),
            "{}",
            String::from_utf8_lossy(&compiled.stderr)
        );
        CheckedExecutable::for_test(&binary)
    }

    // Only this read-only helper is shared. Each launch still checks its
    // bytes and gets its own data folder, pipes and child.
    #[cfg(target_os = "macos")]
    fn channel_program() -> &'static CheckedExecutable {
        static CHANNEL: std::sync::OnceLock<(elastos_common::ProgramDir, CheckedExecutable)> =
            std::sync::OnceLock::new();
        &CHANNEL
            .get_or_init(|| {
                let dir = elastos_common::ProgramDir::new().unwrap();
                let copy = std::sync::Arc::new(crate::provider::CheckedCopy::default());
                let checked = build_channel(dir.path()).with_checked_copy(&copy);
                (dir, checked)
            })
            .1
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn channel_starts_share_one_checked_program() {
        let first = channel_program().verify_at_spawn().unwrap();
        let next = channel_program().verify_at_spawn().unwrap();
        assert_eq!(first.exec_path(), next.exec_path());
    }

    async fn admitted_channel() -> (Confined, libc::pid_t, [PipeEndId; 2]) {
        let temp = tempfile::tempdir().unwrap();
        #[cfg(target_os = "macos")]
        let checked = channel_program();
        #[cfg(target_os = "linux")]
        let checked = &build_channel(temp.path());
        let authority = serde_json::from_value(serde_json::json!({
            "reason":"one admitted child one channel", "capabilities":[], "audit_events":[], "rights":[]
        })).unwrap();
        let stdio = ProviderBridge::protocol_pipes().unwrap();
        let ids = [
            capture_pipe_end(stdio.to_child.as_raw_fd()),
            capture_pipe_end(stdio.from_child.as_raw_fd()),
        ];
        let before = pipe_end_counts(&ids);
        assert!(before.iter().all(|count| *count >= 1));
        use crate::provider::os_entry;
        let admission = os_entry::admit_path_allow("elastos-component-worker", &authority).unwrap();
        let prepared = os_entry::prepare_executable(checked).await.unwrap();
        let launched =
            os_entry::start_path_allow(admission, checked, prepared, temp.path(), stdio).unwrap();
        let pid = launched.pid;
        let mut bridge = ProviderBridge::bridge_from_launch(launched).unwrap();
        bridge.tail.worker = true;
        bridge.worker_ready(INIT_TIMEOUT).await.unwrap();
        assert_eq!(
            pipe_end_counts(&ids),
            [1, 1],
            "one Home end per pipe after one launch"
        );
        (Confined::from_ready_worker(bridge), pid, ids)
    }

    fn assert_reaped(pid: libc::pid_t) {
        let mut status = 0;
        assert_eq!(
            unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) },
            -1
        );
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ECHILD)
        );
    }

    // This pipe-only regression can run inside a sandbox that refuses a nested
    // OS fence. The admitted-child tests below retain the native launch gate.
    #[tokio::test]
    async fn p213_pipe_transfer_ownership() {
        use tokio::io::AsyncReadExt;
        let stdio = ProviderBridge::protocol_pipes().unwrap();
        let ids = [
            capture_pipe_end(stdio.to_child.as_raw_fd()),
            capture_pipe_end(stdio.from_child.as_raw_fd()),
        ];
        let mut input = tokio::fs::File::from_std(std::fs::File::from(stdio.stdin));
        let mut output = tokio::fs::File::from_std(std::fs::File::from(stdio.stdout));
        let peer = tokio::spawn(async move {
            let mut verified = [0; 25];
            input.read_exact(&mut verified).await.unwrap();
            assert_eq!(&verified, b"{\"op\":\"launch_verified\"}\n");
            output.write_all(b"{\"ready\":true}\n").await.unwrap();
            output.flush().await.unwrap();
        });
        let mut bridge = ProviderBridge::from_io(
            tokio::io::BufReader::new(tokio::fs::File::from_std(std::fs::File::from(
                stdio.from_child,
            ))),
            tokio::fs::File::from_std(std::fs::File::from(stdio.to_child)),
        );
        bridge.tail.worker = true;
        bridge.worker_ready(INIT_TIMEOUT).await.unwrap();
        peer.await.unwrap();
        assert_eq!(pipe_end_counts(&ids), [1, 1]);
        let confined = Confined::from_ready_worker(bridge);
        let WorkerChannel {
            io, _owner: bridge, ..
        } = confined.into_worker_channel().unwrap();
        assert_eq!(pipe_end_counts(&ids), [1, 1]);
        drop(io);
        assert_eq!(
            pipe_end_counts(&ids),
            [0, 0],
            "the bridge retains zero ends after take"
        );
        drop(bridge);
    }

    #[tokio::test]
    async fn p213_channel_shutdown_delivers_stdin_eof_with_reader_alive() {
        use tokio::io::AsyncReadExt;
        let stdio = ProviderBridge::protocol_pipes().unwrap();
        let mut child = tokio::process::Command::new("/bin/sh")
            .args([
                "-c",
                "while IFS= read -r line; do printf '%s\\n' \"$line\"; done; printf 'stdin EOF observed\\n'",
            ])
            .stdin(std::process::Stdio::from(stdio.stdin))
            .stdout(std::process::Stdio::from(stdio.stdout))
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut bridge = ProviderBridge::from_io(
            tokio::io::BufReader::new(tokio::fs::File::from_std(std::fs::File::from(
                stdio.from_child,
            ))),
            tokio::fs::File::from_std(std::fs::File::from(stdio.to_child)),
        );
        bridge.tail.worker = true;
        let channel = Confined::from_ready_worker(bridge)
            .into_worker_channel()
            .unwrap();
        let (mut reader, mut writer) = tokio::io::split(channel);
        writer.write_all(b"queued before shutdown\n").await.unwrap();
        // File writes can still be pending here. Shutdown must flush, then
        // close stdin even though both halves remain owned by this test.
        tokio::time::timeout(Duration::from_secs(3), writer.shutdown())
            .await
            .unwrap()
            .unwrap();
        writer.shutdown().await.unwrap();
        let mut reply = Vec::new();
        let received =
            tokio::time::timeout(Duration::from_secs(3), reader.read_to_end(&mut reply)).await;
        // Reap even on regression failure, before reporting the timeout.
        if received.is_err() {
            child.kill().await.unwrap();
        }
        let status = tokio::time::timeout(Duration::from_secs(3), child.wait())
            .await
            .unwrap_or_else(|_| panic!("worker stayed alive after closing its output"))
            .unwrap();
        received
            .expect("worker must observe stdin EOF while reader stays alive")
            .unwrap();
        assert!(status.success(), "worker exit status");
        assert_eq!(reply, b"queued before shutdown\nstdin EOF observed\n");
        drop((reader, writer));
    }

    #[tokio::test]
    async fn p213_one_admitted_child_one_channel() {
        use tokio::io::AsyncReadExt;
        let (confined, pid, ids) = admitted_channel().await;
        let mut channel = confined.into_worker_channel().unwrap();
        assert_eq!(pipe_end_counts(&ids), [1, 1]);
        assert_eq!(
            channel
                ._owner
                .fork
                .lock()
                .await
                .as_ref()
                .unwrap()
                .pid()
                .get(),
            pid
        );
        channel.write_all(b"one channel").await.unwrap();
        channel.flush().await.unwrap();
        let mut echoed = [0; 11];
        tokio::time::timeout(INIT_TIMEOUT, channel.read_exact(&mut echoed))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&echoed, b"one channel");
        drop(channel);
        assert_reaped(pid);
        assert_eq!(pipe_end_counts(&ids), [0, 0]);

        // Cancellation before the synchronous transfer runs still owns Confined.
        let (confined, pid, ids) = admitted_channel().await;
        let transfer = async move { confined.into_worker_channel() };
        drop(transfer);
        assert_reaped(pid);
        assert_eq!(pipe_end_counts(&ids), [0, 0]);

        // Dropping the new owner before its first read/write has the same cleanup.
        let (confined, pid, ids) = admitted_channel().await;
        drop(confined.into_worker_channel().unwrap());
        assert_reaped(pid);
        assert_eq!(pipe_end_counts(&ids), [0, 0]);
    }

    #[tokio::test]
    async fn p213_bridge_retains_zero_ends_after_take() {
        let (confined, pid, ids) = admitted_channel().await;
        let WorkerChannel {
            io, _owner: bridge, ..
        } = confined.into_worker_channel().unwrap();
        drop(io);
        assert_eq!(
            pipe_end_counts(&ids),
            [0, 0],
            "the live bridge must retain zero pipe ends"
        );
        drop(bridge);
        assert_reaped(pid);
    }

    #[tokio::test]
    async fn p213_shared_bridge_refuses_channel_transfer() {
        let (confined, pid, ids) = admitted_channel().await;
        let shared = confined.bridge().clone();
        assert!(matches!(
            confined.into_worker_channel(),
            Err(BridgeError::Refused(_))
        ));
        assert_eq!(pipe_end_counts(&ids), [1, 1]);
        drop(shared);
        assert_reaped(pid);
        assert_eq!(pipe_end_counts(&ids), [0, 0]);
    }

    #[tokio::test]
    async fn p213_cancelled_native_shutdown_refuses_transfer_and_reaps() {
        let (confined, pid, ids) = admitted_channel().await;
        let held = confined.bridge().io.lock().await;
        {
            let shutdown = confined.bridge().shutdown();
            tokio::pin!(shutdown);
            assert!(
                std::future::poll_fn(|cx| Poll::Ready(std::future::Future::poll(
                    shutdown.as_mut(),
                    cx
                )))
                .await
                .is_pending()
            );
        }
        drop(held);
        assert_reaped(pid);
        assert!(matches!(confined.into_worker_channel(),
            Err(BridgeError::Refused(detail)) if detail == "channel requires a ready worker"));
        assert_eq!(pipe_end_counts(&ids), [0, 0]);
    }

    #[tokio::test]
    async fn p213_shared_pipes_refuse_channel_transfer_and_reap() {
        let (confined, pid, ids) = admitted_channel().await;
        let held = Arc::clone(&confined.bridge().io);
        let result = confined.into_worker_channel();
        assert_reaped(pid);
        assert!(matches!(result,
            Err(BridgeError::Refused(detail)) if detail == "worker pipes are shared"));
        assert_eq!(pipe_end_counts(&ids), [1, 1]);
        drop(held);
        assert_eq!(pipe_end_counts(&ids), [0, 0]);
    }

    /// Runs `work` while the clock that its time limits read stands still. Then
    /// only what it waits for can end it. `INIT_TIMEOUT` of real time names a
    /// wait that has no end.
    async fn with_the_clock_stopped<T>(work: impl std::future::Future<Output = T>) -> T {
        tokio::time::pause();
        let end = std::time::Instant::now() + INIT_TIMEOUT;
        let mut work = std::pin::pin!(work);
        let done = std::future::poll_fn(|cx| {
            let done = work.as_mut().poll(cx);
            assert!(
                done.is_ready() || std::time::Instant::now() < end,
                "the program neither answered nor ended"
            );
            // A runtime with nothing to do would move a stopped clock on.
            cx.waker().wake_by_ref();
            done
        })
        .await;
        tokio::time::resume();
        done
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
            .test_output()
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
        // Only the silent program may meet the limit. The others answer or end
        // when they get a processor.
        let ready = bridge.worker_ready(Duration::from_millis(100));
        let error = if expected == "timed out" {
            ready.await
        } else {
            with_the_clock_stopped(ready).await
        }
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
    /// macOS starts the worker by its path. When the shared copy changed after
    /// its check, the worker that says Ready is ended and gets no app.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn a_worker_whose_copy_changed_at_its_start_is_ended() {
        let temp = tempfile::tempdir().unwrap();
        let (source, binary) = (temp.path().join("slow.c"), temp.path().join("slow"));
        std::fs::write(
            &source,
            r#"#include <unistd.h>
int main(void) { char b[25]; unsigned n = 0;
  while (n < 25) { int r = read(0, b + n, 25 - n); if (r <= 0) return 2; n += r; }
  sleep(3); write(1, "{\"ready\":true}\n", 15); for (;;) pause(); }"#,
        )
        .unwrap();
        let built = std::process::Command::new("cc")
            .args(["-Wall", "-Werror", "-o"])
            .args([&binary, &source])
            .test_status();
        assert!(built.unwrap().success());
        let authority = serde_json::from_value(serde_json::json!({
            "reason":"a changed copy", "capabilities":[], "audit_events":[], "rights":[]
        }))
        .unwrap();
        let copy = Arc::default();
        let checked = CheckedExecutable::for_test(&binary).with_checked_copy(&copy);
        let first = checked.verify_at_spawn().unwrap();
        let (path, program) = (first.exec_path().to_path_buf(), first.start_path().unwrap());
        drop(first);
        let running = || {
            let mut look = std::process::Command::new("pgrep");
            let found = look.arg("-f").arg(&program).test_output().unwrap();
            !found.stdout.is_empty()
        };
        let start = async || {
            let key = "elastos-component-worker";
            let none = Default::default();
            ProviderBridge::spawn_path_allow(key, &authority, &checked, temp.path(), none).await
        };
        let (started, ()) = tokio::join!(start(), async {
            while !running() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            // The same permission again: no byte differs, only the last change.
            let same = std::fs::metadata(&path).unwrap().permissions();
            std::fs::set_permissions(&path, same).unwrap();
        });
        assert!(
            matches!(&started, Err(BridgeError::Refused(why)) if why.contains("changed while it started")),
            "{:?}",
            started.err()
        );
        assert!(!running());
        // The next one starts from a new copy.
        let next = start().await.unwrap();
        // One whose copy is no longer held gets no app either.
        next.bridge().executable_copy.lock().await.take();
        let refused = next.bridge().confirm_copy().await;
        assert!(matches!(refused, Err(BridgeError::Refused(_))));
        assert!(!path.exists());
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
            .test_output()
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
            .test_output()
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
    let result = ProviderBridge::spawn_path_allow(
        "elastos-component-worker",
        &authority,
        &CheckedExecutable::for_test(&binary),
        temp.path(),
        ProviderConfig::default(),
    )
    .await;
    let Err(error) = result else {
        panic!("unsupported OS refuses worker launch");
    };
    assert!(matches!(error, BridgeError::Refused(reason)
        if reason == "provider start is refused: this operating system has no confinement, so the provider binary does not start"));
}
