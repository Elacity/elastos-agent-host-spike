//! One synchronous v1 caller. BusSession owns IDs and checks the reply method.
use super::elastos::bus::types::{BusError, IdentityContext};
use super::{bus_error, ComponentState, Instant, Mutex, OnceLock, Ordering, Trap};
use elastos_common::worker_load::bus::{Call, Code, Reply};
use std::io;
use tokio::sync::oneshot;

enum Slot {
    Starting,
    Ready,
    Waiting(oneshot::Sender<Reply>),
    Closed,
}

pub struct WorkerPort {
    send: Box<dyn Fn(Call) -> bool + Send + Sync>,
    slot: Mutex<Slot>,
    identity: OnceLock<IdentityContext>,
}

impl WorkerPort {
    pub fn new(send: impl Fn(Call) -> bool + Send + Sync + 'static) -> Self {
        Self {
            send: Box::new(send),
            slot: Mutex::new(Slot::Starting),
            identity: OnceLock::new(),
        }
    }

    pub(super) fn open(&self) {
        let mut slot = self.slot.lock().expect("worker port");
        if matches!(*slot, Slot::Starting) {
            *slot = Slot::Ready;
        }
    }

    pub fn close(&self) {
        *self.slot.lock().expect("worker port") = Slot::Closed;
    }

    pub fn complete(&self, reply: Reply) -> io::Result<()> {
        let mut slot = self.slot.lock().expect("worker port");
        let Slot::Waiting(tx) = std::mem::replace(&mut *slot, Slot::Ready) else {
            *slot = Slot::Closed;
            return Err(io::ErrorKind::InvalidData.into());
        };
        tx.send(reply).map_err(|_| io::ErrorKind::BrokenPipe.into())
    }

    fn call(&self, call: Call) -> Option<Reply> {
        let (tx, rx) = oneshot::channel();
        {
            let mut slot = self.slot.lock().expect("worker port");
            if !matches!(*slot, Slot::Ready) {
                return None;
            }
            *slot = Slot::Waiting(tx);
        }
        // The flush has a deadline. An owner decision can take arbitrarily long.
        if !(self.send)(call) {
            return None;
        }
        rx.blocking_recv().ok()
    }
}

impl ComponentState {
    pub(super) fn worker_call(&mut self, call: Call) -> Result<Reply, BusError> {
        let asked = Instant::now();
        let reply = self.port.as_ref().expect("worker port").call(call);
        self.in_bus += asked.elapsed();
        match reply {
            Some(Reply::Error { code, message }) => {
                let code = match code {
                    Code::Denied => "denied",
                    Code::Invalid | Code::Conflict => "invalid",
                    Code::NotFound => "not_found",
                    Code::Unavailable => "unavailable",
                    Code::Timeout => "timeout",
                    Code::Internal => "internal",
                };
                Err(bus_error(code, message))
            }
            Some(reply) => Ok(reply),
            None => {
                self.ended_by_stop = self.stop_requested.load(Ordering::Acquire);
                Err(bus_error("denied", "worker port is closed"))
            }
        }
    }

    // Interrupt only the import woken by Stop. Independent guest traps keep their cause.
    pub(super) fn finish_import<T>(&self, value: T) -> wasmtime::Result<T> {
        if self.ended_by_stop {
            return Err(Trap::Interrupt.into());
        }
        Ok(value)
    }

    pub(super) fn worker_identity(&mut self) -> wasmtime::Result<IdentityContext> {
        let port = self.port.as_ref().unwrap().clone();
        if let Some(identity) = port.identity.get() {
            return Ok(identity.clone());
        }
        let reply = self.worker_call(Call::Context {});
        let identity = match self.finish_import(reply)? {
            Ok(Reply::Context {
                principal,
                capsule,
                session,
                device,
                ..
            }) => IdentityContext {
                principal,
                capsule,
                session,
                device,
            },
            _ => return Err(wasmtime::Error::msg("worker identity unavailable")),
        };
        Ok(port.identity.get_or_init(|| identity).clone())
    }
}

#[test]
fn worker_identity_opens_at_ready_and_reads_once() {
    use super::elastos::bus::identity::Host;
    use std::sync::{Arc, Weak};
    let port = Arc::new_cyclic(|weak: &Weak<WorkerPort>| {
        let weak = weak.clone();
        WorkerPort::new(move |call| {
            let port = weak.upgrade().unwrap();
            assert_eq!(call, Call::Context {});
            assert!(port.identity.get().is_none());
            port.complete(Reply::Context {
                principal: None,
                capsule: "guest".into(),
                session: "live".into(),
                device: None,
                cid: None,
            })
            .is_ok()
        })
    });
    let mut state = ComponentState::new(None, String::new(), None);
    state.port = Some(port.clone());
    assert!(state.context().is_err());
    port.open();
    assert_eq!(state.context().unwrap().session, "live");
    assert_eq!(state.context().unwrap().capsule, "guest");
}
