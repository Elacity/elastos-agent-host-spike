//! The stub host's side of each imported interface.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::oneshot;
use wasmtime::component::{Accessor, FutureReader, HasSelf, StreamReader};

use crate::elastos::bus::{
    capabilities, clock, credentials, identity, providers, random, runtime, types, ui,
};
use crate::{objects, BusError, Credential, Grant, HostState};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|since| since.as_millis() as u64)
        .unwrap_or(0)
}

impl types::Host for HostState {}

impl runtime::Host for HostState {
    fn info(&mut self) -> runtime::RuntimeInfo {
        runtime::RuntimeInfo {
            abi: "elastos:bus@2.0.0".into(),
            runtime_version: "bus2-proof-stub".into(),
            capsule_cid: None,
        }
    }
}

impl identity::Host for HostState {
    fn context(&mut self) -> identity::IdentityContext {
        identity::IdentityContext {
            principal: None,
            capsule: "bus2-proof-guest".into(),
            session: "stub".into(),
            device: None,
        }
    }
}

impl clock::Host for HostState {
    fn now_ms(&mut self) -> u64 {
        now_ms()
    }
}

impl clock::HostWithStore<HostState> for HasSelf<HostState> {
    async fn sleep_until_ms(_accessor: &Accessor<HostState, Self>, deadline: u64) {
        let wait = deadline.saturating_sub(now_ms());
        match Duration::from_millis(wait) {
            // A deadline too far away to schedule is one that never comes.
            wait if wait > Duration::from_secs(24 * 60 * 60) => std::future::pending().await,
            wait => tokio::time::sleep(wait).await,
        }
    }
}

impl random::Host for HostState {
    fn fill(&mut self, len: u32) -> Vec<u8> {
        // Not a source of secrets: the proof needs no randomness.
        vec![0; len.min(4096) as usize]
    }
}

impl credentials::Host for HostState {
    fn presented(&mut self) -> Vec<Credential> {
        self.credentials.clone()
    }
}

impl capabilities::Host for HostState {}

impl capabilities::HostWithStore<HostState> for HasSelf<HostState> {
    async fn request(
        accessor: &Accessor<HostState, Self>,
        resource: String,
        actions: Vec<String>,
        _reason: String,
    ) -> Result<Grant, BusError> {
        accessor.with(|mut access| objects::request_grant(access.get(), resource, actions))
    }
}

impl providers::Host for HostState {}

impl providers::HostWithStore<HostState> for HasSelf<HostState> {
    async fn invoke(
        accessor: &Accessor<HostState, Self>,
        request: types::InvokeRequest,
        body: Option<StreamReader<u8>>,
    ) -> Result<
        (
            types::InvokeStatus,
            StreamReader<u8>,
            FutureReader<Result<(), BusError>>,
        ),
        BusError,
    > {
        let has_body = body.is_some();
        if let Some(mut body) = body {
            // Nothing here takes a body; close it so it is not left open.
            let _ = accessor.with(|mut access| body.close(&mut access));
        }
        let execute = request.operation == "execute";
        let (read, status) = if execute {
            let read = accessor
                .with(|mut access| objects::start_execute(access.get(), request, has_body))?;
            (read, "ok".to_string())
        } else {
            let read =
                accessor.with(|mut access| objects::start_read(access.get(), request, has_body))?;
            let status = objects::read_status(&read);
            (read, status)
        };
        let audit = read.audit.clone();
        let (done, result) = oneshot::channel();
        accessor
            .with(|mut access| {
                let stream =
                    StreamReader::new(&mut access, objects::ObjectStream::new(read, done))?;
                let trailer = FutureReader::new(&mut access, async move {
                    Ok::<_, wasmtime::Error>(result.await.unwrap_or_else(|_| {
                        Err(BusError::Internal(
                            "the provider ended without a result".into(),
                        ))
                    }))
                })?;
                Ok::<_, wasmtime::Error>((stream, trailer))
            })
            .map(|(stream, trailer)| {
                let status = types::InvokeStatus {
                    status,
                    audit: Some(audit),
                };
                (status, stream, trailer)
            })
            .map_err(|err| BusError::Internal(format!("could not open the read: {err}")))
    }
}

impl ui::Host for HostState {}

impl ui::HostWithStore<HostState> for HasSelf<HostState> {
    async fn present(
        accessor: &Accessor<HostState, Self>,
        document: Vec<ui::Block>,
    ) -> Result<(), BusError> {
        accessor.with(|mut access| {
            let state = access.get();
            if let Some(why) = state.refuse_next_present.take() {
                return Err(BusError::Invalid(why));
            }
            let frame = crate::ui::check_document(state, &document)?;
            state.frames.push(frame);
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::Digest;

    #[tokio::test]
    async fn ranged_invoke_status_reaches_the_guest() {
        let engine = crate::engine().unwrap();
        let mut state = HostState::default();
        let uri = "localhost://Users/self/range.bin";
        state.policy.push((uri.into(), vec!["read".into()]));
        state.objects.insert(
            uri.into(),
            objects::StubObject::new(b"0123456789abcdef".to_vec()),
        );
        let grant = objects::request_grant(&mut state, uri.into(), vec!["read".into()]).unwrap();
        let mut store = wasmtime::Store::new(&engine, state);
        store
            .run_concurrent(async move |accessor| {
                for (params, expected) in [
                    (
                        br#"{"offset":4,"length":3}"#.as_slice(),
                        format!(
                            "ok;revision={:x}",
                            sha2::Sha256::digest(b"0123456789abcdef")
                        ),
                    ),
                    (br#"{"max_bytes":16}"#.as_slice(), "ok".into()),
                ] {
                    let request = types::InvokeRequest {
                        resource: uri.into(),
                        operation: "read".into(),
                        grant: Some(grant.id.clone()),
                        params: params.to_vec(),
                    };
                    let (status, mut stream, mut trailer) =
                        <HasSelf<HostState> as providers::HostWithStore<HostState>>::invoke(
                            accessor, request, None,
                        )
                        .await
                        .unwrap();
                    accessor.with(|mut access| {
                        stream.close(&mut access).unwrap();
                        trailer.close(&mut access).unwrap();
                    });
                    assert_eq!(status.status, expected);
                }
                Ok::<_, wasmtime::Error>(())
            })
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn a_handoff_reply_keeps_the_revision_and_stores_nothing_yet() {
        let engine = crate::engine().unwrap();
        let mut state = HostState::default();
        let uri = "localhost://Users/self/range.bin";
        state.policy.push((uri.into(), vec!["read".into()]));
        state
            .policy
            .push((objects::PARSER_RESOURCE.into(), vec!["execute".into()]));
        state.objects.insert(
            uri.into(),
            objects::StubObject::new(b"0123456789abcdef".to_vec()),
        );
        let grant = objects::request_grant(&mut state, uri.into(), vec!["read".into()]).unwrap();
        let mut store = wasmtime::Store::new(&engine, state);
        store
            .run_concurrent(async move |accessor| {
                let revision = format!("{:x}", sha2::Sha256::digest(b"0123456789abcdef"));
                let request = types::InvokeRequest {
                    resource: uri.into(),
                    operation: "read".into(),
                    grant: Some(grant.id),
                    params: br#"{"offset":4,"length":3}"#.to_vec(),
                };
                let (status, mut stream, mut trailer) =
                    <HasSelf<HostState> as providers::HostWithStore<HostState>>::invoke(
                        accessor, request, None,
                    )
                    .await
                    .unwrap();
                let text = status.status;
                assert!(
                    text.starts_with(&format!("ok;revision={revision};handoff=")),
                    "{text}"
                );
                let id = text.split_once("handoff=").unwrap().1;
                assert_eq!(id.len(), 32);
                accessor.with(|mut access| {
                    assert!(
                        access.get().handoffs.is_empty(),
                        "the handoff is stored only after an ok trailer"
                    );
                });
                accessor.with(|mut access| {
                    stream.close(&mut access).unwrap();
                    trailer.close(&mut access).unwrap();
                });
                Ok::<_, wasmtime::Error>(())
            })
            .await
            .unwrap()
            .unwrap();
    }
}
