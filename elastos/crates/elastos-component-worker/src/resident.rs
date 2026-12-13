use super::{bus, wire_error, PipeReader, FRAME_TIME};
use elastos_common::worker_load::{bus::Outbound, read_frame, Event};
use elastos_compute::providers::{WorkerPort, WorkerStop};
use std::io::{self, Read};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Instant;

fn read_control(
    channel: Arc<Mutex<bus::Channel>>,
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
    let buffered = match pipe.input.read(&mut first) {
        Ok(1) => true,
        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
            let _ = start.send(());
            pipe.read_exact(&mut first)?;
            false
        }
        _ => return Err(io::ErrorKind::BrokenPipe.into()),
    };
    loop {
        if first[0] != 0 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        pipe.deadline
            .get_or_insert_with(|| Instant::now() + FRAME_TIME);
        let body = read_frame(&mut first.as_slice().chain(&mut pipe))
            .map_err(wire_error)?
            .ok_or(io::ErrorKind::UnexpectedEof)?;
        {
            let mut state = channel.lock().expect("worker protocol");
            state.receive(&body, &stop)?;
            if state.stopped {
                break;
            }
            if !state.assembling {
                pipe.deadline = None;
            }
        }
        pipe.read_exact(&mut first)?;
    }
    if buffered {
        let _ = start.send(());
    }
    pipe.deadline = None;
    pipe.read_exact(&mut first)?;
    Err(io::ErrorKind::InvalidData.into())
}

pub(super) fn run(
    bytes: Vec<u8>,
    version: u64,
    protocol: bus::Protocol,
    output: io::Stdout,
) -> io::Result<()> {
    let calls = matches!(protocol, bus::Protocol::Bus(_));
    let channel = Arc::new(Mutex::new(bus::Channel {
        protocol,
        port: Default::default(),
        stopped: false,
        assembling: false,
    }));
    let send = bus::writer(channel.clone(), output)?;
    let mut stop = WorkerStop::default();
    if calls {
        let writer = send.clone();
        let port = Arc::new(WorkerPort::new(move |call| writer(Outbound::Call(call))));
        channel.lock().expect("worker protocol").port = Arc::downgrade(&port);
        stop.port = Some(port);
    }
    let stop = Arc::new(stop);
    let reader = stop.clone();
    let (tx, rx) = mpsc::sync_channel(0);
    std::thread::Builder::new().spawn(move || {
        // EOF, a trailing byte or a bad control is fatal even during shutdown.
        let _ = read_control(channel, reader.clone(), tx);
        if let Some(port) = &reader.port {
            port.close();
        }
        bus::fatal();
    })?;
    rx.recv().map_err(|_| io::ErrorKind::BrokenPipe)?;

    let ready = || send(Outbound::Control(Event::GuestReady));
    let outcome = match version {
        1 => elastos_compute::providers::run_v1(bytes, &stop, ready),
        2 => elastos_compute::providers::run_v2_guest(bytes, &stop, ready)?,
        _ => return Err(io::ErrorKind::InvalidData.into()),
    };
    send(Outbound::Control(Event::Ended(outcome)));
    Ok(())
}
