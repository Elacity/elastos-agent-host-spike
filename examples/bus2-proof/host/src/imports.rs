//! The stub host's side of each imported interface.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::oneshot;
use wasmtime::component::{Accessor, FutureReader, HasSelf, StreamReader};

use crate::elastos::bus2_proof::credentials;
use crate::elastos::core::{capabilities, clock, identity, providers, random, runtime, types};
use crate::elastos::modules::modules;
use crate::elastos::ui::ui;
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
            abi: "elastos:core@0.1.0".into(),
            runtime_version: "bus2-proof-stub".into(),
            capsule_cid: None,
        }
    }
}

impl identity::Host for HostState {
    fn context(&mut self) -> identity::IdentityContext {
        identity::IdentityContext {
            principal_did: None,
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
        let read =
            accessor.with(|mut access| objects::start_read(access.get(), request, has_body))?;
        let audit = read.audit.clone();
        let status = read
            .revision
            .as_ref()
            .map_or_else(|| "ok".into(), |rev| format!("ok;revision={rev}"));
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

impl modules::Host for HostState {
    fn inputs(&mut self) -> Result<modules::BundleInputs, BusError> {
        Err(BusError::Unavailable(
            "module loading is not enabled".into(),
        ))
    }
}

impl modules::HostWithStore<HostState> for HasSelf<HostState> {
    async fn instantiate(
        _accessor: &Accessor<HostState, Self>,
        _name: String,
        _module: Vec<u8>,
        _input: Vec<u8>,
    ) -> Result<Vec<u8>, BusError> {
        Err(BusError::Unavailable(
            "module loading is not enabled".into(),
        ))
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

    fn assert_modules_unavailable(err: &BusError) {
        match err {
            BusError::Unavailable(message) if message == "module loading is not enabled" => {}
            other => panic!("module loading must stay unavailable, got {other:?}"),
        }
    }

    /// The proof host refuses module loading. Either call returning success
    /// fails this test.
    #[tokio::test]
    async fn modules_inputs_and_instantiate_are_unavailable() {
        use crate::elastos::modules::modules::{Host, HostWithStore};

        let mut state = HostState::default();
        let inputs = state.inputs().expect_err("inputs stays unavailable");
        assert_modules_unavailable(&inputs);

        let engine = crate::engine().unwrap();
        let mut store = wasmtime::Store::new(&engine, HostState::default());
        let instantiate = store
            .run_concurrent(async |accessor| {
                <HasSelf<HostState> as HostWithStore<HostState>>::instantiate(
                    accessor,
                    "helper".into(),
                    b"module-bytes".to_vec(),
                    b"kit2-probe".to_vec(),
                )
                .await
            })
            .await
            .expect("the hostcall returns a bus result")
            .expect_err("instantiate stays unavailable");
        assert_modules_unavailable(&instantiate);
    }
}
