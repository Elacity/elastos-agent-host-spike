use super::{wire_error, Custody, PipeReader, FRAME_TIME};
use elastos_common::worker_load::{read_frame, Event, Loaded};
use elastos_compute::providers::WorkerStop;
use std::io::{self, BufRead, Read, Write};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

// The watcher must answer before GuestReady. A blocked read never does, and
// `recv` with no deadline then waits until the process is killed.
// A buffered Stop shares this 5 s startup window. After startup the first
// byte starts a separate 5 s FRAME_TIME for the rest of the control.
const START_WAIT: Duration = Duration::from_secs(5);

fn read_control(
    pipe: &mut PipeReader<'_>,
    loaded: &Loaded,
    chunks: u64,
    stop: &Arc<WorkerStop>,
) -> io::Result<()> {
    let mut first = [0];
    // read_exact retries Interrupted. Silence before the first byte is unbounded.
    pipe.read_exact(&mut first)?;
    if first[0] != 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    pipe.deadline = Some(Instant::now() + FRAME_TIME);
    let body = read_frame(&mut first.as_slice().chain(&mut *pipe))
        .map_err(wire_error)?
        .ok_or(io::ErrorKind::UnexpectedEof)?;
    loaded.check_stop(&body, chunks).map_err(wire_error)?;
    pipe.deadline = None;
    stop.request_stop()
}

pub(super) fn run(custody: Custody, bus: u64, mut output: impl Write) -> io::Result<()> {
    let bytes = custody.bytes;
    let loaded = Arc::new(custody.loaded);
    let stop = Arc::new(WorkerStop::default());
    let reader = stop.clone();
    let binding = loaded.clone();
    let (tx, rx) = mpsc::sync_channel(0);
    std::thread::Builder::new().spawn(move || {
        let mut pipe = PipeReader {
            input: std::io::stdin().lock(),
            deadline: None,
        };
        // Validate a buffered Stop before releasing compilation. Only an idle
        // pipe may wait for its first control after the start handshake.
        let read_stop =
            |pipe: &mut PipeReader<'_>| read_control(pipe, &binding, custody.next_index, &reader);
        let (start, idle) = match await_idle(&mut pipe.input) {
            Ok(true) => (Ok(()), true),
            Ok(false) => (read_stop(&mut pipe), false),
            Err(error) => (Err(error), false),
        };
        let accepted = start.is_ok();
        // A dropped receiver means startup timed out. Never wait on stdin then.
        if tx.send(start).is_ok() && accepted {
            if idle && read_stop(&mut pipe).is_err() {
                std::process::exit(1);
            }
            // EOF or any byte after the single Stop is fatal even during shutdown.
            let _ = pipe.read_exact(&mut [0]);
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
    let mut ready = || {
        send(2, Event::GuestReady)?;
        end_seq = 3;
        Ok::<_, io::Error>(())
    };
    let outcome = match bus {
        1 => crate::run_v1(bytes, &stop, || {
            if ready().is_err() {
                std::process::exit(1);
            }
        })?,
        2 => elastos_compute::providers::run_v2_guest(bytes, &stop, ready)?,
        _ => return Err(io::ErrorKind::InvalidData.into()),
    };
    send(end_seq, Event::Ended(outcome))
}

/// Stdin is nonblocking. Check read-ahead first, then the pipe in the same
/// call. Only WouldBlock means Home is connected with no pending input.
fn await_idle(input: &mut impl BufRead) -> io::Result<bool> {
    loop {
        match input.fill_buf() {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            // A possible frame is pending, not idle. Leave it for read_control.
            Ok([0, ..]) => return Ok(false),
            result => return after_probe(result.map(<[u8]>::len)).map(|()| true),
        }
    }
}

fn after_probe(read: io::Result<usize>) -> io::Result<()> {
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
    fn pipelined_byte_after_run_is_rejected_before_compile() {
        use elastos_common::worker_load::{read_frame, Loaded};
        let loaded = Loaded {
            activation: "bootstrap".into(),
            generation: 1,
            total: 1,
            digest: [0; 32],
        };
        let manifest = serde_json::from_str(include_str!(
            "../../../tests/fixtures/components/bus-v1/capsule.json"
        ))
        .unwrap();
        let mut stream = Vec::new();
        loaded.write_run(&mut stream, 1, &manifest).unwrap();
        stream.push(b'x');
        let mut input = io::BufReader::new(stream.as_slice());
        read_frame(&mut input).unwrap().expect("Run frame");
        assert_eq!(input.buffer(), b"x");
        assert_eq!(
            super::await_idle(&mut input).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(input.buffer(), b"x");
    }

    #[test]
    fn idle_stdin_may_start_and_a_waiting_byte_may_not() {
        assert_eq!(
            super::after_probe(Ok(0)).unwrap_err().kind(),
            ErrorKind::UnexpectedEof
        );
        assert_eq!(
            super::after_probe(Ok(1)).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        let idle = super::after_probe(Err(io::Error::new(ErrorKind::WouldBlock, "idle")));
        assert!(idle.is_ok());
        let denied = super::after_probe(Err(io::Error::new(ErrorKind::PermissionDenied, "denied")));
        assert_eq!(denied.unwrap_err().kind(), ErrorKind::PermissionDenied);
    }
}
