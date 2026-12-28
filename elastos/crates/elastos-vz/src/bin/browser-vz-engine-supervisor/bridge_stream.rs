//! One stream between Browser's machine and Home: its two directions, and how each ends.
use super::{TurnPeerGuard, DEFAULT_CONTROL_PROXY_REQUEST_TIMEOUT_MS};
use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::net::Shutdown;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

const EGRESS_COPY_BUFFER_BYTES: usize = 256 * 1024;
/// How long a side that takes nothing may keep a bridge session once the other side
/// has ended: as long as Browser's machine may be silent during one request.
/// A reader that only pauses still gets the last bytes.
pub(super) const BRIDGE_LAST_BYTES_LIMIT: Duration =
    Duration::from_millis(DEFAULT_CONTROL_PROXY_REQUEST_TIMEOUT_MS as u64);

pub(super) enum DuplexStream {
    Unix(UnixStream),
    File(File),
}

impl DuplexStream {
    fn try_clone(&self) -> Result<Self, String> {
        match self {
            Self::Unix(stream) => stream
                .try_clone()
                .map(Self::Unix)
                .map_err(|err| err.to_string()),
            Self::File(file) => file
                .try_clone()
                .map(Self::File)
                .map_err(|err| err.to_string()),
        }
    }

    fn shutdown_write(&self) {
        match self {
            Self::Unix(stream) => {
                let _ = stream.shutdown(Shutdown::Write);
            }
            Self::File(file) => {
                let _ = shutdown_file_write(file);
            }
        }
    }

    fn shutdown_both(&self) {
        match self {
            Self::Unix(stream) => {
                let _ = stream.shutdown(Shutdown::Both);
            }
            Self::File(file) => {
                let _ = shutdown_file(file, libc::SHUT_RDWR);
            }
        }
    }

    fn set_read_timeout(&self, timeout: Duration) -> Result<(), String> {
        match self {
            Self::Unix(stream) => unless_peer_closed(stream.set_read_timeout(Some(timeout))),
            Self::File(file) => set_file_read_timeout(file, timeout),
        }
    }
    fn set_write_timeout(&self, timeout: Duration) -> Result<(), String> {
        match self {
            Self::Unix(stream) => unless_peer_closed(stream.set_write_timeout(Some(timeout))),
            Self::File(file) => set_file_write_timeout(file, timeout),
        }
    }
}

/// A Mac takes no time limit for a socket whose other end has closed (EINVAL, only when
/// neither direction is open). Nothing waits there any more, and what was sent before
/// the end can still be read.
pub(super) fn unless_peer_closed(limit: std::io::Result<()>) -> Result<(), String> {
    match limit {
        // A limit that is itself wrong has no system error, or EDOM.
        Err(error)
            if cfg!(target_os = "macos") && error.raw_os_error() == Some(libc::EINVAL) =>
        {
            Ok(())
        }
        limit => limit.map_err(|error| error.to_string()),
    }
}

/// Whether the other end of this socket sends nothing more, also while bytes of it wait here.
pub(super) fn peer_has_ended(socket: RawFd) -> bool {
    #[cfg(target_os = "linux")]
    const END: libc::c_short = libc::POLLRDHUP;
    #[cfg(not(target_os = "linux"))]
    const END: libc::c_short = libc::POLLHUP;
    let mut poll_fd = libc::pollfd {
        fd: socket,
        events: libc::POLLIN | END,
        revents: 0,
    };
    // SAFETY: `poll_fd` is one valid pollfd for the duration of the call, which does not wait.
    let ready = unsafe { libc::poll(&mut poll_fd, 1, 0) };
    ready > 0 && poll_fd.revents & (END | libc::POLLHUP | libc::POLLERR) != 0
}

fn shutdown_file_write(file: &File) -> Result<(), String> {
    shutdown_file(file, libc::SHUT_WR)
}

fn shutdown_file(file: &File, how: libc::c_int) -> Result<(), String> {
    let result = unsafe { libc::shutdown(file.as_raw_fd(), how) };
    if result < 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(())
}

pub(super) fn set_file_read_timeout(file: &File, timeout: Duration) -> Result<(), String> {
    set_file_socket_timeout(file, libc::SO_RCVTIMEO, timeout)
}

pub(super) fn set_file_write_timeout(file: &File, timeout: Duration) -> Result<(), String> {
    set_file_socket_timeout(file, libc::SO_SNDTIMEO, timeout)
}

fn set_file_socket_timeout(
    file: &File,
    option_name: libc::c_int,
    timeout: Duration,
) -> Result<(), String> {
    let timeval = libc::timeval {
        tv_sec: timeout.as_secs().min(i64::MAX as u64) as _,
        tv_usec: timeout.subsec_micros() as _,
    };
    let result = unsafe {
        libc::setsockopt(
            file.as_raw_fd(),
            libc::SOL_SOCKET,
            option_name,
            &timeval as *const libc::timeval as *const libc::c_void,
            std::mem::size_of_val(&timeval) as libc::socklen_t,
        )
    };
    if result < 0 {
        return unless_peer_closed(Err(std::io::Error::last_os_error()));
    }
    Ok(())
}

impl AsRawFd for DuplexStream {
    fn as_raw_fd(&self) -> RawFd {
        match self {
            Self::Unix(stream) => stream.as_raw_fd(),
            Self::File(file) => file.as_raw_fd(),
        }
    }
}

impl Read for DuplexStream {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Unix(stream) => stream.read(buffer),
            Self::File(file) => file.read(buffer),
        }
    }
}

impl Write for DuplexStream {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        match self {
            Self::Unix(stream) => stream.write(buffer),
            Self::File(file) => file.write(buffer),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::Unix(stream) => stream.flush(),
            Self::File(file) => file.flush(),
        }
    }
}

/// Copies both directions; `guard` checks the left-to-right (guest) stream.
/// The end or failure of one direction never takes bytes from the other one.
pub(super) fn forward_pair(
    left: DuplexStream,
    right: DuplexStream,
    shutdown: Arc<AtomicBool>,
    guard: Option<TurnPeerGuard>,
) -> Result<(u64, u64), String> {
    forward_pair_within(left, right, shutdown, guard, BRIDGE_LAST_BYTES_LIMIT)
}

pub(super) fn forward_pair_within(
    left: DuplexStream,
    right: DuplexStream,
    shutdown: Arc<AtomicBool>,
    mut guard: Option<TurnPeerGuard>,
    last_bytes: Duration,
) -> Result<(u64, u64), String> {
    let mut left_to_right_in = left.try_clone()?;
    let mut right_to_left_out = left;
    let mut right_to_left_in = right.try_clone()?;
    let mut left_to_right_out = right;
    left_to_right_in.set_read_timeout(Duration::from_millis(250))?;
    right_to_left_in.set_read_timeout(Duration::from_millis(250))?;
    left_to_right_out.set_write_timeout(Duration::from_millis(250))?;
    right_to_left_out.set_write_timeout(Duration::from_millis(250))?;
    let shutdown_to_right = Arc::clone(&shutdown);
    let done = Arc::new(AtomicBool::new(false));
    let done_to_right = Arc::clone(&done);
    let to_right = thread::spawn(move || {
        let result = copy_stream_until_done(
            &mut left_to_right_in,
            &mut left_to_right_out,
            &done_to_right,
            &shutdown_to_right,
            guard.as_mut(),
            last_bytes,
        );
        done_to_right.store(true, Ordering::Relaxed);
        // A refused guest frame closes the whole stream.
        let refused = guard.is_some_and(|guard| guard.refused);
        if shutdown_to_right.load(Ordering::Relaxed) || refused {
            left_to_right_in.shutdown_both();
            left_to_right_out.shutdown_both();
        } else {
            left_to_right_out.shutdown_write();
        }
        result
    });
    let to_left = copy_stream_until_done(
        &mut right_to_left_in,
        &mut right_to_left_out,
        &done,
        &shutdown,
        None,
        last_bytes,
    );
    done.store(true, Ordering::Relaxed);
    if shutdown.load(Ordering::Relaxed) {
        right_to_left_in.shutdown_both();
        right_to_left_out.shutdown_both();
    } else {
        // Closing both ways would throw away what the guest has sent already.
        right_to_left_out.shutdown_write();
    }
    let to_right = to_right
        .join()
        .map_err(|_| "Browser VM bridge worker panicked".to_string())??;
    Ok((to_right, to_left?))
}

pub(super) fn copy_stream_until_done<R: Read + AsRawFd, W: Write>(
    reader: &mut R,
    writer: &mut W,
    done: &AtomicBool,
    shutdown: &AtomicBool,
    mut guard: Option<&mut TurnPeerGuard>,
    last_bytes: Duration,
) -> Result<u64, String> {
    let mut copied = 0_u64;
    let mut buffer = [0_u8; EGRESS_COPY_BUFFER_BYTES];
    loop {
        if shutdown.load(Ordering::Relaxed) {
            return Ok(copied);
        }
        match reader.read(&mut buffer) {
            Ok(0) => return Ok(copied),
            Ok(read) => {
                let forward = match guard.as_deref_mut() {
                    Some(guard) => guard.admit(&buffer[..read])?,
                    None => &buffer[..read],
                };
                let mut offset = 0;
                // Since when the writer takes nothing although one side has ended.
                let mut stalled: Option<Instant> = None;
                while offset < forward.len() {
                    if shutdown.load(Ordering::Relaxed) {
                        return Ok(copied);
                    }
                    match writer.write(&forward[offset..]) {
                        Ok(0) => return Err("Browser VM bridge writer closed".to_string()),
                        Ok(written) => {
                            stalled = None;
                            offset += written;
                            copied = copied.saturating_add(written as u64);
                        }
                        Err(error)
                            if matches!(
                                error.kind(),
                                ErrorKind::WouldBlock
                                    | ErrorKind::TimedOut
                                    | ErrorKind::Interrupted
                            ) =>
                        {
                            if (done.load(Ordering::Relaxed) || peer_has_ended(reader.as_raw_fd()))
                                && stalled.get_or_insert_with(Instant::now).elapsed() >= last_bytes
                            {
                                return Err(
                                    "Browser VM bridge peer takes no more after the end".to_string()
                                );
                            }
                        }
                        // Shutdown can retire the shared socket during a blocked write.
                        Err(error)
                            if error.kind() == ErrorKind::BrokenPipe
                                && shutdown.load(Ordering::Relaxed) =>
                        {
                            return Ok(copied);
                        }
                        Err(error) => return Err(error.to_string()),
                    }
                }
            }
            Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                if done.load(Ordering::Relaxed) {
                    return Ok(copied);
                }
            }
            Err(err) => return Err(err.to_string()),
        }
    }
}
