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

use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use crate::capsule::CapsuleId;
use elastos_common::bounded_line::{
    AsyncFrameReader, AsyncRead, AsyncRuntime, CapMode, FrameInstant, FrameOutcome, FramePolicy,
    FrameRead, IdlePolicy, OversizePolicy, SyncFrameReader,
};

use super::protocol::{RequestEnvelope, ResponseEnvelope, RuntimeRequest, RuntimeResponse};
use super::RequestHandler;

/// Maximum line length from a capsule (1 MB). Prevents OOM from malicious guests.
const MAX_LINE_BYTES: usize = 1_048_576;

/// Per-frame deadline for an incomplete or stalled request on either reader.
const FRAME_READ_TIMEOUT: Duration = Duration::from_secs(15);

/// Reply writes share the frame timeout so a stalled peer cannot hang the loop.
const WRITE_TIMEOUT: Duration = FRAME_READ_TIMEOUT;

const POLICY: FramePolicy = FramePolicy {
    max_bytes: MAX_LINE_BYTES,
    cap_mode: CapMode::PayloadExcludingCrlf,
    frame_timeout: FRAME_READ_TIMEOUT,
    idle_policy: IdlePolicy::WaitWithoutDeadline,
    oversize_policy: OversizePolicy::FailImmediately,
};

enum BoundedLine {
    Eof,
    Line(String),
    TooLarge,
    Incomplete,
    InvalidUtf8,
    Timeout,
    Io,
}

fn map_outcome(outcome: FrameOutcome) -> BoundedLine {
    match outcome {
        FrameOutcome::Eof => BoundedLine::Eof,
        FrameOutcome::TooLarge => BoundedLine::TooLarge,
        FrameOutcome::Incomplete => BoundedLine::Incomplete,
        FrameOutcome::Timeout => BoundedLine::Timeout,
        FrameOutcome::Io(_) => BoundedLine::Io,
        FrameOutcome::Frame(bytes) => match String::from_utf8(bytes) {
            Ok(line) => BoundedLine::Line(line),
            Err(_) => BoundedLine::InvalidUtf8,
        },
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct TokioInstant(tokio::time::Instant);

impl FrameInstant for TokioInstant {
    fn now() -> Self {
        Self(tokio::time::Instant::now())
    }

    fn add(self, timeout: Duration) -> Self {
        Self(self.0 + timeout)
    }
}

struct TokioRt;

impl AsyncRuntime for TokioRt {
    type Instant = TokioInstant;

    async fn timeout_at<F: std::future::Future>(
        deadline: Self::Instant,
        fut: F,
    ) -> Result<F::Output, ()> {
        tokio::time::timeout_at(deadline.0, fut)
            .await
            .map_err(|_| ())
    }

    async fn yield_now() {
        tokio::task::yield_now().await;
    }
}

struct TokioRead<R>(R);

impl<R: tokio::io::AsyncRead + Unpin> AsyncRead for TokioRead<R> {
    fn poll_read(
        &mut self,
        cx: &mut std::task::Context<'_>,
        buf: &mut [u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        let mut read_buf = tokio::io::ReadBuf::new(buf);
        match std::pin::Pin::new(&mut self.0).poll_read(cx, &mut read_buf) {
            std::task::Poll::Ready(Ok(())) => std::task::Poll::Ready(Ok(read_buf.filled().len())),
            std::task::Poll::Ready(Err(error)) => std::task::Poll::Ready(Err(error)),
            std::task::Poll::Pending => std::task::Poll::Pending,
        }
    }
}

struct TokioWrite<W>(W);

impl<W: tokio::io::AsyncWrite + Unpin> elastos_common::bounded_line::AsyncWrite for TokioWrite<W> {
    fn poll_write(
        &mut self,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::pin::Pin::new(&mut self.0).poll_write(cx, buf)
    }

    fn poll_flush(
        &mut self,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.0).poll_flush(cx)
    }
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

fn read_bounded_line<R: FrameRead>(reader: R, deadline: std::time::Instant) -> BoundedLine {
    let mut reader = SyncFrameReader::new(reader);
    map_outcome(reader.next_frame_until(&POLICY, Some(deadline)))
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
        reader: impl tokio::io::AsyncRead + Unpin,
        writer: impl tokio::io::AsyncWrite + Unpin + Send,
    ) {
        let mut reader = AsyncFrameReader::<_, TokioInstant>::new(TokioRead(reader));
        let mut writer = TokioWrite(writer);
        loop {
            // Idle peers wait without a deadline. Once a byte of the frame is
            // seen, FRAME_READ_TIMEOUT (15s) covers the rest of that frame.
            // The owned buffer keeps the refill instant, so leftover bytes of
            // the next frame never inherit the previous frame's start.
            let outcome = reader.next_frame::<TokioRt>(&POLICY).await;
            let frame = map_outcome(outcome);
            let reply = reader
                .watch_while::<TokioRt, _>(self.frame_reply(frame))
                .await;
            let wrote = reader
                .watch_while::<TokioRt, _>(self.write_mapped_reply_async(reply, &mut writer))
                .await;
            if !wrote {
                break;
            }
        }
    }

    /// Process multiple lines and return responses
    ///
    /// This is useful for testing with in-memory buffers.
    pub async fn process_lines<R, W>(&self, reader: R, mut writer: W)
    where
        R: FrameRead + Send + 'static,
        W: Write,
    {
        let mut reader = Some(SyncFrameReader::new(reader));
        loop {
            // The blocking worker stamps chunk observation time inside read().
            // spawn_blocking is joined at the frame deadline so the reader is
            // dropped on timeout. WRITE_TIMEOUT is the same 15s bound.
            let mut current = reader.take().expect("reader present");
            let read = tokio::task::spawn_blocking(move || {
                let frame = current.next_frame(&POLICY);
                (current, frame)
            });
            let frame = match read.await {
                Ok((next, frame)) => {
                    reader = Some(next);
                    map_outcome(frame)
                }
                Err(_) => break,
            };
            if let Some(current) = reader.as_mut() {
                let _ = current.watch_ready();
            }
            // Watch while the reply is handled and written so a follow-on
            // frame's first byte keeps the instant it arrived.
            let watching = reader.take().expect("reader present");
            let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let flag = done.clone();
            let watch = tokio::task::spawn_blocking(move || {
                let mut current = watching;
                while !flag.load(std::sync::atomic::Ordering::SeqCst) {
                    let _ = current.watch_ready();
                    if current.buffered_len() > 0 {
                        while !flag.load(std::sync::atomic::Ordering::SeqCst) {
                            std::thread::sleep(std::time::Duration::from_millis(1));
                        }
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                current
            });
            let wrote = self.write_frame_reply(frame, &mut writer).await;
            done.store(true, std::sync::atomic::Ordering::SeqCst);
            reader = watch.await.ok();
            if reader.is_none() || !wrote {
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

    async fn write_mapped_reply_async(
        &self,
        reply: FrameReply,
        writer: &mut TokioWrite<impl tokio::io::AsyncWrite + Unpin + Send>,
    ) -> bool {
        let (reply, stop) = match reply {
            FrameReply::Skip => return true,
            FrameReply::Write { reply, stop } => (reply, stop),
            FrameReply::Stop => return false,
        };
        let bytes = format!("{reply}\n");
        if elastos_common::bounded_line::write_all_timeout::<TokioRt, _>(
            writer,
            bytes.as_bytes(),
            WRITE_TIMEOUT,
        )
        .await
        .is_err()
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
    #[cfg(unix)]
    use elastos_common::bounded_line::NonBlockingFd;
    use elastos_common::bounded_line::READ_BUF_BYTES;
    use elastos_common::{CapsuleManifest, CapsuleStatus, CapsuleType};
    use elastos_compute::{CapsuleHandle, CapsuleInfo as ComputeCapsuleInfo, ComputeProvider};
    use std::future::Future;
    use std::io::{BufReader, Cursor};
    use std::path::Path;

    #[cfg(unix)]
    fn pipe_reader(read: std::io::PipeReader) -> NonBlockingFd<std::io::PipeReader> {
        NonBlockingFd::new(read).unwrap()
    }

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
        impl FrameRead for CountingBufReader {
            fn wait_readable(
                &mut self,
                _deadline: Option<std::time::Instant>,
            ) -> std::io::Result<()> {
                Ok(())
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
        let mut input = vec![b'a'; 600 * 1024];
        input.extend(vec![b'b'; 400 * 1024]);
        input.push(b'\n');
        let mut reader = SyncFrameReader::new(std::io::Cursor::new(input));
        match reader.next_frame(&POLICY) {
            FrameOutcome::Frame(line) => {
                assert_eq!(line.len(), 1_000 * 1024);
                assert!(line.capacity() <= MAX_LINE_BYTES);
            }
            other => panic!("expected completed line, got {other:?}"),
        }
    }

    #[test]
    fn bounded_line_step_caps_capacity_on_split_crlf() {
        let mut payload = vec![b'a'; MAX_LINE_BYTES];
        payload.extend_from_slice(b"\r\n");
        let mut reader = SyncFrameReader::new(std::io::Cursor::new(payload));
        match reader.next_frame(&POLICY) {
            FrameOutcome::Frame(line) => {
                assert_eq!(line.len(), MAX_LINE_BYTES);
                assert!(
                    line.capacity() <= MAX_LINE_BYTES,
                    "split CRLF capacity {}",
                    line.capacity()
                );
            }
            other => panic!("expected exact CRLF line, got {other:?}"),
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
        impl FrameRead for InterruptedOnce {
            fn wait_readable(
                &mut self,
                _deadline: Option<std::time::Instant>,
            ) -> std::io::Result<()> {
                Ok(())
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

    /// The replies to `input`, and how many of its bytes the bridge took. More input
    /// follows, so a reader that does not stop takes more.
    async fn wire_u05_exchange(mut input: Vec<u8>) -> (Vec<serde_json::Value>, usize) {
        struct Counted(Cursor<Vec<u8>>, Arc<std::sync::atomic::AtomicUsize>);
        impl std::io::Read for Counted {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let read = std::io::Read::read(&mut self.0, buf)?;
                self.1.fetch_add(read, std::sync::atomic::Ordering::SeqCst);
                Ok(read)
            }
        }
        impl FrameRead for Counted {
            fn wait_readable(&mut self, _: Option<std::time::Instant>) -> std::io::Result<()> {
                Ok(())
            }
        }
        input.resize(input.len() + 4 * READ_BUF_BYTES, b' ');
        input.extend_from_slice(b"\n{\"id\":77,\"request\":{\"type\":\"ping\"}}\n");
        let (bridge, _) = create_test_bridge().await;
        let taken = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut output = Vec::new();
        let reader = Counted(Cursor::new(input), taken.clone());
        bridge.process_lines(reader, &mut output).await;
        let replies = serde_json::Deserializer::from_slice(&output)
            .into_iter()
            .collect::<Result<_, _>>()
            .unwrap();
        (replies, taken.load(std::sync::atomic::Ordering::SeqCst))
    }

    #[tokio::test]
    async fn wire_u05_stdio_caps_before_trim_and_stops_at_overflow() {
        let ping = r#"{"id":1,"request":{"type":"ping"}}"#;
        let full = format!("{ping}{}", " ".repeat(MAX_LINE_BYTES - ping.len()));
        let (replies, taken) = wire_u05_exchange(format!("{full} \n{ping}\n").into_bytes()).await;
        assert_eq!(taken, MAX_LINE_BYTES + READ_BUF_BYTES);
        assert_eq!(replies.len(), 1, "nothing after the refusal is a request");
        assert_eq!(replies[0]["response"]["code"], "request_too_large");
        let (bridge, _) = create_test_bridge().await;
        let direct = bridge.process_line(&format!("{full} ")).await.unwrap();
        let direct: serde_json::Value = serde_json::from_str(&direct).unwrap();
        assert_eq!(direct, replies[0]);
        assert_eq!(
            bridge.process_line(&full).await,
            bridge.process_line(ping).await
        );
    }

    #[tokio::test]
    async fn wire_u05_stdio_counts_bytes_before_utf8_and_accepts_limit() {
        let ping = r#"{"id":9,"request":{"type":"ping","note":"Name: 💡"}}"#;
        let mut input = ping.as_bytes().to_vec();
        input.resize(MAX_LINE_BYTES, b' ');
        input.push(b'\n');
        input.extend(std::iter::repeat_n(b'x', MAX_LINE_BYTES - 1));
        input.extend_from_slice("💡\n".as_bytes());
        let (replies, taken) = wire_u05_exchange(input).await;
        assert_eq!(taken, 2 * MAX_LINE_BYTES + READ_BUF_BYTES);
        assert_eq!(replies.len(), 2);
        assert_eq!(replies[0]["id"], 9);
        assert_eq!(replies[0]["response"]["type"], "pong");
        assert_eq!(replies[1]["response"]["code"], "request_too_large");
    }

    #[tokio::test]
    async fn wire_u05_stdio_refuses_partial_request() {
        let (bridge, _) = create_test_bridge().await;
        let mut output = Vec::new();
        let partial = Cursor::new(r#"{"id":1,"request":{"type":"ping"}}"#);
        bridge.process_lines(partial, &mut output).await;
        let reply: serde_json::Value = serde_json::from_slice(&output).unwrap();
        assert_eq!(reply["response"]["code"], "incomplete_request");
    }

    /// The program that sent the bytes gets an answer before the end, so it does not
    /// wait for one that never comes. The answer repeats none of the bytes.
    #[tokio::test]
    async fn wire_u05_stdio_answers_invalid_utf8_once_and_stops() {
        let (replies, taken) = wire_u05_exchange(b"\xff\n{}\n".to_vec()).await;
        assert_eq!(taken, READ_BUF_BYTES);
        assert_eq!(replies.len(), 1);
        assert_eq!(replies[0]["id"], 0);
        assert_eq!(replies[0]["response"]["code"], "parse_error");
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
        impl FrameRead for OneByte {
            fn wait_readable(
                &mut self,
                _deadline: Option<std::time::Instant>,
            ) -> std::io::Result<()> {
                Ok(())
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

    #[cfg(unix)]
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
            .process_lines(BufReader::new(pipe_reader(read)), &mut output)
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

    #[cfg(unix)]
    #[tokio::test]
    async fn frame_limit_sync_timeout_releases_reader() {
        use std::io::Write;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        struct Tracked<R> {
            inner: R,
            dropped: Arc<AtomicBool>,
        }
        impl<R> Drop for Tracked<R> {
            fn drop(&mut self) {
                self.dropped.store(true, Ordering::SeqCst);
            }
        }
        impl<R: std::io::Read> std::io::Read for Tracked<R> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                self.inner.read(buf)
            }
        }
        impl<R: FrameRead> FrameRead for Tracked<R> {
            fn wait_readable(
                &mut self,
                deadline: Option<std::time::Instant>,
            ) -> std::io::Result<()> {
                self.inner.wait_readable(deadline)
            }
        }

        let (bridge, _) = create_test_bridge().await;
        let (read, mut write) = std::io::pipe().unwrap();
        write.write_all(b"{").unwrap();
        let dropped = Arc::new(AtomicBool::new(false));
        let tracked = Tracked {
            inner: pipe_reader(read),
            dropped: dropped.clone(),
        };
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        // Watchdog only unblocks a missing timeout; the Drop assert runs first.
        let watchdog = std::thread::spawn(move || {
            let _ = done_rx.recv_timeout(std::time::Duration::from_secs(21));
            drop(write);
        });
        let mut output = Vec::new();
        let start = std::time::Instant::now();
        bridge
            .process_lines(BufReader::new(tracked), &mut output)
            .await;
        let elapsed = start.elapsed();
        assert!(
            dropped.load(Ordering::SeqCst),
            "sync reader still held after timeout"
        );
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

    #[tokio::test]
    async fn frame_limit_async_ready_reader_honors_deadline() {
        struct ReadySlowBytes {
            sent: usize,
        }
        impl tokio::io::AsyncRead for ReadySlowBytes {
            fn poll_read(
                mut self: std::pin::Pin<&mut Self>,
                _cx: &mut std::task::Context<'_>,
                buf: &mut tokio::io::ReadBuf<'_>,
            ) -> std::task::Poll<std::io::Result<()>> {
                if buf.remaining() == 0 {
                    return std::task::Poll::Ready(Ok(()));
                }
                if self.sent >= 900 {
                    return std::task::Poll::Ready(Err(std::io::Error::other(
                        "ready reader passed the deadline guard",
                    )));
                }
                // Stay Ready on every poll so tokio::time::timeout never sees Pending.
                std::thread::sleep(std::time::Duration::from_millis(20));
                buf.put_slice(b"a");
                self.sent += 1;
                std::task::Poll::Ready(Ok(()))
            }
        }

        let (bridge, _) = create_test_bridge().await;
        let mut output = Vec::new();
        let start = std::time::Instant::now();
        bridge
            .process_lines_async(
                tokio::io::BufReader::new(ReadySlowBytes { sent: 0 }),
                &mut output,
            )
            .await;
        let elapsed = start.elapsed();
        assert!(
            elapsed >= FRAME_READ_TIMEOUT,
            "async ready read returned too soon: {elapsed:?}"
        );
        assert!(
            elapsed < FRAME_READ_TIMEOUT + std::time::Duration::from_secs(3),
            "async ready read took {elapsed:?}"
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

    #[test]
    fn frame_limit_sync_rejects_frame_finished_after_deadline() {
        // The wait returns at once, then the read itself outlasts the deadline.
        struct SlowRead(Option<&'static [u8]>);
        impl std::io::Read for SlowRead {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let Some(payload) = self.0.take() else {
                    return Ok(0);
                };
                std::thread::sleep(std::time::Duration::from_millis(300));
                buf[..payload.len()].copy_from_slice(payload);
                Ok(payload.len())
            }
        }
        impl FrameRead for SlowRead {
            fn wait_readable(
                &mut self,
                _deadline: Option<std::time::Instant>,
            ) -> std::io::Result<()> {
                Ok(())
            }
        }
        let reader = BufReader::new(SlowRead(Some(b"{\"id\":1}\n")));
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(100);
        let frame = read_bounded_line(reader, deadline);
        assert!(
            matches!(frame, BoundedLine::Timeout),
            "frame finished after the deadline was accepted"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn frame_limit_nested_bufreader_reads_inner_buffer() {
        use std::io::Write;
        let (bridge, _) = create_test_bridge().await;
        let (read, mut write) = std::io::pipe().unwrap();
        write
            .write_all(b"{\"id\":3,\"request\":{\"type\":\"ping\"}}\n")
            .unwrap();
        // Keep the writer open past the frame deadline so poll cannot see EOF
        // while the inner BufReader still holds the rest of the ping.
        let holder = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(18));
            drop(write);
        });
        let mut output = Vec::new();
        bridge
            .process_lines(
                BufReader::with_capacity(1, BufReader::with_capacity(8192, pipe_reader(read))),
                &mut output,
            )
            .await;
        holder.join().unwrap();
        let first = output.split(|b| *b == b'\n').next().unwrap();
        let reply: ResponseEnvelope = serde_json::from_slice(first).unwrap();
        assert_eq!(reply.id, 3);
        assert!(
            matches!(reply.response, RuntimeResponse::Pong),
            "nested reader timed out with data still buffered: {:?}",
            reply.response
        );
    }

    #[tokio::test]
    async fn frame_limit_nested_bufreader_uses_inner_buffered_len() {
        use std::sync::atomic::{AtomicBool, Ordering};

        struct OneShotSource {
            payload: Option<&'static [u8]>,
            waited: AtomicBool,
        }
        impl std::io::Read for OneShotSource {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let Some(bytes) = self.payload.take() else {
                    return Err(std::io::Error::from(std::io::ErrorKind::TimedOut));
                };
                let n = bytes.len().min(buf.len());
                buf[..n].copy_from_slice(&bytes[..n]);
                Ok(n)
            }
        }
        impl FrameRead for OneShotSource {
            fn wait_readable(
                &mut self,
                _deadline: Option<std::time::Instant>,
            ) -> std::io::Result<()> {
                if !self.waited.swap(true, Ordering::SeqCst) {
                    Ok(())
                } else {
                    Err(std::io::Error::from(std::io::ErrorKind::TimedOut))
                }
            }
        }

        let (bridge, _) = create_test_bridge().await;
        let source = OneShotSource {
            payload: Some(b"{\"id\":3,\"request\":{\"type\":\"ping\"}}\n"),
            waited: AtomicBool::new(false),
        };
        let mut output = Vec::new();
        bridge
            .process_lines(
                BufReader::with_capacity(1, BufReader::with_capacity(8192, source)),
                &mut output,
            )
            .await;
        let first = output.split(|b| *b == b'\n').next().unwrap();
        let reply: ResponseEnvelope = serde_json::from_slice(first).unwrap();
        assert_eq!(reply.id, 3);
        assert!(
            matches!(reply.response, RuntimeResponse::Pong),
            "nested reader timed out with data still buffered: {:?}",
            reply.response
        );
    }

    struct SlowFirstWrite {
        out: Vec<u8>,
        pause: std::time::Duration,
        waited: bool,
    }

    impl std::io::Write for SlowFirstWrite {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if !self.waited {
                std::thread::sleep(self.pause);
                self.waited = true;
            }
            self.out.extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Frame 1 starts at T0 and refills at T1 with its newline plus Frame 2's
    /// start. Frame 2 finishes after T0+T and before T1+T and must be accepted.
    #[cfg(unix)]
    #[tokio::test]
    async fn frame_limit_sync_refill_provenance() {
        use std::io::Write;
        let (bridge, _) = create_test_bridge().await;
        let (read, mut write) = std::io::pipe().unwrap();
        write
            .write_all(b"{\"id\":3,\"request\":{\"type\":\"ping\"}}\n{\"id\":4,\"request\":{\"type\":\"ping\"}}")
            .unwrap();
        let feed = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(10_500));
            write.write_all(b"\n{\"id\":5").unwrap();
            std::thread::sleep(std::time::Duration::from_millis(9_000));
            write
                .write_all(b",\"request\":{\"type\":\"ping\"}}\n")
                .unwrap();
            std::thread::sleep(std::time::Duration::from_secs(2));
            drop(write);
        });
        let mut output = Vec::new();
        bridge
            .process_lines(BufReader::new(pipe_reader(read)), &mut output)
            .await;
        feed.join().unwrap();
        let replies: Vec<ResponseEnvelope> = output
            .split(|b| *b == b'\n')
            .filter(|part| !part.is_empty())
            .map(|part| serde_json::from_slice(part).unwrap())
            .collect();
        assert!(
            replies.len() >= 3,
            "sync Frame 3 was refused after a mid-frame refill: {replies:?}"
        );
        assert_eq!(replies[0].id, 3, "{replies:?}");
        assert_eq!(replies[1].id, 4, "{replies:?}");
        assert_eq!(replies[2].id, 5);
        assert!(matches!(replies[2].response, RuntimeResponse::Pong));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn frame_limit_sync_buffered_next_frame_keeps_deadline() {
        use std::io::Write;
        let (bridge, _) = create_test_bridge().await;
        let (read, mut write) = std::io::pipe().unwrap();
        write
            .write_all(b"{\"id\":3,\"request\":{\"type\":\"ping\"}}\n{")
            .unwrap();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let watchdog = std::thread::spawn(move || {
            let _ = done_rx.recv_timeout(std::time::Duration::from_secs(21));
            drop(write);
        });
        let mut output = SlowFirstWrite {
            out: Vec::new(),
            pause: std::time::Duration::from_secs(10),
            waited: false,
        };
        let start = std::time::Instant::now();
        bridge
            .process_lines(BufReader::new(pipe_reader(read)), &mut output)
            .await;
        let elapsed = start.elapsed();
        let _ = done_tx.send(());
        watchdog.join().unwrap();
        assert!(
            elapsed >= FRAME_READ_TIMEOUT,
            "sync buffered frame returned too soon: {elapsed:?}"
        );
        assert!(
            elapsed < FRAME_READ_TIMEOUT + std::time::Duration::from_secs(3),
            "buffered next frame got a fresh deadline: {elapsed:?}"
        );
        let replies: Vec<ResponseEnvelope> = output
            .out
            .split(|b| *b == b'\n')
            .filter(|part| !part.is_empty())
            .map(|part| serde_json::from_slice(part).unwrap())
            .collect();
        assert_eq!(replies.len(), 2, "{replies:?}");
        assert_eq!(replies[0].id, 3);
        assert!(matches!(replies[0].response, RuntimeResponse::Pong));
        match &replies[1].response {
            RuntimeResponse::Error { code, message } => {
                assert_eq!(code, "request_timeout");
                assert_eq!(message, "Request frame exceeded 15 seconds");
            }
            other => panic!("expected request_timeout, got {other:?}"),
        }
    }

    struct SlowFirstAsyncWrite {
        out: Vec<u8>,
        pause: std::time::Duration,
        sleep: Option<std::pin::Pin<Box<tokio::time::Sleep>>>,
        waited: bool,
    }

    impl tokio::io::AsyncWrite for SlowFirstAsyncWrite {
        fn poll_write(
            mut self: std::pin::Pin<&mut Self>,
            cx: &mut std::task::Context<'_>,
            buf: &[u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            if !self.waited {
                let pause = self.pause;
                let sleep = self
                    .sleep
                    .get_or_insert_with(|| Box::pin(tokio::time::sleep(pause)));
                std::task::ready!(sleep.as_mut().poll(cx));
                self.waited = true;
            }
            self.out.extend_from_slice(buf);
            std::task::Poll::Ready(Ok(buf.len()))
        }

        fn poll_flush(
            self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }

        fn poll_shutdown(
            self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
    }

    #[tokio::test(start_paused = true)]
    async fn frame_limit_async_buffered_next_frame_keeps_deadline() {
        use tokio::io::AsyncWriteExt;
        let (bridge, _) = create_test_bridge().await;
        let (mut tx, rx) = tokio::io::duplex(128);
        tx.write_all(b"{\"id\":3,\"request\":{\"type\":\"ping\"}}\n{")
            .await
            .unwrap();
        let hold = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            drop(tx);
        });
        let mut output = SlowFirstAsyncWrite {
            out: Vec::new(),
            pause: std::time::Duration::from_secs(10),
            sleep: None,
            waited: false,
        };
        let start = tokio::time::Instant::now();
        bridge
            .process_lines_async(tokio::io::BufReader::new(rx), &mut output)
            .await;
        let elapsed = start.elapsed();
        hold.abort();
        assert!(
            elapsed >= FRAME_READ_TIMEOUT,
            "async buffered frame returned too soon: {elapsed:?}"
        );
        assert!(
            elapsed < FRAME_READ_TIMEOUT + std::time::Duration::from_secs(3),
            "buffered next frame got a fresh deadline: {elapsed:?}"
        );
        let replies: Vec<ResponseEnvelope> = output
            .out
            .split(|b| *b == b'\n')
            .filter(|part| !part.is_empty())
            .map(|part| serde_json::from_slice(part).unwrap())
            .collect();
        assert_eq!(replies.len(), 2, "{replies:?}");
        assert_eq!(replies[0].id, 3);
        assert!(matches!(replies[0].response, RuntimeResponse::Pong));
        match &replies[1].response {
            RuntimeResponse::Error { code, message } => {
                assert_eq!(code, "request_timeout");
                assert_eq!(message, "Request frame exceeded 15 seconds");
            }
            other => panic!("expected request_timeout, got {other:?}"),
        }
    }

    #[test]
    fn io_bridge_policy_matches_security_claims() {
        let security_md = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../SECURITY.md"),
        )
        .expect("read SECURITY.md");

        fn matches_security_doc(
            doc: &str,
            policy: &FramePolicy,
            write_timeout: Duration,
            read_buf_bytes: usize,
        ) -> bool {
            if policy.max_bytes == 0
                || !policy.max_bytes.is_multiple_of(1024 * 1024)
                || policy.frame_timeout.subsec_nanos() != 0
                || write_timeout.subsec_nanos() != 0
                || read_buf_bytes == 0
                || !read_buf_bytes.is_multiple_of(1024)
            {
                return false;
            }
            let Some(after) = doc.split_once("### I/O bridge line reads are bounded while reading")
            else {
                return false;
            };
            let section = after.1.split("\n### ").next().unwrap_or(after.1);
            let normalized = section.split_whitespace().collect::<Vec<_>>().join(" ");
            let expected_policy = format!(
                "The runtime-control I/O bridge (`CapsuleIoBridge`) is built only in tests today (`{:?}`, `{:?}`, `{:?}`, {} seconds, {} MiB of payload).",
                policy.cap_mode,
                policy.idle_policy,
                policy.oversize_policy,
                policy.frame_timeout.as_secs(),
                policy.max_bytes / (1024 * 1024),
            );
            let expected_write = format!(
                "Async reply writes stop after {} seconds.",
                write_timeout.as_secs()
            );
            let expected_buf = format!("The owned {} KiB buffer", read_buf_bytes / 1024);
            normalized.contains(&expected_policy)
                && normalized.contains(&expected_write)
                && normalized.contains(&expected_buf)
        }

        // Independent literal checks matching SECURITY.md (not the module constants).
        assert_eq!(POLICY.max_bytes, 1_048_576);
        assert_eq!(POLICY.cap_mode, CapMode::PayloadExcludingCrlf);
        assert_eq!(POLICY.frame_timeout, Duration::from_secs(15));
        assert_eq!(POLICY.idle_policy, IdlePolicy::WaitWithoutDeadline);
        assert_eq!(POLICY.oversize_policy, OversizePolicy::FailImmediately);
        assert_eq!(WRITE_TIMEOUT, Duration::from_secs(15));
        assert_eq!(elastos_common::bounded_line::READ_BUF_BYTES, 8 * 1024);

        assert!(matches_security_doc(
            &security_md,
            &POLICY,
            WRITE_TIMEOUT,
            elastos_common::bounded_line::READ_BUF_BYTES,
        ));
        // Self-test: drift in either code or SECURITY.md fails the check.
        assert!(!matches_security_doc(
            &security_md,
            &FramePolicy {
                frame_timeout: Duration::from_secs(16),
                ..POLICY
            },
            WRITE_TIMEOUT,
            elastos_common::bounded_line::READ_BUF_BYTES,
        ));
        assert!(!matches_security_doc(
            &security_md,
            &FramePolicy {
                max_bytes: 2 * 1_048_576,
                ..POLICY
            },
            WRITE_TIMEOUT,
            elastos_common::bounded_line::READ_BUF_BYTES,
        ));
        assert!(!matches_security_doc(
            &security_md,
            &POLICY,
            Duration::from_secs(16),
            elastos_common::bounded_line::READ_BUF_BYTES,
        ));
        assert!(!matches_security_doc(
            &security_md.replace(
                "15 seconds, 1 MiB of payload",
                "30 seconds, 1 MiB of payload"
            ),
            &POLICY,
            WRITE_TIMEOUT,
            elastos_common::bounded_line::READ_BUF_BYTES,
        ));
    }

    #[tokio::test]
    async fn frame_limit_async_refill_provenance() {
        use tokio::io::AsyncWriteExt;
        let (bridge, _) = create_test_bridge().await;
        let (mut tx, rx) = tokio::io::duplex(128);
        tx.write_all(b"{\"id\":3,\"request\":{\"type\":\"ping\"}}\n{\"id\":4,\"request\":{\"type\":\"ping\"}}")
            .await
            .unwrap();
        let feed = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(10_500)).await;
            tx.write_all(b"\n{\"id\":5").await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(9_000)).await;
            tx.write_all(b",\"request\":{\"type\":\"ping\"}}\n")
                .await
                .unwrap();
            drop(tx);
        });
        let mut output = Vec::new();
        tokio::time::timeout(
            std::time::Duration::from_secs(25),
            bridge.process_lines_async(rx, &mut output),
        )
        .await
        .expect("async Frame 3 must finish");
        feed.await.unwrap();
        let replies: Vec<ResponseEnvelope> = output
            .split(|b| *b == b'\n')
            .filter(|part| !part.is_empty())
            .map(|part| serde_json::from_slice(part).unwrap())
            .collect();
        assert!(replies.len() >= 3, "{replies:?}");
        assert_eq!(replies[0].id, 3);
        assert_eq!(replies[1].id, 4);
        assert_eq!(replies[2].id, 5);
    }

    #[tokio::test]
    async fn frame_limit_complete_pipelined_frame_survives_slow_write() {
        let (bridge, _) = create_test_bridge().await;
        let input = b"{\"id\":3,\"request\":{\"type\":\"ping\"}}\n{\"id\":4,\"request\":{\"type\":\"ping\"}}\n";
        let mut output = SlowFirstWrite {
            out: Vec::new(),
            pause: std::time::Duration::from_secs(18),
            waited: false,
        };
        bridge
            .process_lines(std::io::Cursor::new(input.to_vec()), &mut output)
            .await;
        let replies: Vec<ResponseEnvelope> = output
            .out
            .split(|b| *b == b'\n')
            .filter(|part| !part.is_empty())
            .map(|part| serde_json::from_slice(part).unwrap())
            .collect();
        assert_eq!(replies.len(), 2, "{replies:?}");
        assert_eq!(replies[0].id, 3);
        assert_eq!(replies[1].id, 4);
        assert!(matches!(replies[1].response, RuntimeResponse::Pong));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn frame_limit_idle_peer_waits_without_deadline() {
        use std::io::Write;
        let (bridge, _) = create_test_bridge().await;
        let (read, mut write) = std::io::pipe().unwrap();
        let feed = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(18));
            write
                .write_all(b"{\"id\":3,\"request\":{\"type\":\"ping\"}}\n")
                .unwrap();
            std::thread::sleep(std::time::Duration::from_secs(1));
            drop(write);
        });
        let mut output = Vec::new();
        bridge
            .process_lines(BufReader::new(pipe_reader(read)), &mut output)
            .await;
        feed.join().unwrap();
        let reply: ResponseEnvelope = serde_json::from_slice(&output).unwrap();
        assert_eq!(reply.id, 3);
        assert!(matches!(reply.response, RuntimeResponse::Pong));
    }

    #[tokio::test]
    async fn frame_limit_async_stalled_reply_write_times_out() {
        struct PendingWrite;
        impl tokio::io::AsyncWrite for PendingWrite {
            fn poll_write(
                self: std::pin::Pin<&mut Self>,
                _cx: &mut std::task::Context<'_>,
                _buf: &[u8],
            ) -> std::task::Poll<std::io::Result<usize>> {
                std::task::Poll::Pending
            }
            fn poll_flush(
                self: std::pin::Pin<&mut Self>,
                _cx: &mut std::task::Context<'_>,
            ) -> std::task::Poll<std::io::Result<()>> {
                std::task::Poll::Pending
            }
            fn poll_shutdown(
                self: std::pin::Pin<&mut Self>,
                _cx: &mut std::task::Context<'_>,
            ) -> std::task::Poll<std::io::Result<()>> {
                std::task::Poll::Ready(Ok(()))
            }
        }
        let (bridge, _) = create_test_bridge().await;
        let start = std::time::Instant::now();
        tokio::time::timeout(
            WRITE_TIMEOUT + std::time::Duration::from_secs(3),
            bridge.process_lines_async(
                &b"{\"id\":3,\"request\":{\"type\":\"ping\"}}\n"[..],
                PendingWrite,
            ),
        )
        .await
        .expect("stalled reply write must close");
        let elapsed = start.elapsed();
        assert!(elapsed >= WRITE_TIMEOUT, "{elapsed:?}");
        assert!(
            elapsed < WRITE_TIMEOUT + std::time::Duration::from_secs(3),
            "{elapsed:?}"
        );
    }

    #[tokio::test]
    async fn frame_limit_async_watch_during_slow_write() {
        use tokio::io::AsyncWriteExt;
        let (bridge, _) = create_test_bridge().await;
        let (mut tx, rx) = tokio::io::duplex(128);
        tx.write_all(b"{\"id\":3,\"request\":{\"type\":\"ping\"}}\n")
            .await
            .unwrap();
        let feed = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
            tx.write_all(b"{").await.unwrap();
            tx
        });
        let mut output = SlowFirstAsyncWrite {
            out: Vec::new(),
            pause: std::time::Duration::from_secs(10),
            sleep: None,
            waited: false,
        };
        let start = std::time::Instant::now();
        bridge.process_lines_async(rx, &mut output).await;
        let elapsed = start.elapsed();
        drop(feed.await.unwrap());
        assert!(
            elapsed
                < std::time::Duration::from_millis(1500)
                    + FRAME_READ_TIMEOUT
                    + std::time::Duration::from_secs(2),
            "follow-on frame got a fresh deadline after the write: {elapsed:?}"
        );
        let replies: Vec<ResponseEnvelope> = output
            .out
            .split(|b| *b == b'\n')
            .filter(|part| !part.is_empty())
            .map(|part| serde_json::from_slice(part).unwrap())
            .collect();
        assert_eq!(replies.len(), 2, "{replies:?}");
        match &replies[1].response {
            RuntimeResponse::Error { code, message } => {
                assert_eq!(code, "request_timeout");
                assert_eq!(message, "Request frame exceeded 15 seconds");
            }
            other => panic!("expected request_timeout, got {other:?}"),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn frame_limit_async_complete_pipelined_frame_survives_slow_write() {
        struct SlowMultiAsyncWrite {
            out: Vec<u8>,
            pause: std::time::Duration,
            sleep: Option<std::pin::Pin<Box<tokio::time::Sleep>>>,
            remaining_pauses: usize,
        }

        impl tokio::io::AsyncWrite for SlowMultiAsyncWrite {
            fn poll_write(
                mut self: std::pin::Pin<&mut Self>,
                cx: &mut std::task::Context<'_>,
                buf: &[u8],
            ) -> std::task::Poll<std::io::Result<usize>> {
                if self.remaining_pauses > 0 {
                    let pause = self.pause;
                    let sleep = self
                        .sleep
                        .get_or_insert_with(|| Box::pin(tokio::time::sleep(pause)));
                    std::task::ready!(sleep.as_mut().poll(cx));
                    self.sleep = None;
                    self.remaining_pauses -= 1;
                }
                self.out.extend_from_slice(buf);
                std::task::Poll::Ready(Ok(buf.len()))
            }

            fn poll_flush(
                self: std::pin::Pin<&mut Self>,
                _cx: &mut std::task::Context<'_>,
            ) -> std::task::Poll<std::io::Result<()>> {
                std::task::Poll::Ready(Ok(()))
            }

            fn poll_shutdown(
                self: std::pin::Pin<&mut Self>,
                _cx: &mut std::task::Context<'_>,
            ) -> std::task::Poll<std::io::Result<()>> {
                std::task::Poll::Ready(Ok(()))
            }
        }

        let (bridge, _) = create_test_bridge().await;
        // Three complete frames arrive in one initial chunk at T=0. Each of the
        // first two reply writes pauses 10s (< WRITE_TIMEOUT 15s), pushing the
        // read of complete frame 3 past FRAME_READ_TIMEOUT (20s > 15s).
        let input = concat!(
            "{\"id\":3,\"request\":{\"type\":\"ping\"}}\n",
            "{\"id\":4,\"request\":{\"type\":\"ping\"}}\n",
            "{\"id\":5,\"request\":{\"type\":\"ping\"}}\n",
        );
        let mut output = SlowMultiAsyncWrite {
            out: Vec::new(),
            pause: std::time::Duration::from_secs(10),
            sleep: None,
            remaining_pauses: 2,
        };
        let start = tokio::time::Instant::now();
        tokio::time::timeout(
            std::time::Duration::from_secs(30),
            bridge.process_lines_async(input.as_bytes(), &mut output),
        )
        .await
        .expect("complete pipelined frames must be accepted past frame deadline");
        let elapsed = start.elapsed();
        assert!(
            elapsed > FRAME_READ_TIMEOUT,
            "elapsed time must exceed FRAME_READ_TIMEOUT before frame 3: {elapsed:?}"
        );
        let replies: Vec<ResponseEnvelope> = output
            .out
            .split(|b| *b == b'\n')
            .filter(|part| !part.is_empty())
            .map(|part| serde_json::from_slice(part).unwrap())
            .collect();
        assert_eq!(replies.len(), 3, "{replies:?}");
        assert_eq!(replies[0].id, 3);
        assert!(matches!(replies[0].response, RuntimeResponse::Pong));
        assert_eq!(replies[1].id, 4);
        assert!(matches!(replies[1].response, RuntimeResponse::Pong));
        assert_eq!(replies[2].id, 5);
        assert!(matches!(replies[2].response, RuntimeResponse::Pong));
    }

    #[tokio::test]
    async fn frame_limit_async_idle_peer_waits_without_deadline() {
        use tokio::io::AsyncWriteExt;
        let (bridge, _) = create_test_bridge().await;
        let (mut tx, rx) = tokio::io::duplex(128);
        let feed = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(18)).await;
            tx.write_all(b"{\"id\":3,\"request\":{\"type\":\"ping\"}}\n")
                .await
                .unwrap();
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            drop(tx);
        });
        let mut output = Vec::new();
        tokio::time::timeout(
            std::time::Duration::from_secs(25),
            bridge.process_lines_async(rx, &mut output),
        )
        .await
        .expect("idle async peer must still be served");
        feed.await.unwrap();
        let reply: ResponseEnvelope = serde_json::from_slice(&output).unwrap();
        assert_eq!(reply.id, 3);
        assert!(matches!(reply.response, RuntimeResponse::Pong));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn frame_limit_sync_worker_timestamp_accuracy() {
        use std::io::Write;
        use std::sync::mpsc;

        let (bridge, _) = create_test_bridge().await;
        let (read, mut write) = std::io::pipe().unwrap();
        write
            .write_all(b"{\"id\":3,\"request\":{\"type\":\"ping\"}}\n")
            .unwrap();
        let (sent_tx, sent_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        // Send the second frame's opening byte 1.5s into a 6s reply write so
        // the spawn_blocking watch worker observes and stamps it before handing
        // the reader back to process_lines for the next blocking read.
        let feeder = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(1500));
            let sent_at = std::time::Instant::now();
            write.write_all(b"{").unwrap();
            let _ = sent_tx.send(sent_at);
            let _ = done_rx.recv_timeout(std::time::Duration::from_secs(21));
            drop(write);
        });
        let mut output = SlowFirstWrite {
            out: Vec::new(),
            pause: std::time::Duration::from_secs(6),
            waited: false,
        };
        bridge.process_lines(pipe_reader(read), &mut output).await;
        let sent_at = sent_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("second frame opening byte sent");
        let since_send = sent_at.elapsed();
        let _ = done_tx.send(());
        feeder.join().unwrap();
        assert!(
            since_send >= FRAME_READ_TIMEOUT,
            "timed out too soon after the in-worker read: {since_send:?}"
        );
        assert!(
            since_send < FRAME_READ_TIMEOUT + std::time::Duration::from_secs(3),
            "worker handoff lost the observation time and restarted the deadline: {since_send:?}"
        );
        let replies: Vec<ResponseEnvelope> = output
            .out
            .split(|b| *b == b'\n')
            .filter(|part| !part.is_empty())
            .map(|part| serde_json::from_slice(part).unwrap())
            .collect();
        assert_eq!(replies.len(), 2, "{replies:?}");
        assert_eq!(replies[0].id, 3);
        assert!(matches!(replies[0].response, RuntimeResponse::Pong));
        match &replies[1].response {
            RuntimeResponse::Error { code, message } => {
                assert_eq!(code, "request_timeout");
                assert_eq!(message, "Request frame exceeded 15 seconds");
            }
            other => panic!("expected request_timeout, got {other:?}"),
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn frame_limit_nonblocking_pipe_readiness_race() {
        use std::io::{Read as _, Write as _};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{mpsc, Arc};

        struct ReadinessRacePipe {
            fd: NonBlockingFd<std::io::PipeReader>,
            drain: NonBlockingFd<std::io::PipeReader>,
            trigger: Option<mpsc::Sender<()>>,
            wakeups: Arc<AtomicUsize>,
            would_blocks_after_wakeup: Arc<AtomicUsize>,
            just_woke: bool,
        }

        impl std::io::Read for ReadinessRacePipe {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let result = self.fd.read(buf);
                if self.just_woke {
                    self.just_woke = false;
                    if let Err(ref error) = result {
                        if error.kind() == std::io::ErrorKind::WouldBlock {
                            self.would_blocks_after_wakeup
                                .fetch_add(1, Ordering::SeqCst);
                        }
                    }
                }
                result
            }
        }

        impl FrameRead for ReadinessRacePipe {
            fn wait_readable(
                &mut self,
                deadline: Option<std::time::Instant>,
            ) -> std::io::Result<()> {
                let armed = self.trigger.take();
                if let Some(tx) = armed.as_ref() {
                    let _ = tx.send(());
                }
                self.fd.wait_readable(deadline)?;
                if armed.is_some() {
                    let mut byte = [0u8; 1];
                    assert_eq!(
                        self.drain.read(&mut byte).unwrap(),
                        1,
                        "synthetic wakeup byte must be drained before read"
                    );
                    self.wakeups.fetch_add(1, Ordering::SeqCst);
                    self.just_woke = true;
                }
                Ok(())
            }
        }

        let (bridge, _) = create_test_bridge().await;
        let (read, mut write) = std::io::pipe().unwrap();
        let drain = NonBlockingFd::new(read.try_clone().unwrap()).unwrap();
        let fd = NonBlockingFd::new(read).unwrap();
        write.write_all(b"{").unwrap();
        let (trigger_tx, trigger_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let wakeups = Arc::new(AtomicUsize::new(0));
        let would_blocks = Arc::new(AtomicUsize::new(0));
        let feeder = std::thread::spawn(move || {
            if trigger_rx
                .recv_timeout(std::time::Duration::from_secs(2))
                .is_ok()
            {
                std::thread::sleep(std::time::Duration::from_secs(4));
                let _ = write.write_all(b"x");
            }
            let _ = done_rx.recv_timeout(std::time::Duration::from_secs(21));
            drop(write);
        });
        let mut output = Vec::new();
        let start = std::time::Instant::now();
        bridge
            .process_lines(
                ReadinessRacePipe {
                    fd,
                    drain,
                    trigger: Some(trigger_tx),
                    wakeups: wakeups.clone(),
                    would_blocks_after_wakeup: would_blocks.clone(),
                    just_woke: false,
                },
                &mut output,
            )
            .await;
        let elapsed = start.elapsed();
        let _ = done_tx.send(());
        feeder.join().unwrap();
        assert_eq!(wakeups.load(Ordering::SeqCst), 1);
        assert_eq!(would_blocks.load(Ordering::SeqCst), 1);
        assert!(
            elapsed >= FRAME_READ_TIMEOUT,
            "nonblocking pipe readiness race returned too soon: {elapsed:?}"
        );
        assert!(
            elapsed < FRAME_READ_TIMEOUT + std::time::Duration::from_secs(3),
            "nonblocking pipe readiness race extended deadline or blocked: {elapsed:?}"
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

    #[tokio::test(start_paused = true)]
    async fn frame_limit_async_nested_bufreader_and_cursor_provenance() {
        use tokio::io::AsyncWriteExt;

        struct CursorThenPending(Cursor<&'static [u8]>);
        impl tokio::io::AsyncRead for CursorThenPending {
            fn poll_read(
                mut self: std::pin::Pin<&mut Self>,
                _cx: &mut std::task::Context<'_>,
                buf: &mut tokio::io::ReadBuf<'_>,
            ) -> std::task::Poll<std::io::Result<()>> {
                let mut tmp = [0u8; 256];
                let limit = buf.remaining().min(tmp.len());
                let n = std::io::Read::read(&mut self.0, &mut tmp[..limit])?;
                if n == 0 {
                    std::task::Poll::Pending
                } else {
                    buf.put_slice(&tmp[..n]);
                    std::task::Poll::Ready(Ok(()))
                }
            }
        }

        let (bridge, _) = create_test_bridge().await;
        let partial = b"{\"id\":3,\"request\":{\"type\":\"ping\"}}\n{";

        // Nested async BufReaders must preserve the observation time of an
        // incomplete second frame across a 10s slow write of the first reply.
        let (mut tx, rx) = tokio::io::duplex(128);
        tx.write_all(partial).await.unwrap();
        let hold = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            drop(tx);
        });
        let nested =
            tokio::io::BufReader::with_capacity(1, tokio::io::BufReader::with_capacity(8192, rx));
        let mut nested_out = SlowFirstAsyncWrite {
            out: Vec::new(),
            pause: std::time::Duration::from_secs(10),
            sleep: None,
            waited: false,
        };
        let nested_start = tokio::time::Instant::now();
        bridge.process_lines_async(nested, &mut nested_out).await;
        let nested_elapsed = nested_start.elapsed();
        hold.abort();
        assert!(
            nested_elapsed >= FRAME_READ_TIMEOUT,
            "nested async frame returned too soon: {nested_elapsed:?}"
        );
        assert!(
            nested_elapsed < FRAME_READ_TIMEOUT + std::time::Duration::from_secs(3),
            "nested async incomplete second frame got a fresh deadline: {nested_elapsed:?}"
        );
        let nested_replies: Vec<ResponseEnvelope> = nested_out
            .out
            .split(|b| *b == b'\n')
            .filter(|part| !part.is_empty())
            .map(|part| serde_json::from_slice(part).unwrap())
            .collect();
        assert_eq!(nested_replies.len(), 2, "{nested_replies:?}");
        assert_eq!(nested_replies[0].id, 3);
        assert!(matches!(nested_replies[0].response, RuntimeResponse::Pong));
        match &nested_replies[1].response {
            RuntimeResponse::Error { code, message } => {
                assert_eq!(code, "request_timeout");
                assert_eq!(message, "Request frame exceeded 15 seconds");
            }
            other => panic!("expected request_timeout, got {other:?}"),
        }

        // Cursor-backed async reader must also preserve the incomplete second
        // frame's observation time across a 10s slow write.
        let mut cursor_async_out = SlowFirstAsyncWrite {
            out: Vec::new(),
            pause: std::time::Duration::from_secs(10),
            sleep: None,
            waited: false,
        };
        let cursor_start = tokio::time::Instant::now();
        bridge
            .process_lines_async(
                CursorThenPending(Cursor::new(partial)),
                &mut cursor_async_out,
            )
            .await;
        let cursor_elapsed = cursor_start.elapsed();
        assert!(
            cursor_elapsed >= FRAME_READ_TIMEOUT,
            "cursor async frame returned too soon: {cursor_elapsed:?}"
        );
        assert!(
            cursor_elapsed < FRAME_READ_TIMEOUT + std::time::Duration::from_secs(3),
            "cursor async incomplete second frame got a fresh deadline: {cursor_elapsed:?}"
        );
        let cursor_async_replies: Vec<ResponseEnvelope> = cursor_async_out
            .out
            .split(|b| *b == b'\n')
            .filter(|part| !part.is_empty())
            .map(|part| serde_json::from_slice(part).unwrap())
            .collect();
        assert_eq!(cursor_async_replies.len(), 2, "{cursor_async_replies:?}");
        assert_eq!(cursor_async_replies[0].id, 3);
        assert!(matches!(
            cursor_async_replies[0].response,
            RuntimeResponse::Pong
        ));
        match &cursor_async_replies[1].response {
            RuntimeResponse::Error { code, message } => {
                assert_eq!(code, "request_timeout");
                assert_eq!(message, "Request frame exceeded 15 seconds");
            }
            other => panic!("expected request_timeout, got {other:?}"),
        }

        // Plain sync Cursor with an incomplete second frame reports incomplete_request.
        let mut cursor_out = Vec::new();
        bridge
            .process_lines(Cursor::new(partial.to_vec()), &mut cursor_out)
            .await;
        let cursor_replies: Vec<ResponseEnvelope> = cursor_out
            .split(|b| *b == b'\n')
            .filter(|part| !part.is_empty())
            .map(|part| serde_json::from_slice(part).unwrap())
            .collect();
        assert_eq!(cursor_replies.len(), 2, "{cursor_replies:?}");
        assert_eq!(cursor_replies[0].id, 3);
        assert!(matches!(cursor_replies[0].response, RuntimeResponse::Pong));
        match &cursor_replies[1].response {
            RuntimeResponse::Error { code, .. } => assert_eq!(code, "incomplete_request"),
            other => panic!("expected incomplete_request, got {other:?}"),
        }
    }
}
