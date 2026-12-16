use super::{wire_error, PipeReader};
use elastos_common::worker_load::{Event, Loaded};
use std::io::{self, Read, Write};
use std::time::Duration;

// The watcher must answer before GuestReady. A blocked read never does, and
// `recv` with no deadline then waits until the process is killed.
const START_WAIT: Duration = Duration::from_secs(5);

pub(super) fn run(bytes: Vec<u8>, loaded: Loaded, mut output: impl Write) -> io::Result<()> {
    // Take over stdin (including any buffered bytes) before compiling. Until
    // Stop is supported, either a byte or loss of Home terminates the worker.
    // `serve` has already dropped its stdin lock. This thread takes the next
    // one. Probe with a zero timeout: a blocking `read` never returns
    // `WouldBlock`, so the start wait below would never finish.
    let (tx, rx) = std::sync::mpsc::sync_channel(0);
    std::thread::Builder::new().spawn(move || {
        let mut input = std::io::stdin().lock();
        let probed = await_idle(&mut input);
        let idle = probed.is_ok();
        // A dropped receiver means the start already failed closed. Do not
        // block on the pipe after that, or this thread keeps the process up.
        if tx.send(probed).is_ok() && idle {
            let _ = PipeReader {
                input,
                deadline: None,
            }
            .read(&mut [0]);
        }
        std::process::exit(1);
    })?;
    match rx.recv_timeout(START_WAIT) {
        Ok(Ok(())) => {}
        Ok(Err(error)) => return Err(error),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
    }

    let mut send = |seq, event| {
        loaded
            .write_event(&mut output, seq, event)
            .map_err(wire_error)?;
        output.flush()
    };
    let mut end_seq = 2;
    let outcome = elastos_compute::providers::run_v1(bytes, || {
        if send(2, Event::GuestReady).is_err() {
            std::process::exit(1);
        }
        end_seq = 3;
    });
    send(end_seq, Event::Ended(outcome))
}

/// `poll` timeout 0 returns before a blocking read would. An idle pipe may
/// start. A byte or EOF is a refusal. `WouldBlock` after a reported event is
/// the same as idle.
fn await_idle(input: &mut impl Read) -> io::Result<()> {
    let mut pipe = libc::pollfd {
        fd: libc::STDIN_FILENO,
        events: libc::POLLIN,
        revents: 0,
    };
    loop {
        let ready = unsafe { libc::poll(&mut pipe, 1, 0) };
        if ready < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        if ready == 0 {
            return Ok(());
        }
        let read = input.read(&mut [0]);
        if matches!(&read, Err(error) if error.kind() == io::ErrorKind::Interrupted) {
            continue;
        }
        return after_ready(read);
    }
}

fn after_ready(read: io::Result<usize>) -> io::Result<()> {
    match read {
        Ok(0) => Err(io::ErrorKind::UnexpectedEof.into()),
        Ok(_) => Err(io::ErrorKind::InvalidData.into()),
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use std::io::{self, ErrorKind};

    #[test]
    fn idle_stdin_may_start_and_a_waiting_byte_may_not() {
        assert_eq!(
            super::after_ready(Ok(0)).unwrap_err().kind(),
            ErrorKind::UnexpectedEof
        );
        assert_eq!(
            super::after_ready(Ok(1)).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        let idle = super::after_ready(Err(io::Error::new(ErrorKind::WouldBlock, "idle")));
        assert!(idle.is_ok());
        let denied = super::after_ready(Err(io::Error::new(ErrorKind::PermissionDenied, "denied")));
        assert_eq!(denied.unwrap_err().kind(), ErrorKind::PermissionDenied);
    }
}
