//! One bounded newline framing engine for host-process, guest, and
//! runtime-control readers.
//!
//! Observation time lives in the read buffer: a refill stamps `chunk_at`
//! inside the read that produced the bytes. Callers declare a [`FramePolicy`]
//! and do not keep a second framing loop.

use std::future::Future;
#[cfg(unix)]
use std::io::Write;
use std::io::{self, Read};
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

/// Bytes held between OS reads. Matches the historical BufReader capacity.
pub const READ_BUF_BYTES: usize = 8192;

/// Consecutive `Interrupted` results tolerated before the engine yields.
const INTERRUPT_YIELD_AFTER: u32 = 1;

/// Consecutive `Interrupted` results tolerated while idle (no deadline).
const MAX_IDLE_INTERRUPTS: u32 = 32;

fn count_idle_interrupt(interrupts: &mut u32, idle: bool) -> io::Result<()> {
    *interrupts = interrupts.saturating_add(1);
    if idle && *interrupts > MAX_IDLE_INTERRUPTS {
        Err(io::Error::from(io::ErrorKind::Interrupted))
    } else {
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapMode {
    /// Count payload bytes; a trailing `\r` before `\n` is not payload.
    PayloadExcludingCrlf,
    /// Count every wire byte, including the terminating newline.
    WireIncludingNewline,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdlePolicy {
    /// Wait for the first byte of a frame with no deadline.
    WaitWithoutDeadline,
    /// Start the frame deadline even before any byte of the frame arrives.
    UseFrameDeadline,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OversizePolicy {
    /// Stop at the cap without consuming the rest of the stream.
    FailImmediately,
    /// Drop bytes until newline, then report [`FrameOutcome::TooLarge`].
    DrainToNewline,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FramePolicy {
    pub max_bytes: usize,
    pub cap_mode: CapMode,
    pub frame_timeout: Duration,
    pub idle_policy: IdlePolicy,
    pub oversize_policy: OversizePolicy,
}

#[derive(Debug, PartialEq, Eq)]
pub enum FrameOutcome {
    Frame(Vec<u8>),
    TooLarge,
    Incomplete,
    Timeout,
    Eof,
    Io(io::ErrorKind),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TerminalRead {
    Eof,
    Io(io::ErrorKind),
}

/// Instant source used by the sync and async engines.
pub trait FrameInstant: Copy + PartialOrd {
    fn now() -> Self;
    fn add(self, timeout: Duration) -> Self;
}

impl FrameInstant for std::time::Instant {
    fn now() -> Self {
        std::time::Instant::now()
    }

    fn add(self, timeout: Duration) -> Self {
        self + timeout
    }
}

/// Blocking reader that can wait until a deadline without a prior poll.
pub trait FrameRead: Read {
    fn wait_readable(&mut self, deadline: Option<std::time::Instant>) -> io::Result<()>;
}

impl<T: AsRef<[u8]>> FrameRead for std::io::Cursor<T> {
    fn wait_readable(&mut self, _deadline: Option<std::time::Instant>) -> io::Result<()> {
        Ok(())
    }
}

impl FrameRead for &[u8] {
    fn wait_readable(&mut self, _deadline: Option<std::time::Instant>) -> io::Result<()> {
        Ok(())
    }
}

impl<R: FrameRead> FrameRead for std::io::BufReader<R> {
    fn wait_readable(&mut self, deadline: Option<std::time::Instant>) -> io::Result<()> {
        if self.buffer().is_empty() {
            self.get_mut().wait_readable(deadline)
        } else {
            Ok(())
        }
    }
}

impl<R: FrameRead> FrameRead for &mut R {
    fn wait_readable(&mut self, deadline: Option<std::time::Instant>) -> io::Result<()> {
        (**self).wait_readable(deadline)
    }
}

/// Memory and test readers that never return `WouldBlock`.
pub struct ImmediateRead<R> {
    inner: R,
}

impl<R> ImmediateRead<R> {
    pub fn new(inner: R) -> Self {
        Self { inner }
    }

    pub fn get_ref(&self) -> &R {
        &self.inner
    }

    pub fn into_inner(self) -> R {
        self.inner
    }
}

impl<R: Read> Read for ImmediateRead<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buf)
    }
}

impl<R: Read> FrameRead for ImmediateRead<R> {
    fn wait_readable(&mut self, deadline: Option<std::time::Instant>) -> io::Result<()> {
        if deadline.is_some_and(|at| std::time::Instant::now() >= at) {
            Err(io::Error::from(io::ErrorKind::TimedOut))
        } else {
            Ok(())
        }
    }
}

/// Unix pipe or socket set to `O_NONBLOCK`. Reads and writes try the fd first
/// and wait only on `WouldBlock`.
///
/// Non-Unix platforms (including Windows) do not ship a non-blocking pipe
/// adapter in this unit; the Windows `NonBlockingPipe` adapter is a follow-up,
/// and host-process callers such as `carrier_service` refuse clearly there.
#[cfg(unix)]
pub struct NonBlockingFd<T> {
    inner: T,
}

#[cfg(unix)]
impl<T: std::os::fd::AsRawFd> NonBlockingFd<T> {
    pub fn new(inner: T) -> io::Result<Self> {
        set_nonblocking(inner.as_raw_fd())?;
        Ok(Self { inner })
    }

    pub fn get_ref(&self) -> &T {
        &self.inner
    }

    pub fn into_inner(self) -> T {
        self.inner
    }
}

#[cfg(unix)]
impl<T: Read + std::os::fd::AsRawFd> Read for NonBlockingFd<T> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buf)
    }
}

#[cfg(unix)]
impl<T: Write + std::os::fd::AsRawFd> Write for NonBlockingFd<T> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

#[cfg(unix)]
impl<T: Read + std::os::fd::AsRawFd> FrameRead for NonBlockingFd<T> {
    fn wait_readable(&mut self, deadline: Option<std::time::Instant>) -> io::Result<()> {
        poll_fd(self.inner.as_raw_fd(), libc::POLLIN, deadline)
    }
}

#[cfg(unix)]
impl<T: Write + std::os::fd::AsRawFd> NonBlockingFd<T> {
    pub fn write_all_deadline(
        &mut self,
        mut buf: &[u8],
        deadline: std::time::Instant,
    ) -> io::Result<()> {
        while !buf.is_empty() {
            if std::time::Instant::now() >= deadline {
                return Err(io::Error::from(io::ErrorKind::TimedOut));
            }
            match self.inner.write(buf) {
                Ok(0) => return Err(io::Error::from(io::ErrorKind::WriteZero)),
                Ok(n) => {
                    if std::time::Instant::now() >= deadline {
                        return Err(io::Error::from(io::ErrorKind::TimedOut));
                    }
                    buf = &buf[n..];
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    poll_fd(self.inner.as_raw_fd(), libc::POLLOUT, Some(deadline))?;
                }
                Err(error) => return Err(error),
            }
        }
        loop {
            if std::time::Instant::now() >= deadline {
                return Err(io::Error::from(io::ErrorKind::TimedOut));
            }
            match self.inner.flush() {
                Ok(()) => {
                    if std::time::Instant::now() >= deadline {
                        return Err(io::Error::from(io::ErrorKind::TimedOut));
                    }
                    return Ok(());
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    poll_fd(self.inner.as_raw_fd(), libc::POLLOUT, Some(deadline))?;
                }
                Err(error) => return Err(error),
            }
        }
    }
}

#[cfg(unix)]
fn set_nonblocking(fd: i32) -> io::Result<()> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    if unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// One `poll(2)` helper: `POLLNVAL`/`POLLERR` fail closed; only `EINTR` retries.
#[cfg(unix)]
pub fn poll_fd(fd: i32, events: i16, deadline: Option<std::time::Instant>) -> io::Result<()> {
    let mut interrupts = 0u32;
    loop {
        let timeout_ms = match deadline {
            Some(at) => {
                let left = at.saturating_duration_since(std::time::Instant::now());
                if left.is_zero() {
                    return Err(io::Error::from(io::ErrorKind::TimedOut));
                }
                left.as_nanos().div_ceil(1_000_000).min(i32::MAX as u128) as i32
            }
            None => -1,
        };
        let mut poll_fd = libc::pollfd {
            fd,
            events,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&mut poll_fd, 1, timeout_ms) };
        if ready < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                count_idle_interrupt(&mut interrupts, deadline.is_none())?;
                continue;
            }
            return Err(error);
        }
        interrupts = 0;
        if poll_fd.revents & libc::POLLNVAL != 0 {
            return Err(io::Error::from(io::ErrorKind::InvalidInput));
        }
        if poll_fd.revents & libc::POLLERR != 0 {
            return Err(io::Error::other("poll reported POLLERR"));
        }
        if ready == 0 {
            continue;
        }
        return Ok(());
    }
}

/// Owned 8 KiB window plus the instant the current chunk was read.
pub struct TimestampedReadBuf<I> {
    buf: Box<[u8; READ_BUF_BYTES]>,
    pos: usize,
    end: usize,
    chunk_at: Option<I>,
    terminal: Option<TerminalRead>,
}

impl<I: Copy> TimestampedReadBuf<I> {
    pub fn new() -> Self {
        Self {
            buf: Box::new([0; READ_BUF_BYTES]),
            pos: 0,
            end: 0,
            chunk_at: None,
            terminal: None,
        }
    }

    pub fn chunk_at(&self) -> Option<I> {
        self.chunk_at
    }

    pub fn buffered_len(&self) -> usize {
        self.end.saturating_sub(self.pos)
    }

    fn available(&self) -> &[u8] {
        &self.buf[self.pos..self.end]
    }

    fn consume(&mut self, n: usize) {
        self.pos = self.pos.saturating_add(n).min(self.end);
        if self.pos == self.end {
            self.pos = 0;
            self.end = 0;
            self.chunk_at = None;
        }
    }

    fn latch_eof(&mut self) {
        self.terminal = Some(TerminalRead::Eof);
    }

    fn latch_io(&mut self, kind: io::ErrorKind) {
        self.terminal = Some(TerminalRead::Io(kind));
    }

    fn store_chunk(&mut self, n: usize, at: I) {
        self.pos = 0;
        self.end = n;
        self.chunk_at = Some(at);
    }
}

impl<I: Copy> Default for TimestampedReadBuf<I> {
    fn default() -> Self {
        Self::new()
    }
}

/// Async byte source. Callers wrap `tokio::io::AsyncRead` because this crate
/// does not depend on tokio.
pub trait AsyncRead {
    fn poll_read(&mut self, cx: &mut Context<'_>, buf: &mut [u8]) -> Poll<io::Result<usize>>;
}

/// Clock, timeout, and yield used by [`AsyncFrameReader`]. Callers bind tokio.
pub trait AsyncRuntime {
    type Instant: FrameInstant;

    fn now() -> Self::Instant {
        Self::Instant::now()
    }

    fn timeout_at<F: Future>(
        deadline: Self::Instant,
        fut: F,
    ) -> impl Future<Output = Result<F::Output, ()>>;

    fn yield_now() -> impl Future<Output = ()>;
}

pub struct SyncFrameReader<R> {
    inner: R,
    buf: TimestampedReadBuf<std::time::Instant>,
    last_peak_len: usize,
    last_peak_cap: usize,
}

impl<R: FrameRead> SyncFrameReader<R> {
    pub fn new(inner: R) -> Self {
        Self {
            inner,
            buf: TimestampedReadBuf::new(),
            last_peak_len: 0,
            last_peak_cap: 0,
        }
    }

    /// Peak length of the per-frame accumulation buffer from the last read.
    pub fn last_frame_peak_len(&self) -> usize {
        self.last_peak_len
    }

    /// Peak capacity of the per-frame accumulation buffer from the last read.
    pub fn last_frame_peak_capacity(&self) -> usize {
        self.last_peak_cap
    }

    pub fn chunk_at(&self) -> Option<std::time::Instant> {
        self.buf.chunk_at()
    }

    pub fn buffered_len(&self) -> usize {
        self.buf.buffered_len()
    }

    pub fn get_mut(&mut self) -> &mut R {
        &mut self.inner
    }

    pub fn into_inner(self) -> R {
        self.inner
    }

    pub fn next_frame(&mut self, policy: &FramePolicy) -> FrameOutcome {
        self.next_frame_until(policy, None)
    }

    pub fn next_frame_until(
        &mut self,
        policy: &FramePolicy,
        exchange_deadline: Option<std::time::Instant>,
    ) -> FrameOutcome {
        next_frame_sync(self, policy, exchange_deadline)
    }

    /// Pull ready bytes into the owned buffer while the caller handles a frame.
    pub fn watch_ready(&mut self) -> io::Result<()> {
        if self.buf.buffered_len() > 0 || self.buf.terminal.is_some() {
            return Ok(());
        }
        match self.inner.read(&mut self.buf.buf[..]) {
            Ok(0) => {
                self.buf.latch_eof();
                Ok(())
            }
            Ok(n) => {
                self.buf.store_chunk(n, std::time::Instant::now());
                Ok(())
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(()),
            Err(error) => {
                self.buf.latch_io(error.kind());
                Ok(())
            }
        }
    }
}

pub struct AsyncFrameReader<R, I> {
    inner: R,
    buf: TimestampedReadBuf<I>,
    last_peak_len: usize,
    last_peak_cap: usize,
}

impl<R: AsyncRead + Unpin, I: FrameInstant> AsyncFrameReader<R, I> {
    pub fn new(inner: R) -> Self {
        Self {
            inner,
            buf: TimestampedReadBuf::new(),
            last_peak_len: 0,
            last_peak_cap: 0,
        }
    }

    /// Peak length of the per-frame accumulation buffer from the last read.
    pub fn last_frame_peak_len(&self) -> usize {
        self.last_peak_len
    }

    /// Peak capacity of the per-frame accumulation buffer from the last read.
    pub fn last_frame_peak_capacity(&self) -> usize {
        self.last_peak_cap
    }

    pub fn chunk_at(&self) -> Option<I> {
        self.buf.chunk_at()
    }

    pub fn buffered_len(&self) -> usize {
        self.buf.buffered_len()
    }

    pub fn get_mut(&mut self) -> &mut R {
        &mut self.inner
    }

    pub async fn next_frame<A: AsyncRuntime<Instant = I>>(
        &mut self,
        policy: &FramePolicy,
    ) -> FrameOutcome {
        self.next_frame_until::<A>(policy, None).await
    }

    pub async fn next_frame_until<A: AsyncRuntime<Instant = I>>(
        &mut self,
        policy: &FramePolicy,
        exchange_deadline: Option<I>,
    ) -> FrameOutcome {
        next_frame_async::<R, I, A>(self, policy, exchange_deadline).await
    }

    /// Watch the reader while `work` runs. EOF and fatal errors latch; the
    /// engine never polls the fd again after a terminal state.
    pub async fn watch_while<A, T>(&mut self, work: impl Future<Output = T>) -> T
    where
        A: AsyncRuntime<Instant = I>,
    {
        tokio_watch_while::<R, I, A, T>(self, work).await
    }
}

fn complete_frame_in_buffer<I: Copy>(buf: &TimestampedReadBuf<I>, _policy: &FramePolicy) -> bool {
    buf.available().contains(&b'\n')
}

fn frame_deadline<I: FrameInstant>(
    started_at: Option<I>,
    policy: &FramePolicy,
    exchange_deadline: Option<I>,
) -> Option<I> {
    let frame = match (started_at, policy.idle_policy) {
        (Some(at), _) => Some(at.add(policy.frame_timeout)),
        (None, IdlePolicy::WaitWithoutDeadline) => None,
        (None, IdlePolicy::UseFrameDeadline) => Some(I::now().add(policy.frame_timeout)),
    };
    match (frame, exchange_deadline) {
        (Some(a), Some(b)) => Some(if a < b { a } else { b }),
        (Some(a), None) => Some(a),
        (None, other) => other,
    }
}

fn reserve_frame(buf: &mut Vec<u8>, need: usize, max_bytes: usize) {
    if need > buf.capacity() {
        let cap = need.next_power_of_two().min(max_bytes);
        buf.reserve_exact(cap.saturating_sub(buf.len()));
    }
}

enum TakeStep {
    NeedMore,
    Done(FrameOutcome),
}

struct FrameAccum {
    bytes: Vec<u8>,
    pending_cr: bool,
    too_large: bool,
    peak_len: usize,
    peak_cap: usize,
}

impl FrameAccum {
    fn new() -> Self {
        Self {
            bytes: Vec::new(),
            pending_cr: false,
            too_large: false,
            peak_len: 0,
            peak_cap: 0,
        }
    }

    fn note_peak(&mut self) {
        self.peak_len = self.peak_len.max(self.bytes.len());
        self.peak_cap = self.peak_cap.max(self.bytes.capacity());
    }

    fn take(&mut self, available: &[u8], policy: &FramePolicy) -> (usize, TakeStep) {
        match policy.cap_mode {
            CapMode::WireIncludingNewline => self.take_wire(available, policy),
            CapMode::PayloadExcludingCrlf => self.take_payload(available, policy),
        }
    }

    fn take_wire(&mut self, available: &[u8], policy: &FramePolicy) -> (usize, TakeStep) {
        if available.is_empty() {
            return (0, TakeStep::NeedMore);
        }
        let newline = available.iter().position(|&b| b == b'\n');
        let take = newline.map_or(available.len(), |i| i + 1);
        if self.too_large {
            return (
                take,
                if newline.is_some() {
                    TakeStep::Done(FrameOutcome::TooLarge)
                } else {
                    TakeStep::NeedMore
                },
            );
        }
        if self.bytes.len().saturating_add(take) > policy.max_bytes {
            self.note_peak();
            self.too_large = true;
            self.bytes = Vec::new();
            return match policy.oversize_policy {
                OversizePolicy::FailImmediately => (0, TakeStep::Done(FrameOutcome::TooLarge)),
                OversizePolicy::DrainToNewline => (
                    take,
                    if newline.is_some() {
                        TakeStep::Done(FrameOutcome::TooLarge)
                    } else {
                        TakeStep::NeedMore
                    },
                ),
            };
        }
        let need = self.bytes.len() + take;
        reserve_frame(&mut self.bytes, need, policy.max_bytes);
        self.bytes.extend_from_slice(&available[..take]);
        self.note_peak();
        if newline.is_some() {
            (
                take,
                TakeStep::Done(FrameOutcome::Frame(std::mem::take(&mut self.bytes))),
            )
        } else {
            (take, TakeStep::NeedMore)
        }
    }

    fn take_payload(&mut self, available: &[u8], policy: &FramePolicy) -> (usize, TakeStep) {
        if self.too_large {
            if available.is_empty() {
                return (0, TakeStep::NeedMore);
            }
            let newline = available.iter().position(|&b| b == b'\n');
            let take = newline.map_or(available.len(), |i| i + 1);
            return (
                take,
                if newline.is_some() {
                    TakeStep::Done(FrameOutcome::TooLarge)
                } else {
                    TakeStep::NeedMore
                },
            );
        }
        if self.pending_cr {
            if available.is_empty() {
                if self.bytes.len() >= policy.max_bytes {
                    return self.oversize(policy, 0, false);
                }
                let need = self.bytes.len() + 1;
                reserve_frame(&mut self.bytes, need, policy.max_bytes);
                self.bytes.push(b'\r');
                self.note_peak();
                self.pending_cr = false;
                return (0, TakeStep::Done(FrameOutcome::Incomplete));
            }
            if available[0] == b'\n' {
                self.pending_cr = false;
                return (
                    1,
                    TakeStep::Done(FrameOutcome::Frame(std::mem::take(&mut self.bytes))),
                );
            }
            if self.bytes.len() >= policy.max_bytes {
                let newline = available.iter().position(|&b| b == b'\n');
                let take = newline.map_or(available.len(), |i| i + 1);
                return self.oversize(policy, take, newline.is_some());
            }
            let need = self.bytes.len() + 1;
            reserve_frame(&mut self.bytes, need, policy.max_bytes);
            self.bytes.push(b'\r');
            self.note_peak();
            self.pending_cr = false;
        }
        if available.is_empty() {
            return (0, TakeStep::NeedMore);
        }
        if let Some(nl) = available.iter().position(|&b| b == b'\n') {
            let mut payload_end = nl;
            if payload_end > 0 && available[payload_end - 1] == b'\r' {
                payload_end -= 1;
            }
            let pending = self.bytes.len().saturating_add(payload_end);
            if pending > policy.max_bytes {
                return self.oversize(policy, nl + 1, true);
            }
            reserve_frame(&mut self.bytes, pending, policy.max_bytes);
            self.bytes.extend_from_slice(&available[..payload_end]);
            self.note_peak();
            (
                nl + 1,
                TakeStep::Done(FrameOutcome::Frame(std::mem::take(&mut self.bytes))),
            )
        } else {
            let mut payload = available;
            let hold_cr = payload.last() == Some(&b'\r');
            if hold_cr {
                payload = &payload[..payload.len() - 1];
            }
            let pending = self.bytes.len().saturating_add(payload.len());
            if pending > policy.max_bytes {
                return self.oversize(policy, available.len(), false);
            }
            if pending > self.bytes.len() {
                reserve_frame(&mut self.bytes, pending, policy.max_bytes);
                self.bytes.extend_from_slice(payload);
                self.note_peak();
            }
            if hold_cr {
                self.pending_cr = true;
            }
            (available.len(), TakeStep::NeedMore)
        }
    }

    fn oversize(
        &mut self,
        policy: &FramePolicy,
        consume_if_draining: usize,
        saw_newline: bool,
    ) -> (usize, TakeStep) {
        self.note_peak();
        self.too_large = true;
        self.pending_cr = false;
        self.bytes = Vec::new();
        match policy.oversize_policy {
            OversizePolicy::FailImmediately => (0, TakeStep::Done(FrameOutcome::TooLarge)),
            OversizePolicy::DrainToNewline => (
                consume_if_draining,
                if saw_newline {
                    TakeStep::Done(FrameOutcome::TooLarge)
                } else {
                    TakeStep::NeedMore
                },
            ),
        }
    }

    fn finish_eof(&self) -> FrameOutcome {
        if self.too_large {
            FrameOutcome::TooLarge
        } else if self.bytes.is_empty() && !self.pending_cr {
            FrameOutcome::Eof
        } else {
            FrameOutcome::Incomplete
        }
    }
}

fn next_frame_sync<R: FrameRead>(
    reader: &mut SyncFrameReader<R>,
    policy: &FramePolicy,
    exchange_deadline: Option<std::time::Instant>,
) -> FrameOutcome {
    let mut accum = FrameAccum::new();
    let outcome = read_frame_sync(reader, policy, exchange_deadline, &mut accum);
    reader.last_peak_len = accum.peak_len;
    reader.last_peak_cap = accum.peak_cap;
    outcome
}

fn read_frame_sync<R: FrameRead>(
    reader: &mut SyncFrameReader<R>,
    policy: &FramePolicy,
    exchange_deadline: Option<std::time::Instant>,
    accum: &mut FrameAccum,
) -> FrameOutcome {
    let mut started_at = if reader.buf.buffered_len() > 0 {
        reader.buf.chunk_at()
    } else {
        None
    };
    if complete_frame_in_buffer(&reader.buf, policy) {
        return drain_complete_sync(reader, policy, accum);
    }
    let mut deadline = frame_deadline(started_at, policy, exchange_deadline);
    loop {
        if deadline.is_some_and(|at| std::time::Instant::now() >= at) {
            return FrameOutcome::Timeout;
        }
        if reader.buf.buffered_len() == 0 {
            if let Some(terminal) = reader.buf.terminal {
                return match terminal {
                    TerminalRead::Eof => accum.finish_eof(),
                    TerminalRead::Io(kind) => FrameOutcome::Io(kind),
                };
            }
            match refill_sync(reader, deadline) {
                Ok(()) => {
                    if started_at.is_none() && reader.buf.buffered_len() > 0 {
                        started_at = reader.buf.chunk_at();
                        deadline = frame_deadline(started_at, policy, exchange_deadline);
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::TimedOut => {
                    return FrameOutcome::Timeout;
                }
                Err(error) => return FrameOutcome::Io(error.kind()),
            }
            if reader.buf.buffered_len() == 0 {
                continue;
            }
        }
        if deadline.is_some_and(|at| std::time::Instant::now() >= at)
            && !complete_frame_in_buffer(&reader.buf, policy)
        {
            return FrameOutcome::Timeout;
        }
        let available = reader.buf.available();
        let (take, step) = accum.take(available, policy);
        if take > 0 {
            reader.buf.consume(take);
        }
        match step {
            TakeStep::NeedMore => {}
            TakeStep::Done(outcome) => return outcome,
        }
    }
}

fn drain_complete_sync<R: FrameRead>(
    reader: &mut SyncFrameReader<R>,
    policy: &FramePolicy,
    accum: &mut FrameAccum,
) -> FrameOutcome {
    loop {
        let available = reader.buf.available();
        let (take, step) = accum.take(available, policy);
        if take > 0 {
            reader.buf.consume(take);
        }
        match step {
            TakeStep::Done(outcome) => return outcome,
            TakeStep::NeedMore => {
                if reader.buf.buffered_len() == 0 {
                    return accum.finish_eof();
                }
            }
        }
    }
}

fn refill_sync<R: FrameRead>(
    reader: &mut SyncFrameReader<R>,
    deadline: Option<std::time::Instant>,
) -> io::Result<()> {
    let mut interrupts = 0u32;
    loop {
        if deadline.is_some_and(|at| std::time::Instant::now() >= at) {
            return Err(io::Error::from(io::ErrorKind::TimedOut));
        }
        match reader.inner.read(&mut reader.buf.buf[..]) {
            Ok(0) => {
                reader.buf.latch_eof();
                return Ok(());
            }
            Ok(n) => {
                let at = std::time::Instant::now();
                if deadline.is_some_and(|limit| at >= limit) {
                    reader.buf.store_chunk(n, at);
                    return Err(io::Error::from(io::ErrorKind::TimedOut));
                }
                reader.buf.store_chunk(n, at);
                return Ok(());
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                if let Err(capped) = count_idle_interrupt(&mut interrupts, deadline.is_none()) {
                    reader.buf.latch_io(capped.kind());
                    return Err(capped);
                }
                std::thread::yield_now();
                continue;
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                interrupts = 0;
                if let Err(wait_error) = reader.inner.wait_readable(deadline) {
                    if wait_error.kind() == io::ErrorKind::Interrupted {
                        reader.buf.latch_io(wait_error.kind());
                    }
                    return Err(wait_error);
                }
            }
            Err(error) => {
                reader.buf.latch_io(error.kind());
                return Err(error);
            }
        }
    }
}

async fn next_frame_async<R, I, A>(
    reader: &mut AsyncFrameReader<R, I>,
    policy: &FramePolicy,
    exchange_deadline: Option<I>,
) -> FrameOutcome
where
    R: AsyncRead + Unpin,
    I: FrameInstant,
    A: AsyncRuntime<Instant = I>,
{
    let mut accum = FrameAccum::new();
    let outcome = read_frame_async::<R, I, A>(reader, policy, exchange_deadline, &mut accum).await;
    reader.last_peak_len = accum.peak_len;
    reader.last_peak_cap = accum.peak_cap;
    outcome
}

async fn read_frame_async<R, I, A>(
    reader: &mut AsyncFrameReader<R, I>,
    policy: &FramePolicy,
    exchange_deadline: Option<I>,
    accum: &mut FrameAccum,
) -> FrameOutcome
where
    R: AsyncRead + Unpin,
    I: FrameInstant,
    A: AsyncRuntime<Instant = I>,
{
    let mut started_at = if reader.buf.buffered_len() > 0 {
        reader.buf.chunk_at()
    } else {
        None
    };
    if complete_frame_in_buffer(&reader.buf, policy) {
        return drain_complete_async(reader, policy, accum);
    }
    let mut deadline = frame_deadline(started_at, policy, exchange_deadline);
    loop {
        if deadline.is_some_and(|at| I::now() >= at) {
            return FrameOutcome::Timeout;
        }
        if reader.buf.buffered_len() == 0 {
            if let Some(terminal) = reader.buf.terminal {
                return match terminal {
                    TerminalRead::Eof => accum.finish_eof(),
                    TerminalRead::Io(kind) => FrameOutcome::Io(kind),
                };
            }
            match refill_async::<R, I, A>(reader, deadline).await {
                Ok(()) => {
                    A::yield_now().await;
                    if started_at.is_none() && reader.buf.buffered_len() > 0 {
                        started_at = reader.buf.chunk_at();
                        deadline = frame_deadline(started_at, policy, exchange_deadline);
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::TimedOut => {
                    return FrameOutcome::Timeout;
                }
                Err(error) => return FrameOutcome::Io(error.kind()),
            }
            if reader.buf.buffered_len() == 0 {
                continue;
            }
        }
        if deadline.is_some_and(|at| I::now() >= at)
            && !complete_frame_in_buffer(&reader.buf, policy)
        {
            return FrameOutcome::Timeout;
        }
        let available = reader.buf.available();
        let (take, step) = accum.take(available, policy);
        if take > 0 {
            reader.buf.consume(take);
        }
        match step {
            TakeStep::NeedMore => {}
            TakeStep::Done(outcome) => return outcome,
        }
    }
}

fn drain_complete_async<R, I: Copy>(
    reader: &mut AsyncFrameReader<R, I>,
    policy: &FramePolicy,
    accum: &mut FrameAccum,
) -> FrameOutcome {
    loop {
        let available = reader.buf.available();
        let (take, step) = accum.take(available, policy);
        if take > 0 {
            reader.buf.consume(take);
        }
        match step {
            TakeStep::Done(outcome) => return outcome,
            TakeStep::NeedMore => {
                if reader.buf.buffered_len() == 0 {
                    return accum.finish_eof();
                }
            }
        }
    }
}

async fn refill_async<R, I, A>(
    reader: &mut AsyncFrameReader<R, I>,
    deadline: Option<I>,
) -> io::Result<()>
where
    R: AsyncRead + Unpin,
    I: FrameInstant,
    A: AsyncRuntime<Instant = I>,
{
    let mut interrupts = 0u32;
    loop {
        if deadline.is_some_and(|at| I::now() >= at) {
            return Err(io::Error::from(io::ErrorKind::TimedOut));
        }
        let read = {
            let inner = &mut reader.inner;
            let buf = &mut reader.buf.buf[..];
            let fut = std::future::poll_fn(|cx| inner.poll_read(cx, buf));
            match deadline {
                Some(at) => match A::timeout_at(at, fut).await {
                    Ok(result) => result,
                    Err(()) => return Err(io::Error::from(io::ErrorKind::TimedOut)),
                },
                None => fut.await,
            }
        };
        match read {
            Ok(0) => {
                reader.buf.latch_eof();
                return Ok(());
            }
            Ok(n) => {
                let at = I::now();
                if deadline.is_some_and(|limit| at >= limit) {
                    reader.buf.store_chunk(n, at);
                    return Err(io::Error::from(io::ErrorKind::TimedOut));
                }
                reader.buf.store_chunk(n, at);
                return Ok(());
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                if let Err(capped) = count_idle_interrupt(&mut interrupts, deadline.is_none()) {
                    reader.buf.latch_io(capped.kind());
                    return Err(capped);
                }
                A::yield_now().await;
                continue;
            }
            Err(error) => {
                reader.buf.latch_io(error.kind());
                return Err(error);
            }
        }
    }
}

async fn tokio_watch_while<R, I, A, T>(
    reader: &mut AsyncFrameReader<R, I>,
    work: impl Future<Output = T>,
) -> T
where
    R: AsyncRead + Unpin,
    I: FrameInstant,
    A: AsyncRuntime<Instant = I>,
{
    tokio_watch_while_inner::<R, I, A, T>(reader, work).await
}

async fn tokio_watch_while_inner<R, I, A, T>(
    reader: &mut AsyncFrameReader<R, I>,
    work: impl Future<Output = T>,
) -> T
where
    R: AsyncRead + Unpin,
    I: FrameInstant,
    A: AsyncRuntime<Instant = I>,
{
    if reader.buf.buffered_len() > 0 || reader.buf.terminal.is_some() {
        return work.await;
    }
    let mut work = std::pin::pin!(work);
    let mut interrupts = 0u32;
    loop {
        let read = {
            let inner = &mut reader.inner;
            let buf = &mut reader.buf.buf[..];
            std::future::poll_fn(|cx| match inner.poll_read(cx, buf) {
                Poll::Ready(Err(error)) if error.kind() == io::ErrorKind::Interrupted => {
                    if let Poll::Ready(out) = work.as_mut().poll(cx) {
                        Poll::Ready(WatchEvent::Done(out))
                    } else {
                        Poll::Ready(WatchEvent::Read(Err(error)))
                    }
                }
                Poll::Ready(Ok(n)) => Poll::Ready(WatchEvent::Read(Ok(n))),
                Poll::Ready(Err(error)) => Poll::Ready(WatchEvent::Read(Err(error))),
                Poll::Pending => {
                    if let Poll::Ready(out) = work.as_mut().poll(cx) {
                        Poll::Ready(WatchEvent::Done(out))
                    } else {
                        Poll::Pending
                    }
                }
            })
            .await
        };
        match read {
            WatchEvent::Done(out) => return out,
            WatchEvent::Read(Ok(0)) => {
                reader.buf.latch_eof();
                return work.await;
            }
            WatchEvent::Read(Ok(n)) => {
                reader.buf.store_chunk(n, I::now());
                return work.await;
            }
            WatchEvent::Read(Err(error)) if error.kind() == io::ErrorKind::Interrupted => {
                if let Err(capped) = count_idle_interrupt(&mut interrupts, true) {
                    reader.buf.latch_io(capped.kind());
                    return work.await;
                }
                if interrupts >= INTERRUPT_YIELD_AFTER {
                    A::yield_now().await;
                }
            }
            WatchEvent::Read(Err(error)) => {
                reader.buf.latch_io(error.kind());
                return work.await;
            }
        }
    }
}

enum WatchEvent<T> {
    Done(T),
    Read(io::Result<usize>),
}

/// Write `bytes` with a timeout supplied by the caller runtime.
pub async fn write_all_timeout<A, W>(
    writer: &mut W,
    bytes: &[u8],
    timeout: Duration,
) -> io::Result<()>
where
    A: AsyncRuntime,
    W: AsyncWrite + Send,
{
    let deadline = A::Instant::now().add(timeout);
    let write = async {
        writer.write_all(bytes).await?;
        writer.flush().await
    };
    match A::timeout_at(deadline, write).await {
        Ok(result) => result,
        Err(()) => Err(io::Error::from(io::ErrorKind::TimedOut)),
    }
}

pub trait AsyncWrite {
    fn poll_write(&mut self, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>>;

    fn poll_flush(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>>;

    fn write_all<'a>(
        &'a mut self,
        mut buf: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = io::Result<()>> + Send + 'a>>
    where
        Self: Send,
    {
        Box::pin(async move {
            while !buf.is_empty() {
                let n = std::future::poll_fn(|cx| self.poll_write(cx, buf)).await?;
                if n == 0 {
                    return Err(io::Error::from(io::ErrorKind::WriteZero));
                }
                buf = &buf[n..];
            }
            Ok(())
        })
    }

    fn flush<'a>(&'a mut self) -> Pin<Box<dyn Future<Output = io::Result<()>> + Send + 'a>>
    where
        Self: Send,
    {
        Box::pin(std::future::poll_fn(|cx| self.poll_flush(cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Read};

    const MAX: usize = 32;
    /// Idle interrupt cap used by the failing-first tests. Matches the engine.
    const IDLE_INTERRUPT_CAP: u32 = 32;

    fn block_on<F: Future>(fut: F) -> F::Output {
        let mut fut = std::pin::pin!(fut);
        let waker = std::task::Waker::noop();
        let mut cx = Context::from_waker(waker);
        loop {
            match fut.as_mut().poll(&mut cx) {
                Poll::Ready(out) => return out,
                Poll::Pending => std::thread::yield_now(),
            }
        }
    }

    fn wire_policy() -> FramePolicy {
        FramePolicy {
            max_bytes: MAX,
            cap_mode: CapMode::WireIncludingNewline,
            frame_timeout: Duration::from_millis(200),
            idle_policy: IdlePolicy::WaitWithoutDeadline,
            oversize_policy: OversizePolicy::DrainToNewline,
        }
    }

    fn payload_policy() -> FramePolicy {
        FramePolicy {
            max_bytes: MAX,
            cap_mode: CapMode::PayloadExcludingCrlf,
            frame_timeout: Duration::from_millis(200),
            idle_policy: IdlePolicy::WaitWithoutDeadline,
            oversize_policy: OversizePolicy::FailImmediately,
        }
    }

    struct StdAsyncRt;

    impl AsyncRuntime for StdAsyncRt {
        type Instant = std::time::Instant;

        fn timeout_at<F: Future>(
            deadline: Self::Instant,
            fut: F,
        ) -> impl Future<Output = Result<F::Output, ()>> {
            let mut fut = Box::pin(fut);
            std::future::poll_fn(move |cx| match fut.as_mut().poll(cx) {
                Poll::Ready(out) => Poll::Ready(Ok(out)),
                Poll::Pending => {
                    if std::time::Instant::now() >= deadline {
                        Poll::Ready(Err(()))
                    } else {
                        std::thread::sleep(Duration::from_millis(1));
                        cx.waker().wake_by_ref();
                        Poll::Pending
                    }
                }
            })
        }

        fn yield_now() -> impl Future<Output = ()> {
            std::future::ready(())
        }
    }

    struct SliceRead<'a> {
        data: &'a [u8],
    }

    impl AsyncRead for SliceRead<'_> {
        fn poll_read(&mut self, _cx: &mut Context<'_>, buf: &mut [u8]) -> Poll<io::Result<usize>> {
            let n = self.data.len().min(buf.len());
            buf[..n].copy_from_slice(&self.data[..n]);
            self.data = &self.data[n..];
            Poll::Ready(Ok(n))
        }
    }

    #[test]
    fn bounded_line_sync_distinct_eof_outcomes() {
        let policy = wire_policy();
        let mut clean = SyncFrameReader::new(Cursor::new(Vec::<u8>::new()));
        assert_eq!(clean.next_frame(&policy), FrameOutcome::Eof);

        let mut partial = SyncFrameReader::new(Cursor::new(b"{".to_vec()));
        assert_eq!(partial.next_frame(&policy), FrameOutcome::Incomplete);

        let mut over = vec![b'a'; MAX + 1];
        over.push(b'\n');
        let mut oversized = SyncFrameReader::new(Cursor::new(over));
        assert_eq!(oversized.next_frame(&policy), FrameOutcome::TooLarge);
    }

    #[test]
    fn bounded_line_async_distinct_eof_outcomes() {
        block_on(async {
            let policy = wire_policy();
            let mut clean = AsyncFrameReader::<_, std::time::Instant>::new(SliceRead { data: b"" });
            assert_eq!(
                clean.next_frame::<StdAsyncRt>(&policy).await,
                FrameOutcome::Eof
            );

            let mut partial =
                AsyncFrameReader::<_, std::time::Instant>::new(SliceRead { data: b"{" });
            assert_eq!(
                partial.next_frame::<StdAsyncRt>(&policy).await,
                FrameOutcome::Incomplete
            );
        });
    }

    struct ChunkedSource {
        chunks: Vec<Vec<u8>>,
        index: usize,
    }

    impl ChunkedSource {
        fn new(chunks: Vec<Vec<u8>>) -> Self {
            Self { chunks, index: 0 }
        }
    }

    impl Read for ChunkedSource {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            while self.index < self.chunks.len() {
                let chunk = &self.chunks[self.index];
                if chunk.is_empty() {
                    self.index += 1;
                    continue;
                }
                let n = chunk.len().min(buf.len());
                buf[..n].copy_from_slice(&chunk[..n]);
                if n == chunk.len() {
                    self.index += 1;
                } else {
                    self.chunks[self.index] = chunk[n..].to_vec();
                }
                return Ok(n);
            }
            Ok(0)
        }
    }

    impl FrameRead for ChunkedSource {
        fn wait_readable(&mut self, _deadline: Option<std::time::Instant>) -> io::Result<()> {
            Ok(())
        }
    }

    impl AsyncRead for ChunkedSource {
        fn poll_read(&mut self, _cx: &mut Context<'_>, buf: &mut [u8]) -> Poll<io::Result<usize>> {
            Poll::Ready(self.read(buf))
        }
    }

    struct MatrixStep {
        outcome: FrameOutcome,
        peak_len: usize,
        peak_cap: usize,
        buffered_len: usize,
    }

    fn all_policy_combinations(max_bytes: usize) -> Vec<FramePolicy> {
        let mut policies = Vec::with_capacity(8);
        for cap_mode in [CapMode::WireIncludingNewline, CapMode::PayloadExcludingCrlf] {
            for idle_policy in [
                IdlePolicy::WaitWithoutDeadline,
                IdlePolicy::UseFrameDeadline,
            ] {
                for oversize_policy in [
                    OversizePolicy::FailImmediately,
                    OversizePolicy::DrainToNewline,
                ] {
                    policies.push(FramePolicy {
                        max_bytes,
                        cap_mode,
                        frame_timeout: Duration::from_millis(200),
                        idle_policy,
                        oversize_policy,
                    });
                }
            }
        }
        policies
    }

    fn assert_shared_conformance_matrix(
        run: impl Fn(&FramePolicy, Vec<Vec<u8>>, usize) -> Vec<MatrixStep>,
    ) {
        for max_bytes in [MAX, 30] {
            let policies = all_policy_combinations(max_bytes);
            assert_eq!(policies.len(), 8);
            for policy in policies {
                let expected_ok: &[u8] = match policy.cap_mode {
                    CapMode::WireIncludingNewline => b"ok\n",
                    CapMode::PayloadExcludingCrlf => b"ok",
                };
                let expected_empty: &[u8] = match policy.cap_mode {
                    CapMode::WireIncludingNewline => b"\n",
                    CapMode::PayloadExcludingCrlf => b"",
                };

                // Exact-cap frame followed by another frame in the same chunk.
                // Capacity is asserted independently of buffered_len.
                let mut exact = vec![
                    b'a';
                    if policy.cap_mode == CapMode::WireIncludingNewline {
                        policy.max_bytes - 1
                    } else {
                        policy.max_bytes
                    }
                ];
                exact.extend_from_slice(b"\nok\n");
                let steps = run(&policy, vec![exact], 3);
                match &steps[0].outcome {
                    FrameOutcome::Frame(frame) => {
                        assert_eq!(frame.len(), policy.max_bytes, "policy {policy:?}");
                        assert!(
                            frame.capacity() <= policy.max_bytes,
                            "capacity {} exceeded max {} for policy {policy:?}",
                            frame.capacity(),
                            policy.max_bytes
                        );
                    }
                    other => panic!("exact frame refused: {other:?} policy {policy:?}"),
                }
                assert_eq!(steps[0].peak_len, policy.max_bytes, "policy {policy:?}");
                assert!(
                    steps[0].peak_cap <= policy.max_bytes,
                    "peak capacity {} exceeded max {} for policy {policy:?}",
                    steps[0].peak_cap,
                    policy.max_bytes
                );
                assert!(steps[0].peak_cap >= steps[0].peak_len, "policy {policy:?}");
                assert_eq!(steps[0].buffered_len, 3, "policy {policy:?}");
                assert_eq!(
                    steps[1].outcome,
                    FrameOutcome::Frame(expected_ok.to_vec()),
                    "policy {policy:?}"
                );
                assert_eq!(steps[1].buffered_len, 0, "policy {policy:?}");
                assert_eq!(steps[2].outcome, FrameOutcome::Eof, "policy {policy:?}");

                if policy.cap_mode == CapMode::PayloadExcludingCrlf {
                    // Exact-cap CRLF in one chunk and split across chunks.
                    let mut crlf = vec![b'a'; policy.max_bytes];
                    crlf.extend_from_slice(b"\r\nok\r\n");
                    let steps = run(&policy, vec![crlf], 3);
                    match &steps[0].outcome {
                        FrameOutcome::Frame(frame) => {
                            assert_eq!(frame.len(), policy.max_bytes, "crlf policy {policy:?}");
                            assert!(
                                frame.capacity() <= policy.max_bytes,
                                "crlf capacity {} > {} for policy {policy:?}",
                                frame.capacity(),
                                policy.max_bytes
                            );
                        }
                        other => panic!("crlf exact refused: {other:?} policy {policy:?}"),
                    }
                    assert_eq!(steps[0].peak_len, policy.max_bytes);
                    assert!(steps[0].peak_cap <= policy.max_bytes);
                    assert_eq!(steps[0].buffered_len, 4);
                    assert_eq!(steps[1].outcome, FrameOutcome::Frame(b"ok".to_vec()));
                    assert_eq!(steps[2].outcome, FrameOutcome::Eof);

                    let mut split_head = vec![b'a'; policy.max_bytes];
                    split_head.push(b'\r');
                    let steps = run(&policy, vec![split_head, b"\nok\n".to_vec()], 3);
                    match &steps[0].outcome {
                        FrameOutcome::Frame(frame) => {
                            assert_eq!(frame.len(), policy.max_bytes, "split policy {policy:?}");
                            assert!(frame.capacity() <= policy.max_bytes);
                        }
                        other => panic!("split crlf refused: {other:?} policy {policy:?}"),
                    }
                    assert_eq!(steps[0].peak_len, policy.max_bytes);
                    assert!(steps[0].peak_cap <= policy.max_bytes);
                    assert_eq!(steps[1].outcome, FrameOutcome::Frame(b"ok".to_vec()));
                    assert_eq!(steps[2].outcome, FrameOutcome::Eof);
                }

                // Multi-chunk oversize: accumulates max_bytes - 4, then exceeds cap
                // in chunk 2 before the newline arrives in chunk 3.
                let head_len = policy.max_bytes - 4;
                let chunks = vec![vec![b'a'; head_len], vec![b'b'; 8], b"cccc\nok\n".to_vec()];
                let count = if policy.oversize_policy == OversizePolicy::DrainToNewline {
                    3
                } else {
                    1
                };
                let steps = run(&policy, chunks, count);
                assert_eq!(
                    steps[0].outcome,
                    FrameOutcome::TooLarge,
                    "multi-chunk oversize policy {policy:?}"
                );
                assert_eq!(
                    steps[0].peak_len, head_len,
                    "peak_len should record accumulation before oversize for policy {policy:?}"
                );
                assert!(
                    steps[0].peak_cap <= policy.max_bytes,
                    "oversize peak cap {} > {} for policy {policy:?}",
                    steps[0].peak_cap,
                    policy.max_bytes
                );
                assert!(steps[0].peak_cap >= steps[0].peak_len);
                match policy.oversize_policy {
                    OversizePolicy::DrainToNewline => {
                        assert_eq!(
                            steps[1].outcome,
                            FrameOutcome::Frame(expected_ok.to_vec()),
                            "drain must resume at follow-on frame for policy {policy:?}"
                        );
                        assert_eq!(steps[2].outcome, FrameOutcome::Eof);
                    }
                    OversizePolicy::FailImmediately => {
                        assert!(
                            steps[0].buffered_len > 0,
                            "FailImmediately must not drain offending chunk for policy {policy:?}"
                        );
                    }
                }

                if policy.cap_mode == CapMode::PayloadExcludingCrlf {
                    // Split-CR oversize: pending CR at max_bytes followed by non-LF.
                    let mut split_over = vec![b'a'; policy.max_bytes];
                    split_over.push(b'\r');
                    let chunks = vec![split_over, b"x".to_vec(), b"yy\nok\n".to_vec()];
                    let count = if policy.oversize_policy == OversizePolicy::DrainToNewline {
                        3
                    } else {
                        1
                    };
                    let steps = run(&policy, chunks, count);
                    assert_eq!(steps[0].outcome, FrameOutcome::TooLarge);
                    assert_eq!(steps[0].peak_len, policy.max_bytes);
                    assert!(steps[0].peak_cap <= policy.max_bytes);
                    if policy.oversize_policy == OversizePolicy::DrainToNewline {
                        assert_eq!(
                            steps[1].outcome,
                            FrameOutcome::Frame(b"ok".to_vec()),
                            "split-CR drain must resume at follow-on frame for policy {policy:?}"
                        );
                        assert_eq!(steps[2].outcome, FrameOutcome::Eof);
                    } else {
                        assert!(steps[0].buffered_len > 0);
                    }
                }

                // Clean EOF, incomplete frame, and empty line.
                let eof = run(&policy, Vec::new(), 1);
                assert_eq!(eof[0].outcome, FrameOutcome::Eof);
                assert_eq!(eof[0].peak_len, 0);
                assert_eq!(eof[0].peak_cap, 0);

                let incomplete = run(&policy, vec![b"{".to_vec()], 1);
                assert_eq!(incomplete[0].outcome, FrameOutcome::Incomplete);
                assert_eq!(incomplete[0].peak_len, 1);
                assert!(incomplete[0].peak_cap <= policy.max_bytes);

                let empty = run(&policy, vec![b"\n".to_vec()], 2);
                assert_eq!(
                    empty[0].outcome,
                    FrameOutcome::Frame(expected_empty.to_vec())
                );
                assert_eq!(empty[1].outcome, FrameOutcome::Eof);
            }
        }
    }

    #[test]
    fn bounded_line_conformance_matrix() {
        assert_shared_conformance_matrix(|policy, chunks, count| {
            let mut reader = SyncFrameReader::new(ChunkedSource::new(chunks));
            (0..count)
                .map(|_| MatrixStep {
                    outcome: reader.next_frame(policy),
                    peak_len: reader.last_frame_peak_len(),
                    peak_cap: reader.last_frame_peak_capacity(),
                    buffered_len: reader.buffered_len(),
                })
                .collect()
        });
    }

    #[test]
    fn bounded_line_sync_nested_bufreader_and_cursor_provenance() {
        let policy = payload_policy();
        let input = b"{\"id\":1}\n{\"id\":2";
        let nested = std::io::BufReader::with_capacity(
            1,
            std::io::BufReader::with_capacity(8192, Cursor::new(input.to_vec())),
        );
        let mut reader = SyncFrameReader::new(nested);
        match reader.next_frame(&policy) {
            FrameOutcome::Frame(frame) => assert_eq!(frame, b"{\"id\":1}"),
            other => panic!("nested first frame: {other:?}"),
        }
        let first_chunk = reader.chunk_at();
        assert!(first_chunk.is_some() || reader.buffered_len() > 0);
        match reader.next_frame(&policy) {
            FrameOutcome::Incomplete => {}
            other => panic!("nested leftover: {other:?}"),
        }

        let mut cursor = SyncFrameReader::new(Cursor::new(input.to_vec()));
        match cursor.next_frame(&policy) {
            FrameOutcome::Frame(frame) => assert_eq!(frame, b"{\"id\":1}"),
            other => panic!("cursor first frame: {other:?}"),
        }
        assert!(cursor.chunk_at().is_some());
        match cursor.next_frame(&policy) {
            FrameOutcome::Incomplete => {}
            other => panic!("cursor leftover: {other:?}"),
        }
    }

    #[test]
    fn bounded_line_zero_idle_frame_memory() {
        let policy = wire_policy();
        let mut input = vec![b'a'; 8];
        input.push(b'\n');
        let mut reader = SyncFrameReader::new(Cursor::new(input));
        match reader.next_frame(&policy) {
            FrameOutcome::Frame(frame) => {
                assert_eq!(frame.len(), 9);
                assert!(reader.last_frame_peak_capacity() >= 9);
            }
            other => panic!("frame: {other:?}"),
        }
        assert_eq!(reader.next_frame(&policy), FrameOutcome::Eof);
        assert_eq!(reader.last_frame_peak_len(), 0);
        assert_eq!(reader.last_frame_peak_capacity(), 0);
        assert_eq!(reader.buffered_len(), 0);
    }

    #[test]
    fn bounded_line_async_conformance_matrix() {
        assert_shared_conformance_matrix(|policy, chunks, count| {
            block_on(async {
                let mut reader =
                    AsyncFrameReader::<_, std::time::Instant>::new(ChunkedSource::new(chunks));
                let mut out = Vec::with_capacity(count);
                for _ in 0..count {
                    let outcome = reader.next_frame::<StdAsyncRt>(policy).await;
                    out.push(MatrixStep {
                        outcome,
                        peak_len: reader.last_frame_peak_len(),
                        peak_cap: reader.last_frame_peak_capacity(),
                        buffered_len: reader.buffered_len(),
                    });
                }
                out
            })
        });
    }

    #[test]
    fn bounded_line_split_crlf_and_capacity() {
        let policy = payload_policy();
        let mut payload = vec![b'a'; MAX];
        payload.extend_from_slice(b"\r\n");
        let mut reader = SyncFrameReader::new(Cursor::new(payload));
        match reader.next_frame(&policy) {
            FrameOutcome::Frame(frame) => {
                assert_eq!(frame.len(), MAX);
                assert!(frame.capacity() <= MAX);
            }
            other => panic!("split crlf: {other:?}"),
        }
    }

    const REFILL_LIMIT: Duration = Duration::from_millis(400);
    const REFILL_DELAYS: [Duration; 2] = [Duration::from_millis(280), Duration::from_millis(240)];

    /// A run says nothing when its threads stood still for so long that the
    /// times it was made for were not kept. It is made again then.
    fn undisturbed<T>(run: impl FnMut() -> Option<T>) -> T {
        std::iter::repeat_with(run)
            .take(20)
            .flatten()
            .next()
            .expect("no run in twenty kept its times")
    }

    /// Three frames, of which the second and third are complete only after a
    /// refill. Each comes inside its own time, though both waits together do
    /// not.
    fn assert_refills_keep_their_time(mut run: impl FnMut() -> Vec<(FrameOutcome, Duration)>) {
        let frames: Vec<_> = undisturbed(|| {
            let ended = run();
            let second = ended[1].1;
            // The third frame's first byte came at the end of the second read.
            let third = (ended[2].1 - ended[0].1).saturating_sub(REFILL_DELAYS[0]);
            let kept = second < REFILL_LIMIT && third < REFILL_LIMIT;
            kept.then(|| ended.into_iter().map(|(frame, _)| frame).collect())
        });
        let wanted = [b"{\"id\":1}", b"{\"id\":2}", b"{\"id\":3}"];
        assert_eq!(
            frames,
            wanted.map(|frame| FrameOutcome::Frame(frame.to_vec()))
        );
    }

    #[test]
    fn bounded_line_sync_refill_keeps_first_observation() {
        struct Chunks {
            parts: Vec<Vec<u8>>,
            delays: Vec<Duration>,
            index: usize,
        }
        impl Read for Chunks {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.index >= self.parts.len() {
                    return Ok(0);
                }
                if self.index < self.delays.len() {
                    std::thread::sleep(self.delays[self.index]);
                }
                let part = &self.parts[self.index];
                let n = part.len().min(buf.len());
                buf[..n].copy_from_slice(&part[..n]);
                self.index += 1;
                Ok(n)
            }
        }
        impl FrameRead for Chunks {
            fn wait_readable(&mut self, _deadline: Option<std::time::Instant>) -> io::Result<()> {
                Ok(())
            }
        }
        let policy = FramePolicy {
            frame_timeout: REFILL_LIMIT,
            idle_policy: IdlePolicy::WaitWithoutDeadline,
            ..payload_policy()
        };
        assert_refills_keep_their_time(|| {
            let start = std::time::Instant::now();
            let mut reader = SyncFrameReader::new(Chunks {
                parts: vec![
                    b"{\"id\":1}\n{\"id\":2".to_vec(),
                    b"}\n{\"id\":3".to_vec(),
                    b"}\n".to_vec(),
                ],
                delays: vec![Duration::ZERO, REFILL_DELAYS[0], REFILL_DELAYS[1]],
                index: 0,
            });
            let next = |_| (reader.next_frame(&policy), start.elapsed());
            (0..3).map(next).collect()
        });
    }

    #[test]
    fn bounded_line_trickle_cannot_extend_deadline() {
        struct Trickle {
            sent: usize,
        }
        impl Read for Trickle {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                std::thread::sleep(Duration::from_millis(40));
                buf[0] = b'a';
                self.sent += 1;
                Ok(1)
            }
        }
        impl FrameRead for Trickle {
            fn wait_readable(&mut self, _deadline: Option<std::time::Instant>) -> io::Result<()> {
                Ok(())
            }
        }
        let policy = FramePolicy {
            frame_timeout: Duration::from_millis(200),
            ..payload_policy()
        };
        undisturbed(|| {
            let start = std::time::Instant::now();
            let mut reader = SyncFrameReader::new(Trickle { sent: 0 });
            assert_eq!(reader.next_frame(&policy), FrameOutcome::Timeout);
            let elapsed = start.elapsed();
            assert!(elapsed >= Duration::from_millis(200), "{elapsed:?}");
            (elapsed < Duration::from_millis(500)).then_some(())
        });
    }

    #[test]
    fn bounded_line_late_complete_read_is_timeout() {
        struct Slow(Option<&'static [u8]>);
        impl Read for Slow {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                let Some(payload) = self.0.take() else {
                    return Ok(0);
                };
                std::thread::sleep(Duration::from_millis(250));
                buf[..payload.len()].copy_from_slice(payload);
                Ok(payload.len())
            }
        }
        impl FrameRead for Slow {
            fn wait_readable(&mut self, _deadline: Option<std::time::Instant>) -> io::Result<()> {
                Ok(())
            }
        }
        let policy = FramePolicy {
            frame_timeout: Duration::from_millis(80),
            idle_policy: IdlePolicy::UseFrameDeadline,
            ..payload_policy()
        };
        let mut reader = SyncFrameReader::new(Slow(Some(b"{\"id\":1}\n")));
        assert_eq!(reader.next_frame(&policy), FrameOutcome::Timeout);
    }

    #[test]
    fn bounded_line_complete_buffered_frame_survives_deadline() {
        let policy = FramePolicy {
            frame_timeout: Duration::from_millis(50),
            ..payload_policy()
        };
        let mut reader = SyncFrameReader::new(Cursor::new(b"{\"id\":1}\n{\"id\":2}\n".to_vec()));
        match reader.next_frame(&policy) {
            FrameOutcome::Frame(_) => {}
            other => panic!("first: {other:?}"),
        }
        std::thread::sleep(Duration::from_millis(80));
        match reader.next_frame(&policy) {
            FrameOutcome::Frame(frame) => assert_eq!(frame, b"{\"id\":2}"),
            other => panic!("complete leftover refused: {other:?}"),
        }
    }

    #[test]
    fn bounded_line_idle_wait_without_deadline_accepts_late_first_byte() {
        struct Late {
            sent: bool,
        }
        impl Read for Late {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                if self.sent {
                    return Ok(0);
                }
                std::thread::sleep(Duration::from_millis(180));
                let payload = b"{\"id\":1}\n";
                buf[..payload.len()].copy_from_slice(payload);
                self.sent = true;
                Ok(payload.len())
            }
        }
        impl FrameRead for Late {
            fn wait_readable(&mut self, _deadline: Option<std::time::Instant>) -> io::Result<()> {
                Ok(())
            }
        }
        let wait = payload_policy();
        let mut reader = SyncFrameReader::new(Late { sent: false });
        match reader.next_frame(&wait) {
            FrameOutcome::Frame(frame) => assert_eq!(frame, b"{\"id\":1}"),
            other => panic!("idle wait refused: {other:?}"),
        }
        let timed = FramePolicy {
            idle_policy: IdlePolicy::UseFrameDeadline,
            frame_timeout: Duration::from_millis(80),
            ..payload_policy()
        };
        let mut reader = SyncFrameReader::new(Late { sent: false });
        assert_eq!(reader.next_frame(&timed), FrameOutcome::Timeout);
    }

    #[test]
    fn bounded_line_watch_latches_eof_and_skips_later_polls() {
        block_on(async {
            struct EofThenPanic {
                polls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
            }
            impl AsyncRead for EofThenPanic {
                fn poll_read(
                    &mut self,
                    _cx: &mut Context<'_>,
                    _buf: &mut [u8],
                ) -> Poll<io::Result<usize>> {
                    let n = self.polls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if n == 0 {
                        Poll::Ready(Ok(0))
                    } else {
                        panic!("polled after EOF latch");
                    }
                }
            }
            let polls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let mut reader = AsyncFrameReader::<_, std::time::Instant>::new(EofThenPanic {
                polls: polls.clone(),
            });
            let out = reader.watch_while::<StdAsyncRt, _>(async { 7 }).await;
            assert_eq!(out, 7);
            assert_eq!(
                reader.next_frame::<StdAsyncRt>(&wire_policy()).await,
                FrameOutcome::Eof
            );
            assert_eq!(polls.load(std::sync::atomic::Ordering::SeqCst), 1);
        });
    }

    #[test]
    fn bounded_line_watch_latches_read_error() {
        block_on(async {
            struct ResetThenPanic {
                polls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
            }
            impl AsyncRead for ResetThenPanic {
                fn poll_read(
                    &mut self,
                    _cx: &mut Context<'_>,
                    _buf: &mut [u8],
                ) -> Poll<io::Result<usize>> {
                    let n = self.polls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if n == 0 {
                        Poll::Ready(Err(io::Error::from(io::ErrorKind::ConnectionReset)))
                    } else {
                        panic!("polled after error latch");
                    }
                }
            }
            let polls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let mut reader = AsyncFrameReader::<_, std::time::Instant>::new(ResetThenPanic {
                polls: polls.clone(),
            });
            let out = reader.watch_while::<StdAsyncRt, _>(async { 9 }).await;
            assert_eq!(out, 9);
            assert_eq!(
                reader.next_frame::<StdAsyncRt>(&wire_policy()).await,
                FrameOutcome::Io(io::ErrorKind::ConnectionReset)
            );
            assert_eq!(polls.load(std::sync::atomic::Ordering::SeqCst), 1);
        });
    }

    #[test]
    fn bounded_line_interrupted_storm_still_times_out() {
        block_on(async {
            struct Storm {
                started: bool,
            }
            impl AsyncRead for Storm {
                fn poll_read(
                    &mut self,
                    _cx: &mut Context<'_>,
                    buf: &mut [u8],
                ) -> Poll<io::Result<usize>> {
                    if !self.started {
                        self.started = true;
                        buf[0] = b'{';
                        return Poll::Ready(Ok(1));
                    }
                    Poll::Ready(Err(io::Error::from(io::ErrorKind::Interrupted)))
                }
            }
            let policy = FramePolicy {
                frame_timeout: Duration::from_millis(150),
                idle_policy: IdlePolicy::UseFrameDeadline,
                ..wire_policy()
            };
            let start = std::time::Instant::now();
            let mut reader =
                AsyncFrameReader::<_, std::time::Instant>::new(Storm { started: false });
            assert_eq!(
                reader.next_frame::<StdAsyncRt>(&policy).await,
                FrameOutcome::Timeout
            );
            let elapsed = start.elapsed();
            assert!(elapsed >= Duration::from_millis(150), "{elapsed:?}");
            assert!(elapsed < Duration::from_millis(600), "{elapsed:?}");
        });
    }

    #[test]
    fn bounded_line_async_refill_keeps_first_observation() {
        struct Chunks {
            parts: Vec<Vec<u8>>,
            delays: Vec<Duration>,
            index: usize,
        }
        impl AsyncRead for Chunks {
            fn poll_read(
                &mut self,
                _cx: &mut Context<'_>,
                buf: &mut [u8],
            ) -> Poll<io::Result<usize>> {
                if self.index >= self.parts.len() {
                    return Poll::Ready(Ok(0));
                }
                if self.index < self.delays.len() {
                    std::thread::sleep(self.delays[self.index]);
                }
                let part = &self.parts[self.index];
                let n = part.len().min(buf.len());
                buf[..n].copy_from_slice(&part[..n]);
                self.index += 1;
                Poll::Ready(Ok(n))
            }
        }
        let policy = FramePolicy {
            frame_timeout: REFILL_LIMIT,
            idle_policy: IdlePolicy::WaitWithoutDeadline,
            ..payload_policy()
        };
        assert_refills_keep_their_time(|| {
            block_on(async {
                let start = std::time::Instant::now();
                let mut reader = AsyncFrameReader::<_, std::time::Instant>::new(Chunks {
                    parts: vec![
                        b"{\"id\":1}\n{\"id\":2".to_vec(),
                        b"}\n{\"id\":3".to_vec(),
                        b"}\n".to_vec(),
                    ],
                    delays: vec![Duration::ZERO, REFILL_DELAYS[0], REFILL_DELAYS[1]],
                    index: 0,
                });
                let mut ended = Vec::new();
                for _ in 0..3 {
                    let frame = reader.next_frame::<StdAsyncRt>(&policy).await;
                    ended.push((frame, start.elapsed()));
                }
                ended
            })
        });
    }

    #[test]
    fn bounded_line_async_late_complete_read_is_timeout() {
        struct Slow(Option<&'static [u8]>);
        impl AsyncRead for Slow {
            fn poll_read(
                &mut self,
                _cx: &mut Context<'_>,
                buf: &mut [u8],
            ) -> Poll<io::Result<usize>> {
                let Some(payload) = self.0.take() else {
                    return Poll::Ready(Ok(0));
                };
                std::thread::sleep(Duration::from_millis(250));
                buf[..payload.len()].copy_from_slice(payload);
                Poll::Ready(Ok(payload.len()))
            }
        }
        block_on(async {
            let policy = FramePolicy {
                frame_timeout: Duration::from_millis(80),
                idle_policy: IdlePolicy::UseFrameDeadline,
                ..payload_policy()
            };
            let mut reader =
                AsyncFrameReader::<_, std::time::Instant>::new(Slow(Some(b"{\"id\":1}\n")));
            assert_eq!(
                reader.next_frame::<StdAsyncRt>(&policy).await,
                FrameOutcome::Timeout
            );
        });
    }

    #[test]
    fn bounded_line_async_always_ready_slow_reader_honors_deadline() {
        struct ReadySlow {
            sent: usize,
        }
        impl AsyncRead for ReadySlow {
            fn poll_read(
                &mut self,
                _cx: &mut Context<'_>,
                buf: &mut [u8],
            ) -> Poll<io::Result<usize>> {
                std::thread::sleep(Duration::from_millis(20));
                buf[0] = b'a';
                self.sent += 1;
                Poll::Ready(Ok(1))
            }
        }
        let policy = FramePolicy {
            frame_timeout: Duration::from_millis(200),
            idle_policy: IdlePolicy::WaitWithoutDeadline,
            ..payload_policy()
        };
        undisturbed(|| {
            let start = std::time::Instant::now();
            let mut reader = AsyncFrameReader::<_, std::time::Instant>::new(ReadySlow { sent: 0 });
            assert_eq!(
                block_on(reader.next_frame::<StdAsyncRt>(&policy)),
                FrameOutcome::Timeout
            );
            let elapsed = start.elapsed();
            assert!(elapsed >= Duration::from_millis(200), "{elapsed:?}");
            (elapsed < Duration::from_millis(500)).then_some(())
        });
    }

    #[test]
    fn bounded_line_interrupted_storm_while_idle_and_watching() {
        block_on(async {
            struct IdleStorm {
                started: bool,
            }
            impl AsyncRead for IdleStorm {
                fn poll_read(
                    &mut self,
                    _cx: &mut Context<'_>,
                    buf: &mut [u8],
                ) -> Poll<io::Result<usize>> {
                    if !self.started {
                        self.started = true;
                        buf[0] = b'{';
                        buf[1] = b'}';
                        buf[2] = b'\n';
                        return Poll::Ready(Ok(3));
                    }
                    Poll::Ready(Err(io::Error::from(io::ErrorKind::Interrupted)))
                }
            }
            let policy = FramePolicy {
                frame_timeout: Duration::from_millis(150),
                idle_policy: IdlePolicy::WaitWithoutDeadline,
                ..wire_policy()
            };
            let mut reader =
                AsyncFrameReader::<_, std::time::Instant>::new(IdleStorm { started: false });
            match reader.next_frame::<StdAsyncRt>(&policy).await {
                FrameOutcome::Frame(frame) => assert_eq!(frame, b"{}\n"),
                other => panic!("idle storm first frame: {other:?}"),
            }
            let finished = reader
                .watch_while::<StdAsyncRt, _>(async {
                    std::thread::sleep(Duration::from_millis(40));
                    11
                })
                .await;
            assert_eq!(finished, 11);
        });
    }

    #[cfg(unix)]
    #[test]
    fn bounded_line_nonblocking_pipe_readiness_race() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{mpsc, Arc};

        struct ReadinessRacePipe {
            fd: NonBlockingFd<std::io::PipeReader>,
            drain: NonBlockingFd<std::io::PipeReader>,
            trigger: Option<mpsc::Sender<()>>,
            wakeups: Arc<AtomicUsize>,
            would_blocks_after_wakeup: Arc<AtomicUsize>,
            read_after_wakeup: Arc<std::sync::Mutex<Option<std::time::Instant>>>,
            just_woke: bool,
        }

        impl Read for ReadinessRacePipe {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                let result = self.fd.read(buf);
                if self.just_woke {
                    self.just_woke = false;
                    *self.read_after_wakeup.lock().unwrap() = Some(std::time::Instant::now());
                    if let Err(ref error) = result {
                        if error.kind() == io::ErrorKind::WouldBlock {
                            self.would_blocks_after_wakeup
                                .fetch_add(1, Ordering::SeqCst);
                        }
                    }
                }
                result
            }
        }

        impl FrameRead for ReadinessRacePipe {
            fn wait_readable(&mut self, deadline: Option<std::time::Instant>) -> io::Result<()> {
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

        struct Race {
            outcome: FrameOutcome,
            took: Duration,
            /// When each part was about to be written.
            fed: Vec<Duration>,
            read_after_wakeup: Option<Duration>,
            wakeups: usize,
            would_blocks: usize,
        }
        // Reads one frame. From its first wait on the pipe gets each part
        // after a pause, and it stays open.
        fn race(policy: &FramePolicy, parts: Vec<(Duration, &'static [u8])>) -> Race {
            let (read, mut write) = std::io::pipe().unwrap();
            let drain = NonBlockingFd::new(read.try_clone().unwrap()).unwrap();
            let fd = NonBlockingFd::new(read).unwrap();
            let (trigger_tx, trigger_rx) = mpsc::channel();
            let wakeups = Arc::new(AtomicUsize::new(0));
            let would_blocks = Arc::new(AtomicUsize::new(0));
            let read_after_wakeup = Arc::default();
            let start = std::time::Instant::now();
            let feeder = std::thread::spawn(move || {
                let mut fed = Vec::new();
                if trigger_rx.recv_timeout(Duration::from_secs(2)).is_ok() {
                    for (pause, part) in parts {
                        std::thread::sleep(pause);
                        fed.push(start.elapsed());
                        let _ = write.write_all(part);
                    }
                }
                (fed, write)
            });
            let mut reader = SyncFrameReader::new(ReadinessRacePipe {
                fd,
                drain,
                trigger: Some(trigger_tx),
                wakeups: wakeups.clone(),
                would_blocks_after_wakeup: would_blocks.clone(),
                read_after_wakeup: Arc::clone(&read_after_wakeup),
                just_woke: false,
            });
            let outcome = reader.next_frame(policy);
            let took = start.elapsed();
            drop(reader);
            let (fed, _write) = feeder.join().unwrap();
            let read_at = *read_after_wakeup.lock().unwrap();
            Race {
                outcome,
                took,
                fed,
                read_after_wakeup: read_at.map(|at| at - start),
                wakeups: wakeups.load(Ordering::SeqCst),
                would_blocks: would_blocks.load(Ordering::SeqCst),
            }
        }

        let policy = FramePolicy {
            frame_timeout: Duration::from_millis(400),
            idle_policy: IdlePolicy::UseFrameDeadline,
            ..payload_policy()
        };
        // The wakeup after 200 ms does not start the 400 ms again: that would
        // take 600 ms every time.
        let ended = undisturbed(|| {
            let ended = race(&policy, vec![(Duration::from_millis(200), b"x")]);
            assert_eq!(ended.outcome, FrameOutcome::Timeout);
            assert!(ended.took >= Duration::from_millis(400), "{:?}", ended.took);
            let kept = ended.fed[0] < Duration::from_millis(300)
                && ended.took < Duration::from_millis(560);
            kept.then_some(ended)
        });
        assert_eq!((ended.wakeups, ended.would_blocks), (1, 1));

        // After a synthetic readiness wakeup + WouldBlock, a real frame
        // arriving before the deadline must still complete cleanly.
        let ended = undisturbed(|| {
            let ended = race(
                &policy,
                vec![
                    (Duration::from_millis(50), b"x"),
                    (Duration::from_millis(50), b"{\"ok\":true}\n"),
                ],
            );
            // The read after the wakeup has to come before the frame does.
            let read = ended.read_after_wakeup;
            let kept =
                ended.took < Duration::from_millis(400) && read.is_some_and(|at| at < ended.fed[1]);
            kept.then_some(ended)
        });
        assert_eq!(
            ended.outcome,
            FrameOutcome::Frame(b"{\"ok\":true}".to_vec())
        );
        assert_eq!((ended.wakeups, ended.would_blocks), (1, 1));
    }

    #[test]
    fn bounded_line_zero_idle_after_max_frame() {
        const ONE_MIB: usize = 1_048_576;
        let policy = FramePolicy {
            max_bytes: ONE_MIB,
            cap_mode: CapMode::WireIncludingNewline,
            frame_timeout: Duration::from_secs(1),
            idle_policy: IdlePolicy::WaitWithoutDeadline,
            oversize_policy: OversizePolicy::FailImmediately,
        };
        let mut input = vec![b'a'; ONE_MIB - 1];
        input.push(b'\n');
        input.extend_from_slice(b"ok\n");

        // Sync reader: after a 1 MiB frame is dropped, the next small frame and
        // idle EOF must not retain or reuse the 1 MiB frame capacity.
        let mut sync_reader = SyncFrameReader::new(Cursor::new(input.clone()));
        match sync_reader.next_frame(&policy) {
            FrameOutcome::Frame(frame) => {
                assert_eq!(frame.len(), ONE_MIB);
                assert!(frame.capacity() <= ONE_MIB);
                assert_eq!(sync_reader.last_frame_peak_len(), ONE_MIB);
                assert_eq!(sync_reader.last_frame_peak_capacity(), ONE_MIB);
                drop(frame);
            }
            other => panic!("sync 1 MiB frame: {other:?}"),
        }
        match sync_reader.next_frame(&policy) {
            FrameOutcome::Frame(frame) => {
                assert_eq!(frame, b"ok\n");
                assert!(
                    frame.capacity() <= 8,
                    "sync small frame retained prior capacity: {}",
                    frame.capacity()
                );
                assert!(
                    sync_reader.last_frame_peak_capacity() <= 8,
                    "sync reader retained prior 1 MiB frame capacity: {}",
                    sync_reader.last_frame_peak_capacity()
                );
            }
            other => panic!("sync follow-on small frame: {other:?}"),
        }
        assert_eq!(sync_reader.buffered_len(), 0);
        assert_eq!(sync_reader.next_frame(&policy), FrameOutcome::Eof);
        assert_eq!(sync_reader.last_frame_peak_len(), 0);
        assert_eq!(sync_reader.last_frame_peak_capacity(), 0);
        assert_eq!(sync_reader.buffered_len(), 0);

        // Async reader: same zero-retained-capacity proof across 1 MiB -> small -> EOF.
        block_on(async {
            let mut async_reader =
                AsyncFrameReader::<_, std::time::Instant>::new(SliceRead { data: &input });
            match async_reader.next_frame::<StdAsyncRt>(&policy).await {
                FrameOutcome::Frame(frame) => {
                    assert_eq!(frame.len(), ONE_MIB);
                    assert!(frame.capacity() <= ONE_MIB);
                    assert_eq!(async_reader.last_frame_peak_len(), ONE_MIB);
                    assert_eq!(async_reader.last_frame_peak_capacity(), ONE_MIB);
                    drop(frame);
                }
                other => panic!("async 1 MiB frame: {other:?}"),
            }
            match async_reader.next_frame::<StdAsyncRt>(&policy).await {
                FrameOutcome::Frame(frame) => {
                    assert_eq!(frame, b"ok\n");
                    assert!(
                        frame.capacity() <= 8,
                        "async small frame retained prior capacity: {}",
                        frame.capacity()
                    );
                    assert!(
                        async_reader.last_frame_peak_capacity() <= 8,
                        "async reader retained prior 1 MiB frame capacity: {}",
                        async_reader.last_frame_peak_capacity()
                    );
                }
                other => panic!("async follow-on small frame: {other:?}"),
            }
            assert_eq!(async_reader.buffered_len(), 0);
            assert_eq!(
                async_reader.next_frame::<StdAsyncRt>(&policy).await,
                FrameOutcome::Eof
            );
            assert_eq!(async_reader.last_frame_peak_len(), 0);
            assert_eq!(async_reader.last_frame_peak_capacity(), 0);
            assert_eq!(async_reader.buffered_len(), 0);
        });
    }

    #[test]
    fn bounded_line_async_complete_buffered_frame_survives_deadline() {
        block_on(async {
            let policy = FramePolicy {
                frame_timeout: Duration::from_millis(50),
                ..payload_policy()
            };
            let mut reader = AsyncFrameReader::<_, std::time::Instant>::new(SliceRead {
                data: b"{\"id\":1}\n{\"id\":2}\n",
            });
            match reader.next_frame::<StdAsyncRt>(&policy).await {
                FrameOutcome::Frame(_) => {}
                other => panic!("async first: {other:?}"),
            }
            std::thread::sleep(Duration::from_millis(80));
            match reader.next_frame::<StdAsyncRt>(&policy).await {
                FrameOutcome::Frame(frame) => assert_eq!(frame, b"{\"id\":2}"),
                other => panic!("async complete leftover refused: {other:?}"),
            }
        });
    }

    #[test]
    fn bounded_line_async_cursor_provenance() {
        block_on(async {
            let policy = payload_policy();
            let input = b"{\"id\":1}\n{\"id\":2";
            let mut reader =
                AsyncFrameReader::<_, std::time::Instant>::new(SliceRead { data: input });
            match reader.next_frame::<StdAsyncRt>(&policy).await {
                FrameOutcome::Frame(frame) => assert_eq!(frame, b"{\"id\":1}"),
                other => panic!("async cursor first: {other:?}"),
            }
            assert!(reader.chunk_at().is_some());
            match reader.next_frame::<StdAsyncRt>(&policy).await {
                FrameOutcome::Incomplete => {}
                other => panic!("async cursor leftover: {other:?}"),
            }
        });
    }

    struct IdleInterruptThenFrame {
        left: u32,
        frame: &'static [u8],
        offset: usize,
    }

    impl Read for IdleInterruptThenFrame {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.left > 0 {
                self.left -= 1;
                return Err(io::Error::from(io::ErrorKind::Interrupted));
            }
            if self.offset >= self.frame.len() {
                return Ok(0);
            }
            let n = (self.frame.len() - self.offset).min(buf.len());
            buf[..n].copy_from_slice(&self.frame[self.offset..self.offset + n]);
            self.offset += n;
            Ok(n)
        }
    }

    impl FrameRead for IdleInterruptThenFrame {
        fn wait_readable(&mut self, _deadline: Option<std::time::Instant>) -> io::Result<()> {
            Ok(())
        }
    }

    impl AsyncRead for IdleInterruptThenFrame {
        fn poll_read(&mut self, _cx: &mut Context<'_>, buf: &mut [u8]) -> Poll<io::Result<usize>> {
            Poll::Ready(self.read(buf))
        }
    }

    #[test]
    fn bounded_line_idle_interrupt_storm_is_capped() {
        let policy = FramePolicy {
            idle_policy: IdlePolicy::WaitWithoutDeadline,
            ..wire_policy()
        };
        let mut sync = SyncFrameReader::new(IdleInterruptThenFrame {
            left: IDLE_INTERRUPT_CAP + 1,
            frame: b"{}\n",
            offset: 0,
        });
        assert_eq!(
            sync.next_frame(&policy),
            FrameOutcome::Io(io::ErrorKind::Interrupted)
        );
        block_on(async {
            let mut async_reader =
                AsyncFrameReader::<_, std::time::Instant>::new(IdleInterruptThenFrame {
                    left: IDLE_INTERRUPT_CAP + 1,
                    frame: b"{}\n",
                    offset: 0,
                });
            assert_eq!(
                async_reader.next_frame::<StdAsyncRt>(&policy).await,
                FrameOutcome::Io(io::ErrorKind::Interrupted)
            );
        });
    }

    #[test]
    fn bounded_line_idle_interrupts_below_cap_still_read() {
        let policy = FramePolicy {
            idle_policy: IdlePolicy::WaitWithoutDeadline,
            ..wire_policy()
        };
        let mut sync = SyncFrameReader::new(IdleInterruptThenFrame {
            left: IDLE_INTERRUPT_CAP,
            frame: b"{}\n",
            offset: 0,
        });
        match sync.next_frame(&policy) {
            FrameOutcome::Frame(frame) => assert_eq!(frame, b"{}\n"),
            other => panic!("sync idle interrupts below cap: {other:?}"),
        }
        block_on(async {
            let mut async_reader =
                AsyncFrameReader::<_, std::time::Instant>::new(IdleInterruptThenFrame {
                    left: IDLE_INTERRUPT_CAP,
                    frame: b"{}\n",
                    offset: 0,
                });
            match async_reader.next_frame::<StdAsyncRt>(&policy).await {
                FrameOutcome::Frame(frame) => assert_eq!(frame, b"{}\n"),
                other => panic!("async idle interrupts below cap: {other:?}"),
            }
        });
    }

    #[test]
    fn bounded_line_watch_idle_interrupt_storm_is_capped() {
        block_on(async {
            struct WatchThenFrame {
                interrupt: std::sync::Arc<std::sync::atomic::AtomicBool>,
            }
            impl AsyncRead for WatchThenFrame {
                fn poll_read(
                    &mut self,
                    _cx: &mut Context<'_>,
                    buf: &mut [u8],
                ) -> Poll<io::Result<usize>> {
                    if self.interrupt.load(std::sync::atomic::Ordering::SeqCst) {
                        Poll::Ready(Err(io::Error::from(io::ErrorKind::Interrupted)))
                    } else {
                        buf[..3].copy_from_slice(b"{}\n");
                        Poll::Ready(Ok(3))
                    }
                }
            }
            let interrupt = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
            let mut reader = AsyncFrameReader::<_, std::time::Instant>::new(WatchThenFrame {
                interrupt: interrupt.clone(),
            });
            let started = std::time::Instant::now();
            let finished = reader
                .watch_while::<StdAsyncRt, _>(std::future::poll_fn(move |cx| {
                    if started.elapsed() >= Duration::from_millis(20) {
                        Poll::Ready(7)
                    } else {
                        cx.waker().wake_by_ref();
                        Poll::Pending
                    }
                }))
                .await;
            assert_eq!(finished, 7);
            interrupt.store(false, std::sync::atomic::Ordering::SeqCst);
            let policy = FramePolicy {
                idle_policy: IdlePolicy::WaitWithoutDeadline,
                ..wire_policy()
            };
            assert_eq!(
                reader.next_frame::<StdAsyncRt>(&policy).await,
                FrameOutcome::Io(io::ErrorKind::Interrupted)
            );
        });
    }

    #[cfg(unix)]
    #[test]
    fn bounded_line_poll_fd_idle_interrupt_storm_is_capped() {
        extern "C" fn nop(_: libc::c_int) {}
        struct RestoreSig(libc::sigaction);
        impl Drop for RestoreSig {
            fn drop(&mut self) {
                unsafe {
                    libc::sigaction(libc::SIGUSR1, &self.0, std::ptr::null_mut());
                }
            }
        }
        let mut old = unsafe { std::mem::zeroed::<libc::sigaction>() };
        let mut action = unsafe { std::mem::zeroed::<libc::sigaction>() };
        action.sa_sigaction = nop as *const () as usize;
        unsafe {
            libc::sigemptyset(&mut action.sa_mask);
            assert_eq!(
                libc::sigaction(libc::SIGUSR1, &action, &mut old),
                0,
                "install SIGUSR1 handler"
            );
        }
        let _restore = RestoreSig(old);
        let (read, write) = std::io::pipe().unwrap();
        let fd = std::os::fd::AsRawFd::as_raw_fd(&read);
        let (tid_tx, tid_rx) = std::sync::mpsc::channel();
        let (out_tx, out_rx) = std::sync::mpsc::channel();
        let poll_thread = std::thread::spawn(move || {
            // pthread_t is `*mut c_void` on musl, which is not Send. Carry the
            // bits across the channel; pthread_kill takes the same bits back.
            tid_tx
                .send(unsafe { libc::pthread_self() as usize })
                .expect("poll thread id");
            let _ = out_tx.send(poll_fd(fd, libc::POLLIN, None));
        });
        let tid = tid_rx.recv().expect("poll thread started");
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_flag = stop.clone();
        let killer = std::thread::spawn(move || {
            while !stop_flag.load(std::sync::atomic::Ordering::SeqCst) {
                unsafe {
                    libc::pthread_kill(tid as libc::pthread_t, libc::SIGUSR1);
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        let outcome = out_rx.recv_timeout(Duration::from_secs(2));
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        drop(write);
        killer.join().expect("signal thread");
        poll_thread.join().expect("poll thread");
        match outcome {
            Ok(Err(error)) => assert_eq!(error.kind(), io::ErrorKind::Interrupted),
            Ok(Ok(())) => panic!("idle poll returned ready with an empty pipe"),
            Err(_) => panic!("poll_fd idle interrupt storm was not capped"),
        }
    }

    #[test]
    fn bounded_line_idle_wait_interrupt_is_latched() {
        struct WaitInterrupt {
            waits: std::sync::Arc<std::sync::atomic::AtomicU32>,
        }
        impl Read for WaitInterrupt {
            fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::from(io::ErrorKind::WouldBlock))
            }
        }
        impl FrameRead for WaitInterrupt {
            fn wait_readable(&mut self, _deadline: Option<std::time::Instant>) -> io::Result<()> {
                self.waits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Err(io::Error::from(io::ErrorKind::Interrupted))
            }
        }
        let waits = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let waits_thread = waits.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = SyncFrameReader::new(WaitInterrupt {
                waits: waits_thread,
            });
            let policy = FramePolicy {
                idle_policy: IdlePolicy::WaitWithoutDeadline,
                ..wire_policy()
            };
            let first = reader.next_frame(&policy);
            let second = reader.next_frame(&policy);
            let _ = tx.send((first, second));
        });
        match rx.recv_timeout(Duration::from_secs(2)) {
            Ok((first, second)) => {
                assert_eq!(first, FrameOutcome::Io(io::ErrorKind::Interrupted));
                assert_eq!(second, FrameOutcome::Io(io::ErrorKind::Interrupted));
                assert_eq!(waits.load(std::sync::atomic::Ordering::SeqCst), 1);
            }
            Err(_) => panic!("idle wait Interrupted was not latched"),
        }
    }
}
