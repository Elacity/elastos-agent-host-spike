use super::{input_waits, wire_error, Custody, PipeReader, FRAME_TIME};
use elastos_common::worker_load::{
    app::{is_app_frame, next_frame, Assembly},
    read_frame, Event, Loaded, MadeFor,
};
use elastos_compute::providers::{
    run_v1_app, run_v2_app, run_v2_guest, AppCode, AppPort, WorkerStop,
};
use std::io::{self, BufRead, Read, Write};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc, Mutex,
};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

// The watcher must answer before GuestReady. A blocked read never does, and
// `recv` with no deadline then waits until the process is killed.
const START_WAIT: Duration = Duration::from_secs(5);

struct Control {
    loaded: Arc<Loaded>,
    chunks: u64,
    stop: Arc<WorkerStop>,
    /// Set when Home answers this app's calls.
    port: Option<Arc<AppPort>>,
    /// Everything read from Home is decided, and this side waits for more.
    idle: Arc<AtomicBool>,
}

impl Control {
    fn read(&self, start: &mpsc::SyncSender<io::Result<()>>) -> io::Result<()> {
        let mut pipe = PipeReader {
            input: std::io::stdin().lock(),
            deadline: None,
        };
        // Process an already buffered Stop before releasing compilation. Silence
        // between frames is unbounded, including after the one permitted Stop.
        let mut held = match await_idle(&mut pipe.input) {
            Ok(()) => false,
            Err(e) if e.kind() == io::ErrorKind::InvalidData => true,
            Err(e) => return Err(e),
        };
        let mut message = Assembly::default();
        loop {
            if !held {
                let _ = start.try_send(Ok(()));
            }
            let mut first = [0];
            pipe.deadline = None;
            self.await_home(&mut pipe)?;
            pipe.read_exact(&mut first)?;
            if first[0] != 0 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            pipe.deadline = Some(Instant::now() + FRAME_TIME);
            let body = read_frame(&mut first.as_slice().chain(&mut pipe))
                .map_err(wire_error)?
                .ok_or(io::ErrorKind::UnexpectedEof)?;
            let Some(port) = self.port.as_ref().filter(|_| is_app_frame(&body)) else {
                // Any other record than the one Stop is fatal.
                self.loaded
                    .check_stop(&body, self.chunks)
                    .map_err(wire_error)?;
                self.stop.request_stop()?;
                let _ = start.try_send(Ok(()));
                pipe.deadline = None;
                self.await_home(&mut pipe)?;
                pipe.read_exact(&mut first)?;
                return Err(io::ErrorKind::InvalidData.into());
            };
            if let Some(message) = message.push(&body).map_err(wire_error)? {
                port.receive(message)?;
            }
            held = false;
        }
    }

    /// Returns when Home has sent something or the pipe has ended.
    fn await_home(&self, pipe: &mut PipeReader) -> io::Result<()> {
        while await_idle(&mut pipe.input).is_ok() {
            self.idle.store(true, Ordering::SeqCst);
            let waited = pipe.wait_readable();
            self.idle.store(false, Ordering::SeqCst);
            waited?;
        }
        Ok(())
    }
}

/// The app's end does not pass what Home sent before it. The control reader may
/// not have come to that yet, and it may be what ends this process. The pipe is
/// looked at first: what has left it is undecided until the reader is idle.
fn decide_input_first(idle: &AtomicBool, reader: &JoinHandle<()>) -> io::Result<()> {
    while input_waits(0)? || !idle.load(Ordering::SeqCst) {
        if reader.is_finished() {
            return Err(io::ErrorKind::BrokenPipe.into()); // It panicked.
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    Ok(())
}

/// Lifecycle records and app messages share stdout, one whole frame at a time.
fn write_or_exit(output: &Mutex<impl Write>, bytes: &[u8]) {
    let mut output = output.lock().unwrap_or_else(|err| err.into_inner());
    if output
        .write_all(bytes)
        .and_then(|()| output.flush())
        .is_err()
    {
        // Home is gone. Do not run process cleanup against a closed pipe.
        std::process::exit(1);
    }
}

fn send_message(output: &Mutex<impl Write>, message: &[u8]) {
    let mut sent = 0;
    while sent < message.len() {
        write_or_exit(output, &next_frame(message, &mut sent));
    }
}

pub(super) fn run(
    custody: Custody,
    bus: u64,
    start: Option<(MadeFor, Vec<u8>)>,
    output: impl Write + Send + 'static,
) -> io::Result<()> {
    let bytes = custody.bytes;
    let loaded = Arc::new(custody.loaded);
    let stop = Arc::new(WorkerStop::default());
    let output = Arc::new(Mutex::new(output));
    let app = start
        .map(|(app, start)| {
            let output = output.clone();
            AppPort::new(start, move |message| send_message(&output, &message))
                .map(|port| (app, port))
        })
        .transpose()?;
    let port = app.as_ref().map(|(_, port)| port.clone());
    let idle = Arc::new(AtomicBool::new(false));
    let control = Control {
        loaded: loaded.clone(),
        chunks: custody.next_index,
        stop: stop.clone(),
        port: port.clone(),
        idle: idle.clone(),
    };
    let (tx, rx) = mpsc::sync_channel(1);
    let reader = std::thread::Builder::new().spawn(move || {
        // EOF, a trailing byte or a bad control is fatal even during shutdown.
        // A start that already ended has dropped the receiver. Never block on
        // the pipe after that, or this thread keeps the process up.
        if let Err(error) = control.read(&tx) {
            let _ = tx.try_send(Err(error));
        }
        std::process::exit(1);
    })?;
    match rx.recv_timeout(START_WAIT) {
        Ok(Ok(())) => {}
        Ok(Err(error)) => return Err(error),
        Err(mpsc::RecvTimeoutError::Timeout) => return Err(io::ErrorKind::TimedOut.into()),
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
    }
    drop(rx);

    let send = |seq, event| {
        let mut output = output.lock().unwrap_or_else(|err| err.into_inner());
        loaded
            .write_event(&mut *output, seq, event)
            .map_err(wire_error)?;
        output.flush()
    };
    let mut end_seq = 2;
    let ready = || {
        send(2, Event::GuestReady)?;
        end_seq = 3;
        Ok::<_, io::Error>(())
    };
    let ready_or_exit = |ready: &mut dyn FnMut() -> io::Result<()>| {
        if ready().is_err() {
            std::process::exit(1);
        }
    };
    let outcome = match (bus, app) {
        (1, None) => {
            let mut ready = ready;
            crate::run_v1(bytes, &stop, || ready_or_exit(&mut ready))?
        }
        (1, Some((app, port))) => {
            let mut ready = ready;
            run_v1_app(AppCode::Compiled(bytes, app), &stop, &port, || {
                ready_or_exit(&mut ready)
            })?
        }
        (2, None) => run_v2_guest(bytes, &stop, ready)?,
        (2, Some((app, port))) => run_v2_app(AppCode::Compiled(bytes, app), &stop, &port, ready)?,
        _ => return Err(io::ErrorKind::InvalidData.into()),
    };
    decide_input_first(&idle, &reader)?;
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
