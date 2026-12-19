//! Runtime-control I/O bridge for stdin/stdout communication.
//!
//! Connects explicitly authorized stdio flows to the request handler:
//! - Reads JSON requests from process stdout
//! - Processes them via RequestHandler
//! - Writes JSON responses to process stdin
//!
//! This is not the public capsule-kernel ABI. Ordinary app capsules use the
//! `elastos-guest` resource bridge.

// Used by lib crate (tests, API handlers) but not directly by main.rs binary

use std::io::{BufRead, Write};
use std::sync::Arc;
use std::time::Duration;

use crate::capsule::CapsuleId;

use super::protocol::{RequestEnvelope, ResponseEnvelope, RuntimeRequest, RuntimeResponse};
use super::RequestHandler;

/// Maximum line length from a capsule (1 MB). Prevents OOM from malicious guests.
const MAX_LINE_BYTES: usize = 1_048_576;

/// Per-frame deadline for an incomplete or stalled request on either reader.
const FRAME_READ_TIMEOUT: Duration = Duration::from_secs(15);

enum BoundedLine {
    Eof,
    Line(String),
    TooLarge,
    Incomplete,
    InvalidUtf8,
    Timeout,
    Io,
}

fn error_json(code: &str, message: impl Into<String>) -> String {
    serde_json::to_string(&ResponseEnvelope {
        id: 0,
        response: RuntimeResponse::error(code, message),
    })
    .unwrap_or_default()
}

fn too_large_json() -> String {
    error_json(
        "request_too_large",
        format!("Request exceeds maximum size of {MAX_LINE_BYTES} bytes"),
    )
}

enum LineStep {
    More(usize),
    Done(usize, BoundedLine),
}

fn step_bounded_line(buf: &mut Vec<u8>, available: &[u8]) -> LineStep {
    if available.is_empty() {
        let frame = if buf.is_empty() {
            BoundedLine::Eof
        } else {
            BoundedLine::Incomplete
        };
        return LineStep::Done(0, frame);
    }
    let newline = available.iter().position(|&b| b == b'\n');
    let mut payload_end = newline.unwrap_or(available.len());
    let consume = payload_end + usize::from(newline.is_some());
    let mut strip_buf_cr = false;
    if newline.is_some() {
        if payload_end > 0 && available[payload_end - 1] == b'\r' {
            payload_end -= 1;
        } else if payload_end == 0 && buf.last() == Some(&b'\r') {
            strip_buf_cr = true;
        }
    }
    let buf_payload = buf.len().saturating_sub(usize::from(strip_buf_cr));
    let pending = buf_payload.saturating_add(payload_end);
    if pending > MAX_LINE_BYTES {
        let last_is_cr = if payload_end > 0 {
            available[payload_end - 1] == b'\r'
        } else {
            buf.last() == Some(&b'\r')
        };
        let waiting_for_lf = newline.is_none() && pending == MAX_LINE_BYTES + 1 && last_is_cr;
        if !waiting_for_lf {
            return LineStep::Done(0, BoundedLine::TooLarge);
        }
    }
    let need = buf_payload + payload_end;
    if need > buf.capacity() {
        let cap = need.next_power_of_two().min(MAX_LINE_BYTES + 1);
        buf.reserve_exact(cap.saturating_sub(buf.len()));
    }
    if strip_buf_cr {
        buf.pop();
    }
    buf.extend_from_slice(&available[..payload_end]);
    if newline.is_some() {
        let frame = match String::from_utf8(std::mem::take(buf)) {
            Ok(line) => BoundedLine::Line(line),
            Err(_) => BoundedLine::InvalidUtf8,
        };
        LineStep::Done(consume, frame)
    } else {
        LineStep::More(consume)
    }
}

fn read_bounded_line(reader: &mut impl BufRead) -> BoundedLine {
    let mut buf = Vec::new();
    loop {
        let available = match reader.fill_buf() {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return BoundedLine::Io,
        };
        let step = step_bounded_line(&mut buf, available);
        match step {
            LineStep::More(consume) => reader.consume(consume),
            LineStep::Done(consume, frame) => {
                if consume > 0 {
                    reader.consume(consume);
                }
                return frame;
            }
        }
    }
}

async fn read_bounded_line_async(
    reader: &mut (impl tokio::io::AsyncBufRead + Unpin),
) -> BoundedLine {
    use tokio::io::AsyncBufReadExt;
    let mut buf = Vec::new();
    loop {
        let available = match reader.fill_buf().await {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return BoundedLine::Io,
        };
        let step = step_bounded_line(&mut buf, available);
        match step {
            LineStep::More(consume) => reader.consume(consume),
            LineStep::Done(consume, frame) => {
                if consume > 0 {
                    reader.consume(consume);
                }
                return frame;
            }
        }
    }
}

/// I/O bridge for a single runtime-controlled process
///
/// Manages bidirectional communication between a controlled process and the runtime.
pub struct CapsuleIoBridge {
    /// Capsule ID
    capsule_id: CapsuleId,
    /// Request handler
    handler: Arc<RequestHandler>,
}

impl CapsuleIoBridge {
    /// Create a new I/O bridge for a capsule
    pub fn new(capsule_id: CapsuleId, handler: Arc<RequestHandler>) -> Self {
        Self {
            capsule_id,
            handler,
        }
    }

    /// Process a single request synchronously
    ///
    /// This is used for testing and simple synchronous execution.
    pub async fn process_request(&self, request: RuntimeRequest) -> RuntimeResponse {
        self.handler.handle(&self.capsule_id, request).await
    }

    /// Process a request envelope and return a response envelope
    pub async fn process_envelope(&self, envelope: RequestEnvelope) -> ResponseEnvelope {
        let response = self
            .handler
            .handle(&self.capsule_id, envelope.request)
            .await;
        ResponseEnvelope {
            id: envelope.id,
            response,
        }
    }

    /// Process a single line of JSON input
    ///
    /// Returns the JSON response string, or None if the input is invalid.
    /// Rejects lines exceeding MAX_LINE_BYTES to prevent OOM from malicious capsules.
    pub async fn process_line(&self, line: &str) -> Option<String> {
        let raw = line.trim_end_matches(['\r', '\n']);
        if raw.len() > MAX_LINE_BYTES {
            tracing::warn!(
                "Capsule {} sent oversized request ({} bytes, max {})",
                self.capsule_id,
                raw.len(),
                MAX_LINE_BYTES
            );
            return Some(too_large_json());
        }

        let line = raw.trim();
        if line.is_empty() {
            return None;
        }

        // Parse request envelope
        let envelope: RequestEnvelope = match serde_json::from_str(line) {
            Ok(env) => env,
            Err(e) => {
                tracing::warn!(
                    "Failed to parse request from capsule {}: {}",
                    self.capsule_id,
                    e
                );
                // Return an error response with id 0 (unknown)
                let error_response = ResponseEnvelope {
                    id: 0,
                    response: RuntimeResponse::error(
                        "parse_error",
                        format!("Failed to parse request: {}", e),
                    ),
                };
                return serde_json::to_string(&error_response).ok();
            }
        };

        // Process the request
        let response = self.process_envelope(envelope).await;

        // Serialize response
        match serde_json::to_string(&response) {
            Ok(json) => Some(json),
            Err(e) => {
                tracing::error!(
                    "Failed to serialize response for capsule {}: {}",
                    self.capsule_id,
                    e
                );
                None
            }
        }
    }

    pub async fn process_lines_async(
        &self,
        mut reader: impl tokio::io::AsyncBufRead + Unpin,
        mut writer: impl tokio::io::AsyncWrite + Unpin,
    ) {
        loop {
            // One FRAME_READ_TIMEOUT covers the whole frame, including later bytes.
            let frame = match tokio::time::timeout(
                FRAME_READ_TIMEOUT,
                read_bounded_line_async(&mut reader),
            )
            .await
            {
                Ok(frame) => frame,
                Err(_) => BoundedLine::Timeout,
            };
            if !self.write_frame_reply_async(frame, &mut writer).await {
                break;
            }
        }
    }

    /// Process multiple lines and return responses
    ///
    /// This is useful for testing with in-memory buffers.
    pub async fn process_lines<R, W>(&self, reader: R, mut writer: W)
    where
        R: BufRead + Send + 'static,
        W: Write,
    {
        let mut reader = Some(reader);
        loop {
            // One FRAME_READ_TIMEOUT (15s) covers the whole sync frame, including a blocked fill_buf.
            // BufRead cannot cancel fill_buf, so a timed-out blocking read is abandoned after the deadline.
            let mut current = reader.take().expect("reader present");
            let read = tokio::task::spawn_blocking(move || {
                let frame = read_bounded_line(&mut current);
                (current, frame)
            });
            let frame = match tokio::time::timeout(FRAME_READ_TIMEOUT, read).await {
                Ok(Ok((next, frame))) => {
                    reader = Some(next);
                    frame
                }
                Ok(Err(_)) => break,
                Err(_) => BoundedLine::Timeout,
            };
            if !self.write_frame_reply(frame, &mut writer).await {
                break;
            }
        }
    }

    async fn write_frame_reply(&self, frame: BoundedLine, writer: &mut impl Write) -> bool {
        let (reply, stop) = match self.frame_reply(frame).await {
            FrameReply::Skip => return true,
            FrameReply::Write { reply, stop } => (reply, stop),
            FrameReply::Stop => return false,
        };
        if writeln!(writer, "{reply}").is_err() || writer.flush().is_err() {
            return false;
        }
        !stop
    }

    async fn write_frame_reply_async(
        &self,
        frame: BoundedLine,
        writer: &mut (impl tokio::io::AsyncWrite + Unpin),
    ) -> bool {
        use tokio::io::AsyncWriteExt;
        let (reply, stop) = match self.frame_reply(frame).await {
            FrameReply::Skip => return true,
            FrameReply::Write { reply, stop } => (reply, stop),
            FrameReply::Stop => return false,
        };
        if writer
            .write_all(format!("{reply}\n").as_bytes())
            .await
            .is_err()
            || writer.flush().await.is_err()
        {
            return false;
        }
        !stop
    }

    async fn frame_reply(&self, frame: BoundedLine) -> FrameReply {
        match frame {
            BoundedLine::Eof | BoundedLine::Io => FrameReply::Stop,
            BoundedLine::Line(line) => match self.process_line(&line).await {
                Some(reply) => FrameReply::Write { reply, stop: false },
                None => FrameReply::Skip,
            },
            BoundedLine::TooLarge => FrameReply::Write {
                reply: too_large_json(),
                stop: true,
            },
            BoundedLine::Incomplete => FrameReply::Write {
                reply: error_json("incomplete_request", "Request ended before a newline"),
                stop: true,
            },
            BoundedLine::InvalidUtf8 => FrameReply::Write {
                reply: error_json(
                    "parse_error",
                    "Failed to parse request: request is not valid UTF-8",
                ),
                stop: true,
            },
            BoundedLine::Timeout => FrameReply::Write {
                reply: error_json(
                    "request_timeout",
                    format!(
                        "Request frame exceeded {} seconds",
                        FRAME_READ_TIMEOUT.as_secs()
                    ),
                ),
                stop: true,
            },
        }
    }
}

enum FrameReply {
    Skip,
    Stop,
    Write { reply: String, stop: bool },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability::{CapabilityManager, CapabilityStore};
    use crate::content::{ContentResolver, NullFetcher, ResolverConfig};
    use crate::messaging::MessageChannel;
    use crate::primitives::audit::AuditLog;
    use crate::primitives::metrics::MetricsManager;
    use elastos_common::{CapsuleManifest, CapsuleStatus, CapsuleType};
    use elastos_compute::{CapsuleHandle, CapsuleInfo as ComputeCapsuleInfo, ComputeProvider};
    use std::io::{BufReader, Cursor};
    use std::path::Path;

    // Mock compute provider
    struct MockComputeProvider;

    #[async_trait::async_trait]
    impl ComputeProvider for MockComputeProvider {
        fn supports(&self, _: &CapsuleType) -> bool {
            true
        }

        async fn load(
            &self,
            _: &Path,
            manifest: CapsuleManifest,
        ) -> elastos_common::Result<CapsuleHandle> {
            Ok(CapsuleHandle {
                id: elastos_common::CapsuleId::new("test-handle"),
                manifest,
                args: vec![],
            })
        }

        async fn start(&self, _: &CapsuleHandle) -> elastos_common::Result<()> {
            Ok(())
        }

        async fn stop(&self, _: &CapsuleHandle) -> elastos_common::Result<()> {
            Ok(())
        }

        async fn status(&self, _: &CapsuleHandle) -> elastos_common::Result<CapsuleStatus> {
            Ok(CapsuleStatus::Running)
        }

        async fn info(&self, handle: &CapsuleHandle) -> elastos_common::Result<ComputeCapsuleInfo> {
            Ok(ComputeCapsuleInfo {
                id: handle.id.clone(),
                name: handle.manifest.name.clone(),
                status: CapsuleStatus::Running,
                memory_used_mb: 0,
            })
        }
    }

    async fn create_test_bridge() -> (CapsuleIoBridge, CapsuleId) {
        let compute = Arc::new(MockComputeProvider);
        let store = Arc::new(CapabilityStore::new());
        let audit_log = Arc::new(AuditLog::new());
        let metrics = Arc::new(MetricsManager::new());

        let capability_manager = Arc::new(CapabilityManager::new(
            store,
            audit_log.clone(),
            metrics.clone(),
        ));

        let capsule_manager = Arc::new(crate::capsule::CapsuleManager::new(
            compute,
            capability_manager.clone(),
            metrics.clone(),
            audit_log.clone(),
        ));

        let message_channel = Arc::new(MessageChannel::new(
            capability_manager.clone(),
            metrics.clone(),
            audit_log.clone(),
        ));

        let content_resolver = Arc::new(ContentResolver::new(
            ResolverConfig::default(),
            audit_log.clone(),
            Arc::new(NullFetcher),
        ));

        let handler = Arc::new(RequestHandler::new(
            capsule_manager,
            capability_manager,
            message_channel,
            content_resolver,
            audit_log,
            "0.1.0".to_string(),
            None,
        ));

        let capsule_id = CapsuleId::new();
        handler.set_shell(capsule_id.clone()).await;

        (
            CapsuleIoBridge::new(capsule_id.clone(), handler),
            capsule_id,
        )
    }

    #[tokio::test]
    async fn test_process_ping() {
        let (bridge, _) = create_test_bridge().await;

        let response = bridge.process_request(RuntimeRequest::Ping).await;
        assert!(matches!(response, RuntimeResponse::Pong));
    }

    #[tokio::test]
    async fn test_process_envelope() {
        let (bridge, _) = create_test_bridge().await;

        let envelope = RequestEnvelope {
            id: 42,
            request: RuntimeRequest::Ping,
        };

        let response = bridge.process_envelope(envelope).await;
        assert_eq!(response.id, 42);
        assert!(matches!(response.response, RuntimeResponse::Pong));
    }

    #[tokio::test]
    async fn test_process_line() {
        let (bridge, _) = create_test_bridge().await;

        let input = r#"{"id":1,"request":{"type":"ping"}}"#;
        let output = bridge.process_line(input).await.unwrap();

        let response: ResponseEnvelope = serde_json::from_str(&output).unwrap();
        assert_eq!(response.id, 1);
        assert!(matches!(response.response, RuntimeResponse::Pong));
    }

    #[tokio::test]
    async fn test_process_invalid_json() {
        let (bridge, _) = create_test_bridge().await;

        let output = bridge.process_line("not valid json").await.unwrap();

        let response: ResponseEnvelope = serde_json::from_str(&output).unwrap();
        assert_eq!(response.id, 0);
        assert!(matches!(response.response, RuntimeResponse::Error { .. }));
    }

    #[tokio::test]
    async fn frame_limit_stops_an_infinite_reader() {
        struct CountingBufReader(std::sync::Arc<std::sync::atomic::AtomicUsize>);
        impl CountingBufReader {
            fn new() -> (Self, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
                let n = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
                (Self(n.clone()), n)
            }
            fn add(&self, len: usize) -> std::io::Result<()> {
                let prev = self.0.load(std::sync::atomic::Ordering::SeqCst);
                if prev + len > MAX_LINE_BYTES + 65_536 {
                    return Err(std::io::Error::other("read past guard"));
                }
                self.0
                    .store(prev + len, std::sync::atomic::Ordering::SeqCst);
                Ok(())
            }
        }
        impl std::io::Read for CountingBufReader {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                self.add(buf.len())?;
                buf.fill(b'a');
                Ok(buf.len())
            }
        }
        impl tokio::io::AsyncRead for CountingBufReader {
            fn poll_read(
                self: std::pin::Pin<&mut Self>,
                _cx: &mut std::task::Context<'_>,
                buf: &mut tokio::io::ReadBuf<'_>,
            ) -> std::task::Poll<std::io::Result<()>> {
                let len = buf.remaining();
                if let Err(err) = self.add(len) {
                    return std::task::Poll::Ready(Err(err));
                }
                buf.initialize_unfilled().fill(b'a');
                buf.advance(len);
                std::task::Poll::Ready(Ok(()))
            }
        }

        let (bridge, _) = create_test_bridge().await;
        let (source, source_n) = CountingBufReader::new();
        let mut output = Vec::new();
        bridge
            .process_lines(BufReader::with_capacity(8192, source), &mut output)
            .await;
        let read = source_n.load(std::sync::atomic::Ordering::SeqCst);
        assert!(read <= MAX_LINE_BYTES + 8192, "read {read} bytes");
        let reply = String::from_utf8(output).unwrap();
        assert!(reply.contains("request_too_large"), "{reply}");
        assert_eq!(reply.lines().count(), 1);

        let (async_src, async_n) = CountingBufReader::new();
        let mut async_out = Vec::new();
        let reader = tokio::io::BufReader::with_capacity(8192, async_src);
        bridge.process_lines_async(reader, &mut async_out).await;
        let n = async_n.load(std::sync::atomic::Ordering::SeqCst);
        assert!(n <= MAX_LINE_BYTES + 8192, "async read {n} bytes");
        let async_reply = String::from_utf8(async_out).unwrap();
        assert!(async_reply.contains("request_too_large"), "{async_reply}");
        assert_eq!(async_reply.lines().count(), 1);
    }

    #[test]
    fn bounded_line_step_caps_capacity_on_unaligned_chunks() {
        let mut buf = Vec::new();
        let first = vec![b'a'; 600 * 1024];
        let second = vec![b'b'; 400 * 1024];
        let step = step_bounded_line(&mut buf, &first);
        assert!(matches!(step, LineStep::More(614_400)));
        assert!(buf.capacity() <= MAX_LINE_BYTES);
        let step = step_bounded_line(&mut buf, &second);
        assert!(matches!(step, LineStep::More(409_600)));
        assert!(buf.capacity() <= MAX_LINE_BYTES);
        match step_bounded_line(&mut buf, b"\n") {
            LineStep::Done(1, BoundedLine::Line(line)) => {
                assert_eq!(line.len(), first.len() + second.len());
            }
            _ => panic!("expected completed line"),
        }
    }

    #[tokio::test]
    async fn frame_limit_retries_interrupted_reads() {
        const PING: &[u8] = b"{\"id\":9,\"request\":{\"type\":\"ping\"}}\n";
        struct InterruptedOnce {
            interrupted: bool,
            payload: &'static [u8],
            offset: usize,
        }
        impl std::io::Read for InterruptedOnce {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if !self.interrupted {
                    self.interrupted = true;
                    return Err(std::io::Error::from(std::io::ErrorKind::Interrupted));
                }
                let remaining = &self.payload[self.offset..];
                let take = remaining.len().min(buf.len());
                buf[..take].copy_from_slice(&remaining[..take]);
                self.offset += take;
                Ok(take)
            }
        }
        impl tokio::io::AsyncRead for InterruptedOnce {
            fn poll_read(
                mut self: std::pin::Pin<&mut Self>,
                _cx: &mut std::task::Context<'_>,
                buf: &mut tokio::io::ReadBuf<'_>,
            ) -> std::task::Poll<std::io::Result<()>> {
                if !self.interrupted {
                    self.interrupted = true;
                    let err = std::io::Error::from(std::io::ErrorKind::Interrupted);
                    return std::task::Poll::Ready(Err(err));
                }
                let remaining = &self.payload[self.offset..];
                let take = remaining.len().min(buf.remaining());
                buf.put_slice(&remaining[..take]);
                self.offset += take;
                std::task::Poll::Ready(Ok(()))
            }
        }

        let (bridge, _) = create_test_bridge().await;
        let sync_reader = BufReader::new(InterruptedOnce {
            interrupted: false,
            payload: PING,
            offset: 0,
        });
        let mut sync_out = Vec::new();
        bridge.process_lines(sync_reader, &mut sync_out).await;
        let sync_reply: ResponseEnvelope = serde_json::from_slice(&sync_out).unwrap();
        assert_eq!(sync_reply.id, 9);
        assert!(matches!(sync_reply.response, RuntimeResponse::Pong));

        let async_reader = tokio::io::BufReader::new(InterruptedOnce {
            interrupted: false,
            payload: PING,
            offset: 0,
        });
        let mut async_out = Vec::new();
        bridge
            .process_lines_async(async_reader, &mut async_out)
            .await;
        let async_reply: ResponseEnvelope = serde_json::from_slice(&async_out).unwrap();
        assert_eq!(async_reply.id, 9);
        assert!(matches!(async_reply.response, RuntimeResponse::Pong));
    }

    #[tokio::test(start_paused = true)]
    async fn frame_limit_times_out_mid_request() {
        use tokio::io::AsyncWriteExt;
        let (bridge, _) = create_test_bridge().await;
        let (mut tx, rx) = tokio::io::duplex(128);
        let mut output = Vec::new();
        tx.write_all(b"{").await.unwrap();
        let start = tokio::time::Instant::now();
        let slow = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(10)).await;
            tx.write_all(b" ").await.unwrap();
            tokio::time::sleep(std::time::Duration::from_secs(10)).await;
        });
        bridge
            .process_lines_async(tokio::io::BufReader::new(rx), &mut output)
            .await;
        slow.abort();
        assert_eq!(start.elapsed().as_secs(), 15);
        let reply: ResponseEnvelope = serde_json::from_slice(&output).unwrap();
        assert!(
            matches!(reply.response, RuntimeResponse::Error { code, .. } if code == "request_timeout")
        );
    }

    #[tokio::test]
    async fn frame_limit_preserves_exact_ping_and_stops_on_overflow() {
        let (bridge, _) = create_test_bridge().await;
        let ping = r#"{"id":7,"request":{"type":"ping"}}"#;
        let mut frame = ping.to_string();
        frame.push_str(&" ".repeat(MAX_LINE_BYTES - ping.len()));
        let input = format!("{frame}\n{frame} \n{ping}\n");
        let mut sync = Vec::new();
        let mut output = Vec::new();
        bridge
            .process_lines(std::io::Cursor::new(input.clone().into_bytes()), &mut sync)
            .await;
        bridge
            .process_lines_async(input.as_bytes(), &mut output)
            .await;
        assert_eq!(sync, output);
        let text = String::from_utf8(output).unwrap();
        let mut lines = text.lines();
        let ok: ResponseEnvelope = serde_json::from_str(lines.next().unwrap()).unwrap();
        assert!(matches!(ok.response, RuntimeResponse::Pong));
        let err: ResponseEnvelope = serde_json::from_str(lines.next().unwrap()).unwrap();
        assert!(
            matches!(err.response, RuntimeResponse::Error { code, .. } if code == "request_too_large")
        );
        assert!(lines.next().is_none());
    }

    #[tokio::test]
    async fn frame_limit_rejects_padding_and_incomplete_input() {
        let (bridge, _) = create_test_bridge().await;
        let ping = br#"{"id":7,"request":{"type":"ping"}}"#;
        let padded = " ".repeat(MAX_LINE_BYTES + 1);
        let reply = bridge.process_line(&padded).await.unwrap();
        assert!(reply.contains("request_too_large"));
        for (input, expected) in [
            (ping.as_slice(), "incomplete_request"),
            (b"\xff\n", "parse_error"),
        ] {
            let mut sync = Vec::new();
            let mut output = Vec::new();
            bridge
                .process_lines(std::io::Cursor::new(input.to_vec()), &mut sync)
                .await;
            bridge.process_lines_async(input, &mut output).await;
            assert_eq!(sync, output);
            let reply: ResponseEnvelope = serde_json::from_slice(&output).unwrap();
            assert!(
                matches!(reply.response, RuntimeResponse::Error { code, .. } if code == expected)
            );
        }
    }

    #[tokio::test]
    async fn test_process_lines() {
        let (bridge, _) = create_test_bridge().await;

        let input = r#"{"id":1,"request":{"type":"ping"}}
{"id":2,"request":{"type":"get_runtime_info"}}
"#;
        let reader = Cursor::new(input);
        let mut output = Vec::new();

        bridge
            .process_lines(BufReader::new(reader), &mut output)
            .await;

        let output_str = String::from_utf8(output).unwrap();
        let lines: Vec<&str> = output_str.lines().collect();

        assert_eq!(lines.len(), 2);

        let resp1: ResponseEnvelope = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(resp1.id, 1);
        assert!(matches!(resp1.response, RuntimeResponse::Pong));

        let resp2: ResponseEnvelope = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(resp2.id, 2);
        assert!(matches!(
            resp2.response,
            RuntimeResponse::RuntimeInfo { .. }
        ));
    }

    fn exact_ping_frame() -> String {
        let ping = r#"{"id":7,"request":{"type":"ping"}}"#;
        let mut frame = ping.to_string();
        frame.push_str(&" ".repeat(MAX_LINE_BYTES - ping.len()));
        frame
    }

    #[tokio::test]
    async fn frame_limit_accepts_exact_crlf_payload() {
        let (bridge, _) = create_test_bridge().await;
        let frame = exact_ping_frame();
        let input = format!("{frame}\r\n");
        let mut sync = Vec::new();
        let mut output = Vec::new();
        bridge
            .process_lines(std::io::Cursor::new(input.as_bytes().to_vec()), &mut sync)
            .await;
        bridge
            .process_lines_async(input.as_bytes(), &mut output)
            .await;
        assert_eq!(sync, output);
        let reply: ResponseEnvelope = serde_json::from_slice(&output).unwrap();
        assert_eq!(reply.id, 7);
        assert!(matches!(reply.response, RuntimeResponse::Pong));

        let over = format!("{frame} \r\n");
        let mut over_out = Vec::new();
        bridge
            .process_lines(
                std::io::Cursor::new(over.as_bytes().to_vec()),
                &mut over_out,
            )
            .await;
        let err: ResponseEnvelope = serde_json::from_slice(&over_out).unwrap();
        assert!(
            matches!(err.response, RuntimeResponse::Error { code, .. } if code == "request_too_large")
        );

        struct OneByte(std::vec::IntoIter<u8>);
        impl std::io::Read for OneByte {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if buf.is_empty() {
                    return Ok(0);
                }
                match self.0.next() {
                    Some(byte) => {
                        buf[0] = byte;
                        Ok(1)
                    }
                    None => Ok(0),
                }
            }
        }
        let split = format!("{frame}\r\n");
        let mut split_out = Vec::new();
        bridge
            .process_lines(
                BufReader::with_capacity(1, OneByte(split.into_bytes().into_iter())),
                &mut split_out,
            )
            .await;
        let split_reply: ResponseEnvelope = serde_json::from_slice(&split_out).unwrap();
        assert_eq!(split_reply.id, 7);
        assert!(matches!(split_reply.response, RuntimeResponse::Pong));
    }

    #[tokio::test]
    async fn frame_limit_times_out_sync_partial_frame() {
        use std::io::Write;
        let (bridge, _) = create_test_bridge().await;
        let (read, mut write) = std::io::pipe().unwrap();
        write.write_all(b"{").unwrap();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        // Inner frame deadline is 15s; the 21s watchdog only unblocks a missing timeout.
        let watchdog = std::thread::spawn(move || {
            let _ = done_rx.recv_timeout(std::time::Duration::from_secs(21));
            drop(write);
        });
        let mut output = Vec::new();
        let start = std::time::Instant::now();
        bridge
            .process_lines(BufReader::new(read), &mut output)
            .await;
        let elapsed = start.elapsed();
        let _ = done_tx.send(());
        watchdog.join().unwrap();
        assert!(
            elapsed >= FRAME_READ_TIMEOUT,
            "sync read returned too soon: {elapsed:?}"
        );
        assert!(
            elapsed < FRAME_READ_TIMEOUT + std::time::Duration::from_secs(3),
            "sync read took {elapsed:?}"
        );
        let reply: ResponseEnvelope = serde_json::from_slice(&output).unwrap();
        match reply.response {
            RuntimeResponse::Error { code, message } => {
                assert_eq!(code, "request_timeout");
                assert_eq!(message, "Request frame exceeded 15 seconds");
            }
            other => panic!("expected request_timeout, got {other:?}"),
        }
    }
}
