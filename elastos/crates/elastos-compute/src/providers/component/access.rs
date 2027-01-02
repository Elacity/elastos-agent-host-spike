//! `elastos:access/proof@0.1.0`: a running paid app asks Home for a signed
//! proof that its person still holds the item. Home answers over the same
//! bridge as every other call. The app names only its challenge: the item,
//! the person and the session are Home's own.
use super::*;

mod bindings {
    wasmtime::component::bindgen!({
        path: "../../wit/packages/access-0.1",
        inline: "package elastos:paid-host; world paid-app { import elastos:access/proof@0.1.0; }",
        world: "elastos:paid-host/paid-app",
    });
}
use bindings::elastos::access::proof;
pub(super) use proof::{AccessError, AccessProof};

/// The package that a manifest names only beside a paid item.
pub(super) const ACCESS_PIN: &str = elastos_common::ACCESS_WIT_PIN;

/// Only the linker of an app whose signed manifest names a paid item gets
/// this. Any other app that imports it does not start.
pub(super) fn add_to_linker(linker: &mut Linker<ComponentState>) -> wasmtime::Result<()> {
    proof::add_to_linker::<_, HasSelf<_>>(linker, |state| state)
}

impl ComponentState {
    pub(super) fn begin_access_check(
        &self,
        nonce: &[u8],
    ) -> std::result::Result<OpenBridge, AccessError> {
        use elastos_common::access_proof::{
            MAX_ACCESS_PROOF_NONCE_BYTES as MAX, MIN_ACCESS_PROOF_NONCE_BYTES as MIN,
        };
        if self.sealed {
            return Err(AccessError::Denied(SEALED_BRIDGE.into()));
        }
        if self.book_closed() {
            return Err(AccessError::Denied(BOOK_CLOSED.into()));
        }
        if !(MIN..=MAX).contains(&nonce.len()) || nonce.iter().all(|byte| *byte == 0) {
            return Err(AccessError::Invalid(format!(
                "the challenge must be {MIN} to {MAX} bytes and not all zero"
            )));
        }
        let request = serde_json::json!({"type": "access_proof", "nonce": nonce});
        let line = serde_json::json!({"id": 1, "request": request}).to_string();
        Ok(self.open_bridge(line))
    }

    /// Home's answer, once it is known to hold a whole proof.
    pub(super) fn access_answer(
        &self,
        raw: HostAnswer,
    ) -> std::result::Result<serde_json::Value, AccessError> {
        if self.book_closed() {
            return Err(AccessError::Denied(BOOK_CLOSED.into()));
        }
        let unusable = || AccessError::Unavailable("Home did not answer the check".into());
        let data = match bridge_response(raw) {
            Ok(RuntimeResponse::Ok { data: Some(data) }) => data,
            Ok(RuntimeResponse::Error { code, message }) => {
                return Err(match code.as_str() {
                    "access_denied" | "not_found" => AccessError::Denied(message),
                    "invalid" => AccessError::Invalid(message),
                    _ => AccessError::Unavailable(message),
                })
            }
            _ => return Err(unusable()),
        };
        match proof_of(data.clone()) {
            Some(_) => Ok(data),
            None => Err(unusable()),
        }
    }

    fn finish_access_check(
        &self,
        raw: HostAnswer,
    ) -> std::result::Result<AccessProof, AccessError> {
        let data = self.access_answer(raw)?;
        proof_of(data)
            .ok_or_else(|| AccessError::Unavailable("Home did not answer the check".into()))
    }
}

/// Home's answer: the signed fields, the signature over them, and the Unix
/// second of the ownership check.
pub(super) fn proof_of(mut data: serde_json::Value) -> Option<AccessProof> {
    let checked_at = data["checked_at"].as_u64()?;
    let signature = serde_json::from_value(data["signature"].take()).ok()?;
    let proof: elastos_common::AccessProof = serde_json::from_value(data["proof"].take()).ok()?;
    Some(AccessProof {
        item_id: proof.item_id,
        holder: proof.holder_did,
        block: proof.block,
        session: proof.session,
        nonce: proof.nonce,
        expires_at: proof.expires_at,
        checked_at,
        signer_did: proof.signer_did,
        signature,
    })
}

impl proof::Host for ComponentState {
    fn holder(&mut self) -> String {
        self.launch.holder.clone().unwrap_or_default()
    }
}
impl proof::HostWithStore<ComponentState> for HasSelf<ComponentState> {
    async fn check(
        accessor: &wasmtime::component::Accessor<ComponentState, Self>,
        nonce: Vec<u8>,
    ) -> std::result::Result<AccessProof, AccessError> {
        // In a worker, Home answers this like every other call.
        if let Some(port) = accessor.with(|mut access| access.get().port.clone()) {
            return port.access_proof(accessor, nonce).await;
        }
        let (opened, bucket, bridge) = accessor.with(|mut access| {
            let opened = charge_access(&mut access);
            let bucket = access.get().fuel_bucket.clone();
            (opened, bucket, access.get().begin_access_check(&nonce))
        });
        let _guard = arm_host_wait(opened, &bucket);
        let raw = match &bridge {
            // Home ends its check itself, or the app is stopped. A limit here
            // could only lock out a person whose slow check passed at launch.
            Ok(bridge) => await_v2_bridge(bridge, Duration::MAX).await,
            Err(_) => Err(String::new()),
        };
        accessor.with(|mut access| {
            release_access(&mut access);
            bridge.and_then(|_| access.get().finish_access_check(raw))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP: &[u8] = include_bytes!(
        "../../../../../tests/fixtures/components/bus-v2-paid/bus-v2-paid.component.wasm"
    );

    fn manifest() -> CapsuleManifest {
        serde_json::from_str(include_str!(
            "../../../../../tests/fixtures/components/bus-v2-paid/capsule.json"
        ))
        .unwrap()
    }

    /// The real paid app, started for a person, and whether it asked.
    async fn started(
        manifest: CapsuleManifest,
        answer: impl Fn() -> futures_answer::Answer + Send + Sync + 'static,
    ) -> (ComponentProvider, CapsuleHandle, Result<()>) {
        let provider = ComponentProvider::new();
        provider.set_bus_hostcall_async(Arc::new(move |line, _, _| {
            assert!(line.contains("\"type\":\"access_proof\""), "{line}");
            answer()
        }));
        let handle = provider
            .load_admitted(APP.to_vec(), manifest)
            .await
            .unwrap();
        provider
            .set_bridge_principal(&handle.id, Some("person:a".into()))
            .await;
        provider
            .set_launch_context(&handle.id, None, Some("did:key:home".into()), None, false)
            .await
            .unwrap();
        let start = provider.start(&handle).await;
        (provider, handle, start)
    }

    mod futures_answer {
        pub(super) type Answer =
            std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, String>> + Send>>;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn only_an_app_with_a_paid_item_is_linked_to_the_proof() {
        let refusal =
            r#"{"id":1,"response":{"type":"error","code":"access_denied","message":"not yours"}}"#;
        let answer = move || -> futures_answer::Answer { Box::pin(async { Ok(refusal.into()) }) };
        let provider = ComponentProvider::new();
        // An app that sells nothing cannot name the package, and the same
        // program without the name is refused by the interface it asks for.
        let mut free = manifest();
        free.access = None;
        assert!(provider
            .load_admitted(APP.to_vec(), free.clone())
            .await
            .is_err());
        for access in [None, manifest().access] {
            free.wit_interfaces.remove(ACCESS_PIN);
            free.access = access;
            let refused = provider.load_admitted(APP.to_vec(), free.clone()).await;
            let error = refused.unwrap_err().to_string();
            let expected = "component import elastos:access/proof@0.1.0 is not pinned";
            assert!(error.contains(expected), "{error}");
        }

        let (provider, handle, start) = started(manifest(), answer).await;
        start.unwrap();
        let frame = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(frame) = provider.read_v2_frame(Some("person:a"), &handle.id.0).await {
                    return frame;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(frame.nodes[0], Block::text("Locked: refused: not yours"));
        provider.stop(&handle).await.unwrap();
    }

    /// The same rule in the form of new projects: the package and the item, or
    /// no proof.
    #[tokio::test]
    async fn a_new_app_is_linked_to_the_proof_by_its_package() {
        let guest = include_str!("../../../../../tests/fixtures/components/v2-resident.wat")
            .replace("elastos:bus/", "elastos:core/")
            .replace("@2.0.0", "@0.1.0");
        let import = r#"(component (import "elastos:access/proof@0.1.0" (instance (export "holder" (func (result string)))))"#;
        let guest = wat::parse_str(guest.replacen("(component", import, 1)).unwrap();
        let mut new = manifest();
        let digest = super::super::tests::earlier_digest;
        new.wit_interfaces.remove(ACCESS_PIN);
        let provider = ComponentProvider::new();
        let refused = provider.load_checked(guest.clone(), new.clone(), false);
        let refused = refused.await.unwrap_err().to_string();
        let expected = "component import elastos:access/proof@0.1.0 is not pinned";
        assert!(refused.contains(expected), "{refused}");

        new.wit_interfaces
            .insert(ACCESS_PIN.into(), digest(ACCESS_PIN));
        let loaded = provider.load_checked(guest.clone(), new.clone(), false);
        let handle = loaded.await.unwrap();
        provider.start(&handle).await.unwrap();
        provider.stop(&handle).await.unwrap();

        new.access = None;
        assert!(provider.load_checked(guest, new, false).await.is_err());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stop_ends_an_open_check_and_no_proof_arrives() {
        let asked = Arc::new(tokio::sync::Notify::new());
        let seen = asked.clone();
        let (provider, handle, start) = started(manifest(), move || {
            seen.notify_one();
            Box::pin(std::future::pending())
        })
        .await;
        start.unwrap();
        tokio::time::timeout(Duration::from_secs(5), asked.notified())
            .await
            .unwrap();
        let began = Instant::now();
        provider.stop(&handle).await.unwrap();
        assert!(began.elapsed() < V2_HOST_DEADLINE);
        assert!(provider.instances.read().await.is_empty());
        let frame = provider.read_v2_frame(Some("person:a"), &handle.id.0).await;
        assert_eq!(frame, None);
    }

    #[test]
    fn a_check_is_refused_before_the_bridge_and_a_bad_answer_is_no_proof() {
        let mut state = ComponentState::new(None, "app".into(), None);
        for nonce in [vec![], vec![1; 15], vec![1; 65], vec![0; 32]] {
            let refusal = state.begin_access_check(&nonce).err().unwrap();
            assert!(matches!(refusal, AccessError::Invalid(_)), "{refusal:?}");
        }
        for size in [16, 64] {
            assert!(state.begin_access_check(&vec![1; size]).is_ok());
        }
        let ok = |data: serde_json::Value| {
            Ok(serde_json::json!({"id":1,"response":{"type":"ok","data":data}}).to_string())
        };
        for raw in [
            Err("timeout".into()),
            Ok("{".into()),
            ok(serde_json::Value::Null),
            ok(serde_json::json!({"checked_at": 1, "signature": [1], "proof": {}})),
        ] {
            let refusal = state.finish_access_check(raw).err().unwrap();
            assert!(
                matches!(refusal, AccessError::Unavailable(_)),
                "{refusal:?}"
            );
        }
        state.sealed = true;
        let refusal = state.begin_access_check(&[1; 32]).err().unwrap();
        assert!(matches!(refusal, AccessError::Denied(why) if why == SEALED_BRIDGE));
        state.sealed = false;
        state.stop_requested.store(true, Ordering::Release);
        let refusal = state.begin_access_check(&[1; 32]).err().unwrap();
        assert!(matches!(refusal, AccessError::Denied(why) if why == BOOK_CLOSED));
        let late = state.finish_access_check(Err("x".into())).err().unwrap();
        assert!(matches!(late, AccessError::Denied(why) if why == BOOK_CLOSED));
    }
}
