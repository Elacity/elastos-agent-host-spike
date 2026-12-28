//! The helper owns both sockets. The caller has checked the destination.
use std::ffi::{c_int, c_short};
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::thread;
use std::time::{Duration, Instant};

/// How long a side that takes nothing may keep its connection once one side has
/// ended: as long as in the bridge of Browser's machine (`BRIDGE_LAST_BYTES_LIMIT`).
const LAST_BYTES_LIMIT: Duration = Duration::from_secs(120);

pub(super) fn dial(addr: &SocketAddr, timeout: Duration) -> std::io::Result<TcpStream> {
    TcpStream::connect_timeout(addr, timeout)
}

pub(super) fn forward_pair(
    runtime: UnixStream,
    remote: TcpStream,
    buffer_bytes: usize,
) -> Result<(), String> {
    forward_pair_within(runtime, remote, buffer_bytes, LAST_BYTES_LIMIT)
}

fn forward_pair_within(
    runtime: UnixStream,
    remote: TcpStream,
    buffer_bytes: usize,
    last_bytes: Duration,
) -> Result<(), String> {
    let mut runtime_to_remote_in = runtime.try_clone().map_err(|err| err.to_string())?;
    let mut remote_to_runtime_out = runtime;
    let mut remote_to_runtime_in = remote.try_clone().map_err(|err| err.to_string())?;
    let mut runtime_to_remote_out = remote;
    let pause = Some(Duration::from_millis(250));
    unless_peer_closed(runtime_to_remote_in.set_read_timeout(pause))?;
    unless_peer_closed(remote_to_runtime_in.set_read_timeout(pause))?;
    unless_peer_closed(runtime_to_remote_out.set_write_timeout(pause))?;
    unless_peer_closed(remote_to_runtime_out.set_write_timeout(pause))?;
    let done = Arc::new(AtomicBool::new(false));
    let done_to_remote = Arc::clone(&done);

    let forward_to_remote = thread::spawn(move || {
        let result = copy_stream_until_done(
            &mut runtime_to_remote_in,
            &mut runtime_to_remote_out,
            buffer_bytes,
            &done_to_remote,
            last_bytes,
        );
        done_to_remote.store(true, Ordering::Relaxed);
        let _ = runtime_to_remote_out.shutdown(Shutdown::Write);
        result
    });
    let forward_to_runtime = copy_stream_until_done(
        &mut remote_to_runtime_in,
        &mut remote_to_runtime_out,
        buffer_bytes,
        &done,
        last_bytes,
    );
    done.store(true, Ordering::Relaxed);
    // Closing both ways would throw away what the website has not been given yet.
    let _ = remote_to_runtime_out.shutdown(Shutdown::Write);
    let forward_to_remote = forward_to_remote
        .join()
        .map_err(|_| "browser local exit worker panicked".to_string())?;
    forward_to_runtime.and(forward_to_remote)
}

/// A Mac takes no time limit for a socket whose other end has closed (EINVAL). Nothing
/// waits there any more, and what was sent before the end can still be read.
fn unless_peer_closed(limit: std::io::Result<()>) -> Result<(), String> {
    const EINVAL: i32 = 22;
    match limit {
        Err(error) if cfg!(target_os = "macos") && error.raw_os_error() == Some(EINVAL) => Ok(()),
        limit => limit.map_err(|error| error.to_string()),
    }
}

#[repr(C)]
struct PollFd {
    fd: c_int,
    events: c_short,
    revents: c_short,
}

#[cfg(target_os = "linux")]
type PollCount = std::ffi::c_ulong;
#[cfg(not(target_os = "linux"))]
type PollCount = std::ffi::c_uint;

extern "C" {
    fn poll(sockets: *mut PollFd, count: PollCount, wait_ms: c_int) -> c_int;
}

/// Whether the other end of this socket sends nothing more, also while bytes of it wait here.
fn peer_has_ended(socket: &impl AsRawFd) -> bool {
    const POLLIN: c_short = 0x1;
    const POLLERR: c_short = 0x8;
    const POLLHUP: c_short = 0x10;
    /// `POLLRDHUP` on Linux. A Mac says `POLLHUP` for this already.
    const END: c_short = if cfg!(target_os = "linux") {
        0x2000
    } else {
        POLLHUP
    };
    let mut asked = PollFd {
        fd: socket.as_raw_fd(),
        events: POLLIN | END,
        revents: 0,
    };
    // SAFETY: `asked` is one valid pollfd for the duration of the call, which does not wait.
    let ready = unsafe { poll(&mut asked, 1, 0) };
    ready > 0 && asked.revents & (END | POLLHUP | POLLERR) != 0
}

/// Writes everything. While both sides are there a pause may take any time; once one
/// of them has ended, a writer that takes no byte for `last_bytes` is given up.
fn write_all_until_given_up<R: AsRawFd, W: Write>(
    reader: &R,
    writer: &mut W,
    mut bytes: &[u8],
    done: &AtomicBool,
    last_bytes: Duration,
) -> Result<(), String> {
    // Since when the writer takes nothing although one side has ended.
    let mut stalled: Option<Instant> = None;
    while !bytes.is_empty() {
        match writer.write(bytes) {
            Ok(0) => return Err("browser local exit writer closed".to_string()),
            Ok(written) => {
                stalled = None;
                bytes = &bytes[written..];
            }
            Err(err)
                if matches!(
                    err.kind(),
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) =>
            {
                if (done.load(Ordering::Relaxed) || peer_has_ended(reader))
                    && stalled.get_or_insert_with(Instant::now).elapsed() >= last_bytes
                {
                    return Err("browser local exit peer takes no more after the end".to_string());
                }
            }
            Err(err) => return Err(err.to_string()),
        }
    }
    Ok(())
}

fn copy_stream_until_done<R: Read + AsRawFd, W: Write>(
    reader: &mut R,
    writer: &mut W,
    buffer_bytes: usize,
    done: &AtomicBool,
    last_bytes: Duration,
) -> Result<(), String> {
    let mut buffer = vec![0_u8; buffer_bytes];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(read) => {
                write_all_until_given_up(reader, writer, &buffer[..read], done, last_bytes)?;
                writer.flush().map_err(|err| err.to_string())?;
            }
            Err(err) if matches!(err.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                if done.load(Ordering::Relaxed) {
                    return Ok(());
                }
            }
            Err(err) => return Err(err.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::mpsc;

    fn website() -> (TcpStream, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let remote = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        (remote, listener.accept().unwrap().0)
    }

    /// Runtime sends a request and closes while the website is being reached.
    #[test]
    fn a_website_gets_what_a_closed_runtime_had_sent() {
        let (mut runtime, bridge) = UnixStream::pair().unwrap();
        let (remote, mut site) = website();
        runtime.write_all(b"last words").unwrap();
        drop(runtime);
        assert_eq!(forward_pair(bridge, remote, 1024), Ok(()));
        let mut arrived = Vec::new();
        site.read_to_end(&mut arrived).unwrap();
        assert_eq!(arrived, b"last words");
    }

    /// The website has said its last word and still reads; much of the request waits here.
    #[test]
    fn a_website_that_has_ended_still_gets_the_rest() {
        let (mut runtime, bridge) = UnixStream::pair().unwrap();
        let (remote, mut site) = website();
        let sent = vec![7; 16 * 1024 * 1024];
        let expected = sent.len();
        let sender = thread::spawn(move || {
            let sent = runtime.write_all(&sent);
            let _ = runtime.shutdown(Shutdown::Write);
            (sent, runtime)
        });
        let helper = thread::spawn(move || forward_pair(bridge, remote, 16 * 1024));
        // The site reads nothing yet: the helper stands in a write, and bytes wait behind it.
        let mut first = [0];
        site.read_exact(&mut first).unwrap();
        thread::sleep(Duration::from_millis(500));
        site.shutdown(Shutdown::Write).unwrap();
        thread::sleep(Duration::from_millis(500));
        let mut arrived = Vec::new();
        site.read_to_end(&mut arrived).unwrap();
        assert_eq!(arrived.len() + 1, expected);
        assert!(sender.join().unwrap().0.is_ok());
        assert_eq!(helper.join().unwrap(), Ok(()));
    }

    /// Writes until there is room for no byte more on the way to the other end, or it has gone.
    fn fill<S: Write>(socket: &mut S) {
        let bytes = [7; 64 * 1024];
        let mut refused = 0;
        // The system may still move bytes on and make room, so it has to say no for a while.
        while refused < 20 {
            // A Mac refuses a large write already while there is room for a small one.
            let next = if refused == 0 { bytes.len() } else { 1 };
            match socket.write(&bytes[..next]) {
                Ok(written) => {
                    assert!(written > 0);
                    refused = 0;
                }
                Err(err) if err.kind() == ErrorKind::WouldBlock => {
                    refused += 1;
                    thread::sleep(Duration::from_millis(25));
                }
                Err(_) => return,
            }
        }
    }

    #[derive(Clone, Copy, Debug)]
    enum Ends {
        SenderCloses,
        SenderSaysItsLastWord,
        ReaderSaysItsLastWord,
    }

    /// One side reads nothing and has room for nothing. That is a pause while both are
    /// there. Once either has ended, the connection does not stay for ever.
    #[test]
    fn a_side_that_never_reads_is_given_up_once_one_side_has_ended() {
        thread::scope(|cases| {
            for to_website in [true, false] {
                for ends in [
                    Ends::SenderCloses,
                    Ends::SenderSaysItsLastWord,
                    Ends::ReaderSaysItsLastWord,
                ] {
                    cases.spawn(move || never_reads(to_website, ends));
                }
            }
        });
    }

    fn never_reads(to_website: bool, ends: Ends) {
        let limit = Duration::from_millis(500);
        let (mut runtime, mut bridge) = UnixStream::pair().unwrap();
        let (mut remote, mut site) = website();
        if to_website {
            remote.set_nonblocking(true).unwrap();
            fill(&mut remote);
            remote.set_nonblocking(false).unwrap();
        } else {
            bridge.set_nonblocking(true).unwrap();
            fill(&mut bridge);
            bridge.set_nonblocking(false).unwrap();
            site.write_all(&[7; 4096]).unwrap();
        }
        let (finished, helper_ends) = mpsc::channel();
        let helper = thread::spawn(move || {
            let result = forward_pair_within(bridge, remote, 16 * 1024, limit);
            finished.send(()).unwrap();
            result
        });
        if to_website {
            // Five seconds after a website has stopped, a Mac finds room for 8 KiB more.
            runtime.set_nonblocking(true).unwrap();
            fill(&mut runtime);
        }
        assert!(
            helper_ends.recv_timeout(limit * 3).is_err(),
            "a pause ended the connection, to_website={to_website} {ends:?}"
        );
        let ended = Instant::now();
        let (mut runtime, mut site) = (Some(runtime), Some(site));
        match (ends, to_website) {
            (Ends::SenderCloses, true) => drop(runtime.take()),
            (Ends::SenderCloses, false) => drop(site.take()),
            (Ends::SenderSaysItsLastWord, true) | (Ends::ReaderSaysItsLastWord, false) => {
                let runtime = runtime.as_ref().unwrap();
                runtime.shutdown(Shutdown::Write).unwrap();
            }
            (Ends::SenderSaysItsLastWord, false) | (Ends::ReaderSaysItsLastWord, true) => {
                site.as_ref().unwrap().shutdown(Shutdown::Write).unwrap();
            }
        }
        if let (Ends::ReaderSaysItsLastWord, true) = (ends, to_website) {
            // With its last word a website on a Mac makes room once more.
            fill(runtime.as_mut().unwrap());
        }
        assert!(
            helper_ends.recv_timeout(Duration::from_secs(10)).is_ok(),
            "the helper still waits, to_website={to_website} {ends:?}"
        );
        let after = ended.elapsed();
        let error = helper.join().unwrap().expect_err("bytes were left");
        assert!(
            after >= limit && error.contains("no more"),
            "{error} after {after:?}, to_website={to_website} {ends:?}"
        );
        drop((runtime, site));
    }
}
