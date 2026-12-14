use super::{wire_error, PipeReader};
use elastos_common::worker_load::{Event, Loaded};
use std::io::{self, Read, Write};

pub(super) fn run(
    bytes: Vec<u8>,
    loaded: Loaded,
    bus: u64,
    mut output: impl Write,
) -> io::Result<()> {
    // Take over stdin (including any buffered bytes) before compiling. Until
    // Stop is supported, either a byte or loss of Home terminates the worker.
    let (tx, rx) = std::sync::mpsc::sync_channel(0);
    std::thread::Builder::new().spawn(move || {
        let mut input = std::io::stdin().lock();
        // read_exact retries Interrupted. Only WouldBlock means Home is still idle.
        if matches!(input.read_exact(&mut [0]), Err(e) if e.kind() == io::ErrorKind::WouldBlock) {
            let _ = tx.send(());
            let _ = PipeReader {
                input,
                deadline: None,
            }
            .read(&mut [0]);
        }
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
        1 => elastos_compute::providers::run_v1(bytes, || {
            if ready().is_err() {
                std::process::exit(1);
            }
        })?,
        2 => elastos_compute::providers::run_v2_guest(bytes, ready)?,
        _ => return Err(io::ErrorKind::InvalidData.into()),
    };
    send(end_seq, Event::Ended(outcome))
}
