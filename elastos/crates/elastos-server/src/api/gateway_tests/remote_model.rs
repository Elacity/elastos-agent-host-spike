use super::home_system::{
    configured_discovery_network_profile_for_test, home_test_get_json, home_test_post_json,
    write_home_principal_object_json_for_authority,
};
use super::*;
use crate::api::gateway::gateway_model_service::{
    cancel_grant_runs, install_create_race_barrier, model_grant_id, remote_principal_id,
    CreateRacePoint, LooksWithoutLimit,
};
use crate::collaboration_contact_store::CollaborationContactStore;
use crate::collaboration_discovery::*;
use crate::collaboration_profile_authority::{
    signed_profile_document_for_test, VerifiedCollaborationProfileDocument,
};
use elastos_common::collaboration_protocol::*;
use elastos_model_contract::{model_input_hash, RuntimeAccessBinding, RuntimeCreateBinding};
use elastos_runtime::signature::{generate_keypair, SigningKey};
use tokio::io::{AsyncBufReadExt as _, BufReader};

pub(super) const NETWORK: &str = "remote-model";
const CARRIER_ALPN: &[u8] = b"elastos/carrier/1";
const REQUEST_ID: &str = "request-model-1";
const SEED_PRINCIPAL: &str = "seed-principal-a";
const OTHER_SEED_PRINCIPAL: &str = "seed-principal-b";
#[cfg(unix)]
const SHARE_ENDED: &str = "model_share_ended";

fn keys(value: &Value) -> BTreeSet<&str> {
    let object = value.as_object().unwrap();
    object.keys().map(String::as_str).collect()
}

fn provider_error(err: impl std::fmt::Display) -> ProviderError {
    ProviderError::Provider(err.to_string())
}

fn run_id_for(principal_id: &str, request_id: &str) -> String {
    run_id_for_capsule(principal_id, request_id, "assistant")
}

fn run_id_for_capsule(principal_id: &str, request_id: &str, capsule_id: &str) -> String {
    format!(
        "run:sha256:{}",
        hex::encode(Sha256::digest(format!(
            "{principal_id}:{capsule_id}:{request_id}"
        )))
    )
}

// Replies follow the provider contract (`capsules/model-provider/src/contract.rs`):
// a `RunView` carries `status` and, once settled, a `terminal` outcome; a
// `RunEventsPage` carries no status at all, only events with a `terminal` flag.
fn run_view(run_id: &str, status: &str, offer_id: &str) -> Value {
    let mut view = json!({
        "schema": "elastos.model.run-view/v1", "run_id": run_id, "offer_id": offer_id,
        "operation": "text.generate", "status": status, "sequence_cursor": 0 });
    if matches!(
        status,
        "completed" | "failed" | "cancelled" | "settlement_unknown"
    ) {
        let mut terminal = json!({ "status": status });
        if status == "completed" {
            terminal["output"] = json!({
                "schema": "elastos.model.output.text/v1",
                "text": "hello",
            });
        }
        view["terminal"] = terminal;
    }
    json!({ "status": "ok", "data": view })
}

fn events_page(run_id: &str, page: u32) -> Value {
    let event = |sequence: u64, kind: &str, text: &str, terminal: bool| {
        json!({ "schema": "elastos.model.run-event/v1", "sequence": sequence, "kind": kind,
            "data": { "schema": "elastos.model.output.text/v1", "text": text }, "terminal": terminal })
    };
    let events = match page {
        1 => vec![
            event(1, "delta", "hel", false),
            event(2, "delta", "lo", false),
        ],
        _ => vec![event(3, "output", "hello", true)],
    };
    json!({ "status": "ok", "data": {
        "schema": "elastos.model.run-events/v1", "run_id": run_id,
        "next_cursor": events.len(), "has_more": page == 1, "events": events } })
}

#[derive(Default)]
struct FakeModelProvider {
    calls: TokioMutex<Vec<Value>>,
    execution_revision: std::sync::Mutex<Option<String>>,
    run_owners: std::sync::Mutex<BTreeMap<String, String>>,
    run_offers: std::sync::Mutex<BTreeMap<String, String>>,
    event_pages: std::sync::Mutex<BTreeMap<String, u32>>,
    run_status: std::sync::Mutex<BTreeMap<String, String>>,
    /// Injected once onto the next `runs_get` or `runs_events` reply.
    next_error: std::sync::Mutex<Option<String>>,
    /// Overlay applied to the next `runs_create` reply `data` object.
    next_create_data: std::sync::Mutex<Option<Value>>,
    /// Extra top-level `run_id` that disagrees with `data.run_id`.
    next_create_alias_run_id: std::sync::Mutex<Option<String>>,
    next_create_status_error: std::sync::Mutex<Option<Value>>,
    /// While set, a cancel changes nothing: "refused" or "silent".
    ignores_cancel: std::sync::Mutex<Option<&'static str>>,
    /// The status after a cancel, when it is not "cancelled".
    answers_cancel: std::sync::Mutex<Option<&'static str>>,
}

#[async_trait::async_trait]
impl Provider for FakeModelProvider {
    fn name(&self) -> &'static str {
        "fake-model-provider"
    }
    fn schemes(&self) -> Vec<&'static str> {
        vec!["model"]
    }
    async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("raw only".into()))
    }
    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        self.calls.lock().await.push(request.clone());
        let op = request["op"].as_str().unwrap_or_default();
        let typed_fields = match op {
            "offers_list" => vec!["op"],
            "runs_create" => vec![
                "op",
                "offer_id",
                "operation",
                "input",
                "runtime_binding",
                "expected_execution_binding_hash",
            ],
            "runs_events" => vec!["op", "run_id", "after_sequence", "runtime_binding"],
            _ => vec!["op", "run_id", "runtime_binding"],
        };
        if keys(request) != typed_fields.into_iter().collect() {
            return Ok(json!({ "status": "error", "message": "fields differ from the contract" }));
        }
        if op == "offers_list" {
            let revision = self
                .execution_revision
                .lock()
                .unwrap()
                .clone()
                .unwrap_or_else(|| format!("sha256:{}", "a".repeat(64)));
            return Ok(json!({ "status": "ok", "data": { "offers": [
                { "id": "qwen-local", "title": "Qwen", "operation": "text.generate", "hosted": null },
                { "id": "model:openrouter", "title": "GPT", "operation": "text.generate",
                  "hosted": { "placement": "hosted", "backend_provider_label": "OpenRouter" } },
                // Hosted by its listing, though its id is not a hosted-instance id.
                { "id": "model:custom", "title": "Custom", "operation": "text.generate",
                  "hosted": { "placement": "hosted", "backend_provider_label": "OpenRouter" } },
            ], "offer_revisions": {"qwen-local": revision, "model:openrouter": revision,
                "model:custom": revision} } }));
        }
        if op == "runs_create" {
            let revision = self
                .execution_revision
                .lock()
                .unwrap()
                .clone()
                .unwrap_or_else(|| format!("sha256:{}", "a".repeat(64)));
            if request["expected_execution_binding_hash"].as_str() != Some(revision.as_str()) {
                return Ok(
                    json!({"status":"error", "code":"selection_unavailable", "message":"model offer revision changed"}),
                );
            }
            if let Some(error) = self.next_create_status_error.lock().unwrap().take() {
                return Ok(error);
            }
            let binding: RuntimeCreateBinding =
                serde_json::from_value(request["runtime_binding"].clone())
                    .map_err(provider_error)?;
            let offer_id = request["offer_id"].as_str().unwrap_or_default();
            let operation = request["operation"].as_str().unwrap_or_default();
            binding
                .validate(offer_id, operation, &request["input"])
                .map_err(provider_error)?;
            let run_id = run_id_for_capsule(
                &binding.principal_id,
                &binding.request_id,
                &binding.capsule_id,
            );
            self.run_owners
                .lock()
                .unwrap()
                .insert(run_id.clone(), binding.principal_id);
            self.run_status
                .lock()
                .unwrap()
                .insert(run_id.clone(), "running".to_string());
            self.run_offers
                .lock()
                .unwrap()
                .insert(run_id.clone(), offer_id.to_string());
            let mut reply = run_view(&run_id, "running", offer_id);
            if let Some(overlay) = self.next_create_data.lock().unwrap().take() {
                if let Some(data) = reply.get_mut("data").and_then(Value::as_object_mut) {
                    if let Some(object) = overlay.as_object() {
                        for (key, value) in object {
                            data.insert(key.clone(), value.clone());
                        }
                    }
                }
            }
            if let Some(alias) = self.next_create_alias_run_id.lock().unwrap().take() {
                reply["run_id"] = json!(alias);
            }
            return Ok(reply);
        }
        let binding: RuntimeAccessBinding =
            serde_json::from_value(request["runtime_binding"].clone()).map_err(provider_error)?;
        let run_id = request["run_id"].as_str().unwrap_or_default();
        binding.validate(run_id).map_err(provider_error)?;
        if matches!(op, "runs_get" | "runs_events") {
            if let Some(code) = self.next_error.lock().unwrap().take() {
                return Ok(json!({ "status": "error", "code": code, "message": code }));
            }
        }
        if !self.run_owners.lock().unwrap().contains_key(run_id) {
            return Ok(json!({
                "status": "error",
                "code": "run_not_found",
                "message": "model run is not available for the current caller",
            }));
        }
        if self.run_owners.lock().unwrap().get(run_id) != Some(&binding.principal_id) {
            return Ok(
                json!({ "status": "error", "code": "denied", "message": "run owner mismatch" }),
            );
        }
        let offer_id = self
            .run_offers
            .lock()
            .unwrap()
            .get(run_id)
            .cloned()
            .unwrap();
        Ok(match op {
            "runs_get" => {
                let status = self
                    .run_status
                    .lock()
                    .unwrap()
                    .get(&binding.run_id)
                    .cloned()
                    .unwrap_or_else(|| "running".to_string());
                run_view(&binding.run_id, &status, &offer_id)
            }
            "runs_cancel" => {
                let ignores = *self.ignores_cancel.lock().unwrap();
                match ignores {
                    Some("refused") => {
                        return Ok(json!({ "status": "error", "code": "internal_error",
                            "message": "the run goes on" }))
                    }
                    Some(_) => std::future::pending::<()>().await,
                    None => {}
                }
                let status = self.answers_cancel.lock().unwrap().unwrap_or("cancelled");
                self.run_status
                    .lock()
                    .unwrap()
                    .insert(binding.run_id.clone(), status.to_string());
                run_view(&binding.run_id, status, &offer_id)
            }
            _ => {
                let mut pages = self.event_pages.lock().unwrap();
                let page = pages.entry(binding.run_id.clone()).or_insert(0);
                *page += 1;
                let page = *page;
                drop(pages);
                if page > 1 {
                    self.run_status
                        .lock()
                        .unwrap()
                        .insert(binding.run_id.clone(), "completed".to_string());
                }
                events_page(&binding.run_id, page)
            }
        })
    }
}

fn signed_message(
    key: &SigningKey,
    sender_profile_did: &str,
    conversation_id: &str,
    recipient: CollaborationRecipient,
    payload_type: &str,
    payload: Value,
    validity: std::ops::Range<u64>,
) -> Vec<u8> {
    let message = CollaborationMessage {
        schema: COLLABORATION_MESSAGE_SCHEMA_V1.to_string(),
        network_id: NETWORK.to_string(),
        conversation_id: conversation_id.to_string(),
        message_id: crate::collaboration_core::random_hex_128().unwrap(),
        nonce: crate::collaboration_core::random_hex_128().unwrap(),
        created_at: validity.start,
        expires_at: validity.end,
        sender_profile_did: sender_profile_did.to_string(),
        sender_service: COLLABORATION_DISCOVERY_SERVICE.to_string(),
        recipient,
        payload_type: payload_type.to_string(),
        payload,
    };
    let (signature, signer_did) = crate::crypto::domain_separated_sign(
        key,
        COLLABORATION_MESSAGE_SIGNATURE_DOMAIN_V1,
        &canonical_collaboration_message_bytes(&message).unwrap(),
    );
    canonical_signed_collaboration_message_bytes(&SignedCollaborationMessage {
        payload: message,
        signature,
        signer_did,
    })
    .unwrap()
}

pub(super) fn accept_seed_contact(
    store: &CollaborationContactStore,
    owner_key: &SigningKey,
    owner_profile: &VerifiedCollaborationProfileDocument,
    seed_key: &SigningKey,
    seed_did: &str,
) {
    let now = now_ts().saturating_sub(3);
    accept_contact(store, owner_key, owner_profile, (seed_key, seed_did), now);
    let contacts = store.snapshot().unwrap();
    let contact = &contacts.contacts()[0];
    assert_eq!(contact.remote_presence_device_did(), seed_did);
}

/// `now` is another second for each contact: the owner's Home is announced anew.
fn accept_contact(
    store: &CollaborationContactStore,
    owner_key: &SigningKey,
    owner_profile: &VerifiedCollaborationProfileDocument,
    (seed_key, seed_did): (&SigningKey, &str),
    now: u64,
) {
    let owner_profile_did = owner_profile.document().profile_did.clone();
    let (seed_profile_key, _) = generate_keypair();
    let seed_profile = signed_profile_document_for_test(
        &seed_profile_key,
        "Seed",
        None,
        1,
        None,
        now,
        vec![seed_did.to_string()],
    )
    .unwrap();
    let advertisement = signed_message(
        owner_key,
        &owner_profile_did,
        COLLABORATION_DISCOVERY_DIRECTORY_ID,
        CollaborationRecipient {
            kind: CollaborationRecipientKind::Conversation,
            id: COLLABORATION_DISCOVERY_DIRECTORY_ID.to_string(),
        },
        COLLABORATION_DISCOVERY_ADVERTISEMENT_PAYLOAD_TYPE,
        serde_json::to_value(CollaborationDiscoveryAdvertisementPayload {
            signed_profile: owner_profile.signed_envelope().clone(),
        })
        .unwrap(),
        now..now + COLLABORATION_DISCOVERY_ADVERTISEMENT_TTL_SECS,
    );
    store
        .store_local_advertisement(&advertisement, now)
        .unwrap();
    let request = signed_message(
        seed_key,
        &seed_profile.document().profile_did,
        COLLABORATION_DISCOVERY_CONTACT_ID,
        CollaborationRecipient {
            kind: CollaborationRecipientKind::Profile,
            id: owner_profile_did.clone(),
        },
        COLLABORATION_DISCOVERY_CONTACT_REQUEST_PAYLOAD_TYPE,
        serde_json::to_value(CollaborationContactRequestPayload {
            advertisement_envelope_sha256: collaboration_message_envelope_sha256(&advertisement),
            signed_profile: seed_profile.signed_envelope().clone(),
        })
        .unwrap(),
        now + 1..now + 1 + COLLABORATION_DISCOVERY_CONTACT_REQUEST_TTL_SECS,
    );
    store
        .record_incoming_contact_request(&request, now + 1)
        .unwrap();
    let envelope: SignedCollaborationMessage = serde_json::from_slice(&request).unwrap();
    let payload = CollaborationContactDecisionReceipt {
        schema: COLLABORATION_CONTACT_DECISION_RECEIPT_SCHEMA_V1.to_string(),
        network_id: NETWORK.to_string(),
        request_envelope_sha256: collaboration_message_envelope_sha256(&request),
        conversation_id: COLLABORATION_DISCOVERY_CONTACT_ID.to_string(),
        requester_profile_did: seed_profile.document().profile_did.clone(),
        requester_endpoint_did: envelope.signer_did,
        request_message_id: envelope.payload.message_id,
        request_message_nonce: envelope.payload.nonce,
        recipient_profile_did: owner_profile_did,
        recipient_endpoint_did: crate::crypto::encode_signing_key_did(owner_key),
        decision: CollaborationContactDecision::Accepted,
        decided_at: now + 2,
    };
    let (signature, signer_did) = crate::crypto::domain_separated_sign(
        owner_key,
        COLLABORATION_CONTACT_DECISION_RECEIPT_SIGNATURE_DOMAIN_V1,
        &serde_json::to_vec(&serde_json::to_value(&payload).unwrap()).unwrap(),
    );
    let receipt = canonical_signed_collaboration_contact_decision_receipt_bytes(
        &SignedCollaborationContactDecisionReceipt {
            payload,
            signature,
            signer_did,
        },
    )
    .unwrap();
    store
        .record_contact_decision_receipt(&receipt, now + 2)
        .unwrap();
}

async fn direct_addr(endpoint: &iroh::Endpoint) -> iroh::EndpointAddr {
    use iroh::Watcher as _;
    let mut watcher = endpoint.watch_addr();
    loop {
        let addr = watcher.get();
        let is_ip = |a: &iroh::TransportAddr| matches!(a, iroh::TransportAddr::Ip(_));
        if addr.addrs.iter().any(is_ip) {
            return addr;
        }
        watcher.updated().await.unwrap();
    }
}

struct TwoRuntimes {
    owner: tempfile::TempDir,
    seed: tempfile::TempDir,
    authority: TestPasskeyAuthority,
    provider: Arc<FakeModelProvider>,
    registry: Arc<ProviderRegistry>,
    /// The seed's own registry with a Carrier invoker: the real consumer path.
    seed_registry: Arc<ProviderRegistry>,
    owner_service: crate::carrier::CarrierRuntimeService,
    owner_addr: iroh::EndpointAddr,
    seed_node: crate::carrier::CarrierNode,
    seed_did: String,
    grant_id: String,
    /// The tests about the time limit of a look at Home's records set it.
    no_limit: std::cell::Cell<Option<LooksWithoutLimit>>,
}

impl TwoRuntimes {
    /// Whether a look at Home's records may run out of time, as it can for a person.
    fn limit_looks(&self, limited: bool) {
        self.no_limit.set((!limited).then(LooksWithoutLimit::begin));
    }

    async fn start() -> Self {
        let owner = tempfile::tempdir().unwrap();
        let seed = tempfile::tempdir().unwrap();
        let authority = passkey_authority_with_profile(owner.path(), "Mac");
        let (owner_key, owner_did) = elastos_identity::load_or_create_did(owner.path()).unwrap();
        let (seed_key, seed_did) = elastos_identity::load_or_create_did(seed.path()).unwrap();
        let (trusted_key, _) = generate_keypair();
        let network = configured_discovery_network_profile_for_test(&trusted_key, NETWORK);
        let owner_profile = load_profile_for_authority(owner.path(), &authority);
        let store = CollaborationContactStore::new(
            owner.path(),
            &authority.principal_id,
            &crate::auth::principal_localhost_root(&authority.principal_id),
            network.clone(),
            &owner_profile,
            &owner_did,
        )
        .unwrap();
        accept_seed_contact(&store, &owner_key, &owner_profile, &seed_key, &seed_did);
        let provider = Arc::new(FakeModelProvider::default());
        let registry = Arc::new(ProviderRegistry::new());
        registry
            .register_sub_provider("model", provider.clone())
            .await
            .unwrap();
        let owner_node = crate::carrier::start_isolated_carrier_node_with_registry(
            &owner_key,
            &owner_did,
            owner.path().to_path_buf(),
            Some(Arc::downgrade(&registry)),
        )
        .await
        .unwrap();
        let owner_service = crate::carrier::CarrierRuntimeService::new(owner_node);
        owner_service.configure_browser_exit_network(network).await;
        let owner_addr = direct_addr(&owner_service.endpoint().unwrap()).await;
        let seed_node = crate::carrier::start_isolated_carrier_node_with_registry(
            &seed_key,
            &seed_did,
            seed.path().to_path_buf(),
            None,
        )
        .await
        .unwrap();
        let seed_registry = Arc::new(ProviderRegistry::new());
        seed_registry
            .set_carrier_invoker(Arc::new(
                crate::carrier::CarrierProviderInvoker::with_carrier_endpoint_and_registry(
                    seed_node.endpoint.clone(),
                    Arc::downgrade(&seed_registry),
                ),
            ))
            .await;
        let fixture = Self {
            owner,
            seed,
            authority,
            provider,
            registry,
            seed_registry,
            owner_service,
            owner_addr,
            seed_node,
            seed_did,
            grant_id: model_grant_id(REQUEST_ID),
            no_limit: Some(LooksWithoutLimit::begin()).into(),
        };
        write_home_principal_object_json_for_authority(
            fixture.owner.path(),
            &fixture.authority,
            "services-state.json",
            json!({
                "schema": "elastos.services.state/v1",
                "principal_id": fixture.authority.principal_id,
                "localhost_root": fixture.localhost_root(),
                "updated_at": now_ts(),
                "local_offer_ids": ["local:provider:model"],
            }),
        );
        fixture.write_request_record("approved");
        fixture
    }

    fn localhost_root(&self) -> String {
        crate::auth::principal_localhost_root(&self.authority.principal_id)
    }

    /// The context launch verification builds: the stored principal root
    /// resolved the way `require_home_launch_token_value_from_expected_did`
    /// resolves it, never the fixture's `for_test` root.
    fn resolved_context(
        &self,
        principal_id: &str,
        session_id: &str,
        proof_binding_id: Option<String>,
        grant_id: &str,
    ) -> HomeLaunchTokenContext {
        let data_dir = self.owner.path();
        let root = crate::auth::ResolvedPrincipalRoot::resolve(
            data_dir,
            &crate::api::gateway::gateway_home_token::home_launch_auth_data_dir(data_dir),
            principal_id,
        )
        .expect("fixture principal has a stored root");
        HomeLaunchTokenContext::resolved(
            root,
            session_id.to_string(),
            proof_binding_id,
            grant_id.to_string(),
        )
    }

    fn owner_context(&self) -> HomeLaunchTokenContext {
        self.resolved_context(
            &self.authority.principal_id,
            &self.authority.session_id,
            Some(self.authority.proof_binding_id.clone()),
            &self.authority.grant_id,
        )
    }

    fn write_request_record(&self, status: &str) {
        self.write_request_record_with_expiry(status, now_ts() + 3600);
    }

    fn write_request_record_with_expiry(&self, status: &str, expires_at: u64) {
        self.write_request_record_with_expiry_and_offers(status, expires_at, &["qwen-local"]);
    }

    fn write_request_record_with_expiry_and_offers(
        &self,
        status: &str,
        expires_at: u64,
        approved_offer_ids: &[&str],
    ) {
        let now = now_ts();
        let approved_offer_revision = if approved_offer_ids.is_empty() {
            String::new()
        } else {
            format!("sha256:{}", "a".repeat(64))
        };
        write_home_principal_object_json_for_authority(
            self.owner.path(),
            &self.authority,
            "services-requests.json",
            json!({
                "schema": "elastos.services.requests/v1",
                "principal_id": self.authority.principal_id,
                "localhost_root": self.localhost_root(),
                "updated_at": now,
                "requests": { REQUEST_ID: {
                    "request_id": REQUEST_ID,
                    "offer_id": "local:provider:model",
                    "service_uri": "elastos://peer/model",
                    "service_kind": "remote_model",
                    "service_display_name": "Mac model",
                    "requester_peer_id": self.seed_node.endpoint.id().to_string(),
                    "requester_did": self.seed_did,
                    "requester_principal_id": SEED_PRINCIPAL,
                    "requester_display_name": "Seed",
                    "created_at": now,
                    "updated_at": now,
                    "status": status,
                    "authenticated_request": true,
                    "grant_expires_at": expires_at,
                    "approved_offer_ids": approved_offer_ids,
                    "approved_offer_revision": approved_offer_revision,
                } },
            }),
        );
    }

    fn remote(&self, principal_id: &str, capsule_id: &str) -> Value {
        json!({ "grant_id": self.grant_id, "principal_id": principal_id, "capsule_id": capsule_id })
    }

    fn remote_principal(&self) -> String {
        remote_principal_id(&self.seed_did, SEED_PRINCIPAL)
    }

    async fn call(&self, operation: &str, request: Value) -> Value {
        self.call_from(&self.seed_node.endpoint, operation, request)
            .await
    }

    async fn call_from(&self, from: &iroh::Endpoint, operation: &str, request: Value) -> Value {
        let conn = from
            .connect(self.owner_addr.clone(), CARRIER_ALPN)
            .await
            .unwrap();
        let (mut send, recv) = conn.open_bi().await.unwrap();
        let mut bytes = serde_json::to_vec(&json!({
            "op": "provider_invoke", "source": "model-consumer", "target": "model",
            "operation": operation, "transfer": "json", "range": null, "progress": null,
            "request": request,
        }))
        .unwrap();
        bytes.push(b'\n');
        send.write_all(&bytes).await.unwrap();
        send.finish().unwrap();
        let mut line = String::new();
        let mut reader = BufReader::new(recv);
        tokio::time::timeout(Duration::from_secs(10), reader.read_line(&mut line))
            .await
            .expect("owner Runtime answered within the Carrier deadline")
            .unwrap();
        serde_json::from_str(line.trim()).unwrap()
    }

    async fn create_run(&self, request_id: &str, offer_id: &str) -> Value {
        self.create_run_as(
            request_id,
            offer_id,
            "assistant",
            json!({ "prompt": "hello" }),
        )
        .await
    }

    async fn create_run_as(
        &self,
        request_id: &str,
        offer_id: &str,
        capsule_id: &str,
        input: Value,
    ) -> Value {
        self.call(
            "runs_create",
            json!({
                "op": "runs_create", "offer_id": offer_id, "operation": "text.generate",
                "input": input, "request_id": request_id,
                "remote_model": self.remote(SEED_PRINCIPAL, capsule_id),
                "_runtime_invocation": { "schema": "elastos.provider.invocation/v1" },
            }),
        )
        .await
    }

    async fn run_events(&self, run_id: &str, after_sequence: u64) -> Value {
        self.call(
            "runs_events",
            json!({
                "op": "runs_events", "run_id": run_id, "after_sequence": after_sequence,
                "request_id": format!("events:{after_sequence}"),
                "remote_model": self.remote(SEED_PRINCIPAL, "assistant"),
            }),
        )
        .await
    }

    async fn run_operation(&self, op: &str, run_id: &str, principal_id: &str) -> Value {
        self.call(
            op,
            json!({
                "op": op, "run_id": run_id, "request_id": format!("{op}:{principal_id}"),
                "remote_model": self.remote(principal_id, "assistant"),
            }),
        )
        .await
    }

    fn run_record(&self, run_id: &str) -> Value {
        let path = self.owner.path().join("services-model-runs.json");
        let index: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(index["schema"], "elastos.services.model-runs/v1");
        index["runs"][run_id].clone()
    }

    /// Home stops the program by itself, a moment later, and writes it down.
    #[cfg(unix)]
    async fn until_cancelled(&self, run_id: &str) {
        let ended = async {
            while self.run_record(run_id)["terminal_at"].is_null() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        let ended = tokio::time::timeout(Duration::from_secs(60), ended).await;
        assert!(ended.is_ok(), "Home left the run at the program");
        let status = self.provider.run_status.lock().unwrap()[run_id].clone();
        assert_eq!(status, "cancelled");
    }

    async fn provider_ops(&self) -> Vec<String> {
        let calls = self.provider.calls.lock().await;
        let op = |call: &Value| call["op"].as_str().unwrap_or_default().to_string();
        calls.iter().map(op).collect()
    }

    async fn last_provider_call(&self) -> Value {
        self.provider.calls.lock().await.last().cloned().unwrap()
    }

    async fn create_count(&self) -> usize {
        self.provider_ops()
            .await
            .iter()
            .filter(|op| *op == "runs_create")
            .count()
    }

    async fn revoke_grant(&self) -> anyhow::Result<Vec<String>> {
        self.write_request_record("denied");
        cancel_grant_runs(self.registry.clone(), self.owner.path(), &self.grant_id).await
    }

    async fn shutdown(mut self) {
        self.owner_service.shutdown().await.unwrap();
        self.seed_node.shutdown().await;
    }
}

#[cfg(unix)]
#[tokio::test]
async fn offers_list_over_carrier_shares_only_local_offers() {
    let fx = TwoRuntimes::start().await;
    let list = |capsule: &str| json!({ "op": "offers_list", "remote_model": fx.remote(SEED_PRINCIPAL, capsule) });
    let listed = fx.call("offers_list", list("assistant")).await;
    assert_eq!(listed["ok"], true, "{listed}");
    let offers = &listed["result"]["data"]["offers"];
    assert_eq!(offers.as_array().unwrap().len(), 1, "{listed}");
    assert_eq!(offers[0]["id"], "qwen-local");
    assert!(!listed.to_string().contains("model:openrouter"), "{listed}");
    let foreign = fx.call("offers_list", list("browser")).await;
    assert_eq!(foreign["ok"], false);
    assert_eq!(foreign["code"], "denied");
    assert_eq!(fx.provider_ops().await, vec!["offers_list"]);
    fx.shutdown().await;
}

/// A contact's prompt may be long. A request that long from anybody else is
/// refused before Home has read all of it.
#[cfg(unix)]
#[tokio::test]
async fn only_a_contact_may_send_a_long_model_request() {
    let fx = TwoRuntimes::start().await;
    let stranger = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .bind()
        .await
        .unwrap();
    let create = |id: &str, prompt: usize| {
        json!({
            "op": "runs_create", "offer_id": "qwen-local", "operation": "text.generate",
            "input": { "prompt": "a".repeat(prompt) }, "request_id": id,
            "remote_model": fx.remote(SEED_PRINCIPAL, "assistant"),
            "_runtime_invocation": { "schema": "elastos.provider.invocation/v1" },
        })
    };
    let long = 100 * 1024;
    let created = fx.call("runs_create", create("long:1", long)).await;
    assert_eq!(created["ok"], true, "{created}");
    assert_eq!(fx.create_count().await, 1);
    for (prompt, code) in [(8, "denied"), (long, "unauthorized_provider_peer")] {
        let request = create("long:2", prompt);
        let refused = fx.call_from(&stranger, "runs_create", request).await;
        assert_eq!(refused["code"], code, "{refused}");
    }
    // A locked Home cannot say who its contacts are, and says that.
    #[cfg(feature = "passphrase-unlock")]
    {
        crate::HomeKeyVault::unlock_for_test(fx.owner.path()).unwrap();
        crate::HomeKeyVault::lock(fx.owner.path());
        let refused = fx.call("runs_create", create("long:3", long)).await;
        assert_eq!(refused["code"], "provider_failure", "{refused}");
    }
    assert_eq!(fx.create_count().await, 1);
    stranger.close().await;
    fx.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn older_generic_grant_and_newly_shared_hosted_offer_cannot_expand_access() {
    use crate::api::model_provider_config::{HostedAiProvider, HostedOfferSave};
    let fx = TwoRuntimes::start().await;
    // An older owner request has no approved-offer snapshot, even if local
    // sharing is currently on. It cannot start new work.
    fx.write_request_record_with_expiry_and_offers("approved", now_ts() + 3600, &[]);
    let legacy = fx
        .call(
            "offers_list",
            json!({"op":"offers_list", "remote_model":fx.remote(SEED_PRINCIPAL, "assistant")}),
        )
        .await;
    assert_eq!(legacy["code"], "denied", "{legacy}");
    let local = fx.create_run("legacy-local", "qwen-local").await;
    assert_eq!(local["code"], "denied", "{local}");
    assert!(fx.provider_ops().await.is_empty());

    // A newer grant approved only the local offer. Sharing a hosted offer
    // afterwards leaves the signed scope unchanged.
    fx.write_request_record("approved");
    let id = "model:openrouter";
    crate::api::model_provider_config::save_hosted_offer(
        fx.owner.path(),
        None,
        HostedOfferSave {
            provider: HostedAiProvider::OpenRouter,
            api_key: "fixture-key",
            model: "fixture/model",
            expected_response_model: None,
            privacy: None,
            name: "Hosted fixture",
            instance_id: Some(id),
        },
    )
    .await
    .unwrap();
    crate::api::model_provider_config::set_hosted_offer_share(
        fx.owner.path(),
        id,
        true,
        Some(HostedAiProvider::OpenRouter.share_terms_ack()),
    )
    .unwrap();
    let listed = fx
        .call(
            "offers_list",
            json!({"op":"offers_list", "remote_model":fx.remote(SEED_PRINCIPAL, "assistant")}),
        )
        .await;
    assert_eq!(listed["ok"], true, "{listed}");
    assert_eq!(
        listed["result"]["data"]["offers"].as_array().unwrap().len(),
        1
    );
    assert_eq!(listed["result"]["data"]["offers"][0]["id"], "qwen-local");
    let hosted = fx.create_run("newly-shared-hosted", id).await;
    assert_eq!(hosted["code"], "offer_unavailable", "{hosted}");
    assert_eq!(fx.create_count().await, 0);
    fx.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn replacing_local_model_under_the_same_id_requires_a_new_grant() {
    let fx = TwoRuntimes::start().await;
    *fx.provider.execution_revision.lock().unwrap() = Some(format!("sha256:{}", "b".repeat(64)));
    let listed = fx
        .call(
            "offers_list",
            json!({"op":"offers_list", "remote_model":fx.remote(SEED_PRINCIPAL, "assistant")}),
        )
        .await;
    assert_eq!(listed["ok"], true, "{listed}");
    assert!(listed["result"]["data"]["offers"]
        .as_array()
        .unwrap()
        .is_empty());
    let refused = fx.create_run("changed-local-model", "qwen-local").await;
    assert_eq!(refused["code"], "offer_unavailable", "{refused}");
    assert!(fx.provider.run_owners.lock().unwrap().is_empty());
    fx.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn marketplace_remote_discovery_requires_grant_and_has_no_run_authority() {
    let fx = TwoRuntimes::start().await;
    let listed = fx
        .call(
            "offers_list",
            json!({"op":"offers_list", "remote_model":fx.remote(SEED_PRINCIPAL, "marketplace")}),
        )
        .await;
    assert_eq!(listed["ok"], true, "{listed}");
    assert_eq!(listed["result"]["data"]["offers"][0]["id"], "qwen-local");
    let wrong = fx.call("offers_list", json!({"op":"offers_list", "remote_model":fx.remote("unapproved-principal", "marketplace")})).await;
    assert_eq!(wrong["ok"], false, "{wrong}");
    for operation in ["runs_create", "runs_get", "runs_events", "runs_cancel"] {
        let denied = fx
            .call(
                operation,
                json!({"op":operation, "remote_model":fx.remote(SEED_PRINCIPAL, "marketplace")}),
            )
            .await;
        assert_eq!(denied["ok"], false, "{operation}: {denied}");
    }
    assert_eq!(fx.provider_ops().await, vec!["offers_list"]);
    fx.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn runs_create_rebinds_the_request_to_the_remote_principal() {
    let fx = TwoRuntimes::start().await;
    let created = fx.create_run("seed-req-1", "qwen-local").await;
    assert_eq!(created["ok"], true, "{created}");
    let expected_principal = fx.remote_principal();
    let run_id = run_id_for(&expected_principal, "seed-req-1");
    assert_eq!(created["result"]["data"]["run_id"], run_id);
    let native = fx.last_provider_call().await;
    assert_eq!(
        keys(&native),
        BTreeSet::from([
            "expected_execution_binding_hash",
            "input",
            "offer_id",
            "op",
            "operation",
            "runtime_binding"
        ])
    );
    assert_eq!(
        native["runtime_binding"]["principal_id"],
        expected_principal
    );
    assert_eq!(native["runtime_binding"]["capsule_id"], "assistant");
    assert_eq!(native["runtime_binding"]["session_id"], fx.grant_id);
    assert_eq!(native["runtime_binding"]["grant_id"], fx.grant_id);
    assert_eq!(native["runtime_binding"]["request_id"], "seed-req-1");
    let record = fx.run_record(&run_id);
    assert_eq!(record["source_endpoint_did"], fx.seed_did);
    assert_eq!(record["requester_principal_id"], SEED_PRINCIPAL);
    assert_eq!(record["remote_principal_id"], expected_principal);
    assert_eq!(record["grant_id"], fx.grant_id);
    assert_eq!(record["offer_id"], "qwen-local");
    assert!(record["terminal_at"].is_null(), "{record}");

    let hosted = fx.create_run("seed-req-hosted", "model:openrouter").await;
    assert_eq!(hosted["ok"], false, "{hosted}");
    assert_eq!(hosted["code"], "offer_unavailable");
    assert_eq!(
        fx.provider_ops().await,
        vec!["offers_list", "runs_create", "offers_list"],
        "a hosted offer never reaches runs_create"
    );
    fx.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn run_lifecycle_stays_with_the_creating_principal_through_denial_and_revoke() {
    let fx = TwoRuntimes::start().await;
    let created = fx.create_run("seed-req-1", "qwen-local").await;
    assert_eq!(created["ok"], true, "{created}");
    let run_id = run_id_for(&fx.remote_principal(), "seed-req-1");
    assert_eq!(created["result"]["data"]["run_id"], run_id);
    let ops_before = fx.provider_ops().await;

    let other = fx
        .run_operation("runs_get", &run_id, OTHER_SEED_PRINCIPAL)
        .await;
    assert_eq!(other["ok"], false, "{other}");
    assert_eq!(other["code"], "denied");
    assert_eq!(fx.provider_ops().await, ops_before);

    let first = fx
        .run_operation("runs_events", &run_id, SEED_PRINCIPAL)
        .await;
    assert_eq!(first["ok"], true, "{first}");
    assert_eq!(
        first["result"]["data"]["events"].as_array().unwrap().len(),
        2
    );
    // An events page has no status; only its terminal event settles the record.
    assert!(first["result"]["data"].get("status").is_none(), "{first}");
    assert!(fx.run_record(&run_id)["terminal_at"].is_null());
    let second = fx
        .run_operation("runs_events", &run_id, SEED_PRINCIPAL)
        .await;
    assert_eq!(second["ok"], true, "{second}");
    assert_eq!(second["result"]["data"]["events"][0]["terminal"], true);
    let record = fx.run_record(&run_id);
    assert!(record["terminal_at"].is_u64(), "{record}");
    let binding = fx.last_provider_call().await["runtime_binding"].clone();
    assert_eq!(binding["principal_id"], fx.remote_principal());
    assert_eq!(binding["run_id"], run_id);

    let open = fx.create_run("seed-req-2", "qwen-local").await;
    assert_eq!(open["ok"], true, "{open}");
    let open_run_id = run_id_for(&fx.remote_principal(), "seed-req-2");
    fx.write_request_record("denied");
    let blocked = fx.create_run("seed-req-3", "qwen-local").await;
    assert_eq!(blocked["ok"], false, "{blocked}");
    assert_eq!(blocked["code"], "denied");
    let read = fx.run_operation("runs_get", &run_id, SEED_PRINCIPAL).await;
    assert_eq!(read["ok"], true, "{read}");
    assert_eq!(read["result"]["data"]["run_id"], run_id);
    assert_eq!(fx.last_provider_call().await["op"], "runs_get");

    let cancelled = cancel_grant_runs(fx.registry.clone(), fx.owner.path(), &fx.grant_id)
        .await
        .unwrap();
    assert_eq!(cancelled, vec![open_run_id.clone()]);
    let cancel = fx.last_provider_call().await;
    assert_eq!(cancel["op"], "runs_cancel");
    assert_eq!(cancel["run_id"], open_run_id);
    assert_eq!(
        cancel["runtime_binding"]["principal_id"],
        fx.remote_principal()
    );
    assert_eq!(cancel["runtime_binding"]["grant_id"], fx.grant_id);
    assert_eq!(cancel["runtime_binding"]["request_id"], "revoke:seed-req-2");
    fx.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn p2a_iii_stored_run_with_malformed_remote_id_is_denied_before_dispatch() {
    let fx = TwoRuntimes::start().await;
    let created = fx.create_run("seed-req-1", "qwen-local").await;
    assert_eq!(created["ok"], true, "{created}");
    let run_id = run_id_for(&fx.remote_principal(), "seed-req-1");
    let path = fx.owner.path().join("services-model-runs.json");
    let mut index: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let stored = index["runs"][&run_id]["remote_principal_id"]
        .as_str()
        .unwrap();
    let upper = format!(
        "remote:{}",
        stored.trim_start_matches("remote:").to_uppercase()
    );
    index["runs"][&run_id]["remote_principal_id"] = json!(upper);
    std::fs::write(&path, serde_json::to_vec(&index).unwrap()).unwrap();
    let ops_before = fx.provider_ops().await;
    let refused = fx.run_operation("runs_get", &run_id, SEED_PRINCIPAL).await;
    assert_eq!(refused["ok"], false, "{refused}");
    assert_eq!(refused["code"], "provider_failure");
    assert_eq!(refused["error"], "model context is unavailable");
    assert_eq!(fx.provider_ops().await, ops_before);
    fx.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn p2a_iii_revoke_sweep_skips_malformed_remote_id_without_dispatch() {
    let fx = TwoRuntimes::start().await;
    let created = fx.create_run("seed-req-1", "qwen-local").await;
    assert_eq!(created["ok"], true, "{created}");
    let run_id = run_id_for(&fx.remote_principal(), "seed-req-1");
    let path = fx.owner.path().join("services-model-runs.json");
    let mut index: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let stored = index["runs"][&run_id]["remote_principal_id"]
        .as_str()
        .unwrap();
    let upper = format!(
        "remote:{}",
        stored.trim_start_matches("remote:").to_uppercase()
    );
    index["runs"][&run_id]["remote_principal_id"] = json!(upper);
    std::fs::write(&path, serde_json::to_vec(&index).unwrap()).unwrap();
    let ops_before = fx.provider_ops().await;
    let cancelled = fx.revoke_grant().await.unwrap();
    assert!(cancelled.is_empty(), "{cancelled:?}");
    assert_eq!(fx.provider_ops().await, ops_before);
    assert!(
        !fx.run_record(&run_id).is_null(),
        "the malformed run is kept for a later sweep"
    );
    fx.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn revoke_before_dispatch_sends_no_create() {
    let fx = TwoRuntimes::start().await;
    let barrier = install_create_race_barrier(fx.owner.path(), CreateRacePoint::BeforeDispatch);
    let (created, _) = tokio::join!(
        fx.create_run("seed-req-revoke-before", "qwen-local"),
        async {
            barrier.wait_prepared().await;
            fx.revoke_grant().await.unwrap();
            barrier.release();
        }
    );
    assert_eq!(created["ok"], false, "{created}");
    assert_eq!(created["code"], "denied");
    assert_eq!(fx.provider_ops().await, vec!["offers_list"]);
    assert!(fx
        .run_record(&run_id_for(
            &fx.remote_principal(),
            "seed-req-revoke-before"
        ))
        .is_null());
    fx.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn provider_rejects_a_changed_execution_revision_after_owner_precheck() {
    let fx = TwoRuntimes::start().await;
    let barrier = install_create_race_barrier(fx.owner.path(), CreateRacePoint::BeforeDispatch);
    let (created, _) = tokio::join!(
        fx.create_run("seed-req-revision-race", "qwen-local"),
        async {
            barrier.wait_prepared().await;
            *fx.provider.execution_revision.lock().unwrap() =
                Some(format!("sha256:{}", "b".repeat(64)));
            barrier.release();
        }
    );
    assert_eq!(created["ok"], false, "{created}");
    assert!(fx.provider.run_owners.lock().unwrap().is_empty());
    assert!(fx
        .run_record(&run_id_for(
            &fx.remote_principal(),
            "seed-req-revision-race"
        ))
        .is_null());
    fx.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn local_share_pause_waits_for_admitted_create_then_refuses_next_create() {
    use crate::api::model_provider_config::{HostedAiProvider, HostedOfferSave};
    let fx = TwoRuntimes::start().await;
    crate::api::model_provider_config::save_hosted_offer(
        fx.owner.path(),
        None,
        HostedOfferSave {
            provider: HostedAiProvider::OpenRouter,
            api_key: "fixture-key",
            model: "fixture/model",
            expected_response_model: None,
            privacy: None,
            name: "Other shared offer",
            instance_id: Some("model:openrouter"),
        },
    )
    .await
    .unwrap();
    crate::api::model_provider_config::set_hosted_offer_share(
        fx.owner.path(),
        "model:openrouter",
        true,
        Some(HostedAiProvider::OpenRouter.share_terms_ack()),
    )
    .unwrap();
    let barrier = install_create_race_barrier(fx.owner.path(), CreateRacePoint::BeforeDispatch);
    let (created, _) = tokio::join!(
        fx.create_run("before-local-share-pause", "qwen-local"),
        async {
            barrier.wait_prepared().await;
            barrier.release();
            let _guard = crate::api::gateway::gateway_model_service::model_share_gate()
                .write()
                .await;
            write_home_principal_object_json_for_authority(
                fx.owner.path(),
                &fx.authority,
                "services-state.json",
                json!({
                    "schema":"elastos.services.state/v1",
                    "principal_id":fx.authority.principal_id,
                    "localhost_root":fx.localhost_root(),
                    "updated_at":now_ts(),
                    "local_offer_ids":[],
                }),
            );
        }
    );
    assert_eq!(created["ok"], true, "{created}");
    let refused = fx.create_run("after-local-share-pause", "qwen-local").await;
    assert_eq!(refused["code"], "offer_unavailable", "{refused}");
    assert_eq!(fx.create_count().await, 1);
    fx.shutdown().await;
}

#[cfg(unix)]
async fn stop_model_share(fx: &TwoRuntimes, id: &str) {
    std::fs::create_dir_all(fx.owner.path().join("bin")).unwrap();
    std::fs::write(fx.owner.path().join("bin/model-provider"), b"").unwrap();
    let app = gateway_router(test_state(fx.owner.path()));
    let (status, body) = home_test_post_json(
        &app,
        "/api/apps/system/ai-provider/share",
        &fx.authority.system_token,
        "null",
        json!({ "id": id, "enabled": false }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[cfg(unix)]
async fn share_hosted_openrouter(fx: &TwoRuntimes) {
    use crate::api::model_provider_config::{HostedAiProvider, HostedOfferSave};
    crate::api::model_provider_config::save_hosted_offer(
        fx.owner.path(),
        None,
        HostedOfferSave {
            provider: HostedAiProvider::OpenRouter,
            api_key: "fixture-key",
            model: "fixture/model",
            expected_response_model: None,
            privacy: None,
            name: "Hosted fixture",
            instance_id: Some("model:openrouter"),
        },
    )
    .await
    .unwrap();
    crate::api::model_provider_config::set_hosted_offer_share(
        fx.owner.path(),
        "model:openrouter",
        true,
        Some(HostedAiProvider::OpenRouter.share_terms_ack()),
    )
    .unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn pre_update_local_share_remote_call_works_until_stop() {
    let fx = TwoRuntimes::start().await;
    let created = fx.create_run("before-local-stop", "qwen-local").await;
    assert_eq!(created["ok"], true, "{created}");
    stop_model_share(&fx, "local:provider:model").await;
    let refused = fx.create_run("after-local-stop", "qwen-local").await;
    assert_eq!(refused["ok"], false, "{refused}");
    assert_eq!(fx.create_count().await, 1);
    fx.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn pre_update_hosted_share_remote_call_works_until_stop() {
    let fx = TwoRuntimes::start().await;
    share_hosted_openrouter(&fx).await;
    fx.write_request_record_with_expiry_and_offers(
        "approved",
        now_ts() + 3600,
        &["model:openrouter"],
    );
    let created = fx
        .create_run("before-hosted-stop", "model:openrouter")
        .await;
    assert_eq!(created["ok"], true, "{created}");
    stop_model_share(&fx, "model:openrouter").await;
    let refused = fx.create_run("after-hosted-stop", "model:openrouter").await;
    assert_eq!(refused["ok"], false, "{refused}");
    assert_eq!(fx.create_count().await, 1);
    fx.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn create_that_read_rights_before_stop_does_not_start_a_run() {
    let fx = TwoRuntimes::start().await;
    share_hosted_openrouter(&fx).await;
    let barrier = install_create_race_barrier(fx.owner.path(), CreateRacePoint::BeforeShareGuard);
    let (created, _) = tokio::join!(fx.create_run("rights-before-stop", "qwen-local"), async {
        barrier.wait_prepared().await;
        stop_model_share(&fx, "local:provider:model").await;
        barrier.release();
    });
    assert_eq!(created["ok"], false, "{created}");
    assert_eq!(fx.create_count().await, 0);
    assert!(fx.provider.run_owners.lock().unwrap().is_empty());
    fx.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn stop_after_dispatch_cancels_the_offer_that_run_used() {
    let fx = TwoRuntimes::start().await;
    share_hosted_openrouter(&fx).await;
    let barrier = install_create_race_barrier(fx.owner.path(), CreateRacePoint::AfterShareDrop);
    let (created, _) = tokio::join!(
        fx.create_run("local-run-after-dispatch-stop", "qwen-local"),
        async {
            barrier.wait_prepared().await;
            stop_model_share(&fx, "local:provider:model").await;
            barrier.release();
        }
    );
    assert_eq!(created["ok"], true, "{created}");
    let run_id = run_id_for(&fx.remote_principal(), "local-run-after-dispatch-stop");
    let record = fx.run_record(&run_id);
    assert_eq!(record["terminal_status"], "cancelled", "{record}");
    let ops = fx.provider_ops().await;
    assert!(ops.iter().any(|op| op == "runs_cancel"), "{ops:?}");
    fx.shutdown().await;
}

/// Shares a hosted offer only an operator writes, by its id and its address,
/// and grants it.
#[cfg(unix)]
async fn share_and_grant_operator_hosted(fx: &TwoRuntimes) {
    share_hosted_openrouter(fx).await;
    let mut offers =
        crate::api::model_provider_config::load_model_provider_operator_offers(fx.owner.path())
            .unwrap();
    let mut custom = offers
        .iter()
        .find(|offer| offer["id"] == "model:openrouter")
        .unwrap()
        .clone();
    custom["id"] = json!("model:custom");
    custom["adapter"]["api_url"] = json!("https://models.example/v1/responses");
    offers.push(custom);
    crate::api::model_provider_config::seed_model_provider_operator_offers_for_test(
        fx.owner.path(),
        offers,
    )
    .unwrap();
    fx.write_request_record_with_expiry_and_offers("approved", now_ts() + 3600, &["model:custom"]);
}

#[cfg(unix)]
#[tokio::test]
async fn a_shared_operator_hosted_run_goes_on_while_the_local_model_is_not_shared() {
    let fx = TwoRuntimes::start().await;
    share_and_grant_operator_hosted(&fx).await;
    stop_model_share(&fx, "local:provider:model").await;
    let created = fx.create_run("operator-hosted", "model:custom").await;
    assert_eq!(created["ok"], true, "{created}");
    let record = fx.run_record(&run_id_for(&fx.remote_principal(), "operator-hosted"));
    assert!(record["terminal_status"].is_null(), "{record}");
    let ops = fx.provider_ops().await;
    assert!(!ops.iter().any(|op| op == "runs_cancel"), "{ops:?}");
    stop_model_share(&fx, "model:openrouter").await;
    let alone = fx.create_run("operator-hosted-alone", "model:custom").await;
    assert_eq!(alone["ok"], true, "{alone}");
    stop_model_share(&fx, "model:custom").await;
    let refused = fx.create_run("operator-hosted-ended", "model:custom").await;
    assert_eq!(refused["ok"], false, "{refused}");
    fx.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn stop_after_dispatch_cancels_an_operator_hosted_run_while_local_stays_shared() {
    let fx = TwoRuntimes::start().await;
    share_and_grant_operator_hosted(&fx).await;
    let barrier = install_create_race_barrier(fx.owner.path(), CreateRacePoint::AfterShareDrop);
    let (created, _) = tokio::join!(
        fx.create_run("operator-hosted-stop", "model:custom"),
        async {
            barrier.wait_prepared().await;
            stop_model_share(&fx, "model:custom").await;
            barrier.release();
        }
    );
    assert_eq!(created["ok"], true, "{created}");
    let record = fx.run_record(&run_id_for(&fx.remote_principal(), "operator-hosted-stop"));
    assert_eq!(record["terminal_status"], "cancelled", "{record}");
    fx.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_held_share_read_times_out_and_does_not_block_the_async_thread() {
    let fx = TwoRuntimes::start().await;
    let barrier = install_create_race_barrier(fx.owner.path(), CreateRacePoint::BeforeShareGuard);
    let request = scoped_create_request(&fx, "held-share-read");
    let (created, _) = tokio::join!(fx.call("runs_create", request.clone()), async {
        barrier.wait_prepared().await;
        fx.limit_looks(true);
        let path = fx.owner.path().to_path_buf();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            crate::auth::hold_principal_root_lock_for_test(&path, ready_tx, release_rx);
        });
        ready_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the principal-root lock is held");
        barrier.release();
        // This timer shares the one async thread with the create. If the read
        // blocked that thread, the lock would never be released here.
        tokio::time::sleep(Duration::from_secs(2)).await;
        release_tx.send(()).expect("release the lock");
        holder.join().expect("principal-root lock holder");
    });
    assert_authority_timeout_refusal(&created, &request);
    assert_eq!(fx.create_count().await, 0);
    fx.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn revoke_after_dispatch_keeps_ownership_and_cancels() {
    let fx = TwoRuntimes::start().await;
    let barrier = install_create_race_barrier(fx.owner.path(), CreateRacePoint::BeforeCommit);
    let (created, _) = tokio::join!(
        fx.create_run("seed-req-revoke-after", "qwen-local"),
        async {
            barrier.wait_prepared().await;
            fx.revoke_grant().await.unwrap();
            barrier.release();
        }
    );
    assert_eq!(created["ok"], true, "{created}");
    let run_id = run_id_for(&fx.remote_principal(), "seed-req-revoke-after");
    let record = fx.run_record(&run_id);
    assert_eq!(record["grant_id"], fx.grant_id);
    assert_eq!(record["request_id"], "seed-req-revoke-after");
    assert_eq!(record["terminal_status"], "cancelled");
    let ops = fx.provider_ops().await;
    assert_eq!(
        ops.iter().filter(|op| *op == "runs_create").count(),
        1,
        "{ops:?}"
    );
    assert!(ops.iter().any(|op| op == "runs_cancel"), "{ops:?}");
    fx.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_mismatched_create_reply_keeps_the_run_and_cancels() {
    let fx = TwoRuntimes::start().await;
    *fx.provider.next_create_data.lock().unwrap() = Some(json!({ "offer_id": "other-local" }));
    let created = fx.create_run("seed-req-mismatch", "qwen-local").await;
    assert_eq!(created["ok"], false, "{created}");
    assert_eq!(created["code"], "invalid_provider_invocation", "{created}");
    let run_id = run_id_for(&fx.remote_principal(), "seed-req-mismatch");
    let record = fx.run_record(&run_id);
    assert_eq!(record["request_id"], "seed-req-mismatch");
    assert_eq!(record["offer_id"], "qwen-local");
    assert_eq!(record["terminal_status"], "cancelled");
    assert_eq!(fx.pending_len(), 0);
    assert_eq!(fx.create_count().await, 1);
    let ops = fx.provider_ops().await;
    assert!(ops.iter().any(|op| op == "runs_cancel"), "{ops:?}");
    let retried = fx.create_run("seed-req-mismatch", "qwen-local").await;
    assert_eq!(retried["ok"], true, "{retried}");
    assert_eq!(retried["result"]["data"]["run_id"], run_id);
    assert_eq!(fx.create_count().await, 1, "retry must not dispatch again");
    fx.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn an_ambiguous_create_reply_keeps_the_reservation() {
    let fx = TwoRuntimes::start().await;
    *fx.provider.next_create_alias_run_id.lock().unwrap() =
        Some("run:sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into());
    let created = fx.create_run("seed-req-ambiguous", "qwen-local").await;
    assert_eq!(created["ok"], false, "{created}");
    assert_eq!(created["code"], "invalid_provider_invocation", "{created}");
    assert!(fx
        .run_record(&run_id_for(&fx.remote_principal(), "seed-req-ambiguous"))
        .is_null());
    assert_eq!(fx.pending_len(), 1);
    assert_eq!(fx.create_count().await, 1);
    let ops = fx.provider_ops().await;
    assert!(
        ops.iter().all(|op| op != "runs_cancel"),
        "no trustworthy run id, no cancel: {ops:?}"
    );
    let retried = fx.create_run("seed-req-ambiguous", "qwen-local").await;
    assert_eq!(retried["ok"], false, "{retried}");
    assert_eq!(
        fx.create_count().await,
        1,
        "held reservation blocks redispatch"
    );
    fx.shutdown().await;
}

impl TwoRuntimes {
    /// Fill the owner's run index with `count` open records, optionally
    /// including the record a specific earlier request would have left.
    fn fill_run_index(&self, count: usize, recorded_request: Option<&str>) {
        let mut runs = serde_json::Map::new();
        let record = |request_id: String| {
            json!({
                "grant_id": self.grant_id, "source_endpoint_did": self.seed_did,
                "requester_principal_id": SEED_PRINCIPAL,
                "remote_principal_id": self.remote_principal(), "capsule_id": "assistant",
                "offer_id": "qwen-local", "operation": "text.generate",
                "request_id": request_id,
                "input_hash": model_input_hash(&json!({ "prompt": "hello" })).unwrap(),
                "created_at": now_ts(),
            })
        };
        for n in 0..count {
            runs.insert(format!("run:sha256:{n:064x}"), record(format!("open-{n}")));
        }
        if let Some(request_id) = recorded_request {
            runs.insert(
                run_id_for(&self.remote_principal(), request_id),
                record(request_id.to_string()),
            );
        }
        std::fs::write(
            self.owner.path().join("services-model-runs.json"),
            serde_json::to_vec(
                &json!({ "schema": "elastos.services.model-runs/v1", "runs": runs }),
            )
            .unwrap(),
        )
        .unwrap();
    }

    fn strip_record_input_hash(&self, run_id: &str) {
        let path = self.owner.path().join("services-model-runs.json");
        let mut index: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        index["runs"][run_id]
            .as_object_mut()
            .unwrap()
            .remove("input_hash");
        std::fs::write(path, serde_json::to_vec(&index).unwrap()).unwrap();
    }

    fn run_index_len(&self) -> usize {
        let path = self.owner.path().join("services-model-runs.json");
        let index: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        index["runs"].as_object().unwrap().len()
            + index["pending"].as_object().map_or(0, |p| p.len())
    }

    fn pending_len(&self) -> usize {
        let path = self.owner.path().join("services-model-runs.json");
        let index: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        index["pending"].as_object().map_or(0, |p| p.len())
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_full_run_index_refuses_before_any_model_work_starts() {
    let fx = TwoRuntimes::start().await;
    fx.fill_run_index(512, None);
    let refused = fx.create_run("seed-req-full", "qwen-local").await;
    assert_eq!(refused["ok"], false, "{refused}");
    assert_eq!(refused["code"], "rate_limited");
    // Only the offer check reached the provider; no run was dispatched.
    assert_eq!(fx.provider_ops().await, vec!["offers_list"]);
    assert!(fx
        .run_record(&run_id_for(&fx.remote_principal(), "seed-req-full"))
        .is_null());
    fx.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn two_creates_at_the_last_slot_dispatch_exactly_one_run() {
    let fx = TwoRuntimes::start().await;
    fx.fill_run_index(511, None);
    let (a, b) = tokio::join!(
        fx.create_run("seed-req-race-a", "qwen-local"),
        fx.create_run("seed-req-race-b", "qwen-local"),
    );
    let outcomes = [a["ok"] == true, b["ok"] == true];
    assert_eq!(
        outcomes.iter().filter(|ok| **ok).count(),
        1,
        "exactly one create wins the slot: {a} {b}"
    );
    let refused = if a["ok"] == true { &b } else { &a };
    assert_eq!(refused["code"], "rate_limited", "{refused}");
    let dispatched = fx
        .provider_ops()
        .await
        .iter()
        .filter(|op| *op == "runs_create")
        .count();
    assert_eq!(dispatched, 1, "the refused create dispatched nothing");
    assert_eq!(fx.run_index_len(), 512, "no slot stays held after commit");
    fx.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_recorded_request_retries_through_a_full_index_without_a_new_slot() {
    let fx = TwoRuntimes::start().await;
    // The reply to "seed-req-lost" was lost after its run was recorded, and
    // the index has since filled up.
    fx.fill_run_index(511, Some("seed-req-lost"));
    assert_eq!(fx.run_index_len(), 512);
    let retried = fx.create_run("seed-req-lost", "qwen-local").await;
    assert_eq!(retried["ok"], true, "{retried}");
    assert_eq!(
        retried["result"]["data"]["run_id"],
        run_id_for(&fx.remote_principal(), "seed-req-lost")
    );
    assert_eq!(fx.last_provider_call().await["op"], "runs_get");
    assert_eq!(
        fx.create_count().await,
        0,
        "a recorded retry must not create again"
    );
    assert_eq!(fx.run_index_len(), 512, "the retry consumed no capacity");
    // An unrelated new request is still refused.
    let refused = fx.create_run("seed-req-new", "qwen-local").await;
    assert_eq!(refused["code"], "rate_limited", "{refused}");
    fx.shutdown().await;
}

// The seed gateway's own routing over Carrier: the path the Assistant uses.
mod consumer_path {
    use super::*;
    use crate::api::gateway::gateway_model_remote::{
        append_remote_offers, offers_list_without_local_provider, remote_offer_id,
        remote_run_route, route_run_operation, ConsumerModelGrant, RemoteRouteError,
        REMOTE_RUN_INDEX_MAX,
    };

    #[cfg(unix)]
    #[tokio::test]
    async fn remote_model_create_does_not_retry_ticket_entries_after_dispatch_error() {
        let fx = TwoRuntimes::start().await;
        let mut grant = fx.consumer_grant();
        let bytes = serde_json::to_vec(&json!({ "topic": null,
            "endpoints": [&fx.owner_addr, &fx.owner_addr] }))
        .unwrap();
        grant.connect_ticket = data_encoding::BASE32_NOPAD
            .encode(&bytes)
            .to_ascii_lowercase();
        *fx.provider.next_create_status_error.lock().unwrap() = Some(json!({
            "status":"error", "code":"denied", "message":"provider failed after invocation",
        }));
        let offer_id = remote_offer_id(&fx.grant_id, "qwen-local");
        let request = |id: &str| {
            json!({ "op":"runs_create", "offer_id":offer_id,
            "operation":"text.generate", "input":{"prompt":"tiny fixture"},
            "runtime_binding":{"request_id":id} })
        };
        let error = fx
            .route(
                &[grant.clone()],
                "runs_create",
                request("ambiguous-provider"),
            )
            .await
            .unwrap_err();
        assert!(
            !matches!(error, RemoteRouteError::InvocationRefused { .. }),
            "{error}"
        );
        assert_eq!(
            fx.create_count().await,
            1,
            "a second ticket entry would create again"
        );
        *fx.provider.next_create_status_error.lock().unwrap() = Some(json!({
            "status":"error", "code":elastos_model_contract::MODEL_REQUEST_EXPIRED_CODE,
            "message":elastos_model_contract::MODEL_REQUEST_EXPIRED_MESSAGE,
        }));
        let expired_request = request("expired-on-provider");
        match fx
            .route(&[grant.clone()], "runs_create", expired_request.clone())
            .await
            .unwrap_err()
        {
            RemoteRouteError::InvocationRefused { binding, reason } => {
                assert_eq!(reason, "request_expired");
                assert_eq!(binding["dispatch"], "provider_refused");
                assert_eq!(binding["offer_id"], offer_id);
                assert_eq!(binding["request_id"], "expired-on-provider");
                assert_eq!(
                    binding["input_hash"],
                    model_input_hash(&expired_request["input"]).unwrap()
                );
            }
            other => panic!("expected provider expiry refusal, got {other}"),
        }
        assert_eq!(
            fx.create_count().await,
            2,
            "expiry does not try a second ticket entry"
        );
        fx.write_request_record("denied");
        let refused = fx
            .route(&[grant], "runs_create", request("fresh-revoked"))
            .await
            .unwrap_err();
        match refused {
            RemoteRouteError::InvocationRefused { binding, reason } => {
                assert_eq!(reason, "denied");
                assert_eq!(binding["offer_id"], offer_id);
                assert_eq!(binding["request_id"], "fresh-revoked");
                assert_eq!(binding["scope"], "invocation");
            }
            other => panic!("expected bound refusal, got {other}"),
        }
        assert_eq!(fx.create_count().await, 2);
        fx.shutdown().await;
    }

    fn ticket_for(endpoint: &iroh::EndpointAddr) -> String {
        let bytes = serde_json::to_vec(&json!({ "topic": null, "endpoints": [endpoint] })).unwrap();
        let mut encoded = data_encoding::BASE32_NOPAD.encode(&bytes);
        encoded.make_ascii_lowercase();
        encoded
    }

    fn seed_context() -> HomeLaunchTokenContext {
        HomeLaunchTokenContext::for_test(
            SEED_PRINCIPAL,
            "auth:seed",
            None,
            "grant:seed-launch",
            crate::auth::PrincipalKind::Human,
        )
    }

    impl TwoRuntimes {
        fn consumer_grant(&self) -> ConsumerModelGrant {
            ConsumerModelGrant::from_record(&json!({
                "schema": crate::api::gateway::gateway_model_service::MODEL_GRANT_SCHEMA,
                "offer_ids": ["qwen-local"],
                "offer_revision": format!("sha256:{}", "a".repeat(64)),
                "grant_id": self.grant_id,
                "peer_did": self.owner_service.endpoint().unwrap().id().to_string(),
                "connect_ticket": ticket_for(&self.owner_addr),
                "service_display_name": "Mac model",
                "expires_at": now_ts() + 3600,
            }))
            .expect("grant record")
        }

        async fn route(
            &self,
            grants: &[ConsumerModelGrant],
            op: &str,
            normalized: Value,
        ) -> Result<Option<Value>, RemoteRouteError> {
            self.route_as("assistant", grants, op, normalized).await
        }

        async fn route_as(
            &self,
            capsule_id: &str,
            grants: &[ConsumerModelGrant],
            op: &str,
            normalized: Value,
        ) -> Result<Option<Value>, RemoteRouteError> {
            route_run_operation(
                self.seed_registry.clone(),
                self.seed.path(),
                grants,
                &seed_context(),
                capsule_id,
                (op, &normalized),
                now_ts(),
            )
            .await
        }

        fn fill_consumer_run_index(
            &self,
            count: usize,
            recorded_request: Option<&str>,
            capsule_id: &str,
        ) {
            let mut runs = serde_json::Map::new();
            let record = |request_id: String| {
                json!({
                    "principal_id": SEED_PRINCIPAL,
                    "grant_id": self.grant_id,
                    "peer_did": "did:key:z6Mkpeer",
                    "connect_ticket": "ticket",
                    "display_name": "Mac",
                    "offer_id": remote_offer_id(&self.grant_id, "qwen-local"),
                    "request_id": request_id,
                    "capsule_id": capsule_id,
                    "created_at": now_ts(),
                })
            };
            for n in 0..count {
                runs.insert(format!("run:sha256:{n:064x}"), record(format!("open-{n}")));
            }
            if let Some(request_id) = recorded_request {
                runs.insert(
                    format!("run:sha256:{:064x}", 0),
                    record(request_id.to_string()),
                );
            }
            std::fs::write(
                self.seed.path().join("services-model-remote-runs.json"),
                serde_json::to_vec(&json!({
                    "schema": "elastos.services.model-remote-runs/v1",
                    "runs": runs,
                }))
                .unwrap(),
            )
            .unwrap();
        }
    }

    fn access(op: &str, run_id: &str, request_id: &str) -> Value {
        json!({ "op": op, "run_id": run_id, "after_sequence": 0,
            "runtime_binding": { "principal_id": SEED_PRINCIPAL, "request_id": request_id } })
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn route_run_operation_rewrites_protocol_offer_ids_only() {
        let fx = TwoRuntimes::start().await;
        let grant = fx.consumer_grant();
        *fx.provider.next_create_data.lock().unwrap() = Some(json!({
            "output": { "offer_id": "nested-user-offer", "text": "keep" }
        }));
        let created = fx
            .route(
                std::slice::from_ref(&grant),
                "runs_create",
                json!({
                    "op": "runs_create",
                    "offer_id": remote_offer_id(&fx.grant_id, "qwen-local"),
                    "operation": "text.generate",
                    "input": { "prompt": "hello" },
                    "runtime_binding": { "principal_id": SEED_PRINCIPAL, "request_id": "seed-req-offer" }
                }),
            )
            .await
            .unwrap()
            .expect("remote route");
        assert_eq!(
            created["data"]["offer_id"],
            remote_offer_id(&fx.grant_id, "qwen-local")
        );
        assert_eq!(created["data"]["output"]["offer_id"], "nested-user-offer");
        assert_eq!(created["data"]["output"]["text"], "keep");
        fx.shutdown().await;
    }

    /// A run in the Home of somebody else ends there too.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_page_run_in_another_home_ends_with_the_lock() {
        let fx = TwoRuntimes::start().await;
        let route = crate::api::gateway::gateway_model_remote::RunRoute {
            registry: fx.seed_registry.clone(),
            data_dir: fx.seed.path().to_path_buf(),
            grants: vec![fx.consumer_grant()],
            context: seed_context(),
            capsule_id: "assistant".into(),
        };
        let create = json!({ "op": "runs_create", "offer_id": remote_offer_id(&fx.grant_id, "qwen-local"),
            "operation": "text.generate", "input": { "prompt": "hello" },
            "runtime_binding": { "principal_id": SEED_PRINCIPAL, "session_id": "auth:seed",
                "capsule_id": "assistant", "grant_id": "grant:seed-launch",
                "request_id": "seed-req-lock" } });
        let runs = crate::model_runs::of_pages(fx.seed.path());
        let (ask, body) = (route.clone(), create.clone());
        let answer = async move { ask.send("runs_create", &body).await };
        let read = |answer: &Result<Option<Value>, RemoteRouteError>| {
            answer.as_ref().ok().cloned().flatten()
        };
        let held = Arc::strong_count(&fx.seed_registry);
        let cancel = route.clone().canceller();
        assert_eq!(Arc::strong_count(&fx.seed_registry), held);
        let created = runs.track(&create, cancel, answer, read).await;
        assert!(created.unwrap().unwrap().is_some());
        assert!(crate::model_runs::pages_end_with_home(fx.seed.path()).await);
        let run_id = run_id_for(&fx.remote_principal(), "seed-req-lock");
        let status = fx.provider.run_status.lock().unwrap()[&run_id].clone();
        assert_eq!(status, "cancelled");
        fx.shutdown().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn existing_runs_settle_after_the_grant_is_denied_while_new_runs_are_refused() {
        let fx = TwoRuntimes::start().await;
        let grant = fx.consumer_grant();
        let create = json!({ "op": "runs_create", "offer_id": remote_offer_id(&fx.grant_id, "qwen-local"),
            "operation": "text.generate", "input": { "prompt": "hello" },
            "runtime_binding": { "principal_id": SEED_PRINCIPAL, "request_id": "seed-req-c" } });
        let created = fx
            .route(std::slice::from_ref(&grant), "runs_create", create.clone())
            .await
            .unwrap()
            .expect("remote route");
        let run_id = run_id_for(&fx.remote_principal(), "seed-req-c");
        assert_eq!(created["data"]["run_id"], run_id);
        let route = remote_run_route(fx.seed.path(), SEED_PRINCIPAL, &run_id)
            .unwrap()
            .expect("stored route");
        assert_eq!(route.grant_id, fx.grant_id);
        assert_eq!(route.connect_ticket, grant.connect_ticket);
        assert!(route.terminal_at.is_none());

        // A retry of the same request (its reply was lost) reuses the route
        // and the owner's record; both sides answer with the same run.
        let retried = fx
            .route(std::slice::from_ref(&grant), "runs_create", create.clone())
            .await
            .unwrap()
            .expect("remote route");
        assert_eq!(retried["data"]["run_id"], run_id);
        let seed_index: Value = serde_json::from_slice(
            &std::fs::read(fx.seed.path().join("services-model-remote-runs.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(seed_index["runs"].as_object().unwrap().len(), 1);
        assert!(seed_index["pending"]
            .as_object()
            .is_none_or(|p| p.is_empty()));

        // The seed needs no grant of its own list to read on; the owner decides.
        let page = fx
            .route(
                &[],
                "runs_events",
                access("runs_events", &run_id, "seed-ev-1"),
            )
            .await
            .unwrap()
            .expect("settlement route");
        assert_eq!(page["data"]["events"].as_array().unwrap().len(), 2);
        assert_eq!(fx.last_provider_call().await["op"], "runs_events");

        // The owner denies the request: no active grant remains on the seed.
        fx.write_request_record("denied");
        let refused = fx.route(&[], "runs_create", create).await;
        assert!(
            matches!(refused, Err(RemoteRouteError::Rejected { ref code }) if code == "denied"),
            "{refused:?}"
        );

        let last = fx
            .route(
                &[],
                "runs_events",
                access("runs_events", &run_id, "seed-ev-2"),
            )
            .await
            .unwrap()
            .expect("settlement route");
        assert_eq!(last["data"]["events"][0]["terminal"], true);
        assert_eq!(last["data"]["events"][0]["kind"], "cancelled");
        assert_eq!(last["data"]["events"][0]["data"]["code"], SHARE_ENDED);
        assert!(!last.to_string().contains("hello"), "{last}");
        let settled = remote_run_route(fx.seed.path(), SEED_PRINCIPAL, &run_id)
            .unwrap()
            .expect("stored route");
        assert!(settled.terminal_at.is_some(), "{settled:?}");
        fx.until_cancelled(&run_id).await;
        assert!(fx.run_record(&run_id)["terminal_at"].is_u64());

        // A run this Home never routed remotely stays on the local path.
        let local = fx
            .route(
                &[],
                "runs_get",
                access("runs_get", "run:sha256:00", "seed-local"),
            )
            .await
            .unwrap();
        assert!(local.is_none());
        fx.shutdown().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_full_consumer_index_refuses_a_second_capsule_before_any_model_work() {
        let fx = TwoRuntimes::start().await;
        let grant = fx.consumer_grant();
        fx.fill_consumer_run_index(REMOTE_RUN_INDEX_MAX, Some("seed-req-shared"), "assistant");
        let ops_before = fx.provider_ops().await;
        let creates_before = fx.create_count().await;
        let create = json!({
            "op": "runs_create",
            "offer_id": remote_offer_id(&fx.grant_id, "qwen-local"),
            "operation": "text.generate",
            "input": { "prompt": "hello" },
            "runtime_binding": {
                "principal_id": SEED_PRINCIPAL,
                "request_id": "seed-req-shared",
            },
        });
        let refused = fx
            .route_as(
                "home-agent",
                std::slice::from_ref(&grant),
                "runs_create",
                create,
            )
            .await;
        assert!(
            matches!(refused, Err(RemoteRouteError::Rejected { ref code }) if code == "rate_limited"),
            "{refused:?}"
        );
        assert_eq!(fx.provider_ops().await, ops_before);
        assert_eq!(fx.create_count().await, creates_before);
        fx.shutdown().await;
    }

    #[cfg(unix)]
    #[cfg(test)]
    #[tokio::test]
    async fn model_invoke_by_did_succeeds_through_gossip_without_a_ticket() {
        let fx = TwoRuntimes::start().await;
        assert!(!fx.seed.path().join("operator-control.json").exists());
        assert!(!fx.owner.path().join("operator-control.json").exists());
        join_model_neighbours(&fx).await;
        let owner_id = fx.owner_service.endpoint().unwrap().id();
        let mut learned = false;
        for _ in 0..40 {
            if gossip_lookup_has_peer(&fx.seed_node.endpoint, owner_id).await {
                learned = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
        assert!(learned, "gossip address lookup did not learn the provider");
        assert!(
            fx.seed_node
                .memory_lookup
                .remove_endpoint_info(owner_id)
                .is_some(),
            "the bootstrap ticket must leave the address book before the dial"
        );
        assert!(
            gossip_lookup_has_peer(&fx.seed_node.endpoint, owner_id).await,
            "gossip address lookup lost the provider when the ticket was removed"
        );
        let grant = grant_by_did(&fx);
        assert!(grant.connect_ticket.is_empty());
        let mut response = offers_list_without_local_provider();
        append_remote_offers(
            &fx.seed_registry,
            &[grant],
            &seed_context(),
            "assistant",
            &mut response,
        )
        .await;
        let service = &response["data"]["remote_services"][0];
        assert_eq!(service["status"], "reachable", "{response}");
        assert!(service["offers"].as_u64().unwrap() >= 1, "{response}");
        assert!(
            !response.to_string().contains("connect_ticket"),
            "{response}"
        );
        fx.shutdown().await;
    }

    #[cfg(unix)]
    #[cfg(test)]
    #[tokio::test]
    async fn unreachable_provider_is_named_service_provider_unreachable() {
        let fx = TwoRuntimes::start().await;
        let missing = iroh::SecretKey::from_bytes(&[0xE5; 32]).public();
        let grant = ConsumerModelGrant::from_record(&json!({
            "schema": crate::api::gateway::gateway_model_service::MODEL_GRANT_SCHEMA,
            "offer_ids": ["qwen-local"],
            "offer_revision": format!("sha256:{}", "a".repeat(64)),
            "grant_id": fx.grant_id,
            "peer_did": missing.to_string(),
            "service_display_name": "Missing",
            "expires_at": now_ts() + 3600,
        }))
        .expect("grant record");
        assert!(grant.connect_ticket.is_empty());
        let mut response = offers_list_without_local_provider();
        append_remote_offers(
            &fx.seed_registry,
            &[grant],
            &seed_context(),
            "assistant",
            &mut response,
        )
        .await;
        assert_eq!(
            response["data"]["remote_services"][0]["status"],
            crate::carrier::SERVICE_PROVIDER_UNREACHABLE,
            "{response}"
        );
        fx.shutdown().await;
    }

    #[cfg(unix)]
    #[cfg(test)]
    fn grant_by_did(fx: &TwoRuntimes) -> ConsumerModelGrant {
        ConsumerModelGrant::from_record(&json!({
            "schema": crate::api::gateway::gateway_model_service::MODEL_GRANT_SCHEMA,
            "offer_ids": ["qwen-local"],
            "offer_revision": format!("sha256:{}", "a".repeat(64)),
            "grant_id": fx.grant_id,
            "peer_did": fx.owner_service.endpoint().unwrap().id().to_string(),
            "service_display_name": "Mac model",
            "expires_at": now_ts() + 3600,
        }))
        .expect("grant record")
    }

    #[cfg(unix)]
    #[cfg(test)]
    async fn join_model_neighbours(fx: &TwoRuntimes) {
        let topic = "__test/model-did-gossip";
        let owner = crate::carrier::CarrierGossipProvider::new(fx.owner_service.gossip_state());
        let seed = crate::carrier::CarrierGossipProvider::new(fx.seed_node.gossip_state.clone());
        let joined = owner
            .send_raw(&json!({"op":"gossip_join","topic":topic,"mode":"direct"}))
            .await
            .unwrap();
        assert_eq!(joined["status"], "ok", "{joined}");
        let ticket = owner.send_raw(&json!({"op":"get_ticket"})).await.unwrap()["data"]["ticket"]
            .as_str()
            .unwrap()
            .to_string();
        let remembered = seed
            .send_raw(&json!({"op":"remember_peer","ticket":ticket}))
            .await
            .unwrap();
        assert_eq!(remembered["status"], "ok", "{remembered}");
        let peers = &remembered["data"]["added"];
        let joined = seed
            .send_raw(&json!({"op":"gossip_join","topic":topic,"mode":"direct"}))
            .await
            .unwrap();
        assert_eq!(joined["status"], "ok", "{joined}");
        let joined = seed
            .send_raw(&json!({"op":"gossip_join_peers","topic":topic,"peers":peers}))
            .await
            .unwrap();
        assert_eq!(joined["status"], "ok", "{joined}");
        let marker = format!("model did gossip {}", now_ts());
        for _ in 0..40 {
            seed.send_raw(&json!({
                "op": "gossip_send",
                "topic": topic,
                "message": marker,
                "sender": "seed",
                "sender_id": fx.seed_did,
            }))
            .await
            .unwrap();
            let recv = owner
                .send_raw(&json!({
                    "op": "gossip_recv",
                    "topic": topic,
                    "consumer_id": "model-did",
                    "limit": 20,
                }))
                .await
                .unwrap();
            let seen = recv["data"]["messages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|message| message["content"].as_str() == Some(marker.as_str()));
            if seen {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
        panic!("gossip neighbours did not form");
    }

    #[cfg(unix)]
    #[cfg(test)]
    async fn gossip_lookup_has_peer(endpoint: &iroh::Endpoint, peer: iroh::EndpointId) -> bool {
        use futures_lite::StreamExt as _;
        let Ok(lookup) = endpoint.address_lookup() else {
            return false;
        };
        let mut stream = std::pin::pin!(lookup.resolve(peer));
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(400);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return false;
            }
            match tokio::time::timeout(remaining, stream.next()).await {
                Ok(Some(Ok(Ok(item)))) if item.provenance() == "gossip" => {
                    if item
                        .to_endpoint_addr()
                        .addrs
                        .iter()
                        .any(|addr| matches!(addr, iroh::TransportAddr::Ip(_)))
                    {
                        return true;
                    }
                }
                Ok(Some(_)) => continue,
                _ => return false,
            }
        }
    }
}

// Denial authority: the sweep follows only a denial this principal made and
// this Runtime saved. Delivery to the requester is a separate step.
mod denial_authority {
    use super::*;
    use crate::api::gateway::gateway_model_service::deny_grant_and_settle;

    impl TwoRuntimes {
        async fn deny_as(&self, context: &HomeLaunchTokenContext) -> anyhow::Result<String> {
            deny_grant_and_settle(
                Some(self.registry.clone()),
                self.owner.path(),
                context,
                None,
                REQUEST_ID,
            )
            .await
        }

        fn requests_state_dir(&self) -> std::path::PathBuf {
            let root = crate::auth::principal_localhost_root(&self.authority.principal_id);
            elastos_common::localhost::rooted_localhost_fs_path(
                self.owner.path(),
                &format!("{root}/.AppData/ElastOS/Home/services-requests.json"),
            )
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf()
        }

        /// Records an approved model request under the root the context
        /// carries, the way the Runtime records one for that principal.
        fn write_requests_state_for(&self, context: &HomeLaunchTokenContext) {
            let data_dir = self.owner.path();
            let principal_id = context.principal_id();
            let root = context.root().localhost_root();
            let uri = format!("{root}/.AppData/ElastOS/Home/services-requests.json");
            let path = elastos_common::localhost::rooted_localhost_fs_path(data_dir, &uri).unwrap();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let now = now_ts();
            let state = json!({
                "schema": "elastos.services.requests/v1",
                "principal_id": principal_id,
                "localhost_root": root,
                "updated_at": now,
                "requests": { REQUEST_ID: {
                    "request_id": REQUEST_ID,
                    "offer_id": "local:provider:model",
                    "service_uri": "elastos://peer/model",
                    "service_kind": "remote_model",
                    "service_display_name": "Mac model",
                    "requester_peer_id": self.seed_node.endpoint.id().to_string(),
                    "requester_did": self.seed_did,
                    "requester_display_name": "Seed",
                    "created_at": now,
                    "updated_at": now,
                    "status": "approved",
                    "authenticated_request": true,
                    "grant_expires_at": now + 3600,
                } },
            });
            crate::auth::write_principal_root_object_resolved(
                data_dir,
                context.root(),
                &uri,
                &path,
                &serde_json::to_vec_pretty(&state).unwrap(),
            )
            .unwrap();
        }

        fn recorded_requests_state(&self, context: &HomeLaunchTokenContext) -> Value {
            let uri = format!(
                "{}/.AppData/ElastOS/Home/services-requests.json",
                context.root().localhost_root()
            );
            let path = elastos_common::localhost::rooted_localhost_fs_path(self.owner.path(), &uri)
                .unwrap();
            let raw = crate::auth::read_principal_root_object_resolved(
                self.owner.path(),
                context.root(),
                &uri,
                &path,
            )
            .unwrap();
            serde_json::from_slice(&raw).unwrap()
        }

        /// Writes raw state bytes at the context's root through the same
        /// principal-root object writer the Runtime uses.
        fn write_requests_state_bytes_for(&self, context: &HomeLaunchTokenContext, bytes: &[u8]) {
            let data_dir = self.owner.path();
            let root = context.root().localhost_root();
            let uri = format!("{root}/.AppData/ElastOS/Home/services-requests.json");
            let path = elastos_common::localhost::rooted_localhost_fs_path(data_dir, &uri).unwrap();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            crate::auth::write_principal_root_object_resolved(
                data_dir,
                context.root(),
                &uri,
                &path,
                bytes,
            )
            .unwrap();
        }

        fn owner_inbox_app(&self) -> axum::Router {
            let mut state = test_state(self.owner.path());
            state.provider_registry = Some(self.registry.clone());
            gateway_router(state)
        }

        async fn post_inbox_action(
            app: &axum::Router,
            token: &str,
            action_id: &str,
        ) -> (StatusCode, String) {
            let response = app
                .clone()
                .oneshot(
                    test_browser_request("localhost:61180", "null")
                        .method("POST")
                        .uri("/api/apps/inbox/actions")
                        .header("x-elastos-home-token", token)
                        .header(CONTENT_TYPE, "application/json")
                        .body(Body::from(json!({ "action_id": action_id }).to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = response.status();
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            (status, String::from_utf8_lossy(&body).into_owned())
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn another_principal_cannot_deny_or_cancel_the_owners_runs() {
        let fx = TwoRuntimes::start().await;
        let open = fx.create_run("seed-req-open", "qwen-local").await;
        assert_eq!(open["ok"], true, "{open}");
        let ops_before = fx.provider_ops().await;
        let intruder = passkey_authority_with_name_role_credential(
            fx.owner.path(),
            Some("Intruder"),
            crate::auth::RuntimePrincipalRole::Admin,
            "gateway-test-intruder-passkey",
        );
        let context = fx.resolved_context(
            &intruder.principal_id,
            &intruder.session_id,
            Some(intruder.proof_binding_id.clone()),
            &intruder.grant_id,
        );
        // The intruder's stored root carries a plaintext copy of the owner's
        // state, so the principal-scoped lookup must refuse it by name.
        let owner_state = fx.recorded_requests_state(&fx.owner_context());
        fx.write_requests_state_bytes_for(
            &context,
            &serde_json::to_vec_pretty(&owner_state).unwrap(),
        );
        let result = fx.deny_as(&context).await;
        assert_eq!(result.unwrap_err().to_string(), "service request not found");
        assert_eq!(fx.provider_ops().await, ops_before, "no cancel may follow");
        assert_eq!(
            fx.create_run("seed-req-still-open", "qwen-local").await["ok"],
            true,
            "the grant stays approved"
        );
        fx.shutdown().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_denial_that_could_not_be_saved_cancels_nothing() {
        use std::os::unix::fs::PermissionsExt;
        let fx = TwoRuntimes::start().await;
        let open = fx.create_run("seed-req-open", "qwen-local").await;
        assert_eq!(open["ok"], true, "{open}");
        let ops_before = fx.provider_ops().await;
        let state_dir = fx.requests_state_dir();
        let mode = std::fs::metadata(&state_dir).unwrap().permissions();
        std::fs::set_permissions(&state_dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        let result = fx.deny_as(&fx.owner_context()).await;
        std::fs::set_permissions(&state_dir, mode).unwrap();
        assert!(result.is_err(), "{result:?}");
        assert_eq!(fx.provider_ops().await, ops_before, "no cancel may follow");
        fx.shutdown().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_saved_denial_cancels_the_open_run_even_when_delivery_fails() {
        let fx = TwoRuntimes::start().await;
        let open = fx.create_run("seed-req-open", "qwen-local").await;
        assert_eq!(open["ok"], true, "{open}");
        let open_run_id = run_id_for(&fx.remote_principal(), "seed-req-open");
        // No discovery runtime: the decision cannot be delivered, yet it is saved.
        let result = fx.deny_as(&fx.owner_context()).await;
        assert!(result.is_err(), "delivery failure surfaces: {result:?}");
        let cancel = fx.last_provider_call().await;
        assert_eq!(cancel["op"], "runs_cancel");
        assert_eq!(cancel["run_id"], open_run_id);
        assert_eq!(cancel["runtime_binding"]["grant_id"], fx.grant_id);
        let refused = fx.create_run("seed-req-after", "qwen-local").await;
        assert_eq!(refused["code"], "denied", "{refused}");
        fx.shutdown().await;
    }

    /// A subordinate gateway trusts its parent's DID. Launch verification
    /// builds that parent-signed token's root with `verified_device_signer`,
    /// which MUST NOT resolve, and a device principal has no stored record.
    /// The decision must use the verified root: save the denial there and
    /// cancel the open run.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_parent_signed_device_owner_records_its_denial_and_cancels_the_open_run() {
        let fx = TwoRuntimes::start().await;
        let open = fx.create_run("seed-req-open", "qwen-local").await;
        assert_eq!(open["ok"], true, "{open}");
        let open_run_id = run_id_for(&fx.remote_principal(), "seed-req-open");
        // The parent mints the token with its own device key. A subordinate
        // gateway receives it and trusts that DID, which is not the host's key.
        let parent = tempfile::tempdir().unwrap();
        let (_parent_key, parent_did) =
            elastos_identity::load_or_create_did(parent.path()).unwrap();
        let parent_context = local_home_launch_token_context(parent.path()).unwrap();
        let token =
            issue_home_launch_token_with_context(parent.path(), HOME_CAPSULE_ID, &parent_context)
                .unwrap();
        let verified =
            crate::api::gateway::gateway_home_token::require_home_launch_token_value_from_expected_did_for_test(
                fx.owner.path(),
                &token,
                &[HOME_CAPSULE_ID],
                parent_did.clone(),
                parent.path(),
            )
            .expect("a parent-signed device token verifies for the subordinate gateway");
        let context = verified.context;
        let principal = format!("device:{parent_did}");
        // The device root for that principal, written independently of the
        // resolver the verifier uses.
        let expected_root = format!(
            "localhost://Users/{}",
            hex::encode(&Sha256::digest(principal.as_bytes())[..12])
        );
        assert_eq!(verified.launch_context.executable_actor, HOME_CAPSULE_ID);
        assert_eq!(context.principal_id(), principal);
        assert_eq!(context.proof_binding_id(), None);
        assert_eq!(context.root().localhost_root(), expected_root);
        fx.write_requests_state_for(&context);
        let result = fx.deny_as(&context).await;
        assert!(result.is_err(), "delivery failure surfaces: {result:?}");
        assert_eq!(
            fx.recorded_requests_state(&context)["requests"][REQUEST_ID]["status"],
            "denied"
        );
        let cancel = fx.last_provider_call().await;
        assert_eq!(cancel["op"], "runs_cancel");
        assert_eq!(cancel["run_id"], open_run_id);
        fx.shutdown().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn inbox_revoke_cancels_the_open_run_after_the_owner_saves_denial() {
        let fx = TwoRuntimes::start().await;
        let open = fx.create_run("seed-req-open", "qwen-local").await;
        assert_eq!(open["ok"], true, "{open}");
        let open_run_id = run_id_for(&fx.remote_principal(), "seed-req-open");
        let app = fx.owner_inbox_app();
        let (status, _) = home_test_post_json(
            &app,
            "/api/apps/home/launch",
            &fx.authority.home_token,
            "http://localhost:61180",
            json!({ "target": INBOX_CAPSULE_ID }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let token = app_token_for_authority(fx.owner.path(), INBOX_CAPSULE_ID, &fx.authority);
        let (status, inbox) =
            home_test_get_json(&app, "/api/apps/inbox/summary", &token, "null").await;
        assert_eq!(status, StatusCode::OK, "{inbox}");
        assert_eq!(inbox["notifications"]["unread_count"], 0, "{inbox}");
        assert_eq!(inbox["notifications"]["attention_count"], 0, "{inbox}");
        let grant = inbox["notifications"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["kind"] == "service_access_grant")
            .expect("owner Inbox should show the approved model grant");
        assert_eq!(grant["read"], true);
        assert_eq!(
            grant["action_ref"]["action_id"],
            format!("service-deny-request:{REQUEST_ID}")
        );
        let (status, body) = TwoRuntimes::post_inbox_action(
            &app,
            &token,
            &format!("service-deny-request:{REQUEST_ID}"),
        )
        .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
        assert!(
            body.contains("service access request delivery failed"),
            "{body}"
        );
        let cancel = fx.last_provider_call().await;
        assert_eq!(cancel["op"], "runs_cancel");
        assert_eq!(cancel["run_id"], open_run_id);
        assert_eq!(cancel["runtime_binding"]["grant_id"], fx.grant_id);
        let refused = fx.create_run("seed-req-after", "qwen-local").await;
        assert_eq!(refused["code"], "denied", "{refused}");
        let (status, inbox) =
            home_test_get_json(&app, "/api/apps/inbox/summary", &token, "null").await;
        assert_eq!(status, StatusCode::OK, "{inbox}");
        assert!(
            !inbox["notifications"]["entries"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["kind"] == "service_access_grant"),
            "{inbox}"
        );
        fx.shutdown().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn another_principal_cannot_revoke_the_owners_grant_from_inbox() {
        let fx = TwoRuntimes::start().await;
        let open = fx.create_run("seed-req-open", "qwen-local").await;
        assert_eq!(open["ok"], true, "{open}");
        let ops_before = fx.provider_ops().await;
        let app = fx.owner_inbox_app();
        let other = passkey_authority_with_name_role(
            fx.owner.path(),
            Some("other"),
            crate::auth::RuntimePrincipalRole::Guest,
        );
        let (status, _) = home_test_post_json(
            &app,
            "/api/apps/home/launch",
            &other.home_token,
            "http://localhost:61180",
            json!({ "target": INBOX_CAPSULE_ID }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let token = app_token_for_authority(fx.owner.path(), INBOX_CAPSULE_ID, &other);
        let (status, inbox) =
            home_test_get_json(&app, "/api/apps/inbox/summary", &token, "null").await;
        assert_eq!(status, StatusCode::OK, "{inbox}");
        assert!(
            !inbox["notifications"]["entries"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["kind"] == "service_access_grant"),
            "{inbox}"
        );
        let (status, body) = TwoRuntimes::post_inbox_action(
            &app,
            &token,
            &format!("service-deny-request:{REQUEST_ID}"),
        )
        .await;
        assert_ne!(status, StatusCode::OK, "{body}");
        assert_eq!(fx.provider_ops().await, ops_before, "no cancel may follow");
        assert_eq!(
            fx.create_run("seed-req-still-open", "qwen-local").await["ok"],
            true,
            "the grant stays approved"
        );
        fx.shutdown().await;
    }
}

// The provider journal prunes a run after its retention; the owning Runtime's
// record outlives it and answers the consumer's settlement read.
#[cfg(unix)]
#[tokio::test]
async fn a_pruned_run_settles_from_the_owners_record() {
    let fx = TwoRuntimes::start().await;
    // Run A settles through its events page; run B is never observed settling.
    let a = fx.create_run("seed-req-a", "qwen-local").await;
    assert_eq!(a["ok"], true, "{a}");
    let run_a = run_id_for(&fx.remote_principal(), "seed-req-a");
    for _ in 0..2 {
        let page = fx
            .run_operation("runs_events", &run_a, SEED_PRINCIPAL)
            .await;
        assert_eq!(page["ok"], true, "{page}");
    }
    assert_eq!(fx.run_record(&run_a)["terminal_status"], "completed");
    let b = fx.create_run("seed-req-b", "qwen-local").await;
    assert_eq!(b["ok"], true, "{b}");
    let run_b = run_id_for(&fx.remote_principal(), "seed-req-b");
    assert!(fx.run_record(&run_b)["terminal_status"].is_null());

    // The provider forgets both runs (journal pruned).
    fx.provider.run_owners.lock().unwrap().clear();

    let settled = fx.run_operation("runs_get", &run_a, SEED_PRINCIPAL).await;
    assert_eq!(settled["ok"], true, "{settled}");
    assert_eq!(settled["result"]["data"]["status"], "completed");
    assert_eq!(settled["result"]["data"]["terminal"]["status"], "completed");
    assert_eq!(settled["result"]["data"]["output_retained"], false);
    assert_eq!(
        settled["result"]["data"]["settlement_source"],
        "runtime_index"
    );
    let page = fx
        .run_operation("runs_events", &run_a, SEED_PRINCIPAL)
        .await;
    assert_eq!(page["ok"], true, "{page}");
    assert_eq!(page["result"]["data"]["has_more"], false);
    let events = page["result"]["data"]["events"].as_array().unwrap();
    assert_eq!(events.len(), 1, "{page}");
    assert_eq!(events[0]["kind"], "completed");
    assert_eq!(events[0]["data"]["output_retained"], false);
    assert_eq!(events[0]["terminal"], true);
    assert_eq!(page["result"]["data"]["output_retained"], false);
    assert_eq!(page["result"]["data"]["next_cursor"], 1);
    assert_eq!(page["result"]["data"]["settlement_source"], "runtime_index");

    let unknown = fx.run_operation("runs_get", &run_b, SEED_PRINCIPAL).await;
    assert_eq!(unknown["ok"], true, "{unknown}");
    assert_eq!(unknown["result"]["data"]["status"], "settlement_unknown");
    assert_eq!(
        unknown["result"]["data"]["terminal"]["status"],
        "settlement_unknown"
    );
    assert_eq!(
        fx.run_record(&run_b)["terminal_status"],
        "settlement_unknown"
    );

    // Another principal still learns nothing about either run.
    let foreign = fx
        .run_operation("runs_get", &run_a, OTHER_SEED_PRINCIPAL)
        .await;
    assert_eq!(foreign["code"], "denied", "{foreign}");
    fx.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_completed_run_does_not_dispatch_again_after_the_journal_is_pruned() {
    let fx = TwoRuntimes::start().await;
    let created = fx.create_run("seed-req-replay", "qwen-local").await;
    assert_eq!(created["ok"], true, "{created}");
    let run_id = run_id_for(&fx.remote_principal(), "seed-req-replay");
    for _ in 0..2 {
        let page = fx
            .run_operation("runs_events", &run_id, SEED_PRINCIPAL)
            .await;
        assert_eq!(page["ok"], true, "{page}");
    }
    assert_eq!(fx.run_record(&run_id)["terminal_status"], "completed");
    let creates_before = fx.create_count().await;
    assert_eq!(creates_before, 1);
    fx.provider.run_owners.lock().unwrap().clear();

    let retried = fx.create_run("seed-req-replay", "qwen-local").await;
    assert_eq!(retried["ok"], true, "{retried}");
    assert_eq!(retried["result"]["data"]["run_id"], run_id);
    assert_eq!(retried["result"]["data"]["status"], "completed");
    assert_eq!(
        retried["result"]["data"]["settlement_source"],
        "runtime_index"
    );
    assert_eq!(
        fx.create_count().await,
        creates_before,
        "replay after journal cleanup must not dispatch again"
    );
    fx.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_recorded_request_rejects_a_conflicting_offer_on_retry() {
    let fx = TwoRuntimes::start().await;
    let created = fx.create_run("seed-req-bind", "qwen-local").await;
    assert_eq!(created["ok"], true, "{created}");
    let run_id = run_id_for(&fx.remote_principal(), "seed-req-bind");
    let path = fx.owner.path().join("services-model-runs.json");
    let mut index: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    index["runs"][&run_id]["offer_id"] = json!("other-local");
    std::fs::write(&path, serde_json::to_vec(&index).unwrap()).unwrap();
    let retried = fx.create_run("seed-req-bind", "qwen-local").await;
    assert_eq!(retried["ok"], false, "{retried}");
    assert_eq!(retried["code"], "denied", "{retried}");
    assert_eq!(fx.create_count().await, 1);
    fx.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_provider_read_fault_stays_recoverable_instead_of_settling() {
    let fx = TwoRuntimes::start().await;
    let created = fx.create_run("seed-req-fault", "qwen-local").await;
    assert_eq!(created["ok"], true, "{created}");
    let run_id = run_id_for(&fx.remote_principal(), "seed-req-fault");
    for code in ["journal_corrupt", "internal_error", "not_initialized"] {
        *fx.provider.next_error.lock().unwrap() = Some(code.to_string());
        let get = fx.run_operation("runs_get", &run_id, SEED_PRINCIPAL).await;
        assert_eq!(get["ok"], false, "{code}: {get}");
        assert_eq!(get["code"], "provider_failure", "{code}: {get}");
        assert!(
            fx.run_record(&run_id)["terminal_status"].is_null(),
            "{code} must leave the owner record open"
        );
        *fx.provider.next_error.lock().unwrap() = Some(code.to_string());
        let events = fx
            .run_operation("runs_events", &run_id, SEED_PRINCIPAL)
            .await;
        assert_eq!(events["ok"], false, "{code}: {events}");
        assert_eq!(events["code"], "provider_failure", "{code}: {events}");
    }
    fx.shutdown().await;
}
#[cfg(unix)]
#[tokio::test]
async fn a_lost_create_reply_recovers_completed_output_from_the_journal() {
    let fx = TwoRuntimes::start().await;
    let created = fx.create_run("seed-req-output", "qwen-local").await;
    assert_eq!(created["ok"], true, "{created}");
    let run_id = run_id_for(&fx.remote_principal(), "seed-req-output");
    for _ in 0..2 {
        let page = fx.run_events(&run_id, 0).await;
        assert_eq!(page["ok"], true, "{page}");
    }
    assert_eq!(fx.run_record(&run_id)["terminal_status"], "completed");
    let creates_before = fx.create_count().await;
    assert_eq!(creates_before, 1);

    let retried = fx.create_run("seed-req-output", "qwen-local").await;
    assert_eq!(retried["ok"], true, "{retried}");
    assert_eq!(retried["result"]["data"]["run_id"], run_id);
    assert_eq!(retried["result"]["data"]["status"], "completed");
    assert_eq!(
        retried["result"]["data"]["terminal"]["output"]["text"],
        "hello"
    );
    assert_ne!(
        retried["result"]["data"]["settlement_source"],
        "runtime_index"
    );
    assert_eq!(fx.last_provider_call().await["op"], "runs_get");
    assert_eq!(
        fx.create_count().await,
        creates_before,
        "a lost create reply must not dispatch again while the journal exists"
    );
    fx.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn an_attached_events_cursor_settles_after_the_journal_is_pruned() {
    let fx = TwoRuntimes::start().await;
    let created = fx.create_run("seed-req-cursor", "qwen-local").await;
    assert_eq!(created["ok"], true, "{created}");
    let run_id = run_id_for(&fx.remote_principal(), "seed-req-cursor");
    let first = fx.run_events(&run_id, 0).await;
    assert_eq!(first["ok"], true, "{first}");
    assert_eq!(first["result"]["data"]["events"][1]["sequence"], 2);
    fx.provider.run_owners.lock().unwrap().clear();

    let settled = fx.run_events(&run_id, 2).await;
    assert_eq!(settled["ok"], true, "{settled}");
    assert_eq!(settled["result"]["data"]["events"][0]["sequence"], 3);
    assert_eq!(settled["result"]["data"]["events"][0]["terminal"], true);
    assert_eq!(settled["result"]["data"]["next_cursor"], 3);
    assert_eq!(
        settled["result"]["data"]["settlement_source"],
        "runtime_index"
    );
    let high = fx.run_events(&run_id, 7).await;
    assert_eq!(high["ok"], true, "{high}");
    assert_eq!(high["result"]["data"]["events"][0]["sequence"], 8);
    assert_eq!(high["result"]["data"]["next_cursor"], 8);
    fx.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_changed_input_is_rejected_before_and_after_journal_prune() {
    let fx = TwoRuntimes::start().await;
    let created = fx.create_run("seed-req-input", "qwen-local").await;
    assert_eq!(created["ok"], true, "{created}");
    let run_id = run_id_for(&fx.remote_principal(), "seed-req-input");
    assert!(!fx.run_record(&run_id)["input_hash"]
        .as_str()
        .unwrap()
        .is_empty());
    let changed = fx
        .create_run_as(
            "seed-req-input",
            "qwen-local",
            "assistant",
            json!({ "prompt": "other" }),
        )
        .await;
    assert_eq!(changed["ok"], false, "{changed}");
    assert_eq!(changed["code"], "denied", "{changed}");
    assert_eq!(fx.create_count().await, 1);
    assert!(fx.run_record(&run_id)["terminal_status"].is_null());

    fx.provider.run_owners.lock().unwrap().clear();
    let changed_again = fx
        .create_run_as(
            "seed-req-input",
            "qwen-local",
            "assistant",
            json!({ "prompt": "other" }),
        )
        .await;
    assert_eq!(changed_again["ok"], false, "{changed_again}");
    assert_eq!(changed_again["code"], "denied", "{changed_again}");
    assert_eq!(fx.create_count().await, 1);
    assert!(fx.run_record(&run_id)["terminal_status"].is_null());
    fx.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn assistant_and_home_agent_keeps_separate_runs_for_the_same_request_id() {
    let fx = TwoRuntimes::start().await;
    let assistant = fx.create_run("seed-req-shared", "qwen-local").await;
    let home_agent = fx
        .create_run_as(
            "seed-req-shared",
            "qwen-local",
            "home-agent",
            json!({ "prompt": "hello" }),
        )
        .await;
    assert_eq!(assistant["ok"], true, "{assistant}");
    assert_eq!(home_agent["ok"], true, "{home_agent}");
    let assistant_id = run_id_for_capsule(&fx.remote_principal(), "seed-req-shared", "assistant");
    let home_id = run_id_for_capsule(&fx.remote_principal(), "seed-req-shared", "home-agent");
    assert_ne!(assistant_id, home_id);
    assert_eq!(assistant["result"]["data"]["run_id"], assistant_id);
    assert_eq!(home_agent["result"]["data"]["run_id"], home_id);
    assert_eq!(fx.create_count().await, 2);
    assert!(fx.run_record(&assistant_id)["terminal_status"].is_null());
    assert!(fx.run_record(&home_id)["terminal_status"].is_null());
    assert_eq!(fx.run_record(&assistant_id)["capsule_id"], "assistant");
    assert_eq!(fx.run_record(&home_id)["capsule_id"], "home-agent");

    let result = crate::api::gateway::gateway_model_service::deny_grant_and_settle(
        Some(fx.registry.clone()),
        fx.owner.path(),
        &fx.owner_context(),
        None,
        REQUEST_ID,
    )
    .await;
    assert!(result.is_err(), "delivery failure surfaces: {result:?}");
    let cancels = fx
        .provider_ops()
        .await
        .iter()
        .filter(|op| *op == "runs_cancel")
        .count();
    assert_eq!(cancels, 2, "each capsule run must be cancelled");
    fx.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_legacy_record_refuses_changed_input_replay_while_the_journal_exists() {
    let fx = TwoRuntimes::start().await;
    let created = fx.create_run("seed-req-legacy", "qwen-local").await;
    assert_eq!(created["ok"], true, "{created}");
    let run_id = run_id_for(&fx.remote_principal(), "seed-req-legacy");
    fx.strip_record_input_hash(&run_id);
    assert!(fx.run_record(&run_id).get("input_hash").is_none());

    let changed = fx
        .create_run_as(
            "seed-req-legacy",
            "qwen-local",
            "assistant",
            json!({ "prompt": "other" }),
        )
        .await;
    assert_eq!(changed["ok"], false, "{changed}");
    assert_eq!(changed["code"], "request_unbound", "{changed}");
    assert_eq!(fx.create_count().await, 1);
    assert_eq!(fx.last_provider_call().await["op"], "offers_list");

    let got = fx.run_operation("runs_get", &run_id, SEED_PRINCIPAL).await;
    assert_eq!(got["ok"], true, "{got}");
    assert_eq!(got["result"]["data"]["status"], "running", "{got}");
    let page = fx.run_events(&run_id, 0).await;
    assert_eq!(page["ok"], true, "{page}");
    let cancel = fx
        .run_operation("runs_cancel", &run_id, SEED_PRINCIPAL)
        .await;
    assert_eq!(cancel["ok"], true, "{cancel}");
    fx.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_legacy_record_refuses_changed_input_replay_after_the_journal_is_pruned() {
    let fx = TwoRuntimes::start().await;
    let created = fx.create_run("seed-req-legacy-pruned", "qwen-local").await;
    assert_eq!(created["ok"], true, "{created}");
    let run_id = run_id_for(&fx.remote_principal(), "seed-req-legacy-pruned");
    fx.strip_record_input_hash(&run_id);
    fx.provider.run_owners.lock().unwrap().clear();

    let changed = fx
        .create_run_as(
            "seed-req-legacy-pruned",
            "qwen-local",
            "assistant",
            json!({ "prompt": "other" }),
        )
        .await;
    assert_eq!(changed["ok"], false, "{changed}");
    assert_eq!(changed["code"], "request_unbound", "{changed}");
    assert_eq!(fx.create_count().await, 1);

    let got = fx.run_operation("runs_get", &run_id, SEED_PRINCIPAL).await;
    assert_eq!(got["ok"], true, "{got}");
    assert_eq!(
        got["result"]["data"]["status"], "settlement_unknown",
        "{got}"
    );
    let page = fx.run_events(&run_id, 0).await;
    assert_eq!(page["ok"], true, "{page}");
    assert_eq!(
        page["result"]["data"]["events"][0]["kind"],
        "settlement_unknown"
    );
    fx.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn shared_hosted_offer_denies_fresh_creates_and_recovers_without_losing_old_runs() {
    use crate::api::model_provider_config::{HostedAiProvider, HostedOfferSave};
    let fx = TwoRuntimes::start().await;
    let id = "model:openrouter";
    crate::api::model_provider_config::save_hosted_offer(
        fx.owner.path(),
        None,
        HostedOfferSave {
            provider: HostedAiProvider::OpenRouter,
            api_key: "fixture-key",
            model: "fixture/model",
            expected_response_model: None,
            privacy: None,
            name: "Hosted fixture",
            instance_id: Some(id),
        },
    )
    .await
    .unwrap();
    let share = |enabled| {
        crate::api::model_provider_config::set_hosted_offer_share(
            fx.owner.path(),
            id,
            enabled,
            Some(HostedAiProvider::OpenRouter.share_terms_ack()),
        )
        .unwrap()
    };
    share(true);
    let hosted_scope = &[id];
    fx.write_request_record_with_expiry_and_offers("approved", now_ts() + 3600, hosted_scope);
    let created = fx.create_run("hosted-before-denial", id).await;
    assert_eq!(created["ok"], true, "{created}");
    let old_run = run_id_for(&fx.remote_principal(), "hosted-before-denial");
    assert_eq!(created["result"]["data"]["offer_id"], id);
    let baseline = fx.create_count().await;
    for case in [
        "wrong-principal",
        "unauthorized-grant",
        "expired",
        "paused",
        "revoked",
    ] {
        let mut remote = fx.remote(SEED_PRINCIPAL, "assistant");
        match case {
            "wrong-principal" => remote["principal_id"] = json!(OTHER_SEED_PRINCIPAL),
            "unauthorized-grant" => {
                remote["grant_id"] = json!(model_grant_id("unapproved-request"))
            }
            "expired" => fx.write_request_record_with_expiry_and_offers(
                "approved",
                now_ts() - 1,
                hosted_scope,
            ),
            "paused" => {
                share(false);
            }
            "revoked" => fx.write_request_record("denied"),
            _ => unreachable!(),
        }
        let denied = fx
            .call(
                "runs_create",
                json!({
                    "op":"runs_create", "offer_id":id, "operation":"text.generate",
                    "input":{"prompt":"fresh denial"}, "request_id":format!("hosted-{case}"),
                    "remote_model":remote,
                }),
            )
            .await;
        assert_eq!(denied["ok"], false, "{case}: {denied}");
        let expected_code = if case == "paused" {
            "offer_unavailable"
        } else {
            "denied"
        };
        assert_eq!(denied["code"], expected_code, "{case}: {denied}");
        assert_eq!(
            fx.create_count().await,
            baseline,
            "{case} dispatched upstream"
        );
        let settled = fx.run_operation("runs_get", &old_run, SEED_PRINCIPAL).await;
        assert_eq!(settled["ok"], true, "{case}: old run lost: {settled}");
        assert_eq!(settled["result"]["data"]["offer_id"], id);
        fx.write_request_record_with_expiry_and_offers("approved", now_ts() + 3600, hosted_scope);
        share(true);
    }
    let resumed = fx.create_run("hosted-after-regrant", id).await;
    assert_eq!(resumed["ok"], true, "{resumed}");
    assert_eq!(fx.create_count().await, baseline + 1);
    crate::api::model_provider_config::save_hosted_offer(
        fx.owner.path(),
        None,
        HostedOfferSave {
            provider: HostedAiProvider::OpenRouter,
            api_key: "fixture-key",
            model: "fixture/changed",
            expected_response_model: None,
            privacy: None,
            name: "Hosted fixture",
            instance_id: Some(id),
        },
    )
    .await
    .unwrap();
    *fx.provider.execution_revision.lock().unwrap() = Some(format!("sha256:{}", "b".repeat(64)));
    let changed = fx.create_run("hosted-after-model-change", id).await;
    assert_eq!(changed["code"], "offer_unavailable", "{changed}");
    assert_eq!(fx.create_count().await, baseline + 1);
    crate::api::model_provider_config::remove_hosted_offer(fx.owner.path(), None, id)
        .await
        .unwrap();
    let disconnected = fx.create_run("hosted-after-disconnect", id).await;
    assert_eq!(disconnected["ok"], false, "{disconnected}");
    assert_eq!(disconnected["code"], "offer_unavailable", "{disconnected}");
    assert_eq!(fx.create_count().await, baseline + 1);
    let old = fx.run_operation("runs_get", &old_run, SEED_PRINCIPAL).await;
    assert_eq!(old["ok"], true, "{old}");
    fx.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn an_active_grant_stays_active_while_another_home_holds_the_audit_lock() {
    let fx = TwoRuntimes::start().await;
    let other = tempfile::tempdir().unwrap();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let other_path = other.path().to_path_buf();
    let holder = std::thread::spawn(move || {
        crate::auth::hold_audit_activation_lock_for_test(&other_path, ready_tx, release_rx);
    });
    ready_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("other home acquired the audit lock");
    let created = fx
        .create_run("during-other-home-audit-lock", "qwen-local")
        .await;
    let _ = release_tx.send(());
    holder.join().expect("audit lock holder");
    assert_eq!(created["ok"], true, "{created}");
    fx.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn an_active_grant_stays_active_while_another_home_holds_the_principal_root_lock() {
    let fx = TwoRuntimes::start().await;
    let other = tempfile::tempdir().unwrap();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let other_path = other.path().to_path_buf();
    let holder = std::thread::spawn(move || {
        crate::auth::hold_principal_root_lock_for_test(&other_path, ready_tx, release_rx);
    });
    ready_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("other home acquired the principal-root lock");
    let created = fx
        .create_run("during-other-home-principal-root-lock", "qwen-local")
        .await;
    let _ = release_tx.send(());
    holder.join().expect("principal-root lock holder");
    assert_eq!(created["ok"], true, "{created}");
    fx.shutdown().await;
}

const AUTHORITY_TIMEOUT_MESSAGE: &str = "The Home could not check model access in time. Try again.";

fn scoped_create_request(fx: &TwoRuntimes, request_id: &str) -> Value {
    let mut remote = fx.remote(SEED_PRINCIPAL, "assistant");
    remote["refusal_scope"] = json!("invocation");
    json!({
        "op": "runs_create",
        "offer_id": "qwen-local",
        "operation": "text.generate",
        "input": {"prompt": "hello"},
        "request_id": request_id,
        "remote_model": remote,
    })
}

fn hold_home_audit_lock(
    path: &std::path::Path,
) -> (std::sync::mpsc::Sender<()>, std::thread::JoinHandle<()>) {
    let path = path.to_path_buf();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let holder = std::thread::spawn(move || {
        crate::auth::hold_audit_activation_lock_for_test(&path, ready_tx, release_rx);
    });
    ready_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("same Home acquired the audit lock");
    (release_tx, holder)
}

fn assert_authority_timeout_refusal(response: &Value, request: &Value) {
    assert_eq!(response["ok"], true, "{response}");
    assert_eq!(
        response["result"]["code"], "remote_model_invocation_refused",
        "{response}"
    );
    assert_eq!(
        response["result"]["reason"], "authority_timeout",
        "{response}"
    );
    assert_eq!(
        response["result"]["message"], AUTHORITY_TIMEOUT_MESSAGE,
        "{response}"
    );
    assert_eq!(response["result"]["refusal"]["dispatch"], "not_started");
    let mut expected =
        crate::api::gateway::gateway_model_service::invocation_refusal_binding(request).unwrap();
    expected["dispatch"] = json!("not_started");
    assert_eq!(response["result"]["refusal"], expected);
}

#[cfg(unix)]
#[tokio::test]
async fn a_same_home_authority_timeout_is_not_an_inactive_grant() {
    let fx = TwoRuntimes::start().await;
    let (release_tx, holder) = hold_home_audit_lock(fx.owner.path());
    fx.limit_looks(true);
    let listed = fx
        .call(
            "offers_list",
            json!({
                "op": "offers_list",
                "remote_model": fx.remote(SEED_PRINCIPAL, "assistant"),
            }),
        )
        .await;
    assert_eq!(listed["ok"], false, "{listed}");
    assert_eq!(listed["code"], "authority_timeout", "{listed}");
    assert_eq!(listed["error"], AUTHORITY_TIMEOUT_MESSAGE, "{listed}");
    let request = scoped_create_request(&fx, "during-same-home-audit-lock");
    let created = fx.call("runs_create", request.clone()).await;
    assert_authority_timeout_refusal(&created, &request);
    assert_eq!(fx.create_count().await, 0, "timeout dispatched a create");
    assert!(
        fx.provider_ops().await.is_empty(),
        "timeout called the provider"
    );
    release_tx
        .send(())
        .expect("release the same-home audit lock");
    holder.join().expect("audit lock holder");
    fx.limit_looks(false);
    let resumed = fx
        .create_run("after-same-home-audit-lock", "qwen-local")
        .await;
    assert_eq!(resumed["ok"], true, "{resumed}");
    assert_eq!(fx.create_count().await, 1);
    fx.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_same_home_authority_timeout_before_dispatch_releases_the_reservation() {
    let fx = TwoRuntimes::start().await;
    let owner = fx.owner.path().to_path_buf();
    let barrier = install_create_race_barrier(&owner, CreateRacePoint::BeforeDispatch);
    let request = scoped_create_request(&fx, "before-dispatch-same-home-timeout");
    let (created, _) = tokio::join!(fx.call("runs_create", request.clone()), async {
        barrier.wait_prepared().await;
        fx.limit_looks(true);
        let (release_tx, holder) = hold_home_audit_lock(&owner);
        barrier.release();
        tokio::time::sleep(Duration::from_secs(2)).await;
        release_tx
            .send(())
            .expect("release the same-home audit lock");
        holder.join().expect("audit lock holder");
    });
    // The next create uses this Home. The barrier would wait for a partner that is gone.
    drop(barrier);
    assert_authority_timeout_refusal(&created, &request);
    assert_eq!(
        fx.provider_ops()
            .await
            .iter()
            .filter(|op| *op == "runs_create")
            .count(),
        0,
        "pre-dispatch timeout dispatched a create"
    );
    assert!(fx
        .run_record(&run_id_for(
            &fx.remote_principal(),
            "before-dispatch-same-home-timeout"
        ))
        .is_null());
    let index_path = fx.owner.path().join("services-model-runs.json");
    let index: Value = serde_json::from_slice(&std::fs::read(&index_path).unwrap()).unwrap();
    assert!(
        index["pending"].as_object().unwrap().is_empty(),
        "reservation remained: {index}"
    );
    fx.limit_looks(false);
    let resumed = fx
        .create_run("after-pre-dispatch-timeout", "qwen-local")
        .await;
    assert_eq!(resumed["ok"], true, "{resumed}");
    fx.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_same_home_authority_timeout_after_dispatch_cancels_the_run() {
    let fx = TwoRuntimes::start().await;
    let owner = fx.owner.path().to_path_buf();
    let barrier = install_create_race_barrier(&owner, CreateRacePoint::BeforeCommit);
    let (created, _) = tokio::join!(
        fx.create_run("after-dispatch-same-home-timeout", "qwen-local"),
        async {
            barrier.wait_prepared().await;
            fx.limit_looks(true);
            let (release_tx, holder) = hold_home_audit_lock(&owner);
            barrier.release();
            tokio::time::sleep(Duration::from_secs(2)).await;
            release_tx
                .send(())
                .expect("release the same-home audit lock");
            holder.join().expect("audit lock holder");
        }
    );
    assert_eq!(created["ok"], true, "{created}");
    let run_id = run_id_for(&fx.remote_principal(), "after-dispatch-same-home-timeout");
    assert_eq!(fx.run_record(&run_id)["terminal_status"], "cancelled");
    let ops = fx.provider_ops().await;
    assert_eq!(
        ops.iter().filter(|op| *op == "runs_create").count(),
        1,
        "{ops:?}"
    );
    assert!(ops.iter().any(|op| *op == "runs_cancel"), "{ops:?}");
    fx.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_hosted_grant_serves_only_while_its_provider_is_an_admin() {
    use crate::api::model_provider_config::{HostedAiProvider, HostedOfferSave};
    let fx = TwoRuntimes::start().await;
    let named = "model:openrouter";
    let custom = "model:custom";
    assert!(!crate::api::model_provider_config::is_hosted_offer_id(
        custom
    ));
    crate::api::model_provider_config::save_hosted_offer(
        fx.owner.path(),
        None,
        HostedOfferSave {
            provider: HostedAiProvider::OpenRouter,
            api_key: "fixture-key",
            model: "fixture/model",
            expected_response_model: None,
            privacy: None,
            name: "Hosted fixture",
            instance_id: Some(named),
        },
    )
    .await
    .unwrap();
    crate::api::model_provider_config::set_hosted_offer_share(
        fx.owner.path(),
        named,
        true,
        Some(HostedAiProvider::OpenRouter.share_terms_ack()),
    )
    .unwrap();
    // No fixture saves a hosted offer under a custom id, so copy the shared
    // operator entry under one, as an operator-written config would hold it.
    let mut offers =
        crate::api::model_provider_config::load_model_provider_operator_offers(fx.owner.path())
            .unwrap();
    let mut operator_custom = offers
        .iter()
        .find(|offer| offer["id"] == named)
        .unwrap()
        .clone();
    operator_custom["id"] = json!(custom);
    offers.push(operator_custom);
    std::fs::write(
        fx.owner.path().join("providers/model-provider/config.json"),
        serde_json::to_vec(&json!({ "offers": offers })).unwrap(),
    )
    .unwrap();
    let list =
        || json!({ "op": "offers_list", "remote_model": fx.remote(SEED_PRINCIPAL, "assistant") });
    for id in [named, custom] {
        fx.write_request_record_with_expiry_and_offers("approved", now_ts() + 3600, &[id]);
        let listed = fx.call("offers_list", list()).await;
        assert_eq!(listed["result"]["data"]["offers"][0]["id"], id, "{listed}");
        let served = fx.create_run(&format!("{}-from-admin", &id[6..]), id).await;
        assert_eq!(served["ok"], true, "{served}");
    }
    let baseline = fx.create_count().await;

    // Demotion needs another admin to remain.
    passkey_authority_with_profile_role_credential(
        fx.owner.path(),
        "Other admin",
        crate::auth::RuntimePrincipalRole::Admin,
        "gateway-test-other-admin-passkey",
    );
    crate::agents::demote_passkey_and_stop_owner(
        fx.owner.path(),
        &fx.authority.proof_binding_id,
        now_ts(),
    )
    .unwrap();
    for (id, code) in [(named, "denied"), (custom, "offer_unavailable")] {
        fx.write_request_record_with_expiry_and_offers("approved", now_ts() + 3600, &[id]);
        let listed = fx.call("offers_list", list()).await;
        assert!(!listed.to_string().contains(id), "{listed}");
        let refused = fx
            .create_run(&format!("{}-after-demotion", &id[6..]), id)
            .await;
        assert_eq!(refused["ok"], false, "{refused}");
        assert_eq!(refused["code"], code, "{refused}");
    }
    assert_eq!(
        fx.create_count().await,
        baseline,
        "demoted grant dispatched"
    );

    // The same principal's grant for its local model is unaffected.
    fx.write_request_record("approved");
    let local = fx.create_run("local-after-demotion", "qwen-local").await;
    assert_eq!(local["ok"], true, "{local}");
    fx.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn an_admin_with_two_passkeys_serves_local_and_hosted_model_grants() {
    use crate::api::model_provider_config::{HostedAiProvider, HostedOfferSave};
    let fx = TwoRuntimes::start().await;
    let hosted = "model:openrouter";
    crate::api::model_provider_config::save_hosted_offer(
        fx.owner.path(),
        None,
        HostedOfferSave {
            provider: HostedAiProvider::OpenRouter,
            api_key: "fixture-key",
            model: "fixture/model",
            expected_response_model: None,
            privacy: None,
            name: "Hosted fixture",
            instance_id: Some(hosted),
        },
    )
    .await
    .unwrap();
    crate::api::model_provider_config::set_hosted_offer_share(
        fx.owner.path(),
        hosted,
        true,
        Some(HostedAiProvider::OpenRouter.share_terms_ack()),
    )
    .unwrap();
    add_second_active_passkey(
        fx.owner.path(),
        &fx.authority.principal_id,
        crate::auth::RuntimePrincipalRole::Admin,
    );
    fx.write_request_record("approved");
    let local = fx.create_run("local-two-passkeys", "qwen-local").await;
    assert_eq!(local["ok"], true, "{local}");
    fx.write_request_record_with_expiry_and_offers("approved", now_ts() + 3600, &[hosted]);
    let served = fx.create_run("hosted-two-passkeys", hosted).await;
    assert_eq!(served["ok"], true, "{served}");
    let baseline = fx.create_count().await;

    // Records for one principal that disagree on role fail closed: not admin.
    let mut auth = crate::auth::load_auth_state(fx.owner.path()).unwrap();
    auth.principals
        .iter_mut()
        .find(|principal| {
            principal.proof_binding_id != fx.authority.proof_binding_id
                && principal.principal_id == fx.authority.principal_id
        })
        .unwrap()
        .role = crate::auth::RuntimePrincipalRole::Guest;
    crate::auth::save_auth_state(fx.owner.path(), &auth, None).unwrap();
    fx.write_request_record_with_expiry_and_offers("approved", now_ts() + 3600, &[hosted]);
    let refused = fx.create_run("hosted-mixed-roles", hosted).await;
    assert_eq!(refused["ok"], false, "{refused}");
    assert_eq!(refused["code"], "denied", "{refused}");
    assert_eq!(
        fx.create_count().await,
        baseline,
        "mixed-role grant dispatched"
    );
    fx.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn two_principals_holding_one_model_grant_are_refused_as_ambiguous() {
    let fx = TwoRuntimes::start().await;
    let served = fx.create_run("one-owner", "qwen-local").await;
    assert_eq!(served["ok"], true, "{served}");
    let baseline = fx.create_count().await;

    // A second admin principal that passes every other check and holds a
    // copy of the same approved request, so only ownership can refuse it.
    let carol = passkey_authority_with_profile_role_credential(
        fx.owner.path(),
        "Carol",
        crate::auth::RuntimePrincipalRole::Admin,
        "gateway-test-carol-passkey",
    );
    let (owner_key, owner_did) = elastos_identity::load_or_create_did(fx.owner.path()).unwrap();
    let (seed_key, _) = elastos_identity::load_or_create_did(fx.seed.path()).unwrap();
    let (trusted_key, _) = generate_keypair();
    let carol_profile = load_profile_for_authority(fx.owner.path(), &carol);
    let carol_root = crate::auth::principal_localhost_root(&carol.principal_id);
    let store = CollaborationContactStore::new(
        fx.owner.path(),
        &carol.principal_id,
        &carol_root,
        configured_discovery_network_profile_for_test(&trusted_key, NETWORK),
        &carol_profile,
        &owner_did,
    )
    .unwrap();
    accept_seed_contact(&store, &owner_key, &carol_profile, &seed_key, &fx.seed_did);
    let now = now_ts();
    write_home_principal_object_json_for_authority(
        fx.owner.path(),
        &carol,
        "services-state.json",
        json!({
            "schema": "elastos.services.state/v1",
            "principal_id": carol.principal_id,
            "localhost_root": carol_root,
            "updated_at": now,
            "local_offer_ids": ["local:provider:model"],
        }),
    );
    write_home_principal_object_json_for_authority(
        fx.owner.path(),
        &carol,
        "services-requests.json",
        json!({
            "schema": "elastos.services.requests/v1",
            "principal_id": carol.principal_id,
            "localhost_root": carol_root,
            "updated_at": now,
            "requests": { REQUEST_ID: {
                "request_id": REQUEST_ID,
                "offer_id": "local:provider:model",
                "service_uri": "elastos://peer/model",
                "service_kind": "remote_model",
                "service_display_name": "Carol model",
                "requester_peer_id": fx.seed_node.endpoint.id().to_string(),
                "requester_did": fx.seed_did,
                "requester_principal_id": SEED_PRINCIPAL,
                "requester_display_name": "Seed",
                "created_at": now,
                "updated_at": now,
                "status": "approved",
                "authenticated_request": true,
                "grant_expires_at": now + 3600,
                "approved_offer_ids": ["qwen-local"],
                "approved_offer_revision": format!("sha256:{}", "a".repeat(64)),
            } },
        }),
    );
    // The run from before is judged by the same rule as a new one.
    let run_id = run_id_for(&fx.remote_principal(), "one-owner");
    let read = fx.run_operation("runs_get", &run_id, SEED_PRINCIPAL).await;
    let error = &read["result"]["data"]["terminal"]["error"];
    assert_eq!(error["code"], SHARE_ENDED, "{read}");
    let refused = fx.create_run("two-owners", "qwen-local").await;
    assert_eq!(refused["ok"], false, "{refused}");
    assert_eq!(refused["code"], "denied", "{refused}");
    assert_eq!(
        fx.create_count().await,
        baseline,
        "ambiguous grant dispatched"
    );
    fx.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn remote_model_expired_request_records_the_provider_refusal_phase() {
    let fx = TwoRuntimes::start().await;
    let mut remote = fx.remote(SEED_PRINCIPAL, "assistant");
    remote["refusal_scope"] = json!("invocation");
    let request = json!({
        "op":"runs_create", "request_id":"request-pruned", "offer_id":"qwen-local",
        "operation":"text.generate", "input":{"prompt":"kept draft"}, "remote_model":remote,
    });
    *fx.provider.next_create_status_error.lock().unwrap() = Some(json!({
        "status":"error", "code":elastos_model_contract::MODEL_REQUEST_EXPIRED_CODE,
        "message":elastos_model_contract::MODEL_REQUEST_EXPIRED_MESSAGE,
    }));
    let baseline = fx.create_count().await;
    let refused = fx.call("runs_create", request.clone()).await;
    assert_eq!(refused["ok"], true, "{refused}");
    assert_eq!(refused["result"]["code"], "remote_model_invocation_refused");
    assert_eq!(refused["result"]["reason"], "request_expired");
    let mut expected =
        crate::api::gateway::gateway_model_service::invocation_refusal_binding(&request).unwrap();
    expected["dispatch"] = json!("provider_refused");
    assert_eq!(refused["result"]["refusal"], expected);
    assert_eq!(
        fx.create_count().await,
        baseline + 1,
        "provider was called once"
    );
    // Only this invocation is refused. Its reservation was released, so a
    // later explicit submission follows the normal provider path.
    let mut fresh_request = request.clone();
    fresh_request["request_id"] = json!(format!(
        "model-v1:{}:fresh-submission",
        crate::auth::now_ts().saturating_mul(1000)
    ));
    let accepted = fx.call("runs_create", fresh_request).await;
    assert_eq!(accepted["ok"], true, "{accepted}");
    assert_eq!(accepted["result"]["status"], "ok");
    let runs = fx.provider.run_owners.lock().unwrap().len();
    *fx.provider.next_create_status_error.lock().unwrap() = Some(json!({
        "status":"error", "code":"request_expired", "message":"different",
    }));
    let mut new_request = request.clone();
    new_request["request_id"] = json!("another-request");
    let ambiguous = fx.call("runs_create", new_request).await;
    assert_eq!(ambiguous["ok"], false, "{ambiguous}");
    assert!(ambiguous.get("result").is_none());
    assert_eq!(fx.provider.run_owners.lock().unwrap().len(), runs);
    fx.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn remote_model_refusal_proves_this_invocation_and_preserves_older_uncertainty() {
    let fx = TwoRuntimes::start().await;
    let mut remote = fx.remote(SEED_PRINCIPAL, "assistant");
    remote["refusal_scope"] = json!("invocation");
    let request = |id: &str| {
        json!({
            "op": "runs_create", "request_id": id, "offer_id": "qwen-local",
            "operation": "text.generate", "input": {"prompt":"tiny fixture"},
            "remote_model": remote,
        })
    };
    assert_eq!(
        fx.call("runs_create", request("old-accepted")).await["ok"],
        true
    );
    let baseline = fx.create_count().await;
    fx.write_request_record("denied");
    let refused = fx.call("runs_create", request("new-refused")).await;
    assert_eq!(refused["ok"], true, "{refused}");
    assert_eq!(refused["result"]["code"], "remote_model_invocation_refused");
    assert_eq!(
        refused["result"]["refusal"],
        crate::api::gateway::gateway_model_service::invocation_refusal_binding(&request(
            "new-refused"
        ))
        .unwrap()
    );
    assert_eq!(fx.create_count().await, baseline);
    let old = fx.call("runs_create", request("old-accepted")).await;
    assert_eq!(
        old["ok"], false,
        "older accepted request cannot become fresh refusal: {old}"
    );
    assert!(old.get("result").is_none());
    fx.write_request_record("approved");
    let forged_request = request("provider-forgery");
    *fx.provider.next_create_status_error.lock().unwrap() = Some(json!({
        "status":"error", "code":"remote_model_invocation_refused", "message":"denied",
        "reason":"denied", "refusal": crate::api::gateway::gateway_model_service::invocation_refusal_binding(&forged_request).unwrap(),
    }));
    let forged = fx.call("runs_create", forged_request).await;
    assert_eq!(
        forged["ok"], false,
        "provider cannot assert Runtime dispatch state: {forged}"
    );
    assert!(forged.get("result").is_none());
    assert_eq!(fx.create_count().await, baseline + 1);
    fx.shutdown().await;
}

// Who stops sharing a model stops it at once, for the runs that are open too.
#[cfg(unix)]
mod share_ends {
    use super::*;
    use crate::api::gateway::gateway_home_runtime::home_people_contact_id;
    use crate::api::gateway::gateway_model_service::{
        deny_grant_and_settle, has_run_keeper, look_after_model_runs, KeeperEnd, LooksRepeated,
    };
    use crate::collaboration_discovery_runtime::CollaborationDiscoveryService;

    const NOT_SHARED: &str = "This model is no longer shared with you, so the answer ended here.";
    const LOCAL: &str = "local:provider:model";

    impl TwoRuntimes {
        fn share_local_model(&self, shared: bool) {
            let offers: &[&str] = if shared { &[LOCAL] } else { &[] };
            write_home_principal_object_json_for_authority(
                self.owner.path(),
                &self.authority,
                "services-state.json",
                json!({
                    "schema": "elastos.services.state/v1",
                    "principal_id": self.authority.principal_id,
                    "localhost_root": self.localhost_root(),
                    "updated_at": now_ts(),
                    "local_offer_ids": offers,
                }),
            );
        }

        /// The approved request of the contact, with one field changed.
        fn change_request(&self, field: &str, value: Value) {
            self.write_request_record("approved");
            let context = self.owner_context();
            let uri = format!(
                "{}/.AppData/ElastOS/Home/services-requests.json",
                context.root().localhost_root()
            );
            let path = elastos_common::localhost::rooted_localhost_fs_path(self.owner.path(), &uri)
                .unwrap();
            let raw = crate::auth::read_principal_root_object_resolved(
                self.owner.path(),
                context.root(),
                &uri,
                &path,
            )
            .unwrap();
            let mut state: Value = serde_json::from_slice(&raw).unwrap();
            state["requests"][REQUEST_ID][field] = value;
            write_home_principal_object_json_for_authority(
                self.owner.path(),
                &self.authority,
                "services-requests.json",
                state,
            );
        }

        /// The owner's Home with its model's program, as its pages reach it.
        fn owner_state(&self) -> GatewayState {
            std::fs::create_dir_all(self.owner.path().join("bin")).unwrap();
            std::fs::write(self.owner.path().join("bin/model-provider"), b"").unwrap();
            let mut state = test_state(self.owner.path());
            state.provider_registry = Some(self.registry.clone());
            state
        }

        async fn owner_state_with_people(&self) -> GatewayState {
            let (key, _) = elastos_identity::load_or_create_did(self.owner.path()).unwrap();
            let (trusted_key, _) = generate_keypair();
            let service = CollaborationDiscoveryService::new(
                SigningKey::from_bytes(&key.to_bytes()),
                configured_discovery_network_profile_for_test(&trusted_key, NETWORK),
                Arc::new(ProviderRegistry::new()),
            )
            .await
            .unwrap();
            let mut state = self.owner_state();
            state.collaboration_discovery_service = Some(service);
            state
        }

        fn contact_store(&self) -> CollaborationContactStore {
            let (_, did) = elastos_identity::load_or_create_did(self.owner.path()).unwrap();
            let (trusted_key, _) = generate_keypair();
            CollaborationContactStore::new(
                self.owner.path(),
                &self.authority.principal_id,
                &self.localhost_root(),
                configured_discovery_network_profile_for_test(&trusted_key, NETWORK),
                &load_profile_for_authority(self.owner.path(), &self.authority),
                &did,
            )
            .unwrap()
        }

        /// The contact asks and has read the first words of the answer.
        async fn answer_begins(&self, request_id: &str, offer_id: &str) -> String {
            let created = self.create_run(request_id, offer_id).await;
            assert_eq!(created["ok"], true, "{created}");
            let run_id = run_id_for(&self.remote_principal(), request_id);
            let page = self.run_events(&run_id, 0).await;
            assert_eq!(page["result"]["data"]["events"][1]["sequence"], 2, "{page}");
            run_id
        }

        async fn cancelled_runs(&self) -> Vec<String> {
            let calls = self.provider.calls.lock().await;
            let cancels = calls.iter().filter(|call| call["op"] == "runs_cancel");
            cancels
                .map(|call| call["run_id"].as_str().unwrap().to_string())
                .collect()
        }

        /// Changes what Home keeps about the runs of contacts.
        fn change_run_index(&self, change: impl FnOnce(&mut serde_json::Map<String, Value>)) {
            let path = self.owner.path().join("services-model-runs.json");
            let mut index: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            change(index["runs"].as_object_mut().unwrap());
            std::fs::write(&path, serde_json::to_vec(&index).unwrap()).unwrap();
        }

        fn provider_status(&self, run_id: &str) -> String {
            self.provider.run_status.lock().unwrap()[run_id].clone()
        }

        /// Whatever the contact asks about the run, they read that it ended and
        /// why, and no more words of the answer.
        async fn assert_ended_for_the_contact(&self, run_id: &str) {
            let page = self.run_events(run_id, 2).await;
            assert_eq!(page["ok"], true, "{page}");
            let data = &page["result"]["data"];
            assert_eq!(data["events"].as_array().unwrap().len(), 1, "{page}");
            let end = &data["events"][0];
            assert_eq!(end["kind"], "cancelled", "{page}");
            assert!(end["sequence"].as_u64() > Some(2), "{page}");
            assert_eq!(
                (&end["terminal"], &data["has_more"]),
                (&json!(true), &json!(false))
            );
            assert_eq!(
                end["data"],
                json!({ "code": SHARE_ENDED, "message": NOT_SHARED })
            );
            for op in ["runs_get", "runs_cancel"] {
                let view = self.run_operation(op, run_id, SEED_PRINCIPAL).await;
                assert_eq!(view["ok"], true, "{op}: {view}");
                let view = &view["result"]["data"];
                assert_eq!(
                    (&view["run_id"], &view["status"]),
                    (&json!(run_id), &json!("cancelled"))
                );
                assert_eq!(
                    view["terminal"],
                    json!({ "status": "cancelled", "error": { "class": "cancelled",
                        "code": SHARE_ENDED, "message": NOT_SHARED } }),
                    "{op}"
                );
            }
        }
    }

    /// The local model in System, an online one in System, the choice in Sharing
    /// and the removal of an online connection: each ends the open answer before
    /// the owner reads that it is done.
    #[tokio::test]
    async fn stop_in_the_middle_of_an_answer_ends_it_at_once() {
        for (place, offer, stop) in [
            ("system", "qwen-local", LOCAL),
            ("system", "model:openrouter", "model:openrouter"),
            ("sharing", "qwen-local", LOCAL),
            ("connection", "model:openrouter", "model:openrouter"),
        ] {
            let fx = TwoRuntimes::start().await;
            share_hosted_openrouter(&fx).await;
            let ends = now_ts() + 3600;
            fx.write_request_record_with_expiry_and_offers("approved", ends, &[offer]);
            let run_id = fx.answer_begins("open", offer).await;
            assert!(fx.cancelled_runs().await.is_empty());
            let app = gateway_router(fx.owner_state());
            let (path, token, change) = match place {
                "system" => (
                    "/api/apps/system/ai-provider/share",
                    fx.authority.system_token.clone(),
                    json!({ "id": stop, "enabled": false }),
                ),
                "connection" => (
                    "/api/apps/system/ai-provider",
                    fx.authority.system_token.clone(),
                    json!({ "id": stop }),
                ),
                _ => (
                    "/api/apps/services/offers",
                    app_token_for_authority(fx.owner.path(), SERVICES_CAPSULE_ID, &fx.authority),
                    json!({ "offer_id": stop, "section": "mine", "selected": false }),
                ),
            };
            if place == "connection" {
                let removal = test_browser_request("localhost:61180", "null")
                    .method("DELETE")
                    .uri(path)
                    .header("x-elastos-home-token", token)
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(change.to_string()))
                    .unwrap();
                // This program takes no new settings, so Home answers that the
                // removal is not over. What contacts had open has ended.
                let answer = app.oneshot(removal).await.unwrap();
                assert_ne!(answer.status(), StatusCode::UNAUTHORIZED);
            } else {
                let (status, body) = home_test_post_json(&app, path, &token, "null", change).await;
                assert_eq!(status, StatusCode::OK, "{place} {offer}: {body}");
            }
            assert_eq!(
                fx.cancelled_runs().await,
                [run_id.as_str()],
                "{place} {offer}"
            );
            assert_eq!(fx.provider_status(&run_id), "cancelled");
            assert_eq!(fx.run_record(&run_id)["share_ended"], true);
            // Home answers by itself from here on.
            let asked = fx.provider_ops().await;
            fx.assert_ended_for_the_contact(&run_id).await;
            assert_eq!(fx.provider_ops().await, asked);
            fx.shutdown().await;
        }
    }

    /// The model's program refuses the cancel, or never answers it. The contact
    /// gets nothing more all the same, also after the model is shared again.
    #[tokio::test]
    async fn a_program_that_does_not_take_the_cancel_changes_nothing_for_the_contact() {
        let _repeated = LooksRepeated::begin();
        for ignores in ["refused", "silent"] {
            let fx = TwoRuntimes::start().await;
            let run_id = fx.answer_begins("open", "qwen-local").await;
            *fx.provider.ignores_cancel.lock().unwrap() = Some(ignores);
            let app = gateway_router(fx.owner_state());
            let stop = home_test_post_json(
                &app,
                "/api/apps/system/ai-provider/share",
                &fx.authority.system_token,
                "null",
                json!({ "id": LOCAL, "enabled": false }),
            );
            let (status, body) = tokio::time::timeout(Duration::from_secs(20), stop)
                .await
                .expect("Stop does not wait for the program");
            assert_eq!(status, StatusCode::OK, "{ignores}: {body}");
            assert_eq!(fx.provider_status(&run_id), "running", "{ignores}");
            fx.assert_ended_for_the_contact(&run_id).await;

            fx.share_local_model(true);
            fx.assert_ended_for_the_contact(&run_id).await;
            let again = fx.create_run("open", "qwen-local").await;
            let error = &again["result"]["data"]["terminal"]["error"];
            assert_eq!(error["code"], SHARE_ENDED, "{again}");
            assert_eq!(fx.create_count().await, 1, "{ignores}");
            assert!(fx.run_record(&run_id)["terminal_at"].is_null());

            // Home asks the program again by itself, until that says it stopped.
            assert!(fx.cancelled_runs().await.iter().all(|run| *run == run_id));
            *fx.provider.ignores_cancel.lock().unwrap() = None;
            fx.until_cancelled(&run_id).await;
            assert!(fx.run_record(&run_id)["terminal_at"].is_u64());
            let asked = fx.cancelled_runs().await.len();
            tokio::time::sleep(Duration::from_secs(11)).await;
            assert_eq!(fx.cancelled_runs().await.len(), asked, "{ignores}");
            let new = fx.create_run("new", "qwen-local").await;
            assert_eq!(new["result"]["data"]["status"], "running", "{new}");
            fx.shutdown().await;
        }
    }

    /// Nobody told the open run: Home was started again after the decision, or
    /// the decision came from the other side. The next look finds it out.
    #[tokio::test]
    async fn each_look_at_a_run_asks_whether_the_contact_may_still_have_it() {
        for decision in [
            "not shared",
            "denied",
            "over",
            "another model",
            "no contact",
            "not authenticated",
            "another service",
        ] {
            let fx = TwoRuntimes::start().await;
            let run_id = fx.answer_begins("open", "qwen-local").await;
            match decision {
                "not shared" => fx.share_local_model(false),
                "denied" => fx.write_request_record("denied"),
                "over" => fx.write_request_record_with_expiry("approved", now_ts() - 1),
                "another model" => {
                    let ends = now_ts() + 3600;
                    fx.write_request_record_with_expiry_and_offers("approved", ends, &["other"]);
                }
                "not authenticated" => fx.change_request("authenticated_request", json!(false)),
                "another service" => {
                    fx.change_request("service_uri", json!("elastos://peer/other"));
                }
                _ => {
                    let store = fx.contact_store();
                    let person = store.snapshot().unwrap().contacts()[0]
                        .remote_profile_did()
                        .to_string();
                    store.block_person(&person, "Seed", None, now_ts()).unwrap();
                }
            }
            fx.assert_ended_for_the_contact(&run_id).await;
            fx.until_cancelled(&run_id).await;
            assert_eq!(fx.cancelled_runs().await, [run_id.as_str()], "{decision}");
            fx.shutdown().await;
        }
    }

    /// A look that Home cannot make in time is no decision: the contact gets
    /// nothing now, and the answer goes on when Home can look again.
    #[tokio::test]
    async fn a_look_that_takes_too_long_ends_no_run_and_gives_nothing_out() {
        let fx = TwoRuntimes::start().await;
        let run_id = fx.answer_begins("open", "qwen-local").await;
        let (release, holder) = hold_home_audit_lock(fx.owner.path());
        fx.limit_looks(true);
        let page = fx.run_events(&run_id, 2).await;
        assert_eq!(page["ok"], false, "{page}");
        assert_eq!(page["code"], "authority_timeout", "{page}");
        assert!(!page.to_string().contains("hello"), "{page}");
        release.send(()).unwrap();
        holder.join().unwrap();
        fx.limit_looks(false);
        let record = fx.run_record(&run_id);
        assert!(record["share_ended"].is_null(), "{record}");
        assert!(record["terminal_at"].is_null(), "{record}");
        assert!(fx.cancelled_runs().await.is_empty());
        let page = fx.run_events(&run_id, 2).await;
        let end = &page["result"]["data"]["events"][0];
        assert_eq!(end["data"]["text"], "hello", "{page}");
        fx.shutdown().await;
    }

    /// The owner ends the access of one contact. The answer of the other one
    /// goes on, and so does the owner's own; the whole Stop then ends the other.
    #[tokio::test]
    async fn of_two_contacts_only_the_one_who_was_stopped_loses_the_answer() {
        const OTHER_REQUEST: &str = "request-model-2";
        const OTHER_PRINCIPAL: &str = "seed-principal-c";
        let fx = TwoRuntimes::start().await;
        share_hosted_openrouter(&fx).await;
        let (owner_key, _) = elastos_identity::load_or_create_did(fx.owner.path()).unwrap();
        let home = tempfile::tempdir().unwrap();
        let (key, did) = elastos_identity::load_or_create_did(home.path()).unwrap();
        let profile = load_profile_for_authority(fx.owner.path(), &fx.authority);
        // Later than the first contact, who was accepted three seconds back.
        let later = now_ts().saturating_sub(2);
        accept_contact(
            &fx.contact_store(),
            &owner_key,
            &profile,
            (&key, &did),
            later,
        );
        let node = crate::carrier::start_isolated_carrier_node_with_registry(
            &key,
            &did,
            home.path().to_path_buf(),
            None,
        )
        .await
        .unwrap();
        let now = now_ts();
        let request = |id: &str, peer: String, did: &str, principal: &str| {
            json!({
                "request_id": id, "offer_id": LOCAL, "service_uri": "elastos://peer/model",
                "service_kind": "remote_model", "service_display_name": "Mac model",
                "requester_peer_id": peer, "requester_did": did,
                "requester_principal_id": principal, "requester_display_name": "Contact",
                "created_at": now, "updated_at": now, "status": "approved",
                "authenticated_request": true, "grant_expires_at": now + 3600,
                "approved_offer_ids": ["qwen-local"],
                "approved_offer_revision": format!("sha256:{}", "a".repeat(64)),
            })
        };
        let seed = fx.seed_node.endpoint.id().to_string();
        write_home_principal_object_json_for_authority(
            fx.owner.path(),
            &fx.authority,
            "services-requests.json",
            json!({
                "schema": "elastos.services.requests/v1",
                "principal_id": fx.authority.principal_id,
                "localhost_root": fx.localhost_root(),
                "updated_at": now,
                "requests": {
                    REQUEST_ID: request(REQUEST_ID, seed, &fx.seed_did, SEED_PRINCIPAL),
                    OTHER_REQUEST:
                        request(OTHER_REQUEST, node.endpoint.id().to_string(), &did, OTHER_PRINCIPAL),
                },
            }),
        );
        let remote = json!({ "grant_id": model_grant_id(OTHER_REQUEST),
            "principal_id": OTHER_PRINCIPAL, "capsule_id": "assistant" });
        let other_run = run_id_for(&remote_principal_id(&did, OTHER_PRINCIPAL), "other");
        let read_other = |after: u64| {
            json!({ "op": "runs_events", "run_id": other_run, "after_sequence": after,
                "request_id": format!("events:{after}"), "remote_model": remote })
        };

        let stopped = fx.answer_begins("open", "qwen-local").await;
        let create = json!({ "op": "runs_create", "offer_id": "qwen-local",
            "operation": "text.generate", "input": { "prompt": "hello" },
            "request_id": "other", "remote_model": remote });
        let created = fx.call_from(&node.endpoint, "runs_create", create).await;
        assert_eq!(created["result"]["data"]["run_id"], other_run, "{created}");
        // What the owner asks their own model is in no list of contacts' runs.
        let own = "run:own";
        let running = "running".to_string();
        let status = &fx.provider.run_status;
        status.lock().unwrap().insert(own.into(), running.clone());

        let denied = deny_grant_and_settle(
            Some(fx.registry.clone()),
            fx.owner.path(),
            &fx.owner_context(),
            None,
            REQUEST_ID,
        )
        .await;
        assert!(denied.is_err(), "nobody can be told here: {denied:?}");
        assert_eq!(fx.cancelled_runs().await, [stopped.as_str()]);
        fx.assert_ended_for_the_contact(&stopped).await;
        let page = fx
            .call_from(&node.endpoint, "runs_events", read_other(0))
            .await;
        assert_eq!(
            page["result"]["data"]["events"][1]["data"]["text"], "lo",
            "{page}"
        );
        assert_eq!(fx.provider_status(&other_run), running);
        assert!(fx.run_record(&other_run)["share_ended"].is_null());

        // The owner stops another model. Home looks at the open run, and it goes on.
        stop_model_share(&fx, "model:openrouter").await;
        assert_eq!(fx.cancelled_runs().await.len(), 1);
        assert_eq!(fx.provider_status(&other_run), running);
        assert!(fx.run_record(&other_run)["share_ended"].is_null());

        // Neither contact reads the run of the other.
        let foreign = fx
            .run_operation("runs_get", &other_run, SEED_PRINCIPAL)
            .await;
        assert_eq!(foreign["code"], "denied", "{foreign}");

        let app = gateway_router(fx.owner_state());
        let stop = json!({ "id": LOCAL, "enabled": false });
        let path = "/api/apps/system/ai-provider/share";
        let token = &fx.authority.system_token;
        let (status, body) = home_test_post_json(&app, path, token, "null", stop).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(fx.cancelled_runs().await, [stopped, other_run.clone()]);
        let page = fx
            .call_from(&node.endpoint, "runs_events", read_other(2))
            .await;
        let end = &page["result"]["data"]["events"][0];
        assert_eq!(end["data"]["message"], NOT_SHARED, "{page}");
        assert_eq!(fx.provider_status(own), running);
        node.shutdown().await;
        fx.shutdown().await;
    }

    /// Whom the owner removes from People or blocks has nothing open any more
    /// when the owner reads that it is done.
    #[tokio::test]
    async fn a_contact_who_is_removed_or_blocked_loses_the_open_answer() {
        use elastos_compute::providers::screen::words::Service::Contacts;
        for how in ["remove", "block"] {
            let fx = TwoRuntimes::start().await;
            let run_id = fx.answer_begins("open", "qwen-local").await;
            let state = fx.owner_state_with_people().await;
            let person = fx.contact_store().snapshot().unwrap().contacts()[0]
                .remote_profile_did()
                .to_string();
            let whom = json!({ "id": home_people_contact_id(&person) });
            let context = fx.owner_context();
            let done = crate::api::gateway::people_service::answer(
                &state, &context, true, Contacts, how, whom,
            )
            .await;
            assert!(done.is_ok(), "{how}: {done:?}");
            assert_eq!(fx.cancelled_runs().await, [run_id.as_str()], "{how}");
            assert_eq!(fx.run_record(&run_id)["share_ended"], true, "{how}");
            fx.assert_ended_for_the_contact(&run_id).await;
            fx.shutdown().await;
        }
    }
    /// The access runs out, and nobody reads the answer any more. Home stops
    /// the program all the same.
    #[tokio::test]
    async fn home_ends_a_run_without_a_right_that_nobody_reads() {
        let _repeated = LooksRepeated::begin();
        let fx = TwoRuntimes::start().await;
        let run_id = fx.answer_begins("open", "qwen-local").await;
        fx.write_request_record_with_expiry("approved", now_ts() - 1);
        fx.until_cancelled(&run_id).await;
        assert_eq!(fx.run_record(&run_id)["share_ended"], true);
        fx.shutdown().await;
    }

    /// The contact is blocked while the program takes their question, and the
    /// program does not hear the cancel. The run is written down as ended.
    #[tokio::test]
    async fn a_question_on_its_way_ends_with_the_contact() {
        let fx = TwoRuntimes::start().await;
        *fx.provider.ignores_cancel.lock().unwrap() = Some("refused");
        let barrier = install_create_race_barrier(fx.owner.path(), CreateRacePoint::BeforeCommit);
        let (created, ()) = tokio::join!(fx.create_run("on-its-way", "qwen-local"), async {
            barrier.wait_prepared().await;
            let store = fx.contact_store();
            let person = store.snapshot().unwrap().contacts()[0]
                .remote_profile_did()
                .to_string();
            store.block_person(&person, "Seed", None, now_ts()).unwrap();
            barrier.release();
        });
        let run_id = run_id_for(&fx.remote_principal(), "on-its-way");
        assert_eq!(fx.run_record(&run_id)["share_ended"], true, "{created}");
        assert_eq!(fx.cancelled_runs().await, [run_id.as_str()]);
        let error = &created["result"]["data"]["terminal"]["error"];
        assert_eq!(error["code"], SHARE_ENDED, "{created}");
        fx.shutdown().await;
    }

    /// The program answers a question at once and whole. Whoever lost the right
    /// meanwhile does not get it, now or later. When Home cannot look in time, it
    /// gives nothing now, and the contact who still may reads it a moment later.
    #[tokio::test]
    async fn an_answer_that_is_whole_at_once_waits_for_the_look() {
        for ends in [true, false] {
            let fx = TwoRuntimes::start().await;
            let whole = run_view("run", "completed", "qwen-local");
            *fx.provider.next_create_data.lock().unwrap() = Some(json!({
                "status": "completed", "terminal": whole["data"]["terminal"] }));
            // The program goes on saying that it answered, also to a cancel.
            *fx.provider.answers_cancel.lock().unwrap() = Some("completed");
            let owner = fx.owner.path().to_path_buf();
            let barrier = install_create_race_barrier(&owner, CreateRacePoint::BeforeCommit);
            let (created, ()) = tokio::join!(fx.create_run("at-once", "qwen-local"), async {
                barrier.wait_prepared().await;
                if ends {
                    fx.write_request_record("denied");
                    return barrier.release();
                }
                fx.limit_looks(true);
                let (release, holder) = hold_home_audit_lock(&owner);
                barrier.release();
                tokio::time::sleep(Duration::from_secs(2)).await;
                release.send(()).unwrap();
                holder.join().unwrap();
                fx.limit_looks(false);
            });
            assert!(!created.to_string().contains("hello"), "{created}");
            let run_id = run_id_for(&fx.remote_principal(), "at-once");
            if ends {
                let error = &created["result"]["data"]["terminal"]["error"];
                assert_eq!(error["code"], SHARE_ENDED, "{created}");
                fx.assert_ended_for_the_contact(&run_id).await;
            } else {
                assert_eq!(created["code"], "authority_timeout", "{created}");
                let record = fx.run_record(&run_id);
                assert!(record["terminal_at"].is_null(), "{record}");
                let read = fx.run_operation("runs_get", &run_id, SEED_PRINCIPAL).await;
                let output = &read["result"]["data"]["terminal"]["output"];
                assert_eq!(output["text"], "hello", "{read}");
                assert_eq!(fx.run_record(&run_id)["terminal_status"], "completed");
            }
            fx.shutdown().await;
        }
    }

    /// Nobody has asked for longer than any answer takes, so Home looks seldom.
    /// A Stop or a denial that the program does not take is asked again in seconds.
    #[tokio::test]
    async fn a_cancel_that_fails_after_a_long_rest_is_soon_asked_again() {
        let _repeated = LooksRepeated::begin();
        for stop in [true, false] {
            let fx = TwoRuntimes::start().await;
            let run_id = fx.answer_begins("open", "qwen-local").await;
            *fx.provider.ignores_cancel.lock().unwrap() = Some("refused");
            let rests = Some(KeeperEnd::LongestTime);
            assert!(has_run_keeper(fx.owner.path(), rests));
            tokio::time::sleep(Duration::from_millis(500)).await;
            if stop {
                stop_model_share(&fx, LOCAL).await;
            } else {
                let (registry, context) = (Some(fx.registry.clone()), fx.owner_context());
                let home = fx.owner.path();
                let denied = deny_grant_and_settle(registry, home, &context, None, REQUEST_ID);
                assert!(denied.await.is_err(), "nobody can be told here");
            }
            let record = fx.run_record(&run_id);
            assert_eq!(record["share_ended"], true, "{record}");
            assert!(record["terminal_at"].is_null(), "{record}");
            *fx.provider.ignores_cancel.lock().unwrap() = None;
            fx.until_cancelled(&run_id).await;
            fx.shutdown().await;
        }
    }

    /// The list of online models is damaged. That says nothing about the local
    /// model, so its open answer ends when the owner stops sharing it.
    #[tokio::test]
    async fn a_damaged_list_of_online_models_keeps_no_local_run_open() {
        let fx = TwoRuntimes::start().await;
        let run_id = fx.answer_begins("open", "qwen-local").await;
        share_hosted_openrouter(&fx).await;
        let list = fx.owner.path().join("providers/model-provider/config.json");
        assert!(list.is_file());
        std::fs::write(&list, b"{").unwrap();
        fx.share_local_model(false);
        crate::api::gateway::gateway_model_service::end_open_runs(fx.owner.path()).await;
        assert_eq!(fx.cancelled_runs().await, [run_id.as_str()]);
        assert_eq!(fx.run_record(&run_id)["share_ended"], true);
        fx.assert_ended_for_the_contact(&run_id).await;
        fx.shutdown().await;
    }

    /// Home cannot write its list of runs. It stops the program all the same,
    /// and the contact gets nothing more.
    #[tokio::test]
    async fn a_list_that_cannot_be_written_stops_no_cancel() {
        let fx = TwoRuntimes::start().await;
        let run_id = fx.answer_begins("open", "qwen-local").await;
        // Home writes no list with more runs than it may have.
        let full = |runs: &mut serde_json::Map<String, Value>| {
            let mut settled = runs[&run_id].clone();
            settled["terminal_at"] = json!(now_ts());
            settled["terminal_status"] = json!("completed");
            for n in 0..512 {
                runs.insert(format!("run:sha256:{n:064x}"), settled.clone());
            }
        };
        fx.change_run_index(full);
        stop_model_share(&fx, LOCAL).await;
        assert_eq!(fx.cancelled_runs().await, [run_id.as_str()]);
        assert_eq!(fx.provider_status(&run_id), "cancelled");
        assert!(fx.run_record(&run_id)["share_ended"].is_null());
        // Nobody reads that it ended before that is sure to stay so.
        let page = fx.run_events(&run_id, 2).await;
        assert_eq!(page["code"], "provider_failure", "{page}");
        assert!(!page.to_string().contains("hello"), "{page}");
        fx.change_run_index(|runs| runs.retain(|known, _| *known == run_id));
        fx.assert_ended_for_the_contact(&run_id).await;
        fx.share_local_model(true);
        fx.assert_ended_for_the_contact(&run_id).await;
        fx.shutdown().await;
    }

    /// An answer is open from before Home began anew, or for longer than any
    /// answer takes. A Stop ends it before the contact asks about it, so sharing
    /// again does not bring it back.
    #[tokio::test]
    async fn a_stop_ends_a_run_that_is_open_from_long_before() {
        for outlasts in [KeeperEnd::NewProcess, KeeperEnd::LongestTime] {
            let fx = TwoRuntimes::start().await;
            let run_id = fx.answer_begins("open", "qwen-local").await;
            *fx.provider.ignores_cancel.lock().unwrap() = Some("refused");
            let begins_anew = matches!(outlasts, KeeperEnd::NewProcess);
            let kept = has_run_keeper(fx.owner.path(), Some(outlasts));
            assert_eq!(kept, !begins_anew);
            if begins_anew {
                let (trusted_key, _) = generate_keypair();
                let network = configured_discovery_network_profile_for_test(&trusted_key, NETWORK);
                look_after_model_runs(&fx.registry, fx.owner.path(), &network);
            }
            // The time in which a keeper whose time is over would go.
            tokio::time::sleep(Duration::from_millis(500)).await;
            stop_model_share(&fx, LOCAL).await;
            assert_eq!(fx.cancelled_runs().await, [run_id.as_str()]);
            assert_eq!(fx.run_record(&run_id)["share_ended"], true);
            fx.share_local_model(true);
            fx.assert_ended_for_the_contact(&run_id).await;
            fx.shutdown().await;
        }
    }

    /// An answer that was whole before the Stop stays with the contact. An open
    /// one from before Home wrote down which models are online ends with it.
    #[tokio::test]
    async fn a_whole_answer_stays_and_an_older_open_run_ends() {
        for offer in ["qwen-local", "model:openrouter"] {
            let fx = TwoRuntimes::start().await;
            share_hosted_openrouter(&fx).await;
            let ends = now_ts() + 3600;
            fx.write_request_record_with_expiry_and_offers("approved", ends, &[offer]);
            let whole = fx.answer_begins("whole", offer).await;
            let last = fx.run_events(&whole, 2).await;
            assert_eq!(last["result"]["data"]["events"][0]["terminal"], true);
            let older = fx.answer_begins("older", offer).await;
            fx.change_run_index(|runs| {
                let run = runs[&older].as_object_mut().unwrap();
                assert!(run.remove("offer_is_hosted").is_some());
            });
            // The other kind of model stays shared, and does not count.
            let id = if offer == "qwen-local" { LOCAL } else { offer };
            stop_model_share(&fx, id).await;
            assert_eq!(fx.cancelled_runs().await, [older.as_str()], "{offer}");
            fx.assert_ended_for_the_contact(&older).await;
            let read = fx.run_operation("runs_get", &whole, SEED_PRINCIPAL).await;
            let output = &read["result"]["data"]["terminal"]["output"];
            assert_eq!(output["text"], "hello", "{offer}: {read}");
            fx.shutdown().await;
        }
    }
}
