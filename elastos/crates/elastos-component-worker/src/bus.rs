//! One ordered stdout writer. The reader shares only the protocol decision,
//! never a potentially blocking pipe write.
use super::{wire_error, FRAME_TIME};
use elastos_common::worker_load::{
    bus::{BusSession, Message, Outbound, Payload},
    Event, Loaded,
};
use elastos_compute::providers::WorkerStop;
use std::io::{self, Write};
use std::sync::{mpsc, Arc, Mutex};

pub(super) enum Protocol {
    Lifecycle(Loaded, u64),
    Bus(BusSession),
}

pub(super) struct Channel {
    pub protocol: Protocol,
    pub stopped: bool,
}

impl Channel {
    pub fn receive(&mut self, body: &[u8], stop: &Arc<WorkerStop>) -> io::Result<()> {
        match &mut self.protocol {
            Protocol::Lifecycle(loaded, chunks) => {
                loaded.check_stop(body, *chunks).map_err(wire_error)?;
            }
            Protocol::Bus(session) => match session.receive(body).map_err(wire_error)? {
                Some(Message::Stop) => (),
                Some(Message::Data(_, Payload::Event(bytes))) => {
                    return stop.deliver_message(bytes)
                }
                _ => return Err(io::ErrorKind::InvalidData.into()),
            },
        }
        self.stopped = true;
        stop.request_stop()
    }
}

// A blocked stdout can also stall normal process cleanup.
pub(super) fn fatal() -> ! {
    unsafe { libc::_exit(1) }
}

type Command = (Event, mpsc::SyncSender<bool>);

pub(super) fn writer(
    channel: Arc<Mutex<Channel>>,
    output: io::Stdout,
) -> io::Result<impl Fn(Event) -> bool> {
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::Builder::new().spawn(move || {
        if write_loop(channel, output, rx).is_err() {
            fatal();
        }
    })?;
    Ok(move |event| {
        let (ack, flushed) = mpsc::sync_channel(1);
        if tx.try_send((event, ack)).is_err() {
            fatal();
        }
        // The caller watches the writer independently, including lock acquisition.
        flushed.recv_timeout(FRAME_TIME).unwrap_or_else(|_| fatal())
    })
}

fn write_loop(
    channel: Arc<Mutex<Channel>>,
    output: io::Stdout,
    rx: mpsc::Receiver<Command>,
) -> io::Result<()> {
    let mut out = output.lock();
    let mut seq = 2;
    for (event, ack) in rx {
        let mut frame = Vec::new();
        let mut state = channel.lock().expect("worker protocol");
        // Stop can win after the engine proposes Ready but before publication.
        if state.stopped && event == Event::GuestReady {
            let _ = ack.send(false);
            continue;
        }
        match &mut state.protocol {
            Protocol::Lifecycle(loaded, _) => {
                loaded
                    .write_event(&mut frame, seq, event)
                    .map_err(wire_error)?;
                seq += 1;
            }
            Protocol::Bus(session) => {
                session
                    .send(&mut frame, Outbound::Control(event))
                    .map_err(wire_error)?;
            }
        }
        drop(state);
        out.write_all(&frame)?;
        out.flush()?;
        ack.send(true).map_err(|_| io::ErrorKind::BrokenPipe)?;
    }
    Ok(())
}
