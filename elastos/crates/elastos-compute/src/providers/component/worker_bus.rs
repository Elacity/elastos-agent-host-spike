//! Synchronous v1 and bounded v2 calls. BusSession owns IDs and checks the reply method.
use super::elastos::bus::types::{BusError, IdentityContext};
use super::{bus_error, ComponentState, Instant, Mutex, OnceLock, Ordering, Trap};
use elastos_common::worker_load::bus::{Call, Code, Payload, Reply};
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

    pub(super) fn closed(&self) -> bool {
        matches!(*self.slot.lock().expect("worker port"), Slot::Closed)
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

    fn submit(&self, call: Call, waiter: Waiter) -> Result<bool, &'static str> {
        let call = accepted(call)?;
        {
            let mut slot = self.slot.lock().expect("worker port");
            let Slot::Ready { sending, pending } = &mut *slot else {
                return Ok(false);
            };
            if sending.is_some() || pending.len() >= 4 {
                return Ok(false);
            }
            *sending = Some(waiter);
        }
        Ok((self.send)(call))
    }

    fn call(&self, call: Call) -> Option<Reply> {
        // Metadata can run inside Tokio. Only the independent reader wakes us.
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let deliver = Box::new(move |reply| drop(tx.send(reply)));
        match self.submit(call, deliver) {
            Err(message) => {
                return Some(Reply::Error {
                    code: Code::Invalid,
                    message: message.into(),
                });
            }
            Ok(false) => return None,
            Ok(true) => {}
        }
        rx.recv().ok()
    }
}

const BUS_LIMIT: &str = "call exceeds the bus limit";

/// Screen the call before a waiter is staged. An oversize or too-deep record
/// must come back as Invalid, not as a dead worker.
fn accepted(call: Call) -> Result<Call, &'static str> {
    let payload = Payload::Call(call);
    if payload.parts(1).is_err() {
        return Err(BUS_LIMIT);
    }
    match payload {
        Payload::Call(call) => Ok(call),
        Payload::Reply(_) | Payload::Event(_) => Err(BUS_LIMIT),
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

#[cfg(test)]
mod limits {
    use super::{Call, Code, Reply, WorkerPort, BUS_LIMIT};
    use elastos_common::worker_load::bus::MAX_PAYLOAD;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn nest(depth: usize) -> std::collections::BTreeMap<String, serde_json::Value> {
        let mut value = serde_json::Value::from(1);
        for _ in 0..depth {
            value = serde_json::json!({ "n": value });
        }
        let serde_json::Value::Object(map) = value else {
            panic!("nested object");
        };
        map.into_iter().collect()
    }

    #[tokio::test]
    async fn oversize_and_deep_calls_are_invalid_before_send() {
        let sends = Arc::new(AtomicUsize::new(0));
        let seen = sends.clone();
        let port = Arc::new(WorkerPort::new(move |_| {
            seen.fetch_add(1, Ordering::Relaxed);
            false
        }));
        port.open();
        let empty = port
            .request_async(super::super::elastos::bus::types::CapabilityRequest {
                resource: String::new(),
                actions: Vec::new(),
                reason: String::new(),
            })
            .await;
        assert!(matches!(
            empty,
            Err(super::super::V2BusError::Invalid(message))
                if message == "expected exactly one action"
        ));
        let over = port
            .request_async(super::super::elastos::bus::types::CapabilityRequest {
                resource: "x".repeat(MAX_PAYLOAD + 1),
                actions: vec!["read".into()],
                reason: String::new(),
            })
            .await;
        assert!(matches!(
            over,
            Err(super::super::V2BusError::Invalid(message)) if message == BUS_LIMIT
        ));
        let deep = port.call(Call::Invoke {
            resource: "localhost://Local/note.txt".into(),
            operation: "read".into(),
            grant: "handle".into(),
            body: nest(40),
        });
        assert!(matches!(
            deep,
            Some(Reply::Error {
                code: Code::Invalid,
                ref message,
            }) if message == BUS_LIMIT
        ));
        assert_eq!(sends.load(Ordering::Relaxed), 0);
        let accepted = Arc::new(AtomicUsize::new(0));
        let seen = accepted.clone();
        let live = Arc::new(WorkerPort::new(move |_| {
            seen.fetch_add(1, Ordering::Relaxed);
            true
        }));
        live.open();
        let waiter = Box::new(drop);
        assert!(matches!(live.submit(Call::Context {}, waiter), Ok(true)));
        assert_eq!(accepted.load(Ordering::Relaxed), 1);
    }
}
