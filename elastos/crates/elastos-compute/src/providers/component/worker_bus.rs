//! Synchronous v1 and bounded v2 calls. BusSession owns IDs and checks the reply method.
use super::elastos::bus::types::{BusError, IdentityContext};
use super::{bus_error, ComponentState, Instant, Mutex, OnceLock, Ordering, Trap};
use elastos_common::worker_load::bus::{Call, Code, Reply};
use std::io;
mod v2;

type Waiter = Box<dyn FnOnce(Reply) + Send>;

enum Slot {
    Starting,
    Ready {
        sending: Option<Waiter>,
        pending: super::HashMap<u64, Waiter>,
    },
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
            *slot = Slot::Ready {
                sending: None,
                pending: Default::default(),
            };
        }
    }

    pub fn close(&self) {
        *self.slot.lock().expect("worker port") = Slot::Closed;
    }

    // The writer binds the staged waiter under the protocol lock before
    // writing any bytes. Only BusSession assigns IDs.
    pub fn bind(&self, id: u64) -> io::Result<()> {
        let mut slot = self.slot.lock().expect("worker port");
        if let Slot::Ready { sending, pending } = &mut *slot {
            let waiter = sending.take().ok_or(io::ErrorKind::InvalidData)?;
            if pending.insert(id, waiter).is_none() {
                return Ok(());
            }
        }
        Err(io::ErrorKind::InvalidData.into())
    }

    pub fn complete(&self, id: u64, reply: Reply) -> io::Result<()> {
        let mut slot = self.slot.lock().expect("worker port");
        if let Slot::Ready { pending, .. } = &mut *slot {
            pending.remove(&id).ok_or(io::ErrorKind::InvalidData)?(reply);
            return Ok(());
        }
        Err(io::ErrorKind::InvalidData.into())
    }

    fn submit(&self, call: Call, waiter: Waiter) -> bool {
        {
            let mut slot = self.slot.lock().expect("worker port");
            let Slot::Ready { sending, pending } = &mut *slot else {
                return false;
            };
            if sending.is_some() || pending.len() >= 4 {
                return false;
            }
            *sending = Some(waiter);
        }
        (self.send)(call)
    }

    fn call(&self, call: Call) -> Option<Reply> {
        // Metadata can run inside Tokio. Only the independent reader wakes us.
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let deliver = Box::new(move |reply| drop(tx.send(reply)));
        if !self.submit(call, deliver) {
            return None;
        }
        rx.recv().ok()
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
                cid,
            }) => {
                self.launch.cid = cid;
                IdentityContext {
                    principal,
                    capsule,
                    session,
                    device,
                }
            }
            _ => return Err(wasmtime::Error::msg("worker identity unavailable")),
        };
        Ok(port.identity.get_or_init(|| identity).clone())
    }
}

#[tokio::test]
async fn worker_identity_opens_at_ready_and_reads_once() {
    use super::elastos::bus::identity::Host;
    use std::sync::{Arc, Weak};
    let port = Arc::new_cyclic(|weak: &Weak<WorkerPort>| {
        let weak = weak.clone();
        WorkerPort::new(move |call| {
            let port = weak.upgrade().unwrap();
            assert_eq!(call, Call::Context {});
            assert!(port.identity.get().is_none());
            port.bind(1).unwrap();
            let reply = Reply::Context {
                principal: None,
                capsule: "guest".into(),
                session: "live".into(),
                device: Some("phone".into()),
                cid: Some("admitted".into()),
            };
            std::thread::spawn(move || port.complete(1, reply).unwrap());
            true
        })
    });
    let mut state = ComponentState::new(None, String::new(), None);
    state.port = Some(port.clone());
    assert!(state.context().is_err());
    port.open();
    use super::v2::elastos::bus::{identity, runtime};
    let info = runtime::Host::info(&mut state).unwrap();
    assert_eq!(info.capsule_cid.as_deref(), Some("admitted"));
    let view = identity::Host::context(&mut state).unwrap();
    assert_eq!(view.device.as_deref(), Some("phone"));
    assert_eq!(view.session, "live");
    assert_eq!(state.context().unwrap().session, "live");
    assert_eq!(state.context().unwrap().capsule, "guest");
}
