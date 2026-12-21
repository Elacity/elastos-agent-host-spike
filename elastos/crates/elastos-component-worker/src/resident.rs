use super::{wire_error, PipeReader};
use elastos_common::worker_load::{Event, Loaded, Proxy, Run};
use elastos_compute::providers::{run_v2_proxied, Inbox};
use std::io::{self, BufRead, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

// The watcher must answer before GuestReady. A blocked read never does, and
// `recv` with no deadline then waits until the process is killed.
const START_WAIT: Duration = Duration::from_secs(5);

enum Record {
    Sealed(Event),
    Proxied(Proxy),
}

impl Record {
    fn send(
        self,
        loaded: &Loaded,
        output: &mut impl Write,
        seq: u64,
        ending: &AtomicBool,
    ) -> io::Result<()> {
        // Home can close stdin as soon as Ended is visible on stdout.
        // Publish this before the first write. Output errors still fail the run.
        if matches!(
            self,
            Self::Sealed(Event::Ended(_)) | Self::Proxied(Proxy::Ended { .. })
        ) {
            ending.store(true, Ordering::Release);
        }
        match self {
            Self::Sealed(event) => loaded.write_event(output, seq, event),
            Self::Proxied(msg) => loaded.write_proxy(output, seq, msg),
        }
        .map_err(wire_error)?;
        output.flush()
    }
}

fn frame_start(input: &mut impl Read, ending: &AtomicBool) -> io::Result<Option<[u8; 1]>> {
    let mut first = [0];
    match input.read(&mut first)? {
        0 if ending.load(Ordering::Acquire) => Ok(None),
        0 => Err(io::ErrorKind::UnexpectedEof.into()),
        _ => Ok(Some(first)),
    }
}

fn listen(
    mut pipe: PipeReader<'_>,
    loaded: &Loaded,
    first_seq: Option<u64>,
    ready: mpsc::Receiver<Inbox>,
    ending: &AtomicBool,
) -> io::Result<()> {
    let Some(mut first) = frame_start(&mut pipe, ending)? else {
        return Ok(());
    };
    let Some(mut seq) = first_seq else {
        return Err(io::ErrorKind::InvalidData.into());
    };
    let deliver = ready.try_recv().map_err(|_| io::ErrorKind::InvalidData)?;
    loop {
        // Idle is unbounded. Header and all 64 KiB chunks share 5 seconds.
        pipe.deadline = Some(std::time::Instant::now() + super::FRAME_TIME);
        let message = loaded
            .read_from_host(&mut first.as_slice().chain(&mut pipe), seq)
            .map_err(wire_error)?;
        let stop = matches!(message, Proxy::Stop {});
        deliver(message)?;
        if stop {
            return Ok(());
        }
        seq = seq.checked_add(1).ok_or(io::ErrorKind::InvalidData)?;
        pipe.deadline = None;
        let Some(next) = frame_start(&mut pipe, ending)? else {
            return Ok(());
        };
        first = next;
    }
}

pub(super) fn run(
    bytes: Vec<u8>,
    loaded: Loaded,
    mode: Run,
    mut output: impl Write + Send + 'static,
) -> io::Result<()> {
    // The watcher owns all read-ahead. Only a proxied run receives an inbox.
    let loaded = Arc::new(loaded);
    let binding = loaded.clone();
    let ending = Arc::new(AtomicBool::new(false));
    let watcher_ending = ending.clone();
    let first_seq = match &mode {
        Run::Proxied(seq, _) => Some(*seq),
        Run::Sealed(_) => None,
    };
    let (open, inbox) = mpsc::sync_channel(1);
    let (tx, rx) = std::sync::mpsc::sync_channel(0);
    std::thread::Builder::new().spawn(move || {
        let mut input = std::io::stdin().lock();
        let probed = await_idle(&mut input);
        let idle = probed.is_ok();
        // A dropped receiver means the start already failed closed. Do not
        // block on the pipe after that, or this thread keeps the process up.
        if tx.send(probed).is_ok() && idle {
            let pipe = PipeReader {
                input,
                deadline: None,
            };
            if listen(pipe, &binding, first_seq, inbox, &watcher_ending).is_ok() {
                return;
            }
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

    if let Run::Proxied(_, launch) = mode {
        let stream = Mutex::new((2u64, output));
        return run_v2_proxied(bytes, launch, open, move |msg| {
            let mut stream = stream.lock().unwrap();
            let (seq, out) = &mut *stream;
            if Record::Proxied(msg)
                .send(&loaded, out, *seq, &ending)
                .is_err()
            {
                std::process::exit(1);
            }
            *seq += 1;
        });
    }
    let mut send = |seq, event| Record::Sealed(event).send(&loaded, &mut output, seq, &ending);
    let mut end_seq = 2;
    let mut ready = || {
        send(2, Event::GuestReady)?;
        end_seq = 3;
        Ok::<_, io::Error>(())
    };
    let outcome = match mode {
        Run::Sealed(1) => crate::run_v1(bytes, || {
            if ready().is_err() {
                std::process::exit(1);
            }
        })?,
        Run::Sealed(2) => elastos_compute::providers::run_v2_guest(bytes, ready)?,
        _ => return Err(io::ErrorKind::InvalidData.into()),
    };
    send(end_seq, Event::Ended(outcome))
}

/// Stdin is nonblocking. Check read-ahead first, then the pipe in the same
/// call. Only WouldBlock means Home is connected with no pending input.
fn await_idle(input: &mut impl BufRead) -> io::Result<()> {
    loop {
        match input.fill_buf() {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => return after_probe(result.map(<[u8]>::len)),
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
    fn only_terminal_frame_boundary_accepts_eof() {
        use super::{frame_start, Event, Loaded, Proxy, Record};
        use elastos_common::worker_load::Outcome;
        use std::sync::atomic::AtomicBool;

        // Check the marker at the first write. Home can close stdin
        // before flush returns. An output failure must still propagate.
        struct Probe<'a>(&'a AtomicBool, bool);
        impl io::Write for Probe<'_> {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                let eof = frame_start(&mut io::empty(), self.0);
                if self.1 {
                    assert_eq!(eof.unwrap(), None);
                } else {
                    assert_eq!(eof.unwrap_err().kind(), ErrorKind::UnexpectedEof);
                }
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                if self.1 {
                    return Err(ErrorKind::BrokenPipe.into());
                }
                Ok(())
            }
        }
        let loaded = Loaded {
            activation: "bootstrap".into(),
            generation: 1,
            total: 1,
            digest: [0; 32],
        };
        let outcome = Outcome::Returned;
        for (ready, end) in [
            (
                Record::Sealed(Event::GuestReady),
                Record::Sealed(Event::Ended(outcome)),
            ),
            (
                Record::Proxied(Proxy::GuestReady {}),
                Record::Proxied(Proxy::Ended { outcome }),
            ),
        ] {
            let ending = AtomicBool::new(false);
            ready
                .send(&loaded, &mut Probe(&ending, false), 2, &ending)
                .unwrap();
            let err = end
                .send(&loaded, &mut Probe(&ending, true), 3, &ending)
                .unwrap_err();
            assert_eq!(err.kind(), ErrorKind::BrokenPipe);
            let first = frame_start(&mut &[0][..], &ending).unwrap().unwrap();
            assert_eq!(first, [0]);
            let short = loaded.read_from_host(&mut first.as_slice(), 3).unwrap_err();
            assert_eq!(super::wire_error(short).kind(), ErrorKind::UnexpectedEof);
        }
    }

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
