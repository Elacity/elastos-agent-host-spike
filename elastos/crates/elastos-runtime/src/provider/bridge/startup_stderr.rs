//! Linux stdio providers own untrusted stderr. Only fixed diagnostic text
//! from the end of startup output may cross the bridge.
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};

const LIMIT: usize = 2048;

pub(super) struct Capture {
    tail: Arc<Mutex<Option<VecDeque<u8>>>>,
    drain: tokio::sync::Mutex<tokio::task::JoinHandle<()>>,
}

impl Capture {
    pub(super) fn start(mut pipe: impl AsyncRead + Unpin + Send + 'static) -> Self {
        let tail = Arc::new(Mutex::new(Some(VecDeque::with_capacity(LIMIT))));
        let buffer = Arc::clone(&tail);
        let drain = tokio::spawn(async move {
            let mut bytes = [0; LIMIT];
            while let Ok(n) = pipe.read(&mut bytes).await {
                if n == 0 {
                    return;
                }
                let mut guard = buffer.lock().unwrap_or_else(|e| e.into_inner());
                let Some(tail) = guard.as_mut() else { break };
                tail.drain(..(tail.len() + n).saturating_sub(LIMIT));
                tail.extend(&bytes[..n]);
            }
            // Keep the pipe writable after Init without retaining more output.
            let _ = tokio::io::copy(&mut pipe, &mut tokio::io::sink()).await;
        });
        Self {
            tail,
            drain: tokio::sync::Mutex::new(drain),
        }
    }

    pub(super) fn stop_recording(&self) {
        self.tail.lock().unwrap_or_else(|e| e.into_inner()).take();
    }

    pub(super) async fn append_to(&self, mut detail: String) -> String {
        // The leader has settled, but a helper may still hold a write end.
        let mut drain = self.drain.lock().await;
        let _ = tokio::time::timeout(Duration::from_millis(50), &mut *drain).await;
        let mut guard = self.tail.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tail) = guard.as_mut().filter(|tail| !tail.is_empty()) {
            detail.push_str("; stderr: ");
            detail.push_str(&safe_summary(tail.make_contiguous()));
        }
        detail
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.drain.get_mut().abort();
    }
}

// Paths, arguments, environment values and even apparent error descriptions
// can contain private data. Select constants, never copy a provider substring.
fn safe_summary(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut labels = Vec::new();
    for line in text.lines() {
        for label in [
            "OpenSSL configuration error",
            "Permission denied",
            "Operation not permitted",
            "No such file or directory",
            "Read-only file system",
            "Bad system call",
            "error while loading shared libraries",
            "EACCES",
            "EPERM",
            "ENOENT",
            "ENOSYS",
            "ECONNREFUSED",
            "EADDRINUSE",
            "ERR_MODULE_NOT_FOUND",
            "fopen",
            "/etc/ssl/openssl.cnf",
            "/dev/null",
            "/dev/urandom",
            "/proc/self",
            "control.sock",
        ] {
            if line.contains(label) && !labels.contains(&label) {
                labels.push(label);
            }
        }
    }
    if labels.is_empty() {
        "[redacted]".into()
    } else {
        labels.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    #[tokio::test]
    async fn drains_large_output_and_keeps_only_the_last_two_kib() {
        let (mut writer, pipe) = tokio::io::duplex(101);
        let capture = Capture::start(pipe);
        writer.write_all(b"ENOENT").await.unwrap();
        writer.write_all(&[0xff; LIMIT * 8]).await.unwrap();
        writer
            .write_all(b"EACCES /private/operator\nsecret=123")
            .await
            .unwrap();
        drop(writer);
        assert_eq!(
            capture.append_to("exit".into()).await,
            "exit; stderr: EACCES"
        );
        assert_eq!(capture.tail.lock().unwrap().as_ref().unwrap().len(), LIMIT);
    }

    #[tokio::test(start_paused = true)]
    async fn inherited_writer_does_not_hold_up_failure() {
        let (mut writer, pipe) = tokio::io::duplex(1);
        let capture = Capture::start(pipe);
        writer.write_all(b"EPERM\n").await.unwrap();
        let result =
            tokio::time::timeout(Duration::from_millis(100), capture.append_to("exit".into()))
                .await;
        assert_eq!(result.unwrap(), "exit; stderr: EPERM");
        drop(writer);
    }

    #[tokio::test]
    async fn success_discards_the_buffer_and_keeps_draining() {
        let (mut writer, pipe) = tokio::io::duplex(16);
        let capture = Capture::start(pipe);
        writer.write_all(b"Permission denied").await.unwrap();
        capture.stop_recording();
        writer.write_all(&[b'x'; LIMIT * 2]).await.unwrap();
        drop(writer);
        assert_eq!(capture.append_to("ok".into()).await, "ok");
    }

    #[test]
    fn unknown_output_is_private() {
        assert_eq!(
            safe_summary(b"\xffBearer opaque\n/private/path\x1b[31m"),
            "[redacted]"
        );
    }
}
