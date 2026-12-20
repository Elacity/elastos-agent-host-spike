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
use std::time::{Duration, Instant};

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

/// Every reader states how it waits until `deadline`; there is no default,
/// so a blocking reader cannot skip the deadline by accident.
pub trait FrameSource: Send {
    fn buffered_len(&self) -> usize {
        0
    }
    fn wait_readable(&self, deadline: Instant) -> std::io::Result<()>;
}

impl<T: AsRef<[u8]> + Send> FrameSource for std::io::Cursor<T> {
    fn wait_readable(&self, _deadline: Instant) -> std::io::Result<()> {
        Ok(()) // In memory: never blocks.
    }
}

impl<R: std::io::Read + FrameSource> FrameSource for std::io::BufReader<R> {
    fn buffered_len(&self) -> usize {
        let outer = self.buffer().len();
        if outer > 0 {
            outer
        } else {
            self.get_ref().buffered_len()
        }
    }
    fn wait_readable(&self, deadline: Instant) -> std::io::Result<()> {
        self.get_ref().wait_readable(deadline)
    }
}

#[cfg(unix)]
impl FrameSource for std::io::PipeReader {
    fn wait_readable(&self, deadline: Instant) -> std::io::Result<()> {
        use std::os::fd::AsRawFd;
        wait_readable_fd(self.as_raw_fd(), deadline)
    }
}

#[cfg(windows)]
impl FrameSource for std::io::PipeReader {
    fn wait_readable(&self, deadline: Instant) -> std::io::Result<()> {
        wait_readable_pipe(self, deadline)
    }
}

#[cfg(not(any(unix, windows)))]
impl FrameSource for std::io::PipeReader {
    fn wait_readable(&self, deadline: Instant) -> std::io::Result<()> {
        // This OS has no poll or PeekNamedPipe. Time out at the deadline so
        // spawn_blocking joins; fill_buf is not started after this wait.
        let left = deadline.saturating_duration_since(Instant::now());
        if !left.is_zero() {
            std::thread::sleep(left);
        }
        Err(std::io::Error::from(std::io::ErrorKind::TimedOut))
    }
}

#[cfg(unix)]
fn wait_readable_fd(fd: i32, deadline: Instant) -> std::io::Result<()> {
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(std::io::Error::from(std::io::ErrorKind::TimedOut));
        }
        let timeout_ms = left.as_nanos().div_ceil(1_000_000).min(i32::MAX as u128) as i32;
        let mut poll_fd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&mut poll_fd, 1, timeout_ms) };
        if ready < 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        if ready == 0 {
            continue;
        }
        return Ok(());
    }
}

#[cfg(windows)]
fn wait_readable_pipe(pipe: &std::io::PipeReader, deadline: Instant) -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    const ERROR_BROKEN_PIPE: u32 = 109;
    #[link(name = "kernel32")]
    extern "system" {
        fn PeekNamedPipe(
            h_named_pipe: *mut std::ffi::c_void,
            lp_buffer: *mut std::ffi::c_void,
            n_buffer_size: u32,
            lp_bytes_read: *mut u32,
            lp_total_bytes_avail: *mut u32,
            lp_bytes_left_this_message: *mut u32,
        ) -> i32;
        fn GetLastError() -> u32;
    }
    let handle = pipe.as_raw_handle();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(std::io::Error::from(std::io::ErrorKind::TimedOut));
        }
        let mut avail = 0u32;
        let ok = unsafe {
            PeekNamedPipe(
                handle,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                &mut avail,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            let err = unsafe { GetLastError() };
            if err == ERROR_BROKEN_PIPE {
                return Ok(());
            }
            return Err(std::io::Error::from_raw_os_error(err as i32));
        }
        if avail > 0 {
            return Ok(());
        }
        std::thread::sleep(left.min(Duration::from_millis(10)));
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

enum LineStep {
    More(usize),
    Done(usize, BoundedLine),
}

fn reserve_line_buf(buf: &mut Vec<u8>, need: usize) {
    if need > buf.capacity() {
        let cap = need.next_power_of_two().min(MAX_LINE_BYTES);
        buf.reserve_exact(cap.saturating_sub(buf.len()));
    }
}

fn finish_line(buf: &mut Vec<u8>, consume: usize) -> LineStep {
    let frame = match String::from_utf8(std::mem::take(buf)) {
        Ok(line) => BoundedLine::Line(line),
        Err(_) => BoundedLine::InvalidUtf8,
    };
    LineStep::Done(consume, frame)
}

fn step_bounded_line(buf: &mut Vec<u8>, pending_cr: &mut bool, available: &[u8]) -> LineStep {
    if *pending_cr {
        if available.is_empty() {
            if buf.len() >= MAX_LINE_BYTES {
                return LineStep::Done(0, BoundedLine::TooLarge);
            }
            reserve_line_buf(buf, buf.len() + 1);
            buf.push(b'\r');
            *pending_cr = false;
            return LineStep::Done(0, BoundedLine::Incomplete);
        }
        if available[0] == b'\n' {
            *pending_cr = false;
            return finish_line(buf, 1);
        }
        if buf.len() >= MAX_LINE_BYTES {
            return LineStep::Done(0, BoundedLine::TooLarge);
        }
        reserve_line_buf(buf, buf.len() + 1);
        buf.push(b'\r');
        *pending_cr = false;
    }
    if available.is_empty() {
        let frame = if buf.is_empty() {
            BoundedLine::Eof
        } else {
            BoundedLine::Incomplete
        };
        return LineStep::Done(0, frame);
    }
    let newline = available.iter().position(|&b| b == b'\n');
    if let Some(nl) = newline {
        let mut payload_end = nl;
        if payload_end > 0 && available[payload_end - 1] == b'\r' {
            payload_end -= 1;
        }
        let pending = buf.len().saturating_add(payload_end);
        if pending > MAX_LINE_BYTES {
            return LineStep::Done(0, BoundedLine::TooLarge);
        }
        reserve_line_buf(buf, pending);
        buf.extend_from_slice(&available[..payload_end]);
        return finish_line(buf, nl + 1);
    }
    let mut payload = available;
    let hold_cr = payload.last() == Some(&b'\r');
    if hold_cr {
        payload = &payload[..payload.len() - 1];
    }
    let pending = buf.len().saturating_add(payload.len());
    if pending > MAX_LINE_BYTES {
        return LineStep::Done(0, BoundedLine::TooLarge);
    }
    if pending > buf.len() {
        reserve_line_buf(buf, pending);
        buf.extend_from_slice(payload);
    }
    if hold_cr {
        *pending_cr = true;
    }
    LineStep::More(available.len())
}

/// Deadline for the next frame. A leftover already seen keeps that instant.
fn frame_deadline(seen: Option<Instant>) -> Instant {
    seen.unwrap_or_else(Instant::now) + FRAME_READ_TIMEOUT
}

/// Record leftover bytes of the next frame without resetting an earlier sighting.
fn remember_leftover(seen: &mut Option<Instant>, leftover: bool) {
    *seen = leftover.then(|| seen.unwrap_or_else(Instant::now));
}

fn read_bounded_line<R: BufRead + FrameSource>(reader: &mut R, deadline: Instant) -> BoundedLine {
    let mut buf = Vec::new();
    let mut pending_cr = false;
    loop {
        if Instant::now() >= deadline {
            return BoundedLine::Timeout;
        }
        if reader.buffered_len() == 0 {
            if let Err(error) = reader.wait_readable(deadline) {
                if error.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                if error.kind() == std::io::ErrorKind::TimedOut {
                    return BoundedLine::Timeout;
                }
                return BoundedLine::Io;
            }
        }
        let available = match reader.fill_buf() {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => return BoundedLine::Timeout,
            Err(_) => return BoundedLine::Io,
        };
        // A read that finished after the deadline is not accepted.
        if Instant::now() >= deadline {
            return BoundedLine::Timeout;
        }
        let step = step_bounded_line(&mut buf, &mut pending_cr, available);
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
    deadline: tokio::time::Instant,
) -> (BoundedLine, bool) {
    use tokio::io::AsyncBufReadExt;
    let mut buf = Vec::new();
    let mut pending_cr = false;
    loop {
        if tokio::time::Instant::now() >= deadline {
            return (BoundedLine::Timeout, false);
        }
        let available = match reader.fill_buf().await {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
                return (BoundedLine::Timeout, false);
            }
            Err(_) => return (BoundedLine::Io, false),
        };
        if tokio::time::Instant::now() >= deadline {
            return (BoundedLine::Timeout, false);
        }
        let available_len = available.len();
        let step = step_bounded_line(&mut buf, &mut pending_cr, available);
        match step {
            LineStep::More(consume) => reader.consume(consume),
            LineStep::Done(consume, frame) => {
                if consume > 0 {
                    reader.consume(consume);
                }
                return (frame, available_len > consume);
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
        let mut seen = None;
        loop {
            // One tokio::time::Instant deadline (FRAME_READ_TIMEOUT, 15s) drives
            // both the inner check (for a reader that stays Ready without
            // yielding) and the outer timeout_at (for a pending fill_buf).
            // fill_buf is not started while holding a lock. A leftover already
            // buffered from the previous read keeps that observation time.
            let deadline = seen.unwrap_or_else(tokio::time::Instant::now) + FRAME_READ_TIMEOUT;
            let (frame, leftover) = match tokio::time::timeout_at(
                deadline,
                read_bounded_line_async(&mut reader, deadline),
            )
            .await
            {
                Ok(pair) => pair,
                Err(_) => (BoundedLine::Timeout, false),
            };
            seen = leftover.then(|| seen.unwrap_or_else(tokio::time::Instant::now));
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
        R: BufRead + FrameSource + 'static,
        W: Write,
    {
        let mut reader = Some(reader);
        let mut seen = None;
        loop {
            // One FRAME_READ_TIMEOUT (15s) covers the whole sync frame. The
            // reader wait returns at the deadline so spawn_blocking is joined
            // and the reader is dropped. A leftover already buffered from the
            // previous read keeps that observation time.
            let deadline = frame_deadline(seen);
            let mut current = reader.take().expect("reader present");
            let read = tokio::task::spawn_blocking(move || {
                let frame = read_bounded_line(&mut current, deadline);
                (current, frame)
            });
            let frame = match read.await {
                Ok((next, frame)) => {
                    remember_leftover(&mut seen, next.buffered_len() > 0);
                    reader = Some(next);
                    frame
                }
                Err(_) => break,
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
    use std::future::Future;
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
        impl FrameSource for CountingBufReader {
            fn wait_readable(&self, _deadline: Instant) -> std::io::Result<()> {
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
        let mut buf = Vec::new();
        let mut pending_cr = false;
        let first = vec![b'a'; 600 * 1024];
        let second = vec![b'b'; 400 * 1024];
        let step = step_bounded_line(&mut buf, &mut pending_cr, &first);
        assert!(matches!(step, LineStep::More(614_400)));
        assert!(buf.capacity() <= MAX_LINE_BYTES);
        let step = step_bounded_line(&mut buf, &mut pending_cr, &second);
        assert!(matches!(step, LineStep::More(409_600)));
        assert!(buf.capacity() <= MAX_LINE_BYTES);
        match step_bounded_line(&mut buf, &mut pending_cr, b"\n") {
            LineStep::Done(1, BoundedLine::Line(line)) => {
                assert_eq!(line.len(), first.len() + second.len());
            }
            _ => panic!("expected completed line"),
        }
    }

    #[test]
    fn bounded_line_step_caps_capacity_on_split_crlf() {
        let mut buf = Vec::new();
        let mut pending_cr = false;
        let payload = vec![b'a'; MAX_LINE_BYTES];
        let step = step_bounded_line(&mut buf, &mut pending_cr, &payload);
        assert!(matches!(step, LineStep::More(_)));
        assert!(buf.capacity() <= MAX_LINE_BYTES);
        let step = step_bounded_line(&mut buf, &mut pending_cr, b"\r");
        assert!(matches!(step, LineStep::More(1)));
        assert!(pending_cr);
        assert!(
            buf.capacity() <= MAX_LINE_BYTES,
            "split CRLF capacity {}",
            buf.capacity()
        );
        match step_bounded_line(&mut buf, &mut pending_cr, b"\n") {
            LineStep::Done(1, BoundedLine::Line(line)) => {
                assert_eq!(line.len(), MAX_LINE_BYTES);
            }
            _ => panic!("expected exact CRLF line"),
        }
        assert!(buf.capacity() <= MAX_LINE_BYTES);
        assert!(!pending_cr);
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
        impl FrameSource for InterruptedOnce {
            fn wait_readable(&self, _deadline: Instant) -> std::io::Result<()> {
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
        impl FrameSource for OneByte {
            fn wait_readable(&self, _deadline: Instant) -> std::io::Result<()> {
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
        impl<R: FrameSource> FrameSource for Tracked<R> {
            fn buffered_len(&self) -> usize {
                self.inner.buffered_len()
            }
            fn wait_readable(&self, deadline: Instant) -> std::io::Result<()> {
                self.inner.wait_readable(deadline)
            }
        }

        let (bridge, _) = create_test_bridge().await;
        let (read, mut write) = std::io::pipe().unwrap();
        write.write_all(b"{").unwrap();
        let dropped = Arc::new(AtomicBool::new(false));
        let tracked = Tracked {
            inner: read,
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
        impl FrameSource for SlowRead {
            fn wait_readable(&self, _deadline: Instant) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut reader = BufReader::new(SlowRead(Some(b"{\"id\":1}\n")));
        let deadline = Instant::now() + std::time::Duration::from_millis(100);
        let frame = read_bounded_line(&mut reader, deadline);
        assert!(
            matches!(frame, BoundedLine::Timeout),
            "frame finished after the deadline was accepted"
        );
    }

    #[cfg(any(unix, windows))]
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
                BufReader::with_capacity(1, BufReader::with_capacity(8192, read)),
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
        impl FrameSource for OneShotSource {
            fn wait_readable(&self, _deadline: Instant) -> std::io::Result<()> {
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
            .process_lines(BufReader::new(read), &mut output)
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
}
