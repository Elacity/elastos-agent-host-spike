//! System Start, through the gateway route and the Home Runtime's launch route.
//!
//! The admin's System token is a Home-hosted projection: its authority is
//! Home, and its selected resource and executable are both System. The
//! existing step-up ceremony accepts that shape and refuses a direct System
//! token. Start then presents the same token, so the step-up is bound to the
//! launch that authorizes the route.

use super::*;
use crate::agent_admission::tests::{installed_agent_host, Signed};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use elastos_identity::{IdentityStore, StoredCredential};
use p256::ecdsa::signature::Signer;
use sha2::Digest;
use std::cell::Cell;
use std::sync::Arc;
use std::time::Duration;

const BEGIN: &str = "/api/auth/passkey-step-up/begin";
const COMPLETE: &str = "/api/auth/passkey-step-up/complete";
const ENABLE: &str = "/api/apps/system/agents/enable";
const CREATE: &str = "/api/apps/system/agents/create";
const ACTIVATE: &str = "/api/apps/system/agents/activate";
const LAUNCH: &str = "/api/apps/system/agents/launch";
const STOP: &str = "/api/apps/system/agents/stop";
const RETIRE: &str = "/api/apps/system/agents/retire";
const HOST: &str = "agent-host";
const ORIGIN: &str = "http://localhost:61180";

struct Person {
    home_token: String,
    system_token: String,
    principal_id: String,
    proof_binding_id: String,
    session_id: String,
    key: p256::ecdsa::SigningKey,
    credential_id: String,
    sign_count: Cell<u32>,
}

struct RuntimeHost {
    task: tokio::task::JoinHandle<()>,
    seen: Arc<std::sync::Mutex<Vec<Value>>>,
    stops: Arc<std::sync::Mutex<Vec<Value>>>,
    runtime: Arc<crate::runtime::Runtime>,
    audit: Arc<elastos_runtime::primitives::audit::AuditLog>,
    pending: Arc<elastos_runtime::capability::pending::PendingRequestStore>,
    _providers: Arc<elastos_runtime::provider::ProviderRegistry>,
}

impl Drop for RuntimeHost {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct World {
    home: crate::installed_release::tests::Fixture,
    _scratch: tempfile::TempDir,
    app: Router,
    admin: Person,
    other: Person,
    guest: Person,
    runtime: RuntimeHost,
    agent_a: String,
    agent_b: String,
}

fn install_probe(data: &std::path::Path, version: &str) {
    use elastos_runtime::signature::{hash_content, sign_capsule, SigningKey};
    let dir = data.join("capsules").join(HOST);
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/components/a5-launch-probe");
    let wasm = std::fs::read(fixture.join("a5-launch-probe.component.wasm")).unwrap();
    let mut manifest: elastos_common::CapsuleManifest =
        serde_json::from_slice(&std::fs::read(fixture.join("capsule.json")).unwrap()).unwrap();
    manifest.name = HOST.to_string();
    manifest.version = version.to_string();
    manifest.signature = None;
    sign_capsule(
        &SigningKey::from_bytes(&[71; 32]),
        &mut manifest,
        &hash_content(&wasm),
    )
    .unwrap();
    std::fs::write(
        dir.join("capsule.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    std::fs::write(dir.join("a5-launch-probe.component.wasm"), wasm).unwrap();
}

fn cose_key(seed: u8) -> (p256::ecdsa::SigningKey, String) {
    let key = p256::ecdsa::SigningKey::from_slice(&[seed; 32]).unwrap();
    let point = key.verifying_key().to_encoded_point(false);
    let mut cose = Vec::with_capacity(77);
    cose.extend_from_slice(&[0xa5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21, 0x58, 0x20]);
    cose.extend_from_slice(point.x().unwrap());
    cose.extend_from_slice(&[0x22, 0x58, 0x20]);
    cose.extend_from_slice(point.y().unwrap());
    (key, URL_SAFE_NO_PAD.encode(cose))
}

fn add_person(
    data: &std::path::Path,
    store: &mut IdentityStore,
    seed: u8,
    name: &str,
    role: crate::auth::RuntimePrincipalRole,
) -> Person {
    let (key, public_key) = cose_key(seed);
    let credential_id = URL_SAFE_NO_PAD.encode(format!("agent-start-{seed}"));
    store.add_credential(StoredCredential {
        credential_id: credential_id.clone(),
        public_key: public_key.clone(),
        sign_count: 0,
        rp_id: "localhost".to_string(),
    });
    let now = crate::auth::now_ts();
    let binding = ProofBinding::passkey_webauthn(PasskeyWebAuthnBinding {
        credential_id: credential_id.clone(),
        public_key,
        sign_count: 0,
        user_verified: true,
        origin: ORIGIN.to_string(),
        rp_id: "localhost".to_string(),
        created_at: now,
        last_used_at: now,
        revoked_at: None,
    });
    let principal_id =
        crate::auth::passkey_credential_principal_id("localhost", &credential_id).unwrap();
    let principal = crate::auth::upsert_principal_for_binding_as_role_named(
        data,
        binding,
        principal_id,
        role,
        Some(name),
        now,
    )
    .unwrap();
    crate::auth::store_test_principal_root_protection(data, &principal.principal_id);
    let grant = AuthSessionGrantV1 {
        schema: AuthSessionGrantV1::SCHEMA.to_string(),
        grant_id: format!("grant:{}", uuid_like_token()),
        session_id: format!("auth:{}", uuid_like_token()),
        principal_did: None,
        principal_id: principal.principal_id.clone(),
        proof_binding_id: principal.proof_binding_id.clone(),
        issued_at: now,
        expires_at: now + 12 * 60 * 60,
        apps: vec![
            HOME_CAPSULE_ID.to_string(),
            PEOPLE_CAPSULE_ID.to_string(),
            SYSTEM_CAPSULE_ID.to_string(),
        ],
    };
    crate::auth::store_session_grant(data, grant.clone()).unwrap();
    let context = HomeLaunchTokenContext::for_test(
        grant.principal_id.clone(),
        grant.session_id.clone(),
        Some(grant.proof_binding_id.clone()),
        grant.grant_id.clone(),
        crate::auth::PrincipalKind::Human,
    );
    Person {
        home_token: issue_home_launch_token_for_auth_grant(data, HOME_CAPSULE_ID, &grant).unwrap(),
        system_token: issue_home_projection_launch_token_with_context(
            data,
            SYSTEM_CAPSULE_ID,
            SYSTEM_CAPSULE_ID,
            &context,
        )
        .unwrap(),
        principal_id: principal.principal_id,
        proof_binding_id: principal.proof_binding_id,
        session_id: grant.session_id,
        key,
        credential_id,
        sign_count: Cell::new(1),
    }
}

fn assertion(person: &Person, challenge: &str) -> Value {
    let count = person.sign_count.get();
    person.sign_count.set(count + 1);
    let client = serde_json::json!({
        "type": "webauthn.get",
        "challenge": challenge,
        "origin": ORIGIN,
    })
    .to_string();
    let mut auth = Sha256::digest(b"localhost").to_vec();
    auth.push(0x05);
    auth.extend_from_slice(&count.to_be_bytes());
    let mut signed = auth.clone();
    signed.extend_from_slice(&Sha256::digest(client.as_bytes()));
    let signature: p256::ecdsa::Signature = person.key.sign(&signed);
    json!({
        "id": person.credential_id,
        "rawId": person.credential_id,
        "type": "public-key",
        "response": {
            "clientDataJson": URL_SAFE_NO_PAD.encode(client.as_bytes()),
            "authenticatorData": URL_SAFE_NO_PAD.encode(auth),
            "signature": URL_SAFE_NO_PAD.encode(signature.to_der().as_bytes()),
            "userHandle": null,
        }
    })
}

async fn call(
    app: &Router,
    path: &str,
    token: &str,
    origin: &'static str,
    body: Option<Value>,
) -> (StatusCode, String) {
    let request = test_browser_request("localhost:61180", origin)
        .method("POST")
        .uri(path)
        .header("x-elastos-home-token", token)
        .header(CONTENT_TYPE, "application/json")
        .body(body.map_or_else(Body::empty, |body| Body::from(body.to_string())))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

async fn step_up(app: &Router, person: &Person, agent_id: &str) -> String {
    let (status, body) = call(
        app,
        BEGIN,
        &person.home_token,
        ORIGIN,
        Some(json!({
            "schema": "elastos.auth.passkey-step-up.begin.request/v1",
            "app_token": person.system_token,
            "operation": "agent.start",
            "request": { "agent_id": agent_id },
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "step-up begin: {body}");
    let begun: Value = serde_json::from_str(&body).unwrap();
    let ceremony = begun["ceremony_id"].as_str().unwrap();
    let challenge = begun["options"]["publicKey"]["challenge"].as_str().unwrap();
    let (status, body) = call(
        app,
        COMPLETE,
        &person.home_token,
        ORIGIN,
        Some(json!({
            "schema": "elastos.auth.passkey-step-up.complete.request/v1",
            "ceremony_id": ceremony,
            "response": assertion(person, challenge),
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "step-up complete: {body}");
    serde_json::from_str::<Value>(&body).unwrap()["step_up_token"]
        .as_str()
        .unwrap()
        .to_string()
}

async fn start(
    world: &World,
    person: &Person,
    agent_id: &str,
    step_up_token: &str,
) -> (StatusCode, String) {
    call(
        &world.app,
        LAUNCH,
        &person.system_token,
        "null",
        Some(json!({
            "agent_id": agent_id,
            "step_up_token": step_up_token,
        })),
    )
    .await
}

#[cfg(unix)]
#[tokio::test]
async fn unknown_steps_reach_the_owner() {
    let world = world().await;
    let session = "session-unknown-hop";
    let request = "request-unknown-hop";
    world
        .runtime
        .runtime
        .remember_unknown_for_test(session, &world.agent_a, request);
    let (status, body) = stop(&world, &world.admin, &world.agent_a).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let parsed: Value = serde_json::from_str(&body).unwrap();
    let named = parsed["unknown"]
        .as_array()
        .and_then(|steps| steps.first())
        .cloned()
        .unwrap_or_default();
    assert_eq!(named["session_id"], session, "{body}");
    assert_eq!(named["request_id"], request, "{body}");
    assert_eq!(named["outcome"], "unknown", "{body}");
}

async fn stop(world: &World, person: &Person, agent_id: &str) -> (StatusCode, String) {
    call(
        &world.app,
        STOP,
        &person.system_token,
        "null",
        Some(json!({ "agent_id": agent_id })),
    )
    .await
}

async fn live(world: &World) -> Vec<crate::runtime::RunningCapsuleInfo> {
    world
        .runtime
        .runtime
        .list_capsules()
        .await
        .into_iter()
        .filter(|info| info.ended_at.is_none())
        .collect()
}

fn live_principal(rows: &[crate::runtime::RunningCapsuleInfo], principal: &str) -> usize {
    rows.iter()
        .filter(|info| info.principal.as_deref() == Some(principal))
        .count()
}

/// The stop reason of every `capsule_stop` for this session, including one
/// whose agent fields are empty.
fn stop_reasons(
    world: &World,
    session: &str,
) -> Vec<elastos_runtime::primitives::audit::StopReason> {
    use elastos_runtime::primitives::audit::AuditEvent;
    world
        .runtime
        .audit
        .recent_events(usize::MAX)
        .into_iter()
        .filter_map(|event| match event {
            AuditEvent::CapsuleStop {
                capsule_id, reason, ..
            } if capsule_id == session => Some(reason),
            _ => None,
        })
        .collect()
}

fn audit_tuples(world: &World, kind: &str) -> Vec<(String, String, String, String, String)> {
    use elastos_runtime::primitives::audit::AuditEvent;
    world
        .runtime
        .audit
        .recent_events(usize::MAX)
        .into_iter()
        .filter_map(|event| match (kind, event) {
            (
                "launch",
                AuditEvent::CapsuleLaunch {
                    agent_id: Some(agent_id),
                    owner: Some(owner),
                    cid: Some(cid),
                    launch_id: Some(launch_id),
                    session_id: Some(session_id),
                    ..
                },
            )
            | (
                "stop",
                AuditEvent::CapsuleStop {
                    agent_id: Some(agent_id),
                    owner: Some(owner),
                    cid: Some(cid),
                    launch_id: Some(launch_id),
                    session_id: Some(session_id),
                    ..
                },
            ) => Some((agent_id, owner, cid, launch_id, session_id)),
            _ => None,
        })
        .collect()
}

fn plain_host_row(principal: &str) -> crate::runtime::RunningCapsuleInfo {
    crate::runtime::RunningCapsuleInfo {
        bundle_cid: None,
        id: "plain-host-session".to_string(),
        name: HOST.to_string(),
        status: "running".to_string(),
        capsule_type: elastos_common::CapsuleType::Wasm,
        handle: None,
        session_id: "plain-host-session".to_string(),
        principal: Some(principal.to_string()),
        cause: None,
        authority_settled: false,
        wipe_failed: false,
        ended_at: None,
    }
}

fn grant_payload(token: &str) -> Value {
    decode_home_launch_token_payload_for_test(token)
}

async fn guests(world: &World) -> usize {
    world.runtime.runtime.list_capsules().await.len()
}

fn mints(world: &World) -> u64 {
    agent_launch_grants_minted_for_test(&world.home.data)
}

struct RecordedRuntimePosts {
    launches: Arc<std::sync::Mutex<Vec<Value>>>,
    stops: Arc<std::sync::Mutex<Vec<Value>>>,
}

async fn record_capsule_post(
    axum::extract::State(seen): axum::extract::State<Arc<RecordedRuntimePosts>>,
    request: axum::http::Request<Body>,
    next: axum::middleware::Next,
) -> Response {
    let path = request.uri().path().to_string();
    let record = request.method() == axum::http::Method::POST
        && (path == "/api/capsules" || path == "/api/capsules/stop-agent");
    if !record {
        return next.run(request).await;
    }
    let (parts, body) = request.into_parts();
    let bytes = axum::body::to_bytes(body, usize::MAX)
        .await
        .unwrap_or_default();
    if let Ok(value) = serde_json::from_slice::<Value>(&bytes) {
        let slot = if path == "/api/capsules/stop-agent" {
            &seen.stops
        } else {
            &seen.launches
        };
        slot.lock().expect("recorded runtime posts").push(value);
    }
    next.run(axum::http::Request::from_parts(parts, Body::from(bytes)))
        .await
}

async fn serve_runtime(
    data: &std::path::Path,
    provider: elastos_compute::providers::ComponentProvider,
) -> RuntimeHost {
    use elastos_runtime::capability::{CapabilityManager, CapabilityStore, PendingRequestStore};
    use elastos_runtime::primitives::audit::AuditLog;
    use elastos_runtime::primitives::metrics::MetricsManager;
    use elastos_runtime::session::SessionRegistry;

    let storage = Arc::new(
        elastos_storage::providers::LocalFSProvider::new(data.join("agent-start-storage"))
            .await
            .unwrap(),
    );
    let runtime = Arc::new(crate::runtime::Runtime::with_providers_and_component(
        storage,
        Vec::new(),
        Some(Arc::new(provider)),
    ));
    runtime
        .configure_capsule_admission(data, &[], false)
        .await
        .unwrap();
    let audit = Arc::new(AuditLog::new());
    let kept_audit = audit.clone();
    let sessions = Arc::new(SessionRegistry::new(audit.clone()));
    let store = Arc::new(CapabilityStore::new());
    let manager = Arc::new(CapabilityManager::new(
        store.clone(),
        audit.clone(),
        Arc::new(MetricsManager::new()),
    ));
    let pending = Arc::new(PendingRequestStore::new(audit.clone()));
    // The probe's first bridge call waits on a capability request. Without
    // this, the guest ends before an owner's Stop can see a live row.
    let providers = Arc::new(elastos_runtime::provider::ProviderRegistry::new());
    runtime
        .set_provider_registry(
            providers.clone(),
            manager.clone(),
            pending.clone(),
            data.to_path_buf(),
        )
        .await;
    let secret = "agent-start-attach".to_string();
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let stops = Arc::new(std::sync::Mutex::new(Vec::new()));
    let router = crate::api::server::build_router(crate::api::server::ServerConfig {
        runtime: runtime.clone(),
        session_registry: sessions,
        capability_manager: manager,
        capability_store: store,
        pending_store: pending.clone(),
        namespace_store: None,
        provider_registry: None,
        audit_log: Some(audit),
        identity_state: None,
        docs_dir: None,
        addr: "127.0.0.1:0".to_string(),
        capsule_dir: None,
        data_dir: Some(data.to_path_buf()),
        local_apps_dir: Some(data.to_path_buf()),
        tls_config: None,
        supervisor: None,
        ready_tx: None,
        attach_secret: Some(secret.clone()),
        host_helpers: Vec::new(),
        agents_only: false,
        listener: None,
    })
    .unwrap()
    .layer(axum::middleware::from_fn_with_state(
        Arc::new(RecordedRuntimePosts {
            launches: seen.clone(),
            stops: stops.clone(),
        }),
        record_capsule_post,
    ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    let url = format!("http://{addr}");
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(2))
        .build()
        .unwrap();
    let mut healthy = false;
    for _ in 0..50 {
        if client
            .get(format!("{url}/api/health"))
            .send()
            .await
            .ok()
            .is_some_and(|response| response.status().is_success())
        {
            healthy = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(healthy, "the runtime launch route did not answer health");
    crate::runtime_control::write_runtime_coords(
        &crate::api::agent_plane::coords_path(data),
        &crate::runtime_control::RuntimeCoords {
            api_url: url,
            attach_secret: secret,
            pid: std::process::id(),
            runtime_kind: "agent".to_string(),
            binary_sha256: String::new(),
            policy_sha256: String::new(),
            dependency_sha256: String::new(),
            generation: String::new(),
            process_start: String::new(),
            home_url: String::new(),
        },
    )
    .unwrap();
    RuntimeHost {
        task,
        seen,
        stops,
        runtime,
        audit: kept_audit,
        pending,
        _providers: providers,
    }
}

/// The guest is live when its pending capability request exists, or a live
/// row remains. The wait yields; it does not sleep.
async fn guest_is_live(world: &World, agent_id: &str, session_id: &str) -> bool {
    let blocked = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let pending = world.runtime.pending.list_pending().await;
            if pending
                .iter()
                .any(|request| request.session_id.0 == session_id)
            {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .is_ok();
    blocked || live_principal(&live(world).await, agent_id) == 1
}

fn installed_probe() -> crate::installed_release::tests::Fixture {
    let mut home = installed_agent_host(Signed::ByPublisher);
    install_probe(&home.data, "0.1.0");
    crate::agent_admission::tests::publish_agent_folders(&mut home);
    home
}

#[test]
fn the_installed_agent_probe_has_its_own_signed_record() {
    let home = installed_probe();
    crate::agent_admission::verify_agent_host(&home.data, HOST).unwrap();
}

async fn world() -> World {
    world_on(elastos_compute::providers::ComponentProvider::new()).await
}

async fn world_on(provider: elastos_compute::providers::ComponentProvider) -> World {
    let home = installed_probe();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&home.data, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let mut store = IdentityStore::new(&home.data).unwrap();
    store.load().unwrap();
    let admin = add_person(
        &home.data,
        &mut store,
        7,
        "Start admin",
        crate::auth::RuntimePrincipalRole::Admin,
    );
    let other = add_person(
        &home.data,
        &mut store,
        8,
        "Other owner",
        crate::auth::RuntimePrincipalRole::Admin,
    );
    let guest = add_person(
        &home.data,
        &mut store,
        9,
        "Guest owner",
        crate::auth::RuntimePrincipalRole::Guest,
    );
    store.save().unwrap();
    let runtime = serve_runtime(&home.data, provider).await;
    let scratch = tempfile::tempdir().unwrap();
    let state = GatewayState {
        cache_dir: home.data.clone(),
        data_dir: home.data.clone(),
        ..test_state(scratch.path())
    };
    let app = gateway_router(state);
    let proof = step_up_token_for_app_context(
        &home.data,
        SYSTEM_CAPSULE_ID,
        &admin.system_token,
        "agents.enable",
        &json!({ "enabled": true }),
    );
    let allow = Some(json!({ "step_up_token": proof }));
    let (status, body) = call(&app, ENABLE, &admin.system_token, "null", allow).await;
    assert_eq!(status, StatusCode::OK, "enable: {body}");
    let created = |name: &str, request_id: &str| {
        json!({
            "display_name": name,
            "agent_host": HOST,
            "request_id": request_id,
        })
    };
    let (status, body) = call(
        &app,
        CREATE,
        &admin.system_token,
        "null",
        Some(created("Helper A", "request-a")),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "create A: {body}");
    let agent_a = serde_json::from_str::<Value>(&body).unwrap()["agent_id"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, body) = call(
        &app,
        CREATE,
        &admin.system_token,
        "null",
        Some(created("Helper B", "request-b")),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "create B: {body}");
    let agent_b = serde_json::from_str::<Value>(&body).unwrap()["agent_id"]
        .as_str()
        .unwrap()
        .to_string();
    for agent_id in [&agent_a, &agent_b] {
        let (status, body) = call(
            &app,
            ACTIVATE,
            &admin.system_token,
            "null",
            Some(json!({ "agent_id": agent_id, "active": true })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "activate {agent_id}: {body}");
    }
    World {
        home,
        _scratch: scratch,
        app,
        admin,
        other,
        guest,
        runtime,
        agent_a,
        agent_b,
    }
}

#[tokio::test]
async fn system_agent_launch_without_a_fresh_step_up_starts_zero_guests() {
    let world = world().await;
    let (status, body) = start(&world, &world.admin, &world.agent_a, "").await;
    assert_eq!(
        guests(&world).await,
        0,
        "a start without a fresh step-up started a guest: {status} {body}"
    );
    assert_eq!(
        mints(&world),
        0,
        "a start without a fresh step-up minted a grant: {status} {body}"
    );
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
}

#[tokio::test]
async fn system_agent_launch_step_up_for_one_agent_does_not_start_another() {
    let world = world().await;
    let token = step_up(&world.app, &world.admin, &world.agent_a).await;
    let (status, body) = start(&world, &world.admin, &world.agent_b, &token).await;
    assert_eq!(
        guests(&world).await,
        0,
        "a step-up for one agent started another: {status} {body}"
    );
    assert_eq!(
        mints(&world),
        0,
        "a step-up for one agent minted a grant for another: {status} {body}"
    );
    assert_ne!(status, StatusCode::OK, "{body}");
    let (status, body) = start(&world, &world.admin, &world.agent_a, &token).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "the unused token could not start its own agent: {body}"
    );
    assert_eq!(guests(&world).await, 1);
}

#[tokio::test]
async fn system_agent_launch_replayed_step_up_fails() {
    let world = world().await;
    let token = step_up(&world.app, &world.admin, &world.agent_a).await;
    let (status, body) = start(&world, &world.admin, &world.agent_a, &token).await;
    assert_eq!(status, StatusCode::OK, "first start: {body}");
    let (status, body) = start(&world, &world.admin, &world.agent_a, &token).await;
    assert_ne!(
        status,
        StatusCode::OK,
        "a replayed step-up started a guest: {body}"
    );
    assert_eq!(
        guests(&world).await,
        1,
        "a replayed step-up started another guest"
    );
    assert_eq!(mints(&world), 1, "a replayed step-up minted another grant");
    // The replay is refused before any signed start row: the chain still
    // holds one requested and one completed row, both bound to the one
    // step-up the first Start spent.
    let requested = signed_audit_rows(&world, "agent.start.requested");
    let completed = signed_audit_rows(&world, "agent.start.completed");
    assert_eq!(requested.len(), 1, "{requested:?}");
    assert_eq!(completed.len(), 1, "{completed:?}");
    let step_up_id = latest_step_up_id(&world);
    assert_eq!(
        requested[0].challenge_id.as_deref(),
        Some(step_up_id.as_str()),
        "the start rows do not bind to the spent step-up"
    );
    assert_eq!(completed[0].challenge_id, requested[0].challenge_id);
}

#[tokio::test]
async fn system_agent_launch_with_a_fresh_step_up_starts_one_short_agent_bound_guest() {
    let world = world().await;
    let token = step_up(&world.app, &world.admin, &world.agent_a).await;
    let (status, body) = start(&world, &world.admin, &world.agent_a, &token).await;
    let recorded = world
        .runtime
        .seen
        .lock()
        .expect("recorded launches")
        .clone();
    assert_eq!(
        recorded.len(),
        1,
        "a fresh start did not send one grant: {status} {body}"
    );
    let payload = grant_payload(recorded[0]["launch_grant"].as_str().unwrap());
    let resource = format!("elastos://agent/{}", world.agent_a);
    assert_eq!(
        payload["launch_context"]["selected_resource"].as_str(),
        Some(resource.as_str()),
        "the grant is not bound to this agent"
    );
    let iat = payload["iat"].as_u64().unwrap();
    let exp = payload["exp"].as_u64().unwrap();
    assert!(
        exp > iat && exp - iat <= 60,
        "the grant is not short: iat={iat} exp={exp}"
    );
    assert_eq!(
        payload["launch_context"]["executable_actor"].as_str(),
        Some(HOST)
    );
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(mints(&world), 1);
    assert_eq!(
        guests(&world).await,
        1,
        "a fresh step-up did not start one guest"
    );
    let answer: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(answer["agent_id"].as_str(), Some(world.agent_a.as_str()));
    assert_eq!(answer["status"], "starting");
    assert_eq!(answer["session_id"], answer["capsule_id"]);
    let grant = recorded[0]["launch_grant"].as_str().unwrap();
    assert!(
        !body.contains(grant),
        "the start response carried the internal grant"
    );
    let running = world.runtime.runtime.list_capsules().await;
    assert_eq!(running[0].name, HOST);
    assert_eq!(
        running[0].principal.as_deref(),
        Some(world.agent_a.as_str())
    );
}

/// The signed row says how far the start got, in the Runtime's own word.
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[tokio::test]
async fn an_agent_whose_worker_is_ready_is_signed_as_ready_to_run() {
    let told = Arc::new(tokio::sync::Semaphore::new(1));
    let worker = crate::worker_load_installed_tests::workers_that_wait(told, true);
    let in_process = elastos_compute::providers::ComponentProvider::new();
    for (provider, reached) in [(worker, "ready to run"), (in_process, "starting")] {
        let world = world_on(provider).await;
        let token = step_up(&world.app, &world.admin, &world.agent_a).await;
        let (status, body) = start(&world, &world.admin, &world.agent_a, &token).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let completed = signed_audit_rows(&world, "agent.start.completed");
        assert_eq!(completed.len(), 1, "{completed:?}");
        assert_eq!(completed[0].result, "ok");
        let reason: Value = serde_json::from_str(&completed[0].reason).unwrap();
        assert_eq!(reason["reached"], reached, "{reason}");
    }
}

/// An agent whose program its worker cannot compile never ran. The owner is
/// told so, the signed row says failed, and nothing of the start stays.
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[tokio::test]
async fn an_agent_that_cannot_be_compiled_is_not_signed_as_started() {
    let told = Arc::new(tokio::sync::Semaphore::new(1));
    let provider = crate::worker_load_installed_tests::workers_that_cannot_compile(told);
    let world = world_on(provider).await;
    let token = step_up(&world.app, &world.admin, &world.agent_a).await;
    let (status, body) = start(&world, &world.admin, &world.agent_a, &token).await;
    assert_ne!(status, StatusCode::OK, "{body}");
    let completed = signed_audit_rows(&world, "agent.start.completed");
    assert_eq!(completed.len(), 1, "{completed:?}");
    assert_eq!(completed[0].result, "failed", "{completed:?}");
    assert_eq!(guests(&world).await, 0);
}

fn stored_package(world: &World) -> crate::auth::AgentHostPackage {
    let stored = crate::agents::agent_record(&world.home.data, &world.agent_a).unwrap();
    stored.record.agent_host_package.unwrap()
}

/// An update brings new files of the agent's app. The agent made before it
/// starts with them, and its record names them from then on.
#[tokio::test]
async fn an_agent_starts_again_after_an_update_of_its_app() {
    let mut world = world().await;
    let made_with = stored_package(&world);
    install_probe(&world.home.data, "0.2.0");
    crate::agent_admission::tests::publish_agent_folders(&mut world.home);

    started(&world, &world.agent_a).await;
    let now = stored_package(&world);
    assert_ne!(now.bundle_cid, made_with.bundle_cid);
    let installed = crate::agent_admission::verify_agent_host(&world.home.data, HOST).unwrap();
    assert_eq!(&now, installed.package());
    let rows = signed_audit_rows(&world, "agent.record.host");
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(
        rows[0].principal_id.as_deref(),
        Some(world.agent_a.as_str())
    );

    // The next Start finds the record current and changes nothing more.
    let (status, body) = stop(&world, &world.admin, &world.agent_a).await;
    assert_eq!(status, StatusCode::OK, "stop: {body}");
    started(&world, &world.agent_a).await;
    assert_eq!(signed_audit_rows(&world, "agent.record.host").len(), 1);
}

/// Files that no signed release brought are not the agent's app, whatever name
/// they carry: the agent does not start and its record stays.
#[tokio::test]
async fn an_agent_does_not_start_with_files_no_release_brought() {
    let world = world().await;
    let made_with = stored_package(&world);
    install_probe(&world.home.data, "0.2.0");
    let token = step_up(&world.app, &world.admin, &world.agent_a).await;
    let (status, body) = start(&world, &world.admin, &world.agent_a, &token).await;
    assert_ne!(status, StatusCode::OK, "{body}");
    assert_eq!((guests(&world).await, mints(&world)), (0, 0), "{body}");
    assert_eq!(stored_package(&world), made_with);
    assert!(signed_audit_rows(&world, "agent.record.host").is_empty());
}

#[tokio::test]
async fn system_agent_launch_refuses_a_guest() {
    let world = world().await;
    let now = crate::auth::now_ts();
    let caller = crate::agents::Caller {
        principal_id: &world.guest.principal_id,
        proof_binding_id: &world.guest.proof_binding_id,
        session_id: &world.guest.session_id,
    };
    let created = crate::agents::create(
        &world.home.data,
        &caller,
        &crate::agents::CreateRequest {
            display_name: "Guest helper".to_string(),
            agent_host: HOST.to_string(),
            request_id: "request-guest".to_string(),
        },
        |host| crate::agent_admission::verify_agent_host(&world.home.data, host),
        now,
    )
    .unwrap();
    crate::agents::set_active(&world.home.data, &caller, &created.agent_id, true, now).unwrap();
    let token = step_up(&world.app, &world.guest, &created.agent_id).await;
    let (status, body) = start(&world, &world.guest, &created.agent_id, &token).await;
    assert_eq!(
        guests(&world).await,
        0,
        "a guest started an agent: {status} {body}"
    );
    assert_eq!(mints(&world), 0, "a guest minted a grant: {status} {body}");
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(body.contains("admin passkey required"), "{body}");
}

#[tokio::test]
async fn system_agent_launch_expired_step_up_starts_zero_guests() {
    let world = world().await;
    let token = step_up(&world.app, &world.admin, &world.agent_a).await;
    // 121 seconds is past Start's 120 second window and inside the token's
    // own 180 second lifetime, so this refuses because of the Start cap.
    advance_passkey_step_up_clock_for_test(&world.home.data, 121);
    let (status, body) = start(&world, &world.admin, &world.agent_a, &token).await;
    assert_eq!(
        guests(&world).await,
        0,
        "an expired step-up started a guest: {status} {body}"
    );
    assert_eq!(
        mints(&world),
        0,
        "an expired step-up minted a grant: {status} {body}"
    );
    assert_ne!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn system_agent_launch_other_owner_step_up_starts_zero_guests() {
    let world = world().await;
    let token = step_up(&world.app, &world.other, &world.agent_a).await;
    let (status, body) = start(&world, &world.admin, &world.agent_a, &token).await;
    assert_eq!(
        guests(&world).await,
        0,
        "another owner's step-up started an agent: {status} {body}"
    );
    assert_eq!(
        mints(&world),
        0,
        "another owner's step-up minted a grant: {status} {body}"
    );
    assert_ne!(status, StatusCode::OK, "{body}");
}

async fn started_by(world: &World, person: &Person, agent_id: &str) -> Value {
    let token = step_up(&world.app, person, agent_id).await;
    let (status, body) = start(world, person, agent_id, &token).await;
    assert_eq!(status, StatusCode::OK, "start {agent_id}: {body}");
    serde_json::from_str(&body).unwrap()
}

async fn started(world: &World, agent_id: &str) -> Value {
    let value = started_by(world, &world.admin, agent_id).await;
    // The launch route registers the row and its session record before it
    // answers. A Stop cannot miss a guest that is still live. Wait until that
    // row is visible, and fail here with the reason when it is not, rather
    // than letting a later Stop report 409.
    for _ in 0..40 {
        let rows = world.runtime.runtime.list_capsules().await;
        if rows
            .iter()
            .any(|info| info.ended_at.is_none() && info.principal.as_deref() == Some(agent_id))
        {
            return value;
        }
        let ended: Vec<_> = rows
            .iter()
            .filter(|info| info.principal.as_deref() == Some(agent_id))
            .map(|info| format!("{} cause={:?}", info.status, info.cause))
            .collect();
        if !ended.is_empty() {
            panic!(
                "Start answered for {agent_id} and that guest has already ended, so a Stop would 409. The row was registered before the answer; it is not missing. {ended:?} answer={value}"
            );
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!(
        "Start answered for {agent_id} and no row was registered. The launch route registers the row before it answers, so a Stop would 409 for a guest the owner was told had started. answer={value}"
    );
}

async fn runtime_stop(world: &World, body: Value) -> (StatusCode, String) {
    let response = crate::api::routes::stop_agent_session(
        axum::Extension(world.runtime.runtime.clone()),
        axum::Extension(world.runtime.audit.clone()),
        axum::body::Bytes::from(body.to_string()),
    )
    .await;
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

fn named_row(id: &str, principal: &str) -> crate::runtime::RunningCapsuleInfo {
    crate::runtime::RunningCapsuleInfo {
        bundle_cid: None,
        id: id.to_string(),
        name: HOST.to_string(),
        status: "running".to_string(),
        capsule_type: elastos_common::CapsuleType::Wasm,
        handle: None,
        session_id: id.to_string(),
        principal: Some(principal.to_string()),
        cause: None,
        authority_settled: false,
        wipe_failed: false,
        ended_at: None,
    }
}

#[tokio::test]
async fn owner_stop_stops_that_agents_row_and_writes_the_audit() {
    let world = world().await;
    let started = started(&world, &world.agent_a).await;
    let session = started["session_id"].as_str().unwrap().to_string();
    let (status, body) = stop(&world, &world.admin, &world.agent_a).await;
    assert_eq!(status, StatusCode::OK, "owner stop: {body}");
    let rows = live(&world).await;
    assert_eq!(
        live_principal(&rows, &world.agent_a),
        0,
        "the owner's stop left this agent's row running: {body}"
    );
    let launches = audit_tuples(&world, "launch");
    let stops = audit_tuples(&world, "stop");
    assert_eq!(
        stops, launches,
        "the stop audit does not record the start tuple"
    );
    assert_eq!(stops.len(), 1, "one stop record: {stops:?}");
    let reasons = stop_reasons(&world, &session);
    assert!(
        matches!(
            reasons.as_slice(),
            [elastos_runtime::primitives::audit::StopReason::Requested]
        ),
        "one owner stop writes one capsule_stop, and it was requested: {reasons:?}"
    );
    assert_eq!(stops[0].0, world.agent_a);
    assert_eq!(stops[0].1, world.admin.principal_id);
    assert!(!stops[0].2.is_empty(), "the host CID is empty");
    assert!(
        stops[0].3.starts_with("launch:"),
        "launch id {}",
        stops[0].3
    );
    assert_eq!(stops[0].4, session);
    let posted = world.runtime.stops.lock().expect("recorded stops").clone();
    assert_eq!(
        posted.len(),
        1,
        "the hop did not ask the Runtime once: {posted:?}"
    );
    assert_eq!(
        posted[0].as_object().map(|body| body.len()),
        Some(1),
        "the hop sent more than the agent id: {posted:?}"
    );
    assert_eq!(posted[0]["agent_id"], world.agent_a);
}

#[tokio::test]
async fn stop_of_agent_a_leaves_agent_b_running() {
    let world = world().await;
    started(&world, &world.agent_a).await;
    started(&world, &world.agent_b).await;
    let (status, body) = stop(&world, &world.admin, &world.agent_a).await;
    let rows = live(&world).await;
    assert!(
        status == StatusCode::OK
            && live_principal(&rows, &world.agent_a) == 0
            && live_principal(&rows, &world.agent_b) == 1,
        "stopping A stopped B: {status} {body} rows={rows:?}"
    );
}

#[tokio::test]
async fn stop_by_another_owner_or_a_guest_is_refused() {
    let world = world().await;
    started(&world, &world.agent_a).await;
    let (other_status, other_body) = stop(&world, &world.other, &world.agent_a).await;
    let (guest_status, guest_body) = stop(&world, &world.guest, &world.agent_a).await;
    let rows = live(&world).await;
    assert!(
        other_status != StatusCode::OK
            && guest_status != StatusCode::OK
            && live_principal(&rows, &world.agent_a) == 1,
        "other={other_status} {other_body} guest={guest_status} {guest_body} rows={rows:?}"
    );
    let guest_denial = crate::auth::load_auth_state(&world.home.data)
        .unwrap()
        .audit
        .into_iter()
        .find(|event| {
            event.event_type == "agent.stop.denied"
                && event.principal_id.as_deref() == Some(world.guest.principal_id.as_str())
        })
        .expect("guest denial");
    let reason: Value = serde_json::from_str(&guest_denial.reason).unwrap();
    assert_eq!(reason["agent_id"], world.agent_a);
    assert!(!guest_denial.signature.unwrap_or_default().is_empty());
}

#[tokio::test]
async fn stop_of_a_non_agent_capsule_with_the_hosts_name_is_refused() {
    let world = world().await;
    started(&world, &world.agent_a).await;
    world
        .runtime
        .runtime
        .register_capsule(plain_host_row(&world.admin.principal_id))
        .await;
    let (host_status, host_body) = stop(&world, &world.admin, HOST).await;
    let (status, body) = stop(&world, &world.admin, &world.agent_a).await;
    let rows = live(&world).await;
    assert!(
        host_status != StatusCode::OK
            && status == StatusCode::OK
            && live_principal(&rows, &world.agent_a) == 0
            && live_principal(&rows, &world.admin.principal_id) == 1
            && rows.iter().any(|row| row.name == HOST),
        "stopping the agent stopped the non-agent capsule with the host's name: host={host_status} {host_body} agent={status} {body} rows={rows:?}"
    );
}

#[tokio::test]
async fn two_starts_with_one_step_up_start_one_guest() {
    let world = world().await;
    let token = step_up(&world.app, &world.admin, &world.agent_a).await;
    let first = start(&world, &world.admin, &world.agent_a, &token);
    let second = start(&world, &world.admin, &world.agent_a, &token);
    let ((left_status, left_body), (right_status, right_body)) = tokio::join!(first, second);
    let oks = [left_status, right_status]
        .into_iter()
        .filter(|status| *status == StatusCode::OK)
        .count();
    assert_eq!(
        oks, 1,
        "two starts shared one step-up: {left_status} {left_body} / {right_status} {right_body}"
    );
    let rows = live(&world).await;
    assert_eq!(
        live_principal(&rows, &world.agent_a),
        1,
        "two starts shared one step-up and both guests are running"
    );
    assert_eq!(
        mints(&world),
        1,
        "two starts shared one step-up and both minted"
    );
}

#[tokio::test]
async fn a_live_row_without_a_matching_start_record_is_not_stopped() {
    let world = world().await;
    let started = started(&world, &world.agent_a).await;
    let session = started["session_id"].as_str().unwrap();
    world
        .runtime
        .runtime
        .register_capsule(named_row("orphan-session", &world.agent_a))
        .await;
    let (status, body) = stop(&world, &world.admin, &world.agent_a).await;
    let rows = live(&world).await;
    assert!(
        status == StatusCode::OK
            && live_principal(&rows, &world.agent_a) == 1
            && rows.iter().any(|row| row.id == "orphan-session"),
        "a row with no start record was stopped: {status} {body} rows={rows:?}"
    );
    assert_eq!(stop_reasons(&world, session).len(), 1, "{body}");
    world
        .runtime
        .runtime
        .register_capsule(named_row("mismatch-session", &world.agent_a))
        .await;
    world
        .runtime
        .runtime
        .insert_agent_session_for_test(crate::runtime::AgentSessionRecord {
            agent_id: world.agent_b.clone(),
            owner: world.admin.principal_id.clone(),
            host_cid: "cid".to_string(),
            launch_id: "launch:mismatch".to_string(),
            session_id: "mismatch-session".to_string(),
        })
        .await;
    let (status, body) = runtime_stop(&world, json!({ "agent_id": world.agent_a })).await;
    let rows = live(&world).await;
    assert!(
        status == StatusCode::CONFLICT
            && rows.iter().any(|row| row.id == "orphan-session")
            && rows.iter().any(|row| row.id == "mismatch-session")
            && body.contains("record"),
        "a row whose record names another agent was stopped: {status} {body} rows={rows:?}"
    );
}

#[tokio::test]
async fn owner_stop_reaches_a_guest_when_the_agent_or_the_home_is_off() {
    let world = world().await;
    started(&world, &world.agent_a).await;
    let (status, body) = call(
        &world.app,
        ACTIVATE,
        &world.admin.system_token,
        "null",
        Some(json!({ "agent_id": world.agent_a, "active": false })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "turn off: {body}");
    // Turning this agent off ends its guest. The old row left the guest live
    // so a later Stop could reach it. That is no longer the rule.
    assert_eq!(
        live_principal(&live(&world).await, &world.agent_a),
        0,
        "turning the agent off left its guest running"
    );
    let (other_status, other_body) = stop(&world, &world.other, &world.agent_a).await;
    assert_ne!(
        other_status,
        StatusCode::OK,
        "another owner stopped an agent that is off: {other_body}"
    );
    assert_eq!(
        live_principal(&live(&world).await, &world.agent_a),
        0,
        "the other owner's stop changed the guest"
    );
    let (status, body) = stop(&world, &world.admin, &world.agent_a).await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "stop after off already ended the guest: {body}"
    );
    assert!(
        body.contains("no running session") || body.contains("already stopped"),
        "{body}"
    );
    assert_eq!(live_principal(&live(&world).await, &world.agent_a), 0);

    started(&world, &world.agent_b).await;
    let (status, body) = call(
        &world.app,
        "/api/apps/system/agents/retire",
        &world.admin.system_token,
        "null",
        Some(json!({ "agent_id": world.agent_b })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "retire: {body}");
    assert_eq!(
        live_principal(&live(&world).await, &world.agent_b),
        0,
        "retire ended that guest"
    );
    let (status, body) = stop(&world, &world.admin, &world.agent_b).await;
    assert_eq!(status, StatusCode::CONFLICT, "stop while retired: {body}");
    assert!(
        body.contains("no running session") || body.contains("already stopped"),
        "{body}"
    );
    assert_eq!(live_principal(&live(&world).await, &world.agent_b), 0);

    let (status, body) = call(
        &world.app,
        ACTIVATE,
        &world.admin.system_token,
        "null",
        Some(json!({ "agent_id": world.agent_a, "active": true })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "turn on: {body}");
    let started = started(&world, &world.agent_a).await;
    let session = started["session_id"].as_str().unwrap().to_string();
    assert!(
        guest_is_live(&world, &world.agent_a, &session).await,
        "the guest was not live after the last start"
    );
    let (status, body) = call(
        &world.app,
        "/api/apps/system/agents/disable",
        &world.admin.system_token,
        "null",
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "turn agents off: {body}");
    let (other_status, other_body) = stop(&world, &world.other, &world.agent_a).await;
    assert_ne!(
        other_status,
        StatusCode::OK,
        "another owner stopped an agent while agents are off: {other_body}"
    );
    // This guest runs on the harness runtime. Off does not register that
    // runtime, so this test does not claim Off left the guest for a later
    // Stop. The product row is agents_off_ends_the_guest_ensure_running_started.
}

#[tokio::test]
async fn another_owner_cannot_retire_a_live_guest() {
    let world = world().await;
    started(&world, &world.agent_a).await;
    let (status, body) = call(
        &world.app,
        "/api/apps/system/agents/retire",
        &world.other.system_token,
        "null",
        Some(json!({ "agent_id": world.agent_a })),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::CONFLICT,
        "another owner's retire: {body}"
    );
    assert!(
        body.contains("the caller owns no agent with that id"),
        "{status} {body}"
    );
    assert_eq!(
        live_principal(&live(&world).await, &world.agent_a),
        1,
        "another owner's retire ended the guest: {status} {body}"
    );
}

#[tokio::test]
async fn a_second_stop_of_the_same_agent_is_not_a_server_error() {
    let world = world().await;
    let started = started(&world, &world.agent_a).await;
    let session = started["session_id"].as_str().unwrap().to_string();
    let first = stop(&world, &world.admin, &world.agent_a);
    let second = stop(&world, &world.admin, &world.agent_a);
    let ((left_status, left_body), (right_status, right_body)) = tokio::join!(first, second);
    for (status, body) in [(&left_status, &left_body), (&right_status, &right_body)] {
        assert_ne!(
            *status,
            StatusCode::INTERNAL_SERVER_ERROR,
            "a second stop returned 500: {left_status} {left_body} / {right_status} {right_body}"
        );
        assert!(
            *status == StatusCode::OK || *status == StatusCode::CONFLICT,
            "{status} {body}"
        );
    }
    assert_eq!(
        live_principal(&live(&world).await, &world.agent_a),
        0,
        "the two stops left the guest running: {left_status} {left_body} / {right_status} {right_body}"
    );
    let reasons = stop_reasons(&world, &session);
    assert!(
        matches!(
            reasons.as_slice(),
            [elastos_runtime::primitives::audit::StopReason::Requested]
        ),
        "two stops wrote more than one record: {reasons:?}"
    );
    let (status, body) = stop(&world, &world.admin, &world.agent_a).await;
    assert_ne!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    let refusal: serde_json::Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    assert!(
        status == StatusCode::CONFLICT
            && refusal["code"] == "agent_no_session"
            && refusal["reason"]
                .as_str()
                .is_some_and(|reason| reason.contains("no running session")),
        "a stop after the guest ended was not a coded refusal: {status} {body}"
    );
    assert_eq!(stop_reasons(&world, &session).len(), 1);
}

#[tokio::test]
async fn a_capsule_name_in_a_stop_request_is_refused() {
    let world = world().await;
    started(&world, &world.agent_a).await;
    let (status, body) = call(
        &world.app,
        STOP,
        &world.admin.system_token,
        "null",
        Some(json!({ "agent_id": world.agent_a, "name": HOST })),
    )
    .await;
    assert_ne!(status, StatusCode::OK, "{body}");
    assert!(body.contains("invalid"), "{status} {body}");
    assert_eq!(
        world.runtime.stops.lock().expect("recorded stops").len(),
        0,
        "a named stop reached the Runtime"
    );
    let (runtime_status, runtime_body) = runtime_stop(
        &world,
        json!({ "agent_id": world.agent_a, "capsule": HOST }),
    )
    .await;
    assert_eq!(
        runtime_status,
        StatusCode::BAD_REQUEST,
        "the Runtime accepted a capsule field: {runtime_body}"
    );
    assert_eq!(
        live_principal(&live(&world).await, &world.agent_a),
        1,
        "a stop that named a capsule ended the guest"
    );
}

#[tokio::test]
async fn the_runtime_refuses_a_stop_named_for_the_host() {
    let world = world().await;
    started(&world, &world.agent_a).await;
    world
        .runtime
        .runtime
        .register_capsule(plain_host_row(&world.admin.principal_id))
        .await;
    let (status, body) = runtime_stop(&world, json!({ "agent_id": HOST })).await;
    let rows = live(&world).await;
    assert!(
        status == StatusCode::NOT_FOUND
            && live_principal(&rows, &world.agent_a) == 1
            && live_principal(&rows, &world.admin.principal_id) == 1,
        "the Runtime stop named for the host selected a row: {status} {body} rows={rows:?}"
    );
    let (status, body) = runtime_stop(&world, json!({ "agent_id": world.agent_a })).await;
    let rows = live(&world).await;
    assert!(
        status == StatusCode::OK
            && live_principal(&rows, &world.agent_a) == 0
            && live_principal(&rows, &world.admin.principal_id) == 1,
        "stopping the agent by principal stopped the host-named row: {status} {body} rows={rows:?}"
    );
}

#[tokio::test]
async fn one_owners_stop_leaves_the_other_owners_agent_running() {
    let world = world().await;
    let (status, body) = call(
        &world.app,
        CREATE,
        &world.other.system_token,
        "null",
        Some(json!({
            "display_name": "Helper C",
            "agent_host": HOST,
            "request_id": "request-c",
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "other owner create: {body}");
    let agent_c = serde_json::from_str::<Value>(&body).unwrap()["agent_id"]
        .as_str()
        .unwrap()
        .to_string();
    let (status, body) = call(
        &world.app,
        ACTIVATE,
        &world.other.system_token,
        "null",
        Some(json!({ "agent_id": agent_c, "active": true })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "other owner activate: {body}");
    started_by(&world, &world.other, &agent_c).await;
    started(&world, &world.agent_a).await;
    let (status, body) = stop(&world, &world.admin, &world.agent_a).await;
    let rows = live(&world).await;
    assert!(
        status == StatusCode::OK
            && live_principal(&rows, &world.agent_a) == 0
            && live_principal(&rows, &agent_c) == 1
            && rows.iter().any(|row| row.name == HOST),
        "one owner's stop ended the other owner's agent: {status} {body} rows={rows:?}"
    );
}

/// Today a Start while a session is still running after Stop is accepted, and
/// a second live session is added. Stop's answer lists that row as stopped.
#[tokio::test]
async fn stop_that_does_not_end_says_stopping_and_start_is_refused() {
    let world = world().await;
    let agent = world.agent_a.clone();
    world
        .runtime
        .runtime
        .plant_open_agent_stop_for_test(&agent, "session-held")
        .await;
    let _limit = world
        .runtime
        .runtime
        .limit_stop_wait_for_test(std::time::Duration::from_millis(20));
    let (runtime_status, runtime_body) = runtime_stop(&world, json!({ "agent_id": &agent })).await;
    let (gateway_status, gateway_body) = stop(&world, &world.admin, &agent).await;
    let after_stop = live_principal(&live(&world).await, &agent);
    let token = step_up(&world.app, &world.admin, &agent).await;
    let (start_status, start_body) = start(&world, &world.admin, &agent, &token).await;
    let after_start = live_principal(&live(&world).await, &agent);
    let runtime_json: Value = serde_json::from_str(&runtime_body).unwrap_or(Value::Null);
    let gateway_json: Value = serde_json::from_str(&gateway_body).unwrap_or(Value::Null);
    let start_json: Value = serde_json::from_str(&start_body).unwrap_or(Value::Null);
    let runtime_stopped = runtime_json["stopped"]
        .as_array()
        .map(Vec::len)
        .unwrap_or(0);
    let runtime_stopping = runtime_json["stopping"]
        .get(0)
        .and_then(|row| row["status"].as_str());
    let gateway_stopped = gateway_json["stopped"]
        .as_array()
        .map(Vec::len)
        .unwrap_or(0);
    let gateway_stopping = gateway_json["stopping"]
        .get(0)
        .and_then(|row| row["status"].as_str());
    assert!(
        runtime_status == StatusCode::ACCEPTED
            && gateway_status == StatusCode::ACCEPTED
            && runtime_stopped == 0
            && runtime_stopping == Some("stopping")
            && gateway_stopped == 0
            && gateway_stopping == Some("stopping")
            && start_status == StatusCode::CONFLICT
            && start_json["code"] == "agent_stopping"
            && start_json["reason"] == "this agent is stopping"
            && after_stop == 1
            && after_start == 1,
        "today Stop says stopped and Start adds a session: runtime {runtime_status} {runtime_body}; gateway {gateway_status} {gateway_body}; after stop {after_stop}; start {start_status} {start_body}; after start {after_start}"
    );
}

/// A second Start while this agent has a live row is the running refusal.
/// The planted row stays the one live row.
#[tokio::test]
async fn a_second_start_is_agent_already_running() {
    let world = world().await;
    let agent = world.agent_a.clone();
    world
        .runtime
        .runtime
        .plant_open_agent_stop_for_test(&agent, "session-held")
        .await;
    let before = live_principal(&live(&world).await, &agent);
    let token = step_up(&world.app, &world.admin, &agent).await;
    let (status, body) = start(&world, &world.admin, &agent, &token).await;
    let after = live_principal(&live(&world).await, &agent);
    let json: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    assert!(
        status == StatusCode::CONFLICT
            && json["code"] == "agent_already_running"
            && json["reason"] == "this agent is already running"
            && before == 1
            && after == 1,
        "a second start was not the running refusal: {status} {body} before={before} after={after}"
    );
}

/// The signed audit rows of one event type, read the way a new process
/// reads them: from the Home's signed chain on disk.
fn signed_audit_rows(world: &World, event_type: &str) -> Vec<RuntimeAuditEventV1> {
    crate::auth::load_auth_state(&world.home.data)
        .unwrap()
        .audit
        .into_iter()
        .filter(|event| event.event_type == event_type)
        .collect()
}

/// Every signed audit row, in chain order.
fn signed_audit_events(world: &World) -> Vec<RuntimeAuditEventV1> {
    crate::auth::load_auth_state(&world.home.data)
        .unwrap()
        .audit
}

/// The step-up id the latest completed step-up ceremony spent, read from
/// that ceremony's own signed row.
fn latest_step_up_id(world: &World) -> String {
    let row = signed_audit_events(world)
        .into_iter()
        .rfind(|event| event.event_type == "auth.passkey_step_up.completed")
        .unwrap();
    serde_json::from_str::<Value>(&row.reason).unwrap()["step_up_id"]
        .as_str()
        .unwrap()
        .to_string()
}

/// Plants which occurrence numbers of this Home's signed agent appends
/// fail, so a test can reach a Start whose later row cannot be recorded
/// while the rows before and after it succeed.
fn fail_agent_lifecycle_audit_append_for_test(data_dir: &std::path::Path, occurrence: usize) {
    crate::api::gateway::gateway_agents::AGENT_AUDIT_APPEND_FAILURES
        .lock()
        .unwrap()
        .entry(data_dir.to_path_buf())
        .or_default()
        .insert(occurrence);
}

#[tokio::test]
async fn agents_audit_start_writes_requested_then_completed_ok_in_order() {
    let world = world().await;
    let token = step_up(&world.app, &world.admin, &world.agent_a).await;
    let (status, body) = start(&world, &world.admin, &world.agent_a, &token).await;
    assert_eq!(status, StatusCode::OK, "start: {body}");
    let answer: Value = serde_json::from_str(&body).unwrap();
    let requested = signed_audit_rows(&world, "agent.start.requested");
    let completed = signed_audit_rows(&world, "agent.start.completed");
    assert_eq!(requested.len(), 1, "one requested row: {requested:?}");
    assert_eq!(completed.len(), 1, "one completed row: {completed:?}");
    let (requested, completed) = (&requested[0], &completed[0]);
    let events = signed_audit_events(&world);
    let position = |row: &RuntimeAuditEventV1| {
        events
            .iter()
            .position(|event| event.event_id == row.event_id)
            .unwrap()
    };
    assert!(
        position(requested) < position(completed),
        "the requested row must come first"
    );
    assert_eq!(
        requested.principal_id.as_deref(),
        Some(world.admin.principal_id.as_str())
    );
    assert_eq!(
        completed.principal_id.as_deref(),
        Some(world.admin.principal_id.as_str())
    );
    let step_up_id = latest_step_up_id(&world);
    assert_eq!(
        requested.challenge_id.as_deref(),
        Some(step_up_id.as_str()),
        "the start rows bind to the spent step-up"
    );
    assert_eq!(completed.challenge_id, requested.challenge_id);
    let reason: Value = serde_json::from_str(&requested.reason).unwrap();
    assert_eq!(reason["agent_id"], world.agent_a);
    assert!(reason["launch_id"].as_str().unwrap().starts_with("launch:"));
    assert_eq!(reason["host_package"], HOST);
    let digest = reason["host_package_sha256"].as_str().unwrap();
    assert_eq!(digest.len(), 64, "{digest}");
    assert!(digest
        .chars()
        .all(|character| character.is_ascii_hexdigit()));
    assert_eq!(requested.capsule_id.as_deref(), Some(HOST));
    assert_eq!(
        completed.session_id.as_deref(),
        Some(answer["session_id"].as_str().unwrap())
    );
    assert_eq!(completed.result, "ok");
}

#[tokio::test]
async fn agents_audit_refused_start_when_the_signed_row_cannot_be_appended() {
    let world = world().await;
    let token = step_up(&world.app, &world.admin, &world.agent_a).await;
    // Every signed append opens the auth state's lock file first. A
    // directory there fails every mutation while every read still works, so
    // the owner reaches a Start whose signed row cannot be written.
    let state_path = crate::auth::auth_state_path(&world.home.data).unwrap();
    let lock_path = state_path.with_file_name(format!(
        "{}.lock",
        state_path.file_name().unwrap().to_str().unwrap()
    ));
    std::fs::remove_file(&lock_path).unwrap();
    std::fs::create_dir(&lock_path).unwrap();
    let (status, body) = start(&world, &world.admin, &world.agent_a, &token).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body.contains(world.agent_a.as_str()),
        "the refusal names the agent: {body}"
    );
    assert_eq!(mints(&world), 0, "a refused start minted a grant");
    assert_eq!(guests(&world).await, 0, "a refused start launched a guest");
    assert!(signed_audit_rows(&world, "agent.start.requested").is_empty());
    assert!(signed_audit_rows(&world, "agent.start.completed").is_empty());
    // The chain itself still verifies: reads need no lock.
    assert!(!latest_step_up_id(&world).is_empty());
    std::fs::remove_dir(&lock_path).unwrap();
}

#[tokio::test]
async fn agents_audit_stops_the_agent_when_its_completion_row_cannot_be_appended() {
    let world = world().await;
    // The plant: the second signed agent append of this Start, the
    // completion row, fails; the rows before and after it succeed.
    fail_agent_lifecycle_audit_append_for_test(&world.home.data, 2);
    let token = step_up(&world.app, &world.admin, &world.agent_a).await;
    let (status, body) = start(&world, &world.admin, &world.agent_a, &token).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body.contains(world.agent_a.as_str()),
        "the refusal names the agent: {body}"
    );
    assert_eq!(
        mints(&world),
        1,
        "the launch minted its grant before the completion row failed"
    );
    assert_eq!(
        live_principal(&live(&world).await, &world.agent_a),
        0,
        "the unrecordable start left the agent running"
    );
    assert_eq!(
        world.runtime.stops.lock().unwrap().len(),
        1,
        "the settle did not stop the agent through the runtime stop route"
    );
    // The chain keeps the requested row and the signed stop the settle
    // wrote; the completion row it could not write is absent.
    let requested = signed_audit_rows(&world, "agent.start.requested");
    let completed = signed_audit_rows(&world, "agent.start.completed");
    let stopped = signed_audit_rows(&world, "agent.stopped");
    assert_eq!(requested.len(), 1, "{requested:?}");
    assert!(completed.is_empty(), "{completed:?}");
    assert_eq!(stopped.len(), 1, "{stopped:?}");
    assert_eq!(stopped[0].result, "ok");
    assert_eq!(stopped[0].capsule_id.as_deref(), Some(HOST));
    let reason: Value = serde_json::from_str(&stopped[0].reason).unwrap();
    assert_eq!(reason["agent_id"], world.agent_a);
    assert_eq!(reason["cause"], "unrecorded_start");
    assert!(!stopped[0]
        .session_id
        .as_deref()
        .unwrap_or_default()
        .is_empty());
}

#[tokio::test]
async fn a_crash_after_the_unrecorded_start_stop_signs_once_on_restart() {
    let world = world().await;
    fail_agent_lifecycle_audit_append_for_test(&world.home.data, 2);
    super::seams::arm_grant_kind(&world.home.data, "after-stop");
    let token = step_up(&world.app, &world.admin, &world.agent_a).await;
    let (status, body) = start(&world, &world.admin, &world.agent_a, &token).await;
    assert_ne!(status, StatusCode::OK, "{body}");
    let owed = crate::agents::owed_stop_rows(&world.home.data);
    let row = owed
        .iter()
        .find(|row| row.result == "stopping" && row.reason.contains("unrecorded_start"))
        .expect("the settle stop was not owed");
    let session = row.session_id.clone().expect("session");
    let owed_id = row.event_id.clone();
    assert!(
        signed_audit_rows(&world, "agent.stopped").is_empty(),
        "the crash signed the stop"
    );
    for _ in 0..2 {
        crate::agent_record_audit::reconcile_owed_stops(&world.home.data).unwrap();
        super::super::gateway_agents::confirm_stopping_rows(&world.home.data)
            .await
            .unwrap();
    }
    let stopped = signed_audit_rows(&world, "agent.stopped");
    assert_eq!(
        stopped.iter().filter(|row| row.event_id == owed_id).count(),
        1,
        "{stopped:?}"
    );
    assert_eq!(
        stopped
            .iter()
            .filter(|row| {
                row.result == "ok" && row.session_id.as_deref() == Some(session.as_str())
            })
            .count(),
        1,
        "{stopped:?}"
    );
    assert!(crate::agents::owed_stop_rows(&world.home.data).is_empty());
}

#[tokio::test]
async fn agents_audit_failed_launch_writes_completed_failed() {
    let world = world().await;
    let token = step_up(&world.app, &world.admin, &world.agent_a).await;
    // The grant is minted before the Runtime is asked, so ending the Runtime
    // after the token is spent fails the launch and not the gate.
    world.runtime.task.abort();
    let (status, body) = start(&world, &world.admin, &world.agent_a, &token).await;
    assert_ne!(status, StatusCode::OK, "{body}");
    assert_eq!(mints(&world), 1, "the grant was minted before the launch");
    assert_eq!(guests(&world).await, 0);
    let requested = signed_audit_rows(&world, "agent.start.requested");
    let completed = signed_audit_rows(&world, "agent.start.completed");
    assert_eq!(requested.len(), 1, "{requested:?}");
    assert_eq!(completed.len(), 1, "{completed:?}");
    assert_eq!(requested[0].result, "ok");
    assert_eq!(completed[0].result, "failed");
    let reason: Value = serde_json::from_str(&completed[0].reason).unwrap();
    assert!(!reason["error"].as_str().unwrap_or_default().is_empty());
    assert_eq!(reason["agent_id"], world.agent_a);
}

#[tokio::test]
async fn agents_audit_owner_stop_writes_a_signed_stopped_row() {
    let world = world().await;
    let started = started(&world, &world.agent_a).await;
    let session = started["session_id"].as_str().unwrap().to_string();
    let (status, body) = stop(&world, &world.admin, &world.agent_a).await;
    assert_eq!(status, StatusCode::OK, "owner stop: {body}");
    let stopped = signed_audit_rows(&world, "agent.stopped");
    assert_eq!(stopped.len(), 1, "one signed stop row: {stopped:?}");
    let row = &stopped[0];
    assert_eq!(
        row.principal_id.as_deref(),
        Some(world.admin.principal_id.as_str())
    );
    assert_eq!(row.session_id.as_deref(), Some(session.as_str()));
    assert_eq!(row.capsule_id.as_deref(), Some(HOST));
    assert_eq!(row.result, "ok");
    let reason: Value = serde_json::from_str(&row.reason).unwrap();
    assert_eq!(reason["agent_id"], world.agent_a);
    assert_eq!(reason["cause"], "owner");
}

#[tokio::test]
async fn agents_audit_rows_verify_after_a_restart() {
    let world = world().await;
    let token = step_up(&world.app, &world.admin, &world.agent_a).await;
    let (status, body) = start(&world, &world.admin, &world.agent_a, &token).await;
    assert_eq!(status, StatusCode::OK, "start: {body}");
    let (status, body) = stop(&world, &world.admin, &world.agent_a).await;
    assert_eq!(status, StatusCode::OK, "stop: {body}");
    // A new process reads the same data dir cold. Its view of the auth
    // state file is a changed identity, so the next load re-reads the disk
    // and verifies the whole chain before any row is answered.
    let state_path = crate::auth::auth_state_path(&world.home.data).unwrap();
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(&state_path)
        .unwrap();
    file.set_modified(std::time::SystemTime::now()).unwrap();
    drop(file);
    let step_up_id = latest_step_up_id(&world);
    let requested = signed_audit_rows(&world, "agent.start.requested");
    let completed = signed_audit_rows(&world, "agent.start.completed");
    let stopped = signed_audit_rows(&world, "agent.stopped");
    assert_eq!(requested.len(), 1, "{requested:?}");
    assert_eq!(completed.len(), 1, "{completed:?}");
    assert_eq!(stopped.len(), 1, "{stopped:?}");
    assert_eq!(
        requested[0].challenge_id.as_deref(),
        Some(step_up_id.as_str())
    );
    assert_eq!(requested[0].principal_id, completed[0].principal_id);
    assert_eq!(stopped[0].principal_id, requested[0].principal_id);
}

#[tokio::test]
async fn agents_audit_retire_is_recorded_by_its_record_write_row() {
    let world = world().await;
    let (status, body) = call(
        &world.app,
        RETIRE,
        &world.admin.system_token,
        "null",
        Some(json!({ "agent_id": world.agent_a })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "retire: {body}");
    // The record write that performed the retire signed its own row, in the
    // agent's name, and the route added no second `agent.retired` row.
    let record_rows = signed_audit_rows(&world, "agent.record.retire");
    assert_eq!(
        record_rows.len(),
        1,
        "one signed retire record: {record_rows:?}"
    );
    assert_eq!(
        record_rows[0].principal_id.as_deref(),
        Some(world.agent_a.as_str())
    );
    assert!(signed_audit_rows(&world, "agent.retired").is_empty());
    // A second retire is refused and writes no new chain row.
    let (status, body) = call(
        &world.app,
        RETIRE,
        &world.admin.system_token,
        "null",
        Some(json!({ "agent_id": world.agent_a })),
    )
    .await;
    assert_ne!(status, StatusCode::OK, "{body}");
    assert_eq!(signed_audit_rows(&world, "agent.record.retire").len(), 1);
    assert!(signed_audit_rows(&world, "agent.retired").is_empty());
}

/// The answers a stand-in Runtime gives the gateway's hop: the launch route
/// and the stop route each answer with a planted status and body, so a test
/// can reach gateway behavior the real Runtime cannot produce here — a stop
/// that fails, or a session the Runtime has not ended yet.
#[derive(Clone)]
struct StubRuntimeAnswers {
    launch_status: StatusCode,
    launch_body: Value,
    stop_status: StatusCode,
    stop_body: Value,
    stops: Arc<std::sync::Mutex<Vec<Value>>>,
}

struct StubRuntimeHost {
    task: tokio::task::JoinHandle<()>,
    stops: Arc<std::sync::Mutex<Vec<Value>>>,
}

impl Drop for StubRuntimeHost {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn serve_stub_runtime(
    data: &std::path::Path,
    launch: (StatusCode, Value),
    stop: (StatusCode, Value),
) -> StubRuntimeHost {
    let stops = Arc::new(std::sync::Mutex::new(Vec::new()));
    let answers = StubRuntimeAnswers {
        launch_status: launch.0,
        launch_body: launch.1,
        stop_status: stop.0,
        stop_body: stop.1,
        stops: stops.clone(),
    };
    let app = Router::new()
        .route("/api/health", get(|| async { StatusCode::OK }))
        .route(
            "/api/auth/attach",
            post(|| async { (StatusCode::OK, axum::Json(json!({ "token": "stub-shell" }))) }),
        )
        .route("/api/capsules", post(stub_runtime_launch))
        .route("/api/capsules/stop-agent", post(stub_runtime_stop))
        .with_state(answers);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let url = format!("http://{addr}");
    // `read_runtime_coords` deletes the file when health is not up yet, so
    // the file is written only after this listener answers.
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(2))
        .build()
        .unwrap();
    let mut healthy = false;
    for _ in 0..50 {
        if client
            .get(format!("{url}/api/health"))
            .send()
            .await
            .ok()
            .is_some_and(|response| response.status().is_success())
        {
            healthy = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(healthy, "the stub runtime did not answer health");
    let coords = crate::runtime_control::RuntimeCoords {
        api_url: url.clone(),
        attach_secret: "agent-start-attach".to_string(),
        pid: std::process::id(),
        runtime_kind: "agent".to_string(),
        binary_sha256: String::new(),
        policy_sha256: String::new(),
        dependency_sha256: String::new(),
        generation: String::new(),
        process_start: String::new(),
        home_url: String::new(),
    };
    // The plane file is what Start and Stop read when it is live. The Home
    // file stays, with the same address, so a reader of that hop still finds
    // this stub.
    crate::runtime_control::write_runtime_coords(
        &crate::api::agent_plane::coords_path(data),
        &coords,
    )
    .unwrap();
    crate::runtime_control::write_runtime_coords(
        &crate::runtime_control::home_runtime_coord_path(data),
        &crate::runtime_control::RuntimeCoords {
            runtime_kind: crate::runtime_control::RUNTIME_KIND_MANAGED_HOME.to_string(),
            ..coords
        },
    )
    .unwrap();
    StubRuntimeHost { task, stops }
}

async fn stub_runtime_launch(
    axum::extract::State(answers): axum::extract::State<StubRuntimeAnswers>,
) -> impl axum::response::IntoResponse {
    // A string is the runtime's raw refusal. An object is a launch answer.
    let body = match answers.launch_body.as_str() {
        Some(text) => text.to_string(),
        None => answers.launch_body.to_string(),
    };
    (answers.launch_status, body)
}

async fn stub_runtime_stop(
    axum::extract::State(answers): axum::extract::State<StubRuntimeAnswers>,
    body: String,
) -> impl axum::response::IntoResponse {
    if let Ok(value) = serde_json::from_str::<Value>(&body) {
        answers
            .stops
            .lock()
            .expect("recorded stub stops")
            .push(value);
    }
    (answers.stop_status, axum::Json(answers.stop_body))
}

/// The owner, and nobody else, sees what a running agent shows.
#[cfg(unix)]
#[tokio::test]
async fn the_owner_alone_sees_the_screen_of_a_running_agent() {
    use elastos_compute::providers::bus2_ui::{Block, Span};
    const SCREEN: &str = "/api/apps/system/agents/screen";
    let world = world().await;
    let runtime = world.runtime.runtime.clone();
    crate::api::agent_plane::plant_retiring_runtime(&world.home.data, runtime.clone());
    let ask = |person: &'static str, body: Value| {
        let token = match person {
            "owner" => world.admin.system_token.clone(),
            "other" => world.other.system_token.clone(),
            _ => world.guest.system_token.clone(),
        };
        let app = world.app.clone();
        async move {
            let (status, text) = call(&app, SCREEN, &token, "null", Some(body)).await;
            (
                status,
                serde_json::from_str::<Value>(&text).unwrap_or(text.into()),
            )
        }
    };
    let look = json!({"agent_id": &world.agent_a});
    let (status, body) = ask("owner", look.clone()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({"running": false, "revision": 0, "nodes": []}));

    // A running agent that has shown nothing yet, and then its first screen.
    let guests = runtime.component_guests().unwrap();
    let wasm = wat::parse_str(include_str!(
        "../../../../../tests/fixtures/components/v2-resident.wat"
    ))
    .unwrap();
    let mut manifest: elastos_common::CapsuleManifest =
        serde_json::from_str(&crate::runtime::tests::component_manifest_json("shown")).unwrap();
    elastos_common::name_app_interfaces(&mut manifest);
    let handle = guests.load_admitted(wasm, manifest).await.unwrap();
    runtime
        .plant_open_agent_row_for_test(&world.agent_a, &handle.id.0)
        .await;
    let (_, body) = ask("owner", look.clone()).await;
    assert_eq!(body, json!({"running": true, "revision": 0, "nodes": []}));
    guests.testing_store_v2_frame(
        &handle.id.0,
        Some(&world.agent_a),
        vec![
            Block::Paragraph {
                spans: vec![Span::Plain("I have no task yet.".into())],
            },
            Block::Button {
                action: "again".into(),
                spans: vec![Span::Plain("Read my task".into())],
                grant: None,
                disabled: false,
            },
        ],
    );
    let (status, body) = ask("owner", look.clone()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["running"], true);
    assert_eq!(body["nodes"].as_array().map(Vec::len), Some(2), "{body}");
    assert!(body.to_string().contains("I have no task yet."), "{body}");
    let revision = body["revision"].as_u64().unwrap();

    // Another administrator gets the same words as for an agent that is not
    // there. A guest is refused before that.
    for (person, refused) in [
        ("other", StatusCode::CONFLICT),
        ("guest", StatusCode::FORBIDDEN),
    ] {
        let (status, body) = ask(person, look.clone()).await;
        assert_eq!(status, refused, "{person}: {body}");
        assert!(
            !body.to_string().contains("no task yet"),
            "{person}: {body}"
        );
    }
    let nobody = json!({"agent_id": "agent:v2:0123456789abcdef0123456789abcdef"});
    let (status, body) = ask("owner", nobody).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");

    // A press is for the screen that the owner looked at and one of its buttons.
    for (revision, action) in [(revision + 1, "again"), (revision, "write"), (revision, "")] {
        let press =
            json!({"agent_id": &world.agent_a, "press": {"revision": revision, "action": action}});
        let (status, body) = ask("owner", press).await;
        assert_eq!(status, StatusCode::CONFLICT, "{revision} {action}: {body}");
    }
    let more = json!({"agent_id": &world.agent_a, "text": "do it"});
    let (status, body) = ask("owner", more).await;
    assert_ne!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn agents_audit_settle_stop_ends_only_the_session_this_start_made() {
    let world = world().await;
    let first_session = "session-earlier";
    // One live run refuses a second Start while the first guest holds the
    // token. This earlier row is resident and holds no token, so this Start
    // is admitted. Its completion row fails, and the settle stop names only
    // the session this Start made.
    world
        .runtime
        .runtime
        .plant_open_agent_row_for_test(&world.agent_a, first_session)
        .await;
    // This Start's completion row is the second signed agent append.
    fail_agent_lifecycle_audit_append_for_test(&world.home.data, 2);
    let token = step_up(&world.app, &world.admin, &world.agent_a).await;
    let (status, body) = start(&world, &world.admin, &world.agent_a, &token).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let rows = live(&world).await;
    assert_eq!(
        live_principal(&rows, &world.agent_a),
        1,
        "the settle stop ended the earlier session too: {body} rows={rows:?}"
    );
    let stopped = signed_audit_rows(&world, "agent.stopped");
    assert_eq!(stopped.len(), 1, "{stopped:?}");
    assert_ne!(
        stopped[0].session_id.as_deref(),
        Some(first_session),
        "the settle stop labelled the earlier session unrecorded_start"
    );
    let reason: Value = serde_json::from_str(&stopped[0].reason).unwrap();
    assert_eq!(reason["cause"], "unrecorded_start");
}

#[tokio::test]
async fn agents_audit_settle_stop_failure_still_refuses_by_name_and_records_it() {
    let world = world().await;
    let planted = "/var/lib/elastos/bundle-root";
    let _stub = serve_stub_runtime(
        &world.home.data,
        (
            StatusCode::OK,
            json!({
                "id": "stub-capsule",
                "session_id": format!("stub-session-{}", uuid_like_token()),
                "status": "running",
            }),
        ),
        (StatusCode::INTERNAL_SERVER_ERROR, json!(planted)),
    )
    .await;
    // The completion row is the second signed agent append of this Start.
    fail_agent_lifecycle_audit_append_for_test(&world.home.data, 2);
    let token = step_up(&world.app, &world.admin, &world.agent_a).await;
    let (status, body) = start(&world, &world.admin, &world.agent_a, &token).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body.contains(world.agent_a.as_str()) && body.contains("may still be running"),
        "the refusal names the agent and the still-running guest: {body}"
    );
    assert!(
        !body.contains(planted),
        "the refusal carries the runtime's own body: {body}"
    );
    let completed = signed_audit_rows(&world, "agent.start.completed");
    assert_eq!(completed.len(), 1, "{completed:?}");
    assert_eq!(completed[0].result, "failed");
    let reason: Value = serde_json::from_str(&completed[0].reason).unwrap();
    assert!(!reason["error"].as_str().unwrap_or_default().is_empty());
    assert!(
        !reason["error"]
            .as_str()
            .unwrap_or_default()
            .contains(planted),
        "the failed row carries the stop's own detail: {reason}"
    );
    let posted = _stub.stops.lock().expect("recorded stub stops").clone();
    assert_eq!(posted.len(), 1, "{posted:?}");
    assert!(
        posted[0]["session_id"].is_string(),
        "the settle stop did not name the session it made: {posted:?}"
    );
}

#[tokio::test]
async fn agents_audit_owner_stop_reports_which_rows_are_missing() {
    let world = world().await;
    let first = started(&world, &world.agent_a).await;
    let earlier = first["session_id"].as_str().unwrap().to_string();
    // One live run refuses a second Start. The second row is planted beside
    // the session this Start made, so Stop still has two rows to sign.
    let later = format!("{earlier}-later");
    world
        .runtime
        .runtime
        .plant_open_agent_stop_for_test(&world.agent_a, &later)
        .await;
    // The start wrote requested and completed. Stop writes the requested row
    // third and the first signed stop row fourth, so the plant fails only
    // that row. The rows are signed in session-id order, so the later id is
    // the one that is recorded.
    fail_agent_lifecycle_audit_append_for_test(&world.home.data, 4);
    let (status, body) = stop(&world, &world.admin, &world.agent_a).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert!(
        body.contains(&earlier) && body.contains(&later),
        "the error does not name the stopped and unrecorded sessions: {body}"
    );
    // The row after the failed one was still attempted.
    let stopped = signed_audit_rows(&world, "agent.stopped");
    assert_eq!(stopped.len(), 1, "{stopped:?}");
    assert_eq!(stopped[0].session_id.as_deref(), Some(later.as_str()));
    assert_eq!(signed_audit_rows(&world, "agent.stop.requested").len(), 1);
}

#[tokio::test]
async fn agents_audit_owner_stop_marks_a_session_that_has_not_ended_as_stopping() {
    let world = world().await;
    let _stub = serve_stub_runtime(
        &world.home.data,
        (StatusCode::OK, json!({ "id": "stub-capsule" })),
        (
            StatusCode::OK,
            json!({
                "stopped": [
                    { "session_id": "stub-session-1", "status": "stopped", "ended": false }
                ]
            }),
        ),
    )
    .await;
    let (status, body) = stop(&world, &world.admin, &world.agent_a).await;
    assert_eq!(status, StatusCode::OK, "owner stop: {body}");
    let stopped = signed_audit_rows(&world, "agent.stopped");
    assert_eq!(stopped.len(), 1, "{stopped:?}");
    assert_eq!(stopped[0].session_id.as_deref(), Some("stub-session-1"));
    assert_eq!(
        stopped[0].result, "stopping",
        "a session the Runtime has not ended is not ok: {stopped:?}"
    );
    let reason: Value = serde_json::from_str(&stopped[0].reason).unwrap();
    assert_eq!(reason["cause"], "owner");
}

#[tokio::test]
async fn agents_audit_owner_stop_writes_the_requested_row_before_the_runtime_stop() {
    let world = world().await;
    started(&world, &world.agent_a).await;
    let (status, body) = stop(&world, &world.admin, &world.agent_a).await;
    assert_eq!(status, StatusCode::OK, "owner stop: {body}");
    let requested = signed_audit_rows(&world, "agent.stop.requested");
    let stopped = signed_audit_rows(&world, "agent.stopped");
    assert_eq!(requested.len(), 1, "{requested:?}");
    assert_eq!(stopped.len(), 1, "{stopped:?}");
    let events = signed_audit_events(&world);
    let position = |row: &RuntimeAuditEventV1| {
        events
            .iter()
            .position(|event| event.event_id == row.event_id)
            .unwrap()
    };
    assert!(
        position(&requested[0]) < position(&stopped[0]),
        "the requested row must come before the signed stop row"
    );
    assert_eq!(requested[0].result, "ok");
    assert_eq!(
        requested[0].principal_id.as_deref(),
        Some(world.admin.principal_id.as_str())
    );
    let reason: Value = serde_json::from_str(&requested[0].reason).unwrap();
    assert_eq!(reason["agent_id"], world.agent_a);
    assert_eq!(reason["cause"], "owner");
    // The second stop finds no live session and is refused, and its
    // requested row is still written before the Runtime is asked.
    let (status, body) = stop(&world, &world.admin, &world.agent_a).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(signed_audit_rows(&world, "agent.stop.requested").len(), 2);
    assert_eq!(signed_audit_rows(&world, "agent.stopped").len(), 1);
}

#[tokio::test]
async fn agents_audit_failed_launch_stores_a_named_cause_without_host_paths() {
    let world = world().await;
    let planted = "/var/lib/elastos/bundle-root";
    let _stub = serve_stub_runtime(
        &world.home.data,
        (StatusCode::INTERNAL_SERVER_ERROR, json!(planted)),
        (StatusCode::OK, json!({ "stopped": [] })),
    )
    .await;
    let token = step_up(&world.app, &world.admin, &world.agent_a).await;
    let (status, body) = start(&world, &world.admin, &world.agent_a, &token).await;
    assert_ne!(status, StatusCode::OK, "{body}");
    assert!(
        !body.contains(planted),
        "the answer carries the runtime's own body: {body}"
    );
    assert!(body.contains("runtime launch failed"), "{body}");
    let completed = signed_audit_rows(&world, "agent.start.completed");
    assert_eq!(completed.len(), 1, "{completed:?}");
    assert_eq!(completed[0].result, "failed");
    let reason: Value = serde_json::from_str(&completed[0].reason).unwrap();
    let stored = reason["error"].as_str().unwrap_or_default();
    assert!(!stored.is_empty(), "{reason}");
    assert!(
        !stored.contains(planted),
        "the signed row carries the runtime's own body: {reason}"
    );
    assert!(stored.contains("runtime launch failed"), "{stored}");
}

#[tokio::test]
async fn agents_audit_launch_conflict_keeps_the_named_sentence() {
    let world = world().await;
    let sentence = "this agent is already running";
    let _stub = serve_stub_runtime(
        &world.home.data,
        (StatusCode::CONFLICT, json!(sentence)),
        (StatusCode::OK, json!({ "stopped": [] })),
    )
    .await;
    let token = step_up(&world.app, &world.admin, &world.agent_a).await;
    let (status, body) = start(&world, &world.admin, &world.agent_a, &token).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    let coded: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(coded["code"], "agent_already_running");
    assert_eq!(coded["reason"], sentence);
    let completed = signed_audit_rows(&world, "agent.start.completed");
    assert_eq!(completed.len(), 1, "{completed:?}");
    assert_eq!(completed[0].result, "failed");
    let reason: Value = serde_json::from_str(&completed[0].reason).unwrap();
    assert_eq!(reason["error"], sentence);
}

/// Removes a planted crash window if the start never reached it.
struct CrashAfterLaunch(std::path::PathBuf);

impl Drop for CrashAfterLaunch {
    fn drop(&mut self) {
        crate::api::gateway::gateway_agents::AGENT_AUDIT_CRASH_AFTER_LAUNCH
            .lock()
            .unwrap()
            .remove(&self.0);
    }
}

#[tokio::test]
async fn agents_audit_restart_shows_requested_without_completed() {
    let world = world().await;
    crate::api::gateway::gateway_agents::AGENT_AUDIT_CRASH_AFTER_LAUNCH
        .lock()
        .unwrap()
        .insert(world.home.data.clone());
    let _guard = CrashAfterLaunch(world.home.data.clone());
    let token = step_up(&world.app, &world.admin, &world.agent_a).await;
    let (status, body) = start(&world, &world.admin, &world.agent_a, &token).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(
        body.contains(world.agent_a.as_str()) && body.contains("completion row was not recorded"),
        "{body}"
    );
    let state_path = crate::auth::auth_state_path(&world.home.data).unwrap();
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(&state_path)
        .unwrap();
    file.set_modified(std::time::SystemTime::now()).unwrap();
    drop(file);
    let requested = signed_audit_rows(&world, "agent.start.requested");
    assert_eq!(requested.len(), 1, "{requested:?}");
    assert!(
        signed_audit_rows(&world, "agent.start.completed").is_empty(),
        "a crash before the completion row left one"
    );
    assert!(signed_audit_rows(&world, "agent.stopped").is_empty());
    assert_eq!(
        live_principal(&live(&world).await, &world.agent_a),
        1,
        "the crash stop is not this path: the guest is still the one this Start made"
    );
}

/// The agent Runtime here is a stub reached only through its coordinates
/// file, which names this same process (the coordinates reader accepts no
/// other process), and no runtime is watched in this process's map. This
/// process sees no capsule. After a demotion the stop is still sent to the
/// Runtime for each of the owner's agents, with the cause. This row does not
/// model a plane in another process: agents run inside Home's own process.
#[tokio::test]
async fn a_demoted_owners_agents_are_stopped_when_no_runtime_is_watched_here() {
    let world = world().await;
    let data = world.home.data.clone();
    let stub = serve_stub_runtime(
        &data,
        (StatusCode::OK, json!({})),
        (StatusCode::OK, json!({ "stopped": [] })),
    )
    .await;
    assert!(
        crate::api::agent_plane::watched_runtimes(&data).is_empty(),
        "this row needs a Runtime that this process does not watch"
    );
    // The demote route's own sequence: the direct-demote hook stays quiet,
    // and the route then runs the stop below itself.
    let demoted = {
        let _hold = crate::agents::OwnerDemotedHold::suppress();
        crate::agents::demote_passkey_and_stop_owner(
            &data,
            &world.admin.proof_binding_id,
            crate::auth::now_ts(),
        )
        .unwrap()
    };
    assert_eq!(demoted.principal_id, world.admin.principal_id);
    let signer = crate::auth::stored_principal_record(&data, &world.other.principal_id)
        .unwrap()
        .unwrap();
    let root =
        crate::auth::ResolvedPrincipalRoot::resolve(&data, &data, &signer.principal_id).unwrap();
    let context = super::super::gateway_home_token::agent_stop_signer_context(
        root,
        &signer.principal_id,
        Some(signer.proof_binding_id.clone()),
        "demote",
    );
    crate::api::gateway::stop_agents_after_admin_lost(
        &data,
        &context,
        &signer,
        &world.admin.principal_id,
        "owner demoted",
    )
    .await
    .expect("the demote stop finished");
    let posted = stub.stops.lock().expect("recorded stub stops").clone();
    for agent in [&world.agent_a, &world.agent_b] {
        assert!(
            posted
                .iter()
                .any(|body| body["agent_id"] == *agent && body["cause"] == "owner demoted"),
            "the demote stop of {agent} was not sent to the Runtime: {posted:?}"
        );
    }
}
