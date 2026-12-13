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
        // A send error consumes the session. Reject invalid guest input before taking the slot.
        call.validate()
            .map_err(|_| bus_error("invalid", "call exceeds Bus payload limits"))?;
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

#[cfg(test)]
mod tests {
    use super::super::elastos::bus::{
        capabilities::Host as _,
        providers::Host as _,
        types::{CapabilityRequest, InvokeRequest},
    };
    use super::*;
    use elastos_common::worker_load::bus::MAX_PAYLOAD;
    use std::sync::{Arc, Weak};

    fn worker_with_error(code: Code) -> ComponentState {
        let reply = Mutex::new(Some(Reply::Error {
            code,
            message: "from Home".into(),
        }));
        let port = Arc::new_cyclic(|weak: &Weak<WorkerPort>| {
            let weak = weak.clone();
            WorkerPort::new(move |_| {
                let reply = reply.lock().unwrap().take().expect("only one dispatch");
                weak.upgrade().unwrap().complete(reply).is_ok()
            })
        });
        port.open();
        let mut state = ComponentState::new(None, String::new(), None);
        state.port = Some(port);
        state
    }

    fn request(reason: String) -> CapabilityRequest {
        CapabilityRequest {
            resource: "offers".into(),
            actions: vec!["read".into()],
            reason,
        }
    }

    #[test]
    fn oversized_request_returns_invalid_before_dispatch() {
        let mut state = worker_with_error(Code::Denied);
        let result = state.request(request("x".repeat(MAX_PAYLOAD + 1))).unwrap();
        assert!(matches!(result, Err(BusError::Invalid(_))));
        let next = state.request(request("read offers".into())).unwrap();
        assert!(matches!(next, Err(BusError::Denied(_))));
    }

    #[test]
    fn deep_invoke_returns_invalid_before_dispatch() {
        let mut state = worker_with_error(Code::Denied);
        // The call, body object and scalar occupy three levels.
        let invoke = |arrays| InvokeRequest {
            resource: "offers".into(),
            operation: "read".into(),
            grant: Some("grant".into()),
            body: format!(r#"{{"x":{}0{}}}"#, "[".repeat(arrays), "]".repeat(arrays)).into_bytes(),
        };
        let result = state.invoke(invoke(30)).unwrap();
        assert!(matches!(result, Err(BusError::Invalid(_))));
        let next = state.invoke(invoke(29)).unwrap();
        assert!(matches!(next, Err(BusError::Denied(_))));
    }

    #[test]
    fn worker_call_translates_error_replies() {
        let error = |code| {
            worker_with_error(code)
                .request(request("read offers".into()))
                .unwrap()
                .unwrap_err()
        };
        assert!(matches!(error(Code::Denied), BusError::Denied(m) if m == "from Home"));
        assert!(matches!(error(Code::Invalid), BusError::Invalid(m) if m == "from Home"));
        assert!(matches!(error(Code::Conflict), BusError::Invalid(m) if m == "from Home"));
        assert!(matches!(error(Code::NotFound), BusError::NotFound(m) if m == "from Home"));
        assert!(matches!(error(Code::Unavailable), BusError::Unavailable(m) if m == "from Home"));
        assert!(matches!(error(Code::Timeout), BusError::Timeout(m) if m == "from Home"));
        assert!(matches!(error(Code::Internal), BusError::Internal(m) if m == "from Home"));
    }
}
