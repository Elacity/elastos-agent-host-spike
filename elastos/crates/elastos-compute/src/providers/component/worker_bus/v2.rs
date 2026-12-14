//! Only Home holds grants. The guest gets a handle scoped to this port.
use super::super::{
    elastos::bus::types::CapabilityRequest, v2::elastos::bus::types::Grant, V2BusError as Error,
    V2Result, V2_APPROVAL_DEADLINE,
};
use super::{Call, Code, Reply, WorkerPort};
use tokio::sync::oneshot;

pub(in super::super) struct PendingGrant {
    resource: String,
    actions: Vec<String>,
    rx: oneshot::Receiver<Reply>,
    deadline: tokio::time::Instant,
}

impl WorkerPort {
    /// Screen and stage the ask. A refusal here has not waited.
    pub(in super::super) fn begin_request(
        &self,
        request: CapabilityRequest,
    ) -> V2Result<PendingGrant> {
        let CapabilityRequest {
            resource,
            actions,
            reason,
        } = request;
        let [action] = actions.as_slice() else {
            return Err(Error::Invalid("expected exactly one action".into()));
        };
        let call = Call::Request {
            resource: resource.clone(),
            action: action.clone(),
            reason,
        };
        let deadline = tokio::time::Instant::now() + V2_APPROVAL_DEADLINE;
        let (tx, rx) = oneshot::channel();
        // Cancellation drops rx. The slot counts until its reply drains or Stop closes it.
        let deliver = Box::new(move |reply| {
            let _ = tx.send(reply);
        });
        match self.submit(call, deliver) {
            Err(message) => return Err(Error::Invalid(message.into())),
            Ok(false) => return Err(Error::Unavailable("worker port unavailable".into())),
            Ok(true) => {}
        }
        Ok(PendingGrant {
            resource,
            actions,
            rx,
            deadline,
        })
    }

    pub(in super::super) async fn await_request(&self, pending: PendingGrant) -> V2Result<Grant> {
        let PendingGrant {
            resource,
            actions,
            rx,
            deadline,
        } = pending;
        let unavailable = || Error::Unavailable("worker port unavailable".into());
        match tokio::time::timeout_at(deadline, rx)
            .await
            .map_err(|_| Error::Timeout("approval timed out".into()))?
            .map_err(|_| unavailable())?
        {
            Reply::Grant {
                handle,
                expires_at_ms,
            } => Ok(Grant {
                id: handle,
                resource,
                actions,
                expires_at_ms,
            }),
            Reply::Error { code, message } => Err(match code {
                Code::Denied => Error::Denied(message),
                Code::NotFound => Error::NotFound(message),
                Code::Invalid => Error::Invalid(message),
                Code::Unavailable => Error::Unavailable(message),
                Code::Timeout => Error::Timeout(message),
                Code::Conflict => Error::Conflict(message),
                Code::Internal => Error::Internal(message),
            }),
            _ => Err(Error::Internal("expected grant".into())),
        }
    }

    #[cfg(test)]
    pub(in super::super) async fn request_async(
        &self,
        request: CapabilityRequest,
    ) -> V2Result<Grant> {
        let pending = self.begin_request(request)?;
        self.await_request(pending).await
    }
}

#[tokio::test(start_paused = true)]
async fn cancelled_and_expired_approvals_drain_by_id() {
    let port = WorkerPort::new(|_| true);
    port.open();
    let ask = || {
        port.request_async(CapabilityRequest {
            resource: "localhost://Local/note.txt".into(),
            actions: vec!["read".into()],
            reason: String::new(),
        })
    };
    let start = |id| {
        let mut wait = Box::pin(ask());
        assert!(std::future::Future::poll(
            wait.as_mut(),
            &mut std::task::Context::from_waker(std::task::Waker::noop())
        )
        .is_pending());
        port.bind(id).unwrap();
        wait
    };
    let live = start(1);
    drop(start(2));
    drop(start(3));
    let expired = start(4);
    assert!(matches!(ask().await, Err(Error::Unavailable(_))));
    let grant = |id: &str| Reply::Grant {
        handle: id.into(),
        expires_at_ms: None,
    };
    port.complete(2, grant("cancelled")).unwrap();
    port.complete(1, grant("live")).unwrap();
    assert_eq!(live.await.unwrap().id, "live");
    let then = tokio::time::Instant::now();
    assert!(matches!(expired.await, Err(Error::Timeout(_))));
    assert_eq!(then.elapsed(), std::time::Duration::from_secs(30));
    let next = start(5);
    port.complete(4, grant("expired")).unwrap();
    port.close();
    assert!(matches!(next.await, Err(Error::Unavailable(_))));
}
