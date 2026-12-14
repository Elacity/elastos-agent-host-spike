use super::{wire_error, Custody, PipeReader, FRAME_TIME};
use elastos_common::worker_load::{read_frame, Event, Loaded};
use elastos_compute::providers::WorkerStop;
use std::io::{self, Read, Write};
use std::sync::{mpsc, Arc};
use std::time::Instant;

fn read_control(
    loaded: Arc<Loaded>,
    chunks: u64,
    stop: Arc<WorkerStop>,
    start: mpsc::SyncSender<()>,
) -> io::Result<()> {
    let mut pipe = PipeReader {
        input: std::io::stdin().lock(),
        deadline: None,
    };
    // Process an already buffered Stop before releasing compilation. Silence
    // between frames is unbounded, including after the one permitted Stop.
    let mut first = [0];
    let buffered = loop {
        match pipe.input.read(&mut first) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Ok(1) => break true,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                let _ = start.send(());
                pipe.read_exact(&mut first)?;
                break false;
            }
            _ => return Err(io::ErrorKind::BrokenPipe.into()),
        }
    };
    if first[0] != 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    pipe.deadline = Some(Instant::now() + FRAME_TIME);
    let body = read_frame(&mut first.as_slice().chain(&mut pipe))
        .map_err(wire_error)?
        .ok_or(io::ErrorKind::UnexpectedEof)?;
    loaded.check_stop(&body, chunks).map_err(wire_error)?;
    stop.request_stop()?;
    if buffered {
        let _ = start.send(());
    }
    pipe.deadline = None;
    pipe.read_exact(&mut first)?;
    Err(io::ErrorKind::InvalidData.into())
}

pub(super) fn run(custody: Custody, bus: u64, mut output: impl Write) -> io::Result<()> {
    let bytes = custody.bytes;
    let loaded = Arc::new(custody.loaded);
    let stop = Arc::new(WorkerStop::default());
    let reader = stop.clone();
    let binding = loaded.clone();
    let (tx, rx) = mpsc::sync_channel(0);
    std::thread::Builder::new().spawn(move || {
        // EOF, a trailing byte or a bad control is fatal even during shutdown.
        let _ = read_control(binding, custody.next_index, reader, tx);
        std::process::exit(1);
    })?;
    rx.recv().map_err(|_| io::ErrorKind::BrokenPipe)?;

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
        1 => elastos_compute::providers::run_v1(bytes, &stop, || {
            if ready().is_err() {
                std::process::exit(1);
            }
        })?,
        2 => elastos_compute::providers::run_v2_guest(bytes, &stop, ready)?,
        _ => return Err(io::ErrorKind::InvalidData.into()),
    };
    send(end_seq, Event::Ended(outcome))
}
