//! The agent Runtime hosted in the gateway process.

use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::oneshot;

use super::super::gateway_home_token::HomeLaunchTokenContext;
use super::HOME_CAPSULE_ID;

const HOST: &str = "a5-launch-probe";
const REGISTRY_CID: &str = "bafkreia5probe";

const COMPONENT: &str = r#"(component
  (import "elastos:bus/types@1.0.0" (instance $types
    (type $error (variant
      (case "denied" string) (case "not-found" string) (case "invalid" string)
      (case "unavailable" string) (case "timeout" string) (case "internal" string)))
    (export "bus-error" (type (eq $error)))))
  (alias export $types "bus-error" (type $bus-error))
  (core module $m
    (memory (export "memory") 1)
    /*BODY*/
    (func (export "run") (result i32) (call $body) (i32.const 0)))
  (core instance $i (instantiate $m))
  (func $run (result (result (error $bus-error)))
    (canon lift (core func $i "run") (memory $i "memory")))
  (instance $lifecycle (export "run" (func $run)))
  (export "elastos:bus/lifecycle@1.0.0" (instance $lifecycle)))"#;

const FUEL_BODY: &str = r#"(func $body (local $x f64)
  (local.set $x (f64.const 1.0000001))
  (loop $again
    (local.set $x (f64.div (local.get $x) (f64.const 1.0000001)))
    (local.set $x (f64.mul (local.get $x) (f64.const 1.0000001)))
    (br $again)))"#;

const TRAP_BODY: &str = "(func $body unreachable)";

const MEMORY_BODY: &str = r#"(func $body
  (loop $again
    (drop (memory.grow (i32.const 1)))
    (br $again)))"#;

/// Gives the Home owner's record a live passkey binding. The agent routes
/// admit only a passkey-rooted person, so every owner session these tests
/// use (`system_token`, and the device session it rebinds) has one. The
/// record keeps its proof binding id; only the binding itself changes.
fn give_owner_a_passkey(data: &Path, owner: &str) {
    let now = crate::auth::now_ts();
    let mut state = crate::auth::load_auth_state(data).unwrap();
    let record = state
        .principals
        .iter_mut()
        .find(|principal| principal.principal_id == owner)
        .expect("the owner is stored");
    record.proof_binding = elastos_runtime::auth::ProofBinding::passkey_webauthn(
        elastos_runtime::auth::PasskeyWebAuthnBinding {
            credential_id: "agent-plane-home-owner".to_string(),
            public_key: "agent-plane-home-owner-key".to_string(),
            sign_count: 1,
            user_verified: true,
            origin: "https://elastos.elacitylabs.com".to_string(),
            rp_id: "elastos.elacitylabs.com".to_string(),
            created_at: now,
            last_used_at: now,
            revoked_at: None,
        },
    );
    crate::auth::save_auth_state(data, &state, None).unwrap();
}

struct Home {
    _temp: tempfile::TempDir,
    _lock: crate::host_lock::FileLock,
    data: PathBuf,
    owner: String,
    proof: String,
    session: String,
    context: HomeLaunchTokenContext,
}

impl Home {
    fn open() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let key = elastos_runtime::signature::SigningKey::from_bytes(&[0x44; 32]);
        let trusted = hex::encode(key.verifying_key().to_bytes());
        std::fs::write(
            data.join("config.toml"),
            format!("dev_mode = false\ntrusted_keys = [\"{trusted}\"]\n"),
        )
        .unwrap();
        let context = super::super::gateway_home_token::bind_device_session_grant(
            &data,
            &[HOME_CAPSULE_ID, HOST],
        )
        .unwrap();
        let owner = context.principal_id().to_string();
        crate::auth::store_test_principal_root_protection(&data, &owner);
        crate::api::routes::tests::make_admin(&data, &owner);
        give_owner_a_passkey(&data, &owner);
        let record = crate::auth::stored_principal_record(&data, &owner)
            .unwrap()
            .unwrap();
        let session = context.session_id().to_string();
        let proof = record.proof_binding_id.clone();
        // A real sign-in stores an owner session for this proof. The idle
        // lock keeps apps running only while that grant is live.
        let now = crate::auth::now_ts();
        crate::auth::store_session_grant(
            &data,
            elastos_runtime::auth::AuthSessionGrantV1 {
                principal_did: None,
                schema: elastos_runtime::auth::AuthSessionGrantV1::SCHEMA.to_string(),
                grant_id: format!("grant:{}", super::uuid_like_token()),
                session_id: format!("auth:{}", super::uuid_like_token()),
                principal_id: owner.clone(),
                proof_binding_id: proof.clone(),
                issued_at: now,
                expires_at: now.saturating_add(crate::auth::AUTH_SESSION_TTL_SECS),
                apps: vec![HOME_CAPSULE_ID.to_string()],
            },
        )
        .unwrap();
        let home = Self {
            _temp: temp,
            _lock: crate::host_lock::acquire_host_process_lock(&data, "gateway", "127.0.0.1:0")
                .unwrap(),
            data,
            owner,
            proof,
            session,
            context,
        };
        home.enable();
        home
    }

    fn caller(&self) -> crate::agents::Caller<'_> {
        crate::agents::Caller {
            principal_id: &self.owner,
            proof_binding_id: &self.proof,
            session_id: &self.session,
        }
    }

    fn enable(&self) {
        crate::agents::set_enabled(&self.data, &self.caller(), true, 1).unwrap();
    }

    fn create_agent(&self, name: &str, cid: &str) -> String {
        let id = crate::agents::create(
            &self.data,
            &self.caller(),
            &crate::agents::CreateRequest {
                display_name: name.to_string(),
                agent_host: HOST.to_string(),
                request_id: format!("request-{name}"),
            },
            |host| {
                Ok(
                    crate::agent_admission::VerifiedAgentHost::unchecked_for_test(
                        host,
                        REGISTRY_CID,
                        cid,
                    ),
                )
            },
            1,
        )
        .unwrap()
        .agent_id;
        crate::agents::set_active(&self.data, &self.caller(), &id, true, 1).unwrap();
        id
    }

    fn grant(&self, agent_id: &str) -> String {
        super::super::gateway_home_token::issue_home_agent_launch_token_with_context(
            &self.data,
            agent_id,
            HOST,
            &self.context,
        )
        .unwrap()
    }

    async fn launch(&self, agent_id: &str, dir: &Path) -> String {
        let grant = self.grant(agent_id);
        super::super::gateway_home_runtime::launch_runtime_agent(&self.data, dir, agent_id, &grant)
            .await
            .unwrap()
            .session_id
    }

    async fn plane(&self) -> Plane {
        // The product Home registers the plane here. `start` alone leaves
        // Off with nothing to stop.
        crate::api::agent_plane::ensure_running(&self.data, None)
            .await
            .unwrap();
        let coords = wait_coords(&self.data).await;
        Plane {
            url: coords.api_url.clone(),
            secret: coords.attach_secret.clone(),
            data: self.data.clone(),
        }
    }
}

struct Plane {
    url: String,
    secret: String,
    data: PathBuf,
}

impl Plane {
    fn runtime(&self) -> Arc<crate::runtime::Runtime> {
        crate::api::agent_plane::plane_runtime(&self.data).expect("the plane is registered")
    }

    async fn token(&self) -> String {
        shell_token(&self.url, &self.secret).await
    }

    async fn shutdown(self) {
        let url = self.url.clone();
        stop_plane(&self.data).await;
        port_closed(&url).await;
    }
}

struct Gateway {
    addr: String,
    agent_url: String,
    secret: String,
    task: tokio::task::JoinHandle<anyhow::Result<()>>,
    stop: Option<oneshot::Sender<()>>,
}

impl Gateway {
    async fn start(data: &Path) -> Self {
        // The test owns the socket before the gateway starts: no other process
        // can take the port between a probe and the bind.
        let listeners = crate::api::gateway::bind_gateway("127.0.0.1:0")
            .await
            .unwrap();
        let addr = listeners.addr.clone();
        let (stop_tx, stop_rx) = oneshot::channel();
        let task_data = data.to_path_buf();
        std::fs::create_dir_all(task_data.join("cache")).unwrap();
        let mut task = tokio::spawn(async move {
            crate::api::gateway::serve_gateway(
                listeners,
                Some(Arc::new(elastos_runtime::provider::ProviderRegistry::new())),
                super::super::gateway_server::GatewayCollaborationContext::default(),
                task_data.join("cache"),
                task_data,
                None,
                async move {
                    let _ = stop_rx.await;
                },
            )
            .await
        });
        // The bound socket holds the request until the gateway serves it, so
        // one request waits for the real event: the first answer, or the end of
        // the gateway. The limit is the one the 200 probes had: 2 s each, 50 ms
        // apart.
        let health_url = format!("http://{addr}/healthz");
        let answer = tokio::time::timeout(Duration::from_millis(200 * 2050), async {
            tokio::select! {
                // An ended gateway also resets the request; name the cause.
                biased;
                ended = &mut task => panic!("gateway exited before health: {ended:?}"),
                answer = reqwest::Client::new().get(&health_url).send() => answer,
            }
        })
        .await
        .unwrap_or_else(|_| panic!("did not answer {health_url}"));
        assert!(
            answer.is_ok_and(|response| response.status().is_success()),
            "did not answer {health_url}"
        );
        if crate::agents::home_enabled(data) {
            let coords = wait_coords(data).await;
            Self {
                addr,
                agent_url: coords.api_url,
                secret: coords.attach_secret,
                task,
                stop: Some(stop_tx),
            }
        } else {
            Self {
                addr,
                agent_url: String::new(),
                secret: String::new(),
                task,
                stop: Some(stop_tx),
            }
        }
    }

    async fn health(&self) {
        wait_http(&format!("http://{}/healthz", self.addr)).await;
        wait_http(&format!("{}/api/health", self.agent_url)).await;
    }

    async fn cause(&self, session: &str) -> String {
        for _ in 0..400 {
            self.health().await;
            if let Some(cause) = capsule_cause(&self.agent_url, &self.secret, session).await {
                return cause;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("guest did not end");
    }

    async fn shutdown(mut self) {
        let url = self.agent_url.clone();
        let _ = self.stop.take().unwrap().send(());
        self.task.await.unwrap().unwrap();
        port_closed(&url).await;
    }
}

async fn capsule_row(url: &str, secret: &str, session: &str) -> Option<Value> {
    let token = shell_token(url, secret).await;
    let body = reqwest::Client::new()
        .get(format!("{url}/api/capsules"))
        .header("authorization", format!("Bearer {token}"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let value: Value = serde_json::from_str(&body).unwrap();
    value["capsules"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["session_id"] == session)
        .cloned()
}

async fn capsule_cause(url: &str, secret: &str, session: &str) -> Option<String> {
    capsule_row(url, secret, session)
        .await
        .and_then(|row| row["cause"].as_str().map(str::to_string))
}

async fn stop_plane(data: &Path) {
    let _hold = crate::api::agent_plane::hold_off(data, None).await;
    let (_, closed) = crate::api::agent_plane::stop_running(data).await;
    closed.expect("agent plans closed");
}

async fn capsule_live(url: &str, secret: &str, session: &str) -> bool {
    capsule_row(url, secret, session)
        .await
        .is_some_and(|row| row["cause"].is_null())
}

fn socket(url: &str) -> std::net::SocketAddr {
    url.trim_start_matches("http://").parse().unwrap()
}

async fn port_closed(url: &str) {
    let addr = socket(url);
    // A hang bound only (10s): the loop ends as soon as the listener is gone.
    for _ in 0..500 {
        if tokio::net::TcpStream::connect(addr).await.is_err() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("listener stayed up at {url}");
}

async fn post_launch(
    url: &str,
    secret: &str,
    dir: &Path,
    agent: &str,
    grant: &str,
) -> (u16, String) {
    let shell = shell_token(url, secret).await;
    let response = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .build()
        .unwrap()
        .post(format!("{url}/api/capsules"))
        .header("authorization", format!("Bearer {shell}"))
        .json(&json!({
            "path": dir.display().to_string(),
            "agent_id": agent,
            "launch_grant": grant,
        }))
        .send()
        .await
        .unwrap();
    let status = response.status().as_u16();
    let body = response.text().await.unwrap();
    (status, body)
}

async fn shell_token(url: &str, secret: &str) -> String {
    let value: Value = reqwest::Client::new()
        .post(format!("{url}/api/auth/attach"))
        .json(&json!({"secret": secret, "scope": "shell"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    value["token"].as_str().unwrap().to_string()
}

async fn wait_http(url: &str) {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(2))
        .build()
        .unwrap();
    for _ in 0..200 {
        if client
            .get(url)
            .send()
            .await
            .ok()
            .is_some_and(|response| response.status().is_success())
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("did not answer {url}");
}

async fn refused_start(data: &Path) -> String {
    match crate::api::agent_plane::start(data, None).await {
        Err(error) => error.to_string(),
        Ok(_) => panic!("agent runtime started"),
    }
}

async fn wait_coords(data: &Path) -> crate::runtime_control::RuntimeCoords {
    for _ in 0..200 {
        if let Some(coords) = crate::api::agent_plane::live_coords(data).await {
            return coords;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("agent coordinates did not appear");
}

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/components/a5-launch-probe")
}

fn sign_bytes(dir: &Path, wasm: &[u8]) -> String {
    use elastos_runtime::signature::{hash_content, sign_capsule, SigningKey};
    let key = SigningKey::from_bytes(&[0x44; 32]);
    std::fs::create_dir_all(dir).unwrap();
    std::fs::copy(fixture().join("capsule.json"), dir.join("capsule.json")).unwrap();
    let mut manifest: elastos_common::CapsuleManifest =
        serde_json::from_slice(&std::fs::read(dir.join("capsule.json")).unwrap()).unwrap();
    manifest.entrypoint = "guest.component.wasm".to_string();
    sign_capsule(&key, &mut manifest, &hash_content(wasm)).unwrap();
    std::fs::write(
        dir.join("capsule.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    std::fs::write(dir.join("guest.component.wasm"), wasm).unwrap();
    crate::stage_cmd::bundle_cid(dir).unwrap()
}

fn sign_wat(dir: &Path, body: &str) -> String {
    let wasm = wat::parse_str(COMPONENT.replace("/*BODY*/", body)).unwrap();
    sign_bytes(dir, &wasm)
}

fn sign_probe(dir: &Path) -> String {
    let wasm = std::fs::read(fixture().join("a5-launch-probe.component.wasm")).unwrap();
    sign_bytes(dir, &wasm)
}

fn mode(path: &Path) -> u32 {
    std::fs::symlink_metadata(path)
        .unwrap()
        .permissions()
        .mode()
        & 0o777
}

#[test]
fn managed_child_still_refuses_agents() {
    let parent = Path::new("/home/data");
    let child = parent.join("managed-runtimes/home");
    let error = crate::agent_admission::require_home_runtime(&child, parent).unwrap_err();
    assert!(
        error
            .to_string()
            .contains(crate::agent_admission::NOT_THE_HOME),
        "{error}"
    );
    crate::agent_admission::require_home_runtime(parent, parent).unwrap();
    let source = include_str!("../../agent_admission.rs");
    let body = source
        .split("fn require_home_runtime")
        .nth(1)
        .unwrap()
        .split("\n}\n")
        .next()
        .unwrap();
    assert!(body.contains("sign_in_store != data_dir"));
    assert!(body.contains("NOT_THE_HOME"));
}

struct EnteredModel {
    entered: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

#[async_trait::async_trait]
impl elastos_runtime::provider::Provider for EnteredModel {
    async fn handle(
        &self,
        _request: elastos_runtime::provider::ResourceRequest,
    ) -> Result<elastos_runtime::provider::ResourceResponse, elastos_runtime::provider::ProviderError>
    {
        Err(elastos_runtime::provider::ProviderError::Provider(
            "the stub answers raw calls".into(),
        ))
    }

    fn schemes(&self) -> Vec<&'static str> {
        vec!["model"]
    }

    fn name(&self) -> &'static str {
        "stub-model"
    }

    async fn send_raw(
        &self,
        request: &serde_json::Value,
    ) -> Result<serde_json::Value, elastos_runtime::provider::ProviderError> {
        self.entered
            .store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(json!({ "seen": request["op"].clone() }))
    }
}

/// The plane installs the registry Home handed it. A raw model call on that
/// same registry enters the stub. A guest still needs a grant this plane does
/// not mint.
#[tokio::test]
async fn the_agent_runtime_calls_the_shared_model_provider() {
    let home = Home::open();
    let registry = Arc::new(elastos_runtime::provider::ProviderRegistry::new());
    let entered = Arc::new(std::sync::atomic::AtomicBool::new(false));
    registry
        .register_sub_provider(
            "model",
            Arc::new(EnteredModel {
                entered: entered.clone(),
            }),
        )
        .await
        .unwrap();
    let plane = crate::api::agent_plane::start(&home.data, Some(registry.clone()))
        .await
        .unwrap();
    let response = plane
        .runtime
        .served_model_answer(&json!({ "op": "ping" }))
        .await
        .expect("the runtime serves the model through its stored registry");
    assert_eq!(response["seen"], "ping");
    assert!(entered.load(std::sync::atomic::Ordering::SeqCst));
    plane.shutdown().await;
}

#[test]
fn agent_coordinates_are_created_owner_only_and_not_followed() {
    let source = include_str!("../agent_plane.rs");
    let write = source
        .split_once("fn write_coords(")
        .expect("write")
        .1
        .split_once("\nasync fn read_live(")
        .expect("read")
        .0;
    assert!(write.contains(".create_new(true)"), "{write}");
    assert!(write.contains(".mode(0o600)"), "{write}");
    assert!(write.contains("libc::O_NOFOLLOW"), "{write}");
    assert!(write.contains("std::fs::rename"), "{write}");
    assert!(!write.contains("set_permissions"), "{write}");
    assert!(!write.contains("write_runtime_coords"), "{write}");
    let read = source
        .split_once("fn read_owner_only(")
        .expect("read")
        .1
        .split_once("\nasync fn health_probes(")
        .expect("health")
        .0;
    assert!(read.contains("libc::O_NOFOLLOW"), "{read}");
    assert!(!read.contains("std::fs::read"), "{read}");
}

/// The secret is removed before either shutdown path releases its TCP port.
#[test]
fn owned_coordinates_are_removed_before_listener_abort() {
    let source = include_str!("../agent_plane.rs");
    for (start, end) in [
        ("async fn shutdown_held(", "impl Drop for AgentPlane"),
        (
            "impl Drop for AgentPlane",
            "pub(crate) async fn live_coords(",
        ),
    ] {
        let body = source
            .split_once(start)
            .unwrap()
            .1
            .split_once(end)
            .unwrap()
            .0;
        let unlink = body
            .find("std::fs::remove_file(&self.coords_path)")
            .expect("owned coordinates removed");
        let abort = body.find("self.server.abort()").expect("listener aborted");
        assert!(unlink < abort, "coordinates outlive listener in {start}");
        assert!(
            body[..unlink].contains("Some(self.instance)"),
            "coordinate removal checks ownership in {start}"
        );
    }
}

#[test]
fn the_agent_runtime_keeps_the_listener_it_bound() {
    let source = include_str!("../agent_plane.rs");
    assert!(
        !source.contains("drop(listener)"),
        "the agent runtime drops the socket it bound"
    );
    assert!(
        source.contains("listener: Some(listener)"),
        "the agent runtime does not hand its socket to the server"
    );
}

#[test]
fn agent_runtime_does_not_grant_by_policy_or_start_a_shell() {
    let source = include_str!("../agent_plane.rs");
    for absent in [
        "AutoGrantVerifier",
        "RulesVerifier",
        "policy.json",
        "shell_capsule",
        "ELASTOS_SHADOW_MODE",
        "ELASTOS_SHELL_MODE",
    ] {
        assert!(!source.contains(absent), "{absent} is in the agent runtime");
    }
    let retire = include_str!("../gateway_agents.rs");
    assert!(retire.contains("end_live_agent"));
}

#[tokio::test]
async fn agent_coordinates_stay_owner_only_and_do_not_follow_a_symlink() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let kept = data.join("kept");
    std::fs::write(&kept, b"kept").unwrap();
    for name in [
        "runtime-coords.json",
        "gateway-runtime-coords.json",
        "home-runtime-coords.json",
    ] {
        std::fs::write(data.join(name), name.as_bytes()).unwrap();
    }
    std::os::unix::fs::symlink(&kept, crate::api::agent_plane::coords_path(&data)).unwrap();
    let _lock =
        crate::host_lock::acquire_host_process_lock(&data, "gateway", "127.0.0.1:0").unwrap();
    let error = refused_start(&data).await;
    assert!(error.contains("symlink"), "{error}");
    assert_eq!(std::fs::read(&kept).unwrap(), b"kept");
    for name in [
        "runtime-coords.json",
        "gateway-runtime-coords.json",
        "home-runtime-coords.json",
    ] {
        assert_eq!(std::fs::read(data.join(name)).unwrap(), name.as_bytes());
    }
    let loose = data.join("loose.json");
    std::fs::write(&loose, b"{}").unwrap();
    assert!(crate::api::agent_plane::live_coords(&data).await.is_none());
    assert_eq!(std::fs::read(&loose).unwrap(), b"{}");
    let coords = crate::api::agent_plane::coords_path(&data);
    std::fs::remove_file(&coords).unwrap();
    std::fs::write(&coords, b"{}").unwrap();
    std::fs::set_permissions(&coords, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(mode(&coords), 0o644);
    assert!(crate::api::agent_plane::live_coords(&data).await.is_none());
    assert_eq!(std::fs::read(&coords).unwrap(), b"{}");
}

#[tokio::test]
async fn agent_runtime_is_loopback_owner_only_and_stops_with_the_gateway() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let error = refused_start(&data).await;
    assert!(error.contains("owner of this data folder"), "{error}");
    let runtime_coords = data.join("runtime-coords.json");
    let home_coords = data.join("home-runtime-coords.json");
    std::fs::write(&runtime_coords, b"runtime-sentinel").unwrap();
    std::fs::write(&home_coords, b"home-sentinel").unwrap();
    let _lock =
        crate::host_lock::acquire_host_process_lock(&data, "gateway", "127.0.0.1:0").unwrap();
    let key = elastos_runtime::signature::SigningKey::from_bytes(&[0x44; 32]);
    let trusted = hex::encode(key.verifying_key().to_bytes());
    std::fs::write(
        data.join("config.toml"),
        format!("dev_mode = false\ntrusted_keys = [\"{trusted}\"]\n"),
    )
    .unwrap();
    let context = super::super::gateway_home_token::bind_device_session_grant(
        &data,
        &[HOME_CAPSULE_ID, HOST],
    )
    .unwrap();
    let owner = context.principal_id().to_string();
    crate::auth::store_test_principal_root_protection(&data, &owner);
    crate::api::routes::tests::make_admin(&data, &owner);
    let record = crate::auth::stored_principal_record(&data, &owner)
        .unwrap()
        .unwrap();
    let session = context.session_id().to_string();
    let caller = crate::agents::Caller {
        principal_id: &owner,
        proof_binding_id: &record.proof_binding_id,
        session_id: &session,
    };
    let mut gateway = Gateway::start(&data).await;
    assert!(
        crate::api::agent_plane::live_coords(&data).await.is_none(),
        "the agent runtime started before Allow"
    );
    crate::agents::set_enabled(&data, &caller, true, 1).unwrap();
    crate::api::agent_plane::ensure_running(&data, None)
        .await
        .unwrap();
    let coords = wait_coords(&data).await;
    gateway.agent_url = coords.api_url.clone();
    gateway.secret = coords.attach_secret.clone();
    assert!(
        coords.api_url.starts_with("http://127.0.0.1:"),
        "{}",
        coords.api_url
    );
    assert_eq!(coords.pid, std::process::id());
    assert_eq!(coords.runtime_kind, "agent");
    let agent_path = crate::api::agent_plane::coords_path(&data);
    assert_eq!(mode(&agent_path), 0o600);
    assert_eq!(std::fs::read(&runtime_coords).unwrap(), b"runtime-sentinel");
    assert_eq!(std::fs::read(&home_coords).unwrap(), b"home-sentinel");
    let gateway_bytes = std::fs::read(data.join("gateway-runtime-coords.json")).unwrap();
    assert_ne!(gateway_bytes, std::fs::read(&agent_path).unwrap());
    assert!(!gateway_bytes.is_empty());
    gateway.health().await;
    crate::agents::set_enabled(&data, &caller, false, 2).unwrap();
    stop_plane(&data).await;
    assert!(
        crate::api::agent_plane::live_coords(&data).await.is_none(),
        "the agent runtime stayed up after Off"
    );
    gateway.shutdown().await;
    assert!(!agent_path.exists());
    assert_eq!(std::fs::read(&runtime_coords).unwrap(), b"runtime-sentinel");
    assert_eq!(std::fs::read(&home_coords).unwrap(), b"home-sentinel");
}

#[tokio::test]
async fn agent_runtime_refuses_every_non_agent_start() {
    let home = Home::open();
    let host = home._temp.path().join("host");
    let cid = sign_wat(&host, TRAP_BODY);
    let _agent = home.create_agent("Refused", &cid);
    let plane = home.plane().await;
    let token = plane.token().await;
    let client = reqwest::Client::new();
    assert!(!home.data.join("agent-capability-audit.jsonl").exists());
    let post = |path: &str, body: Value| {
        let client = client.clone();
        let url = format!("{}{path}", plane.url);
        let token = token.clone();
        async move {
            let response = client
                .post(url)
                .header("authorization", format!("Bearer {token}"))
                .json(&body)
                .send()
                .await
                .unwrap();
            let status = response.status();
            let text = response.text().await.unwrap();
            (status, text)
        }
    };
    let (status, text) = post("/api/capsules", json!({"path": host.display().to_string()})).await;
    assert_eq!(status.as_u16(), 400, "{text}");
    assert!(
        text.contains("this runtime launches a stored agent"),
        "{text}"
    );
    let (status, text) = post(
        "/api/capsules",
        json!({"path": host.display().to_string(), "agent_id": "agent:missing"}),
    )
    .await;
    assert_eq!(status.as_u16(), 400, "{text}");
    assert!(text.contains("launch grant"), "{text}");
    for path in [
        "/api/launch/open",
        "/api/supervisor/launch-capsule",
        "/api/supervisor/start-gateway",
        "/api/supervisor/ensure-capsule",
        "/api/supervisor/ensure-external",
        "/api/orchestrator/session",
        "/api/capability/request",
        "/api/capability/requests",
        "/api/capability/revoke-all",
        "/api/test/create-session",
    ] {
        let (status, text) = post(path, json!({})).await;
        assert_eq!(status.as_u16(), 404, "{path} {status} {text}");
    }
    assert_eq!(post("/api/audit", json!({})).await.0.as_u16(), 405);
    let (status, text) = post(
        "/api/capability/grant",
        json!({"request_id": "missing-ask"}),
    )
    .await;
    assert_eq!(status.as_u16(), 404, "{text}");
    assert!(text.contains("Request not found"), "{text}");
    let (status, text) = post("/api/capability/deny", json!({"request_id": "missing-ask"})).await;
    assert_ne!(status.as_u16(), 404, "{text}");
    assert!(text.contains("Request not found"), "{text}");
    let pending = client
        .get(format!("{}/api/capability/pending", plane.url))
        .header("authorization", format!("Bearer {token}"))
        .send()
        .await
        .unwrap();
    assert_eq!(pending.status().as_u16(), 200);
    let pending_text = pending.text().await.unwrap();
    assert!(pending_text.contains("\"requests\""), "{pending_text}");
    let app_token: Value = client
        .post(format!("{}/api/auth/attach", plane.url))
        .json(&json!({"secret": plane.secret, "scope": "client"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let app_token = app_token["token"].as_str().unwrap();
    let refused = client
        .get(format!("{}/api/capability/pending", plane.url))
        .header("authorization", format!("Bearer {app_token}"))
        .send()
        .await
        .unwrap();
    let refused_status = refused.status();
    let refused_text = refused.text().await.unwrap();
    assert_eq!(refused_status.as_u16(), 403, "{refused_text}");
    assert!(refused_text.contains("Home app session"), "{refused_text}");
    let anonymous = client
        .get(format!("{}/api/capability/pending", plane.url))
        .send()
        .await
        .unwrap();
    assert_eq!(anonymous.status().as_u16(), 401);
    // One past the memory cap. The route returns the newest thousand and
    // writes no audit file. A guest session is refused by the same gate.
    let (_pending, manager, _) = plane
        .runtime()
        .instance_authority_plane()
        .expect("the plane set its instance authority");
    let audit = manager.audit_log();
    for index in 0..1_001 {
        audit.capability_grant(
            &elastos_runtime::capability::token::TokenId::new(),
            "capsule:audit-bound",
            &elastos_runtime::capability::ResourceId::new(format!("localhost://audit/{index}")),
            elastos_runtime::capability::Action::Read,
            None,
        );
    }
    assert_eq!(audit.event_count(), 1000);
    assert!(!home.data.join("agent-capability-audit.jsonl").exists());
    for (bearer, expected) in [
        (Some(token.as_str()), 200),
        (Some(app_token), 403),
        (None, 401),
    ] {
        let mut request = client.get(format!(
            "{}/api/audit?limit=100000&type=capability_grant",
            plane.url
        ));
        if let Some(bearer) = bearer {
            request = request.header("authorization", format!("Bearer {bearer}"));
        }
        let response = request.send().await.unwrap();
        let status = response.status();
        let text = response.text().await.unwrap();
        assert_eq!(status.as_u16(), expected, "{text}");
        if expected == 200 {
            let body: Value = serde_json::from_str(&text).unwrap();
            let events = body["events"].as_array().unwrap();
            assert_eq!(events.len(), 1000, "{text}");
            assert_eq!(body["total_in_memory"], json!(1000), "{text}");
            assert_eq!(
                events[0]["resource"],
                json!("localhost://audit/1000"),
                "{text}"
            );
            assert_eq!(
                events[999]["resource"],
                json!("localhost://audit/1"),
                "{text}"
            );
            assert!(
                events
                    .iter()
                    .all(|event| event["type"] == "capability_grant"),
                "{text}"
            );
            assert!(
                events
                    .iter()
                    .all(|event| event["resource"] != "localhost://audit/0"),
                "{text}"
            );
        }
        if expected == 403 {
            assert!(text.contains("Home app session"), "{text}");
        }
    }
    assert!(!home.data.join("agent-capability-audit.jsonl").exists());
    assert_eq!(
        crate::api::agent_plane::shell_refusal(&elastos_runtime::session::Session::new(
            elastos_runtime::session::SessionType::Capsule,
            Some("guest-vm".into()),
        )),
        Some("a guest session is refused")
    );
    let listed = client
        .get(format!("{}/api/capsules", plane.url))
        .header("authorization", format!("Bearer {token}"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        listed.contains("\"capsules\":[]") || listed.contains("\"capsules\": []"),
        "{listed}"
    );
    plane.shutdown().await;
}

#[tokio::test]
async fn a_restart_shows_no_orphan_ask() {
    let home = Home::open();
    let plane = home.plane().await;
    let (store, _, _) = plane
        .runtime()
        .instance_authority_plane()
        .expect("the plane set its instance authority");
    let request = store
        .create_request_with_reason(
            elastos_runtime::session::SessionId::from_string("capsule:restart-ask"),
            elastos_runtime::capability::ResourceId::new("localhost://UsersAI/orphan/journal"),
            elastos_runtime::capability::Action::Write,
            "orphan-restart".to_string(),
        )
        .await;
    let id = request.id.to_string();
    let token = plane.token().await;
    let client = reqwest::Client::new();
    let pending = client
        .get(format!("{}/api/capability/pending", plane.url))
        .header("authorization", format!("Bearer {token}"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        pending.contains(&id),
        "the live ask is missing before restart: {pending}"
    );
    assert!(pending.contains("orphan-restart"), "{pending}");
    plane.shutdown().await;
    let plane = home.plane().await;
    let token = plane.token().await;
    let pending = client
        .get(format!("{}/api/capability/pending", plane.url))
        .header("authorization", format!("Bearer {token}"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        !pending.contains(&id),
        "restart restored the ask: {pending}"
    );
    assert!(!pending.contains("orphan-restart"), "{pending}");
    plane.shutdown().await;
}

#[tokio::test]
async fn two_agents_keep_their_own_roots_and_stop_retires_only_one() {
    let home = Home::open();
    let dir = home._temp.path().join("probe");
    let cid = sign_probe(&dir);
    let first = home.create_agent("A", &cid);
    let second = home.create_agent("B", &cid);
    let root =
        |id: &str| crate::auth::principal_stored_localhost_root(Some(&home.data), id).unwrap();
    let (first_root, second_root) = (root(&first), root(&second));
    assert!(
        first_root.starts_with("localhost://UsersAI/"),
        "{first_root}"
    );
    assert!(
        second_root.starts_with("localhost://UsersAI/"),
        "{second_root}"
    );
    assert_ne!(first_root, second_root);
    let plane = home.plane().await;
    let first_session = home.launch(&first, &dir).await;
    let second_session = home.launch(&second, &dir).await;
    assert!(
        capsule_live(&plane.url, &plane.secret, &first_session).await,
        "first agent is not running"
    );
    assert!(
        capsule_live(&plane.url, &plane.secret, &second_session).await,
        "second agent is not running"
    );
    super::super::gateway_home_runtime::stop_runtime_agent(&home.data, &first)
        .await
        .unwrap();
    assert!(!capsule_live(&plane.url, &plane.secret, &first_session).await);
    assert!(capsule_live(&plane.url, &plane.secret, &second_session).await);
    super::super::gateway_agents::end_live_agent(&home.data, &second)
        .await
        .unwrap();
    assert!(!capsule_live(&plane.url, &plane.secret, &second_session).await);
    let retired = crate::agents::retire(&home.data, &home.caller(), &second, 3).unwrap();
    assert!(retired.retired_at.is_some());
    let kept = crate::agents::stored_agent(&home.data, &home.owner, &first).unwrap();
    assert!(kept.record.retired_at.is_none());
    assert!(kept.active);
    plane.shutdown().await;
}

/// U4 on the agent package: admission looks up a stored agent, and one Agent
/// Host runs two of them side by side, each as itself. The plane's Runtime
/// refuses an id no record holds and a grant minted for the other agent, and
/// no launch writes an agent record or a sign-in principal.
#[tokio::test]
async fn admission_looks_up_stored_agents_and_one_host_runs_two_as_themselves() {
    let home = Home::open();
    let dir = home._temp.path().join("probe");
    let cid = sign_probe(&dir);
    let first = home.create_agent("A", &cid);
    let second = home.create_agent("B", &cid);
    let stored_ids = || {
        let mut ids: Vec<String> = crate::agents::list(&home.data, &home.caller())
            .unwrap()
            .into_iter()
            .map(|view| view.agent_id)
            .collect();
        ids.sort();
        ids
    };
    let principals = || {
        crate::auth::load_auth_state(&home.data)
            .unwrap()
            .principals
            .len()
    };
    let mut created = vec![first.clone(), second.clone()];
    created.sort();
    assert_eq!(stored_ids(), created, "two stored agents");
    let principals_before = principals();
    let plane = home.plane().await;
    let runtime = plane.runtime();

    // An id in the right shape that no record holds, carried by a valid
    // grant: the lookup refuses it, starts nothing and creates no agent.
    let unknown = "agent:v2:ffffffffffffffffffffffffffffffff";
    let (status, body) = post_launch(
        &plane.url,
        &plane.secret,
        &dir,
        unknown,
        &home.grant(unknown),
    )
    .await;
    assert_eq!(status, 400, "{body}");
    assert!(
        body.contains("the caller owns no agent with that id"),
        "the unknown id is refused by the lookup: {body}"
    );

    // A's own grant does not start B.
    let (status, body) = post_launch(
        &plane.url,
        &plane.secret,
        &dir,
        &second,
        &home.grant(&first),
    )
    .await;
    assert_eq!(status, 400, "{body}");
    assert!(
        body.contains("agent launch grant binding mismatch"),
        "A's grant is refused as B's launch: {body}"
    );
    assert!(
        runtime.list_capsules().await.is_empty(),
        "a refused launch started a guest"
    );

    let first_session = home.launch(&first, &dir).await;
    let second_session = home.launch(&second, &dir).await;
    assert_ne!(first_session, second_session, "two sessions");
    assert!(
        capsule_live(&plane.url, &plane.secret, &first_session).await,
        "first agent is not running"
    );
    assert!(
        capsule_live(&plane.url, &plane.secret, &second_session).await,
        "second agent is not running beside the first"
    );
    let rows = runtime.list_capsules().await;
    let row = |session: &str| {
        rows.iter()
            .find(|row| row.session_id == session)
            .unwrap_or_else(|| panic!("no row for {session}: {rows:?}"))
    };
    let (row_a, row_b) = (row(&first_session), row(&second_session));
    assert_eq!(row_a.name, HOST, "A runs on the one Agent Host");
    assert_eq!(row_b.name, HOST, "B runs on the one Agent Host");
    assert_eq!(
        row_a.principal.as_deref(),
        Some(first.as_str()),
        "A's guest runs as A's stored id"
    );
    assert_eq!(
        row_b.principal.as_deref(),
        Some(second.as_str()),
        "B's guest runs as B's stored id"
    );
    assert_eq!(stored_ids(), created, "no launch created an agent");
    assert_eq!(
        principals(),
        principals_before,
        "no launch wrote a principal into the sign-in file"
    );
    super::super::gateway_agents::end_live_agent(&home.data, &first)
        .await
        .unwrap();
    super::super::gateway_agents::end_live_agent(&home.data, &second)
        .await
        .unwrap();
    plane.shutdown().await;
}

#[tokio::test]
async fn an_approved_plan_is_found_by_dispatch_in_this_process() {
    let home = Home::open();
    let plane = home.plane().await;
    let coords = crate::api::agent_plane::live_coords(&home.data)
        .await
        .unwrap();
    assert_eq!(coords.pid, std::process::id());
    let step = json!({"scheme": "localhost", "operation": "read", "request": {"path": "note"}});
    let ctx = crate::resource_bridge::BridgeContext {
        provider_registry: Arc::new(elastos_runtime::provider::ProviderRegistry::new()),
        capability_manager: Arc::new(elastos_runtime::capability::CapabilityManager::new(
            Arc::new(elastos_runtime::capability::CapabilityStore::new()),
            Arc::new(elastos_runtime::primitives::audit::AuditLog::new()),
            Arc::new(elastos_runtime::primitives::metrics::MetricsManager::new()),
        )),
        pending_store: Arc::new(elastos_runtime::capability::PendingRequestStore::new(
            Arc::new(elastos_runtime::primitives::audit::AuditLog::new()),
        )),
        capsule_id: "capsule:s1".to_string(),
        session_id: "session:s1".to_string(),
        principal_did: None,
        principal_id: Some("agent:s1".to_string()),
        manifest_capabilities: Vec::new(),
        data_dir: Some(home.data.clone()),
        launch: None,
        model_token_ceiling: None,
        model_budget: None,
        stop: None,
        host_state: None,
        plan_book: None,
    };
    crate::resource_bridge::retain_agent_plan_dispatch_authority(
        "plan-s1",
        "person:s1",
        &ctx,
        &step,
    )
    .unwrap();
    let found = crate::resource_bridge::dispatch_agent_plan_step(
        "plan-s1",
        "person:s1",
        "agent:s1",
        "capsule:s1",
        "session:s1",
        &home.data,
        &step,
    )
    .await;
    assert_ne!(found["code"].as_str(), Some("admission_missing"), "{found}");
    let missing = crate::resource_bridge::dispatch_agent_plan_step(
        "plan-absent",
        "person:s1",
        "agent:s1",
        "capsule:s1",
        "session:s1",
        &home.data,
        &step,
    )
    .await;
    assert_eq!(missing["code"], "admission_missing", "{missing}");
    plane.shutdown().await;
}

async fn guest_cause(body: &str, needle: &str) {
    let home = Home::open();
    let dir = home._temp.path().join("guest");
    let cid = sign_wat(&dir, body);
    let agent = home.create_agent("Guest", &cid);
    let gateway = Gateway::start(&home.data).await;
    let session = home.launch(&agent, &dir).await;
    let cause = gateway.cause(&session).await;
    assert!(cause.contains(needle), "{cause}");
    gateway.health().await;
    gateway.shutdown().await;
}

#[tokio::test]
async fn a_trapped_guest_leaves_the_gateway_up() {
    guest_cause(TRAP_BODY, "unreachable").await;
}

#[tokio::test]
async fn a_fuel_exhausted_guest_leaves_the_gateway_up() {
    guest_cause(FUEL_BODY, "fuel-exhausted").await;
}

#[tokio::test]
async fn a_memory_exhausted_guest_leaves_the_gateway_up() {
    guest_cause(MEMORY_BODY, "memory").await;
}

#[tokio::test]
async fn gateway_revokes_stored_agents_on_live_and_retiring_planes() {
    for retiring in [false, true] {
        let home = Home::open();
        let dir = home._temp.path().join("probe");
        let cid = sign_probe(&dir);
        let agent = home.create_agent("Revocable", &cid);
        let plane = home.plane().await;
        let runtime = plane.runtime();
        let id = home.launch(&agent, &dir).await;
        crate::bundle_start_tests::wait_capsule_running(&runtime, &id).await;
        if retiring {
            crate::api::agent_plane::retire_live_plane_for_test(&home.data)
                .await
                .unwrap();
        }
        let publisher = crate::bundle_admission::tests::key(0x44);
        let notice = crate::bundle_start_tests::withdrawal(&publisher, &cid);
        let result = super::super::record_home_revocations(&home.data, &[notice]).await;
        let row = runtime.get_capsule(&id).await.unwrap();
        let held = runtime.agent_live_run_held(&agent);
        plane.shutdown().await;
        crate::api::agent_plane::release_idle_retiring(&home.data).await;
        assert_eq!(result.unwrap(), [id], "retiring={retiring}");
        assert!(row.ended_at.is_some());
        assert_eq!(row.status, crate::runtime::CAPSULE_STOPPED);
        assert_eq!(row.cause.as_deref(), Some("revoked"));
        assert!(!held);
    }
}

#[tokio::test]
async fn a_hung_guest_leaves_the_gateway_up() {
    let home = Home::open();
    let dir = home._temp.path().join("probe");
    let cid = sign_probe(&dir);
    let agent = home.create_agent("Hung", &cid);
    let gateway = Gateway::start(&home.data).await;
    let session = home.launch(&agent, &dir).await;
    // The hang is the guest's parked capability request. The bridge holds it
    // for a bounded wait before the guest gives up, so reach the park before
    // the health checks and fail fast with the cause if the guest already
    // left on its own.
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).expect("plane");
    let (store, _, _) = runtime.instance_authority_plane().expect("authority plane");
    let park_deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        if store.list_session_pending(&session).await.is_empty() {
            if let Some(info) = runtime.get_capsule(&session).await {
                assert!(
                    info.ended_at.is_none(),
                    "the guest ended before it parked: {:?}",
                    info.cause
                );
            }
            assert!(
                tokio::time::Instant::now() < park_deadline,
                "the guest did not park a pending capability request within 30 seconds"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        } else {
            break;
        }
    }
    for _ in 0..8 {
        gateway.health().await;
        assert!(
            capsule_live(&gateway.agent_url, &gateway.secret, &session).await,
            "a waiting guest ended on its own"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    super::super::gateway_home_runtime::stop_runtime_agent(&home.data, &agent)
        .await
        .unwrap();
    assert!(!capsule_live(&gateway.agent_url, &gateway.secret, &session).await);
    gateway.health().await;
    gateway.shutdown().await;
}

#[tokio::test]
async fn agents_off_ends_the_guest_ensure_running_started() {
    let home = Home::open();
    let dir = home._temp.path().join("probe");
    let cid = sign_probe(&dir);
    let agent = home.create_agent("Live", &cid);
    let gateway = Gateway::start(&home.data).await;
    let session = home.launch(&agent, &dir).await;
    assert!(
        capsule_live(&gateway.agent_url, &gateway.secret, &session).await,
        "the guest was not live before Off"
    );
    let proof = home.context.proof_binding_id().unwrap().to_string();
    let mut state = crate::auth::load_auth_state(&home.data).unwrap();
    let owner = state
        .principals
        .iter_mut()
        .find(|principal| principal.principal_id == home.owner)
        .expect("the owner is stored");
    owner.proof_binding_id = proof;
    owner.role = crate::auth::RuntimePrincipalRole::Admin;
    crate::auth::save_auth_state(&home.data, &state, None).unwrap();
    let token = super::super::gateway_home_token::issue_home_projection_launch_token_with_context(
        &home.data,
        "system",
        "system",
        &home.context,
    )
    .unwrap();
    let response = reqwest::Client::new()
        .post(format!(
            "http://{}/api/apps/system/agents/disable",
            gateway.addr
        ))
        .header("host", gateway.addr.clone())
        .header("origin", "null")
        .header("x-elastos-home-token", token)
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .unwrap();
    let status = response.status();
    let body = response.text().await.unwrap();
    assert_eq!(status, reqwest::StatusCode::OK, "{body}");
    port_closed(&gateway.agent_url).await;
    let named = crate::auth::load_auth_state(&home.data)
        .unwrap()
        .audit
        .into_iter()
        .any(|event| {
            event.event_type == "agent.stopped"
                && event.session_id.as_deref() == Some(session.as_str())
        });
    assert!(named, "Off did not sign a stopped row for {session}");
    gateway.shutdown().await;
}

fn reexec(test_name: &str) -> std::process::Output {
    std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--test-threads=1", "--nocapture", test_name])
        .env("AGENT_PLANE_PANIC_CHILD", "1")
        .env("RUST_BACKTRACE", "1")
        .output()
        .unwrap()
}

fn measure(output: &std::process::Output) -> Value {
    use std::os::unix::process::ExitStatusExt;
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text
        .lines()
        .rev()
        .find(|line| line.starts_with("MEASURE "))
        .unwrap_or("");
    serde_json::from_str(line.trim_start_matches("MEASURE ")).unwrap_or_else(|_| {
        json!({
            "status": output.status.code(),
            "signal": output.status.signal(),
            "stdout": text,
            "stderr": String::from_utf8_lossy(&output.stderr),
        })
    })
}

fn child_ran(output: &std::process::Output, kind: &str) -> Value {
    let value = measure(output);
    assert!(
        output.status.success(),
        "{kind} child did not stay up: status {:?} signal {:?} measure {value} stderr {}",
        output.status.code(),
        output.status.signal(),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(value["kind"], kind, "{value}");
    eprintln!("MEASURED {value}");
    if let Ok(path) = std::env::var("AGENT_PLANE_MEASURE_LOG") {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        writeln!(file, "{value}").unwrap();
    }
    value
}

/// A host call panics while the guest is inside it. The child records whether
/// this process stays up, whether that session ends, and whether the next
/// launch, stop and Home request still work.
#[tokio::test]
async fn a_panicking_host_call_leaves_the_session_and_home_up() {
    if std::env::var("AGENT_PLANE_PANIC_CHILD").as_deref() == Ok("1") {
        host_panic_child().await;
        return;
    }
    let output = reexec("a_panicking_host_call_leaves_the_session_and_home_up");
    let value = child_ran(&output, "host");
    assert_eq!(
        value["cause"], "Component run ended without publishing an outcome",
        "{value}"
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("planted host panic"),
        "the planted host panic never reached the child's stderr"
    );
    assert_eq!(value["session_ended"], true, "{value}");
    assert_eq!(value["next_live"], true, "{value}");
    assert_eq!(value["stop"], "ok", "{value}");
    assert_eq!(value["home"], 200, "{value}");
    assert_eq!(value["dirs_lock"], true, "{value}");
    assert_eq!(value["plan_status"], "instance ended", "{value}");
    assert_ne!(value["plan_status"], "completed", "{value}");
}

#[tokio::test]
async fn a_panicking_agent_route_leaves_home_serving() {
    if std::env::var("AGENT_PLANE_PANIC_CHILD").as_deref() == Ok("1") {
        route_panic_child().await;
        return;
    }
    let output = reexec("a_panicking_agent_route_leaves_home_serving");
    let value = child_ran(&output, "route");
    let panic_status = value["panic_status"].as_u64().expect("no panic status");
    assert!(
        panic_status == 0 || panic_status >= 500,
        "the panic route answered with a success status: {value}"
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("planted agent route panic"),
        "the planted route panic never reached the child's stderr"
    );
    assert_eq!(value["home"], 200, "{value}");
    assert_eq!(value["plane_health"], 200, "{value}");
}

#[tokio::test]
async fn a_panicking_agent_runtime_task_is_named_and_home_keeps_serving() {
    if std::env::var("AGENT_PLANE_PANIC_CHILD").as_deref() == Ok("1") {
        task_panic_child().await;
        return;
    }
    let output = reexec("a_panicking_agent_runtime_task_is_named_and_home_keeps_serving");
    let value = child_ran(&output, "task");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("planted agent runtime task panic"),
        "the planted task panic never reached the child's stderr"
    );
    assert_eq!(value["home"], 200, "{value}");
    assert_eq!(
        value["fault"],
        crate::api::agent_plane::TASK_ENDED,
        "{value}"
    );
    assert_eq!(
        value["launch"],
        crate::api::agent_plane::TASK_ENDED,
        "{value}"
    );
    assert_eq!(value["stop_already"], "ended", "{value}");
}

async fn host_panic_child() {
    let home = Home::open();
    let dir = home._temp.path().join("probe");
    let cid = sign_probe(&dir);
    let first = home.create_agent("Panic", &cid);
    let second = home.create_agent("Next", &cid);
    let gateway = Gateway::start(&home.data).await;
    crate::runtime::hold_planted_host_panic();
    crate::runtime::plant_host_panic();
    let session = home.launch(&first, &dir).await;
    let submitted = crate::api::gateway::submit_pending_agent_plan(
        &home.data,
        &home.owner,
        &first,
        &session,
        &session,
        &json!({
            "steps": [{
                "scheme": "availability",
                "operation": "status",
                "request": {}
            }]
        }),
        crate::auth::now_ts(),
    );
    crate::runtime::release_planted_host_panic();
    let submitted =
        submitted.expect("the pending step is stored before the host panic ends the session");
    let request_id = submitted["request_id"].as_str().unwrap().to_string();
    let cause = poll_cause(&gateway, &session).await;
    let plan_path = home
        .data
        .join("inspect-actions")
        .join(format!("{request_id}.json"));
    let plan: Value =
        serde_json::from_slice(&std::fs::read(&plan_path).expect("the pending step file")).unwrap();
    let plan_status = plan["status"].as_str().unwrap_or("").to_string();
    let next = home.launch(&second, &dir).await;
    let next_live = capsule_live(&gateway.agent_url, &gateway.secret, &next).await;
    let stop = super::super::gateway_home_runtime::stop_runtime_agent(&home.data, &second).await;
    let home_status = http_status(&format!("http://{}/healthz", gateway.addr)).await;
    println!(
        "MEASURE {}",
        json!({
            "kind": "host",
            "cause": cause,
            "session_ended": cause.is_some(),
            "next_live": next_live,
            "stop": stop.as_ref().map(|_| "ok").unwrap_or("err"),
            "stop_error": stop.as_ref().err().map(|error| error.to_string()),
            "home": home_status,
            "dirs_lock": crate::api::agent_plane::dirs_lock_works(),
            "plan_status": plan_status,
        })
    );
    gateway.shutdown().await;
}

async fn route_panic_child() {
    let home = Home::open();
    let gateway = Gateway::start(&home.data).await;
    let panic_status =
        http_status(&format!("{}/api/test/plane-route-panic", gateway.agent_url)).await;
    let plane_health = http_status(&format!("{}/api/health", gateway.agent_url)).await;
    let home_status = http_status(&format!("http://{}/healthz", gateway.addr)).await;
    println!(
        "MEASURE {}",
        json!({
            "kind": "route",
            "panic_status": panic_status,
            "plane_health": plane_health,
            "home": home_status,
            "fault": crate::api::agent_plane::task_fault(&home.data),
        })
    );
    gateway.shutdown().await;
}

async fn task_panic_child() {
    let home = Home::open();
    let gateway = Gateway::start(&home.data).await;
    let done = crate::api::agent_plane::plant_task_panic(&home.data);
    // A hang bound only: the notice fires once Home has finished the ended task.
    let _ = tokio::time::timeout(Duration::from_secs(30), done.notified()).await;
    let fault = crate::api::agent_plane::task_fault(&home.data);
    let launch = super::super::gateway_home_runtime::launch_runtime_agent(
        &home.data,
        std::path::Path::new("."),
        "agent:absent",
        "grant",
    )
    .await;
    let stop =
        super::super::gateway_home_runtime::stop_runtime_agent(&home.data, "agent:absent").await;
    let home_status = http_status(&format!("http://{}/healthz", gateway.addr)).await;
    println!(
        "MEASURE {}",
        json!({
            "kind": "task",
            "fault": fault,
            "launch": launch.err().map(|error| error.to_string()),
            "stop_already": stop.ok().and_then(|outcome| outcome.already),
            "home": home_status,
        })
    );
    gateway.shutdown().await;
}

async fn poll_cause(gateway: &Gateway, session: &str) -> Option<String> {
    for _ in 0..200 {
        if let Some(cause) = capsule_cause(&gateway.agent_url, &gateway.secret, session).await {
            return Some(cause);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    None
}

async fn http_status(url: &str) -> u16 {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(2))
        .build()
        .unwrap();
    match client.get(url).send().await {
        Ok(response) => response.status().as_u16(),
        Err(_) => 0,
    }
}

#[tokio::test]
async fn a_stopped_plan_is_not_minted() {
    let home = Home::open();
    let flag = std::sync::Arc::new(crate::resource_bridge::ActivationStopFlag {
        guest: None,
        requested: std::sync::atomic::AtomicBool::new(true),
        cancelled: std::sync::atomic::AtomicBool::new(false),
        ..Default::default()
    });
    let step = json!({"scheme": "localhost", "operation": "read", "request": {"path": "note"}});
    let ctx = crate::resource_bridge::BridgeContext {
        provider_registry: Arc::new(elastos_runtime::provider::ProviderRegistry::new()),
        capability_manager: Arc::new(elastos_runtime::capability::CapabilityManager::new(
            Arc::new(elastos_runtime::capability::CapabilityStore::new()),
            Arc::new(elastos_runtime::primitives::audit::AuditLog::new()),
            Arc::new(elastos_runtime::primitives::metrics::MetricsManager::new()),
        )),
        pending_store: Arc::new(elastos_runtime::capability::PendingRequestStore::new(
            Arc::new(elastos_runtime::primitives::audit::AuditLog::new()),
        )),
        capsule_id: "capsule:stopped".to_string(),
        session_id: "session:stopped".to_string(),
        principal_did: None,
        principal_id: Some("agent:stopped".to_string()),
        manifest_capabilities: Vec::new(),
        data_dir: Some(home.data.clone()),
        launch: None,
        model_token_ceiling: None,
        model_budget: None,
        stop: Some(flag),
        host_state: None,
        plan_book: None,
    };
    crate::resource_bridge::retain_agent_plan_dispatch_authority(
        "plan-stopped",
        "person:stopped",
        &ctx,
        &step,
    )
    .unwrap();
    let response = crate::resource_bridge::dispatch_agent_plan_step(
        "plan-stopped",
        "person:stopped",
        "agent:stopped",
        "capsule:stopped",
        "session:stopped",
        &home.data,
        &step,
    )
    .await;
    assert_eq!(response["code"], "stopped", "{response}");
    assert_eq!(
        crate::resource_bridge::plan_one_use_count(&home.data, "capsule:stopped"),
        0
    );
}

#[tokio::test]
async fn a_grant_with_no_live_session_is_refused_on_the_plane() {
    let home = Home::open();
    let plane = home.plane().await;
    let runtime =
        crate::api::agent_plane::plane_runtime(&home.data).expect("the plane is registered");
    assert!(runtime.instance_authority_is_set());
    let (store, _manager, _dir) = runtime
        .instance_authority_plane()
        .expect("the plane set its instance authority");
    let request = store
        .create_request_with_reason(
            elastos_runtime::session::SessionId::from_string("capsule:not-live"),
            elastos_runtime::capability::ResourceId::new("localhost://UsersAI/notes/journal"),
            elastos_runtime::capability::Action::Write,
            "store a note".to_string(),
        )
        .await;
    let token = plane.token().await;
    let client = reqwest::Client::new();
    let response = client
        .post(format!("{}/api/capability/grant", plane.url))
        .header("authorization", format!("Bearer {token}"))
        .json(&json!({"request_id": request.id.as_str(), "duration": "session"}))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status.as_u16(), 409, "{text}");
    assert!(text.contains("the asking session has ended"), "{text}");
    plane.shutdown().await;
}

/// An agent that a lock could not stop still gets no grant.
#[cfg(feature = "passphrase-unlock")]
#[tokio::test]
async fn a_locked_home_grants_nothing_on_the_plane() {
    let home = Home::open();
    crate::HomeKeyVault::unlock_for_test(&home.data).unwrap();
    let plane = home.plane().await;
    let token = plane.token().await;
    let client = reqwest::Client::new();
    let grant = async || {
        let response = client
            .post(format!("{}/api/capability/grant", plane.url))
            .header("authorization", format!("Bearer {token}"))
            .json(&json!({"request_id": "missing-ask"}))
            .send()
            .await
            .unwrap();
        response.status().as_u16()
    };
    assert_eq!(grant().await, 404);
    crate::HomeKeyVault::lock(&home.data);
    assert_eq!(grant().await, 423);
    plane.shutdown().await;
}

#[tokio::test]
async fn a_used_storage_grant_is_refused_after_stop_on_the_plane() {
    let home = Home::open();
    let plane = home.plane().await;
    let (store, manager, dir) = plane
        .runtime()
        .instance_authority_plane()
        .expect("the plane set its instance authority");
    let session = "capsule:stored";
    let resource =
        elastos_runtime::capability::ResourceId::new("localhost://UsersAI/notes/.AppData/journal");
    let request = store
        .create_request_with_reason(
            elastos_runtime::session::SessionId::from_string(session),
            resource.clone(),
            elastos_runtime::capability::Action::Write,
            "write the journal".to_string(),
        )
        .await;
    let token = manager.grant(
        session,
        resource,
        elastos_runtime::capability::Action::Write,
        elastos_runtime::capability::TokenConstraints::default(),
        None,
    );
    store
        .grant_request(
            request.id.as_str(),
            token.clone(),
            elastos_runtime::capability::pending::GrantDuration::Session,
        )
        .await
        .unwrap();
    assert!(manager.can_still_validate(&token).await);
    crate::api::handlers::settle::settle_and_revoke(
        &store,
        &manager,
        Some(&dir),
        session,
        "stopped",
    )
    .await
    .unwrap();
    assert!(
        !manager.can_still_validate(&token).await,
        "a used storage grant still validated after stop on the plane"
    );
    plane.shutdown().await;
}

fn inbox_token(data: &Path, principal: &str, proof: &str) -> String {
    let now = crate::auth::now_ts();
    let grant = elastos_runtime::auth::AuthSessionGrantV1 {
        schema: elastos_runtime::auth::AuthSessionGrantV1::SCHEMA.to_string(),
        grant_id: format!("grant:{}", super::uuid_like_token()),
        session_id: format!("auth:{}", super::uuid_like_token()),
        principal_did: None,
        principal_id: principal.to_string(),
        proof_binding_id: proof.to_string(),
        issued_at: now,
        expires_at: now + 12 * 60 * 60,
        apps: vec!["inbox".to_string()],
    };
    crate::auth::store_session_grant(data, grant.clone()).unwrap();
    super::super::gateway_home_token::issue_home_launch_token_for_auth_grant(data, "inbox", &grant)
        .unwrap()
}

async fn post_inbox(state: &super::GatewayState, token: &str, action_id: &str) -> (u16, String) {
    let request = super::test_browser_request("localhost:61180", "null")
        .method("POST")
        .uri("/api/apps/inbox/actions")
        .header("x-elastos-home-token", token)
        .header(axum::http::header::CONTENT_TYPE, "application/json")
        .body(axum::body::Body::from(
            json!({ "action_id": action_id }).to_string(),
        ))
        .unwrap();
    let (parts, body) = request.into_parts();
    let body = axum::body::to_bytes(body, usize::MAX).await.unwrap();
    let response =
        super::inbox_action(axum::extract::State(state.clone()), parts.headers, body).await;
    let status = response.status().as_u16();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8_lossy(&body).into_owned())
}

#[tokio::test]
async fn the_owner_answer_is_refused_at_the_inbox_route() {
    let home = Home::open();
    let agent_id = home.create_agent("Notes", "bafkreia5notesl1");
    let root = crate::auth::stored_principal_record(&home.data, &agent_id)
        .unwrap()
        .unwrap()
        .localhost_root;
    let plane = home.plane().await;
    let session = "capsule:l1-live";
    plane
        .runtime()
        .insert_agent_session_for_test(crate::runtime::AgentSessionRecord {
            agent_id: agent_id.clone(),
            owner: home.owner.clone(),
            host_cid: REGISTRY_CID.to_string(),
            launch_id: "launch-l1".to_string(),
            session_id: session.to_string(),
        })
        .await;
    let (store, _, _) = plane
        .runtime()
        .instance_authority_plane()
        .expect("the plane set its instance authority");
    let resource = elastos_runtime::capability::ResourceId::new(format!("{root}/.AppData/journal"));
    let live = store
        .create_request_with_reason(
            elastos_runtime::session::SessionId::from_string(session),
            resource.clone(),
            elastos_runtime::capability::Action::Write,
            "write the journal".to_string(),
        )
        .await;
    let ended = store
        .create_request_with_reason(
            elastos_runtime::session::SessionId::from_string("capsule:l1-ended"),
            resource,
            elastos_runtime::capability::Action::Write,
            "the session has ended".to_string(),
        )
        .await;
    let owner_token = inbox_token(&home.data, &home.owner, &home.proof);
    let other = super::passkey_authority_with_name_role_credential(
        &home.data,
        Some("Other"),
        crate::auth::RuntimePrincipalRole::Admin,
        "l1-other-owner",
    );
    let admin = super::passkey_authority_with_name_role_credential(
        &home.data,
        Some("Admin"),
        crate::auth::RuntimePrincipalRole::Admin,
        "l1-other-admin",
    );
    let guest = super::passkey_authority_with_name_role_credential(
        &home.data,
        Some("Guest"),
        crate::auth::RuntimePrincipalRole::Guest,
        "l1-guest",
    );
    let other_token = super::app_token_for_authority(&home.data, "inbox", &other);
    let admin_token = super::app_token_for_authority(&home.data, "inbox", &admin);
    let guest_token = super::app_token_for_authority(&home.data, "inbox", &guest);
    let state = super::test_state(&home.data);
    let action = format!("capability-deny-request:agent:{}", live.id.as_str());
    for (who, token, principal) in [
        ("other owner", &other_token, &other.principal_id),
        ("admin", &admin_token, &admin.principal_id),
        ("guest", &guest_token, &guest.principal_id),
    ] {
        let (status, body) = post_inbox(&state, token, &action).await;
        assert_eq!(status, 403, "{who}: {body}");
        assert!(
            body.contains("belongs to a different principal"),
            "{who}: {body}"
        );
        assert!(body.contains(principal), "{who}: {body}");
        assert!(body.contains("Notes"), "{who}: {body}");
        assert!(
            !body.contains("the asking session has ended"),
            "{who}: {body}"
        );
    }
    let ended_action = format!("capability-deny-request:agent:{}", ended.id.as_str());
    let (status, body) = post_inbox(&state, &owner_token, &ended_action).await;
    assert_eq!(status, 409, "{body}");
    assert_eq!(body, "This question is over.");
    let (status, body) = post_inbox(&state, &owner_token, &action).await;
    assert_eq!(status, 200, "{body}");
    plane.shutdown().await;
}

async fn http_approve(addr: &str, token: &str, request_id: &str) -> (u16, String) {
    http_answer(addr, token, "approve", request_id).await
}

async fn http_answer(addr: &str, token: &str, answer: &str, request_id: &str) -> (u16, String) {
    let response = reqwest::Client::new()
        .post(format!("http://{addr}/api/apps/inbox/actions"))
        .header("host", addr)
        .header("origin", "null")
        .header("x-elastos-home-token", token)
        .header("content-type", "application/json")
        .body(
            json!({
                "action_id": format!("capability-{answer}-request:agent:{request_id}"),
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    let status = response.status().as_u16();
    let text = response.text().await.unwrap();
    (status, text)
}

fn grant_events(data: &Path, request_id: &str) -> Vec<elastos_runtime::auth::RuntimeAuditEventV1> {
    crate::auth::load_auth_state(data)
        .unwrap()
        .audit
        .into_iter()
        .filter(|event| {
            event.challenge_id.as_deref() == Some(request_id)
                && event.event_type.starts_with("agent.grant.")
        })
        .collect()
}

fn assert_copied(
    event: &elastos_runtime::auth::RuntimeAuditEventV1,
    owner: &str,
    session: &str,
    agent: &str,
) {
    assert_eq!(event.principal_id.as_deref(), Some(owner));
    assert_eq!(event.session_id.as_deref(), Some(session));
    assert_eq!(event.capsule_id.as_deref(), Some(agent));
    let reason: serde_json::Value = serde_json::from_str(&event.reason).unwrap();
    for key in ["principal", "session", "agent", "capsule", "resource"] {
        let text = reason[key].as_str().unwrap_or("");
        assert!(!text.is_empty(), "{key} is blank in {}", event.reason);
    }
    assert_eq!(reason["principal"], owner);
    assert_eq!(reason["session"], session);
    assert_eq!(reason["agent"], agent);
    assert_eq!(reason["capsule"], agent);
}

fn grant_audit(data: &Path, request_id: &str) -> Vec<(String, String)> {
    crate::auth::load_auth_state(data)
        .unwrap()
        .audit
        .into_iter()
        .filter(|event| {
            event.challenge_id.as_deref() == Some(request_id)
                && event.event_type.starts_with("agent.grant.")
        })
        .map(|event| (event.event_type, event.result))
        .collect()
}

async fn usable_grant(data: &Path, request_id: &str) -> bool {
    let Some(runtime) = crate::api::agent_plane::plane_runtime(data) else {
        return false;
    };
    let Some((store, manager, _)) = runtime.instance_authority_plane() else {
        return false;
    };
    let Some(request) = store.get_request(request_id).await else {
        return false;
    };
    let Some(token) = request.granted_token() else {
        return false;
    };
    request.is_granted() && manager.can_still_validate(token).await
}

async fn plant_pending(home: &Home, session: &str, agent_id: &str) -> String {
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).expect("plane");
    runtime
        .insert_agent_session_for_test(crate::runtime::AgentSessionRecord {
            agent_id: agent_id.to_string(),
            owner: home.owner.clone(),
            host_cid: REGISTRY_CID.to_string(),
            launch_id: format!("launch-{session}"),
            session_id: session.to_string(),
        })
        .await;
    let root = crate::auth::stored_principal_record(&home.data, agent_id)
        .unwrap()
        .unwrap()
        .localhost_root;
    let (store, _, _) = runtime.instance_authority_plane().unwrap();
    let request = store
        .create_request_with_context(
            elastos_runtime::session::SessionId::from_string(session),
            crate::agents::agent_did_for_principal(&home.data, agent_id).unwrap(),
            elastos_runtime::capability::ResourceId::new(format!("{root}/.AppData/journal")),
            elastos_runtime::capability::Action::Write,
            "write the journal".to_string(),
        )
        .await;
    request.id.to_string()
}

#[tokio::test]
async fn an_audit_failure_on_the_inbox_mints_nothing() {
    let home = Home::open();
    let agent = home.create_agent("Notes", "bafkreiauditfail");
    let gateway = Gateway::start(&home.data).await;
    let request_id = plant_pending(&home, "capsule:audit-fail", &agent).await;
    let token = inbox_token(&home.data, &home.owner, &home.proof);
    super::seams::arm_grant_fault(&home.data, false);
    let (status, body) = http_approve(&gateway.addr, &token, &request_id).await;
    assert_ne!(status, 200, "{body}");
    assert_eq!(body, "Nothing ran. Approve this ask again.");
    assert!(!body.contains(&home.data.display().to_string()), "{body}");
    assert!(!body.contains("auth-state"), "{body}");
    assert!(
        grant_audit(&home.data, &request_id).is_empty(),
        "a failed approval row must not exist"
    );
    assert!(!usable_grant(&home.data, &request_id).await);
    let (store, _, _) = crate::api::agent_plane::plane_runtime(&home.data)
        .unwrap()
        .instance_authority_plane()
        .unwrap();
    assert!(store.get_request(&request_id).await.unwrap().is_pending());
    gateway.shutdown().await;
}

#[tokio::test]
async fn a_crash_before_the_send_is_not_sent() {
    let home = Home::open();
    let agent = home.create_agent("Notes", "bafkreicrashmint");
    let gateway = Gateway::start(&home.data).await;
    let request_id = plant_pending(&home, "capsule:crash-mint", &agent).await;
    let token = inbox_token(&home.data, &home.owner, &home.proof);
    super::seams::arm_grant_kind(&home.data, "before-send");
    let (status, body) = http_approve(&gateway.addr, &token, &request_id).await;
    assert_ne!(status, 200, "{body}");
    assert!(body.contains("crash before the send"), "{body}");
    let rows = grant_audit(&home.data, &request_id);
    assert_eq!(
        rows,
        vec![("agent.grant.approved".to_string(), "approved".to_string())],
        "{rows:?}"
    );
    assert!(!usable_grant(&home.data, &request_id).await);
    super::super::gateway_inbox::settle_unminted_agent_grants(&home.data)
        .await
        .unwrap();
    let closed = grant_events(&home.data, &request_id);
    let settled = closed
        .iter()
        .find(|event| event.result == "not_sent")
        .expect("crash before the send");
    assert!(
        closed.iter().all(|event| event.result != "not_granted"),
        "{closed:?}"
    );
    assert_copied(settled, &home.owner, "capsule:crash-mint", &agent);
    super::super::gateway_inbox::settle_unminted_agent_grants(&home.data)
        .await
        .unwrap();
    assert_eq!(
        grant_events(&home.data, &request_id)
            .iter()
            .filter(|event| event.result == "not_sent")
            .count(),
        1
    );
    gateway.shutdown().await;
}

#[tokio::test]
async fn a_plane_refusal_signs_that_the_grant_was_not_given() {
    let home = Home::open();
    let agent = home.create_agent("Notes", "bafkreirefused");
    let gateway = Gateway::start(&home.data).await;
    let request_id = plant_pending(&home, "capsule:not-live-inbox", &agent).await;
    let token = inbox_token(&home.data, &home.owner, &home.proof);
    let (status, body) = http_approve(&gateway.addr, &token, &request_id).await;
    assert_eq!(status, 409, "{body}");
    let rows = grant_audit(&home.data, &request_id);
    assert!(rows.iter().any(|row| row.1 == "approved"), "{rows:?}");
    assert!(rows.iter().any(|row| row.1 == "not_granted"), "{rows:?}");
    assert!(!usable_grant(&home.data, &request_id).await);
    gateway.shutdown().await;
}

#[tokio::test]
async fn ns1_agent_owner_approves_service_requests_in_inbox() {
    use elastos_runtime::capability::{Action, ResourceId};
    let home = Home::open();
    let dir = home._temp.path().join("probe");
    let agent = home.create_agent("Notes", &sign_probe(&dir));
    // The request of a running agent names it, as every real one does.
    let asks_as = crate::agents::agent_did_for_principal(&home.data, &agent).unwrap();
    assert!(asks_as.is_some());
    let gateway = Gateway::start(&home.data).await;
    let session = home.launch(&agent, &dir).await;
    let token = inbox_token(&home.data, &home.owner, &home.proof);
    let (store, _, _) = crate::api::agent_plane::plane_runtime(&home.data)
        .unwrap()
        .instance_authority_plane()
        .unwrap();
    for (resource, action) in [
        ("localhost://model/offers", Action::Read),
        ("localhost://did/get_did", Action::Execute),
    ] {
        let req = store
            .create_request_with_context(
                elastos_runtime::session::SessionId::from_string(&session),
                asks_as.clone(),
                ResourceId::new(resource),
                action,
                "check service".into(),
            )
            .await;
        let cards = super::super::gateway_inbox::inbox_request_entries_for_test(
            &home.data,
            &home.owner,
            Some(&home.proof),
            crate::auth::PrincipalKind::Human,
        )
        .await;
        assert!(cards.iter().any(|(id, _, body)| id
            == &format!("capability-request:agent:{}", req.id)
            && body.contains(resource)));
        let (status, body) = http_approve(&gateway.addr, &token, req.id.as_str()).await;
        assert_eq!(status, 200, "{body}");
        assert!(usable_grant(&home.data, req.id.as_str()).await);
    }
    let refused = store
        .create_request_with_context(
            elastos_runtime::session::SessionId::from_string(&session),
            asks_as.clone(),
            ResourceId::new("localhost://wallet/accounts"),
            Action::Read,
            "check refusal".into(),
        )
        .await;
    let (status, body) = http_approve(&gateway.addr, &token, refused.id.as_str()).await;
    assert_eq!(status, 400, "{body}");
    assert!(
        body.contains("Only read access to Wallet status can be granted here."),
        "{body}"
    );
    assert!(!usable_grant(&home.data, refused.id.as_str()).await);
    gateway.shutdown().await;
}

#[tokio::test]
async fn two_inbox_approvals_mint_one_grant() {
    let home = Home::open();
    let dir = home._temp.path().join("probe");
    let cid = sign_probe(&dir);
    let agent = home.create_agent("Notes", &cid);
    let gateway = Gateway::start(&home.data).await;
    let session = home.launch(&agent, &dir).await;
    let request_id = plant_pending(&home, &session, &agent).await;
    let token = inbox_token(&home.data, &home.owner, &home.proof);
    let first = http_approve(&gateway.addr, &token, &request_id);
    let second = http_approve(&gateway.addr, &token, &request_id);
    let (left, right) = tokio::join!(first, second);
    let statuses = [left.0, right.0];
    assert!(
        statuses.contains(&200),
        "neither approval minted: {left:?} {right:?}"
    );
    let loser = if left.0 == 200 { &right } else { &left };
    assert_eq!(
        loser.0, 409,
        "the second approval is a conflict: {left:?} {right:?}"
    );
    assert!(
        loser.1 == "This question is over.",
        "the loser hears that it is over: {loser:?}"
    );
    // Whoever comes when the first answer is long there hears the same.
    let late = http_approve(&gateway.addr, &token, &request_id).await;
    assert_eq!(&late, loser);
    let rows = grant_audit(&home.data, &request_id);
    assert_eq!(
        rows.iter().filter(|row| row.1 == "approved").count(),
        1,
        "{rows:?}"
    );
    assert!(
        !rows.iter().any(|row| row.1 == "not_granted"),
        "the live grant was marked not granted: {rows:?}"
    );
    assert!(
        usable_grant(&home.data, &request_id).await,
        "the one grant is not usable"
    );
    let did = crate::agents::agent_did_for_principal(&home.data, &agent)
        .unwrap()
        .unwrap();
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).unwrap();
    assert_eq!(
        runtime.bridge_principal_did(&session).as_deref(),
        Some(did.as_str())
    );
    let (store, _, _) = runtime.instance_authority_plane().unwrap();
    let granted = store.get_request(&request_id).await.unwrap();
    assert_eq!(
        granted.granted_token().unwrap().principal_did(),
        Some(did.as_str())
    );
    assert_eq!(
        rows.iter().filter(|row| row.1 == "minted").count(),
        1,
        "{rows:?}"
    );
    gateway.shutdown().await;
    let restarted = Gateway::start(&home.data).await;
    let kept = grant_audit(&home.data, &request_id);
    assert_eq!(
        kept.iter().filter(|row| row.1 == "minted").count(),
        1,
        "{kept:?}"
    );
    assert!(
        !kept
            .iter()
            .any(|row| row.1 == "not_granted" || row.1 == "unresolved" || row.1 == "not_sent"),
        "a minted grant was settled again: {kept:?}"
    );
    restarted.shutdown().await;
}

#[tokio::test]
async fn failed_stop_retry_reports_an_invalid_audit_chain() {
    let home = Home::open();
    let failed = audit_row(
        &home.owner,
        Some("session-failed"),
        "agent.stopped",
        "failed",
        json!({ "agent_id": "agent-failed", "cause": "agent off" }).to_string(),
    );
    crate::auth::append_audit_event(&home.data, failed).unwrap();
    let path = crate::auth::auth_state_path(&home.data).unwrap();
    let mut state: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    state["audit"][0]["reason"] = json!("tampered");
    std::fs::write(path, serde_json::to_vec_pretty(&state).unwrap()).unwrap();

    let error = super::super::gateway_agents::confirm_stopping_rows(&home.data)
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("audit event signature is invalid"));
}

#[tokio::test]
async fn a_restart_settles_an_approved_grant_that_was_never_minted() {
    let home = Home::open();
    crate::auth::append_audit_event(
        &home.data,
        elastos_runtime::auth::RuntimeAuditEventV1 {
            schema: elastos_runtime::auth::RuntimeAuditEventV1::SCHEMA.to_string(),
            event_id: "audit:plant-unminted".to_string(),
            event_type: "agent.grant.approved".to_string(),
            principal_id: Some(home.owner.clone()),
            proof_binding_id: None,
            session_id: Some("session-plant".to_string()),
            challenge_id: Some("req-unminted".to_string()),
            capsule_id: Some("agent-plant".to_string()),
            result: "approved".to_string(),
            reason: serde_json::json!({
                "cause": "approved",
                "principal": home.owner,
                "session": "session-plant",
                "agent": "agent-plant",
                "capsule": "agent-plant",
                "resource": "localhost://UsersAI/notes/journal",
            })
            .to_string(),
            occurred_at: 1,
            signer_did: None,
            signature: None,
        },
    )
    .unwrap();
    let gateway = Gateway::start(&home.data).await;
    let rows = grant_events(&home.data, "req-unminted");
    let settled = rows
        .iter()
        .find(|event| event.result == "not_sent")
        .expect("an approved row that was never sent");
    assert!(rows.iter().all(|event| event.result != "not_granted"));
    assert_copied(settled, &home.owner, "session-plant", "agent-plant");
    gateway.shutdown().await;
}

#[tokio::test]
async fn an_effect_held_across_turn_off_is_not_signed_ok() {
    let home = Home::open();
    let plane = home.plane().await;
    let runtime = plane.runtime();
    runtime.bind_plan_instance("session-held", "agent-held");
    let guard = crate::runtime::Runtime::try_enter_plan_effect(
        &runtime.plan_book(),
        "session-held",
        "agent-held",
        "step-held",
    )
    .expect("the effect hold");
    crate::agent_record_audit::append_agent_row(
        &home.data,
        elastos_runtime::auth::RuntimeAuditEventV1 {
            schema: elastos_runtime::auth::RuntimeAuditEventV1::SCHEMA.to_string(),
            event_id: "audit:stopping-held".to_string(),
            event_type: "agent.stopped".to_string(),
            principal_id: Some(home.owner.clone()),
            proof_binding_id: None,
            session_id: Some("session-held".to_string()),
            challenge_id: None,
            capsule_id: None,
            result: "stopping".to_string(),
            reason: "effect held".to_string(),
            occurred_at: 1,
            signer_did: None,
            signature: None,
        },
    )
    .unwrap();
    stop_plane(&home.data).await;
    assert!(
        crate::api::agent_plane::plane_runtime(&home.data).is_some(),
        "the plane left while the effect was in flight"
    );
    super::super::gateway_agents::confirm_stopping_rows(&home.data)
        .await
        .unwrap();
    let oks = |data: &Path| {
        crate::auth::load_auth_state(data)
            .unwrap()
            .audit
            .into_iter()
            .filter(|event| {
                event.event_type == "agent.stopped"
                    && event.result == "ok"
                    && event.session_id.as_deref() == Some("session-held")
            })
            .count()
    };
    assert_eq!(
        oks(&home.data),
        0,
        "ok was signed while the effect was held"
    );
    assert!(runtime.plan_effect_inflight("session-held"));
    guard.release();
    super::super::gateway_agents::confirm_stopping_rows(&home.data)
        .await
        .unwrap();
    assert_eq!(oks(&home.data), 1);
    assert!(crate::api::agent_plane::plane_runtime(&home.data).is_none());
}

fn enable_ok_count(data: &Path) -> usize {
    crate::auth::load_auth_state(data)
        .unwrap()
        .audit
        .into_iter()
        .filter(|event| event.event_type == "agent.records.enable" && event.result == "ok")
        .count()
}

async fn plain_launch_refused(data: &Path) {
    crate::api::agent_plane::release_dir_for_test(data);
    let coords = wait_coords(data).await;
    let token = shell_token(&coords.api_url, &coords.attach_secret).await;
    let response = reqwest::Client::new()
        .post(format!("{}/api/capsules", coords.api_url))
        .header("authorization", format!("Bearer {token}"))
        .json(&json!({ "path": "/tmp/not-an-agent" }))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    assert_eq!(status.as_u16(), 400, "{text}");
    assert!(
        text.contains("this runtime launches a stored agent"),
        "{text}"
    );
}

fn stopped_ok_count(data: &Path, session: &str) -> usize {
    crate::auth::load_auth_state(data)
        .unwrap()
        .audit
        .into_iter()
        .filter(|event| {
            event.event_type == "agent.stopped"
                && event.result == "ok"
                && event.session_id.as_deref() == Some(session)
        })
        .count()
}

fn system_token(home: &Home) -> String {
    let proof = home.context.proof_binding_id().unwrap().to_string();
    let mut state = crate::auth::load_auth_state(&home.data).unwrap();
    let owner = state
        .principals
        .iter_mut()
        .find(|principal| principal.principal_id == home.owner)
        .expect("owner");
    owner.proof_binding_id = proof;
    owner.role = crate::auth::RuntimePrincipalRole::Admin;
    crate::auth::save_auth_state(&home.data, &state, None).unwrap();
    super::super::gateway_home_token::issue_home_projection_launch_token_with_context(
        &home.data,
        "system",
        "system",
        &home.context,
    )
    .unwrap()
}

/// System as the owner opens it after signing in with their passkey.
fn passkey_system_token(home: &Home) -> String {
    let mut state = crate::auth::load_auth_state(&home.data).unwrap();
    let owner = state
        .principals
        .iter_mut()
        .find(|principal| principal.principal_id == home.owner)
        .expect("owner");
    let proof = owner.proof_binding.id();
    assert!(proof.starts_with("proof:passkey:"), "{proof}");
    owner.proof_binding_id = proof.clone();
    owner.role = crate::auth::RuntimePrincipalRole::Admin;
    crate::auth::save_auth_state(&home.data, &state, None).unwrap();
    let now = crate::auth::now_ts();
    let session = elastos_runtime::auth::AuthSessionGrantV1 {
        schema: elastos_runtime::auth::AuthSessionGrantV1::SCHEMA.to_string(),
        grant_id: format!("grant:{}", crate::api::gateway::uuid_like_token()),
        session_id: format!("auth:{}", crate::api::gateway::uuid_like_token()),
        principal_did: None,
        principal_id: home.owner.clone(),
        proof_binding_id: proof,
        issued_at: now,
        expires_at: now + 3600,
        // As at a real sign-in: a session without Home keeps no Home open.
        apps: vec![
            HOME_CAPSULE_ID.to_string(),
            crate::api::gateway::SYSTEM_CAPSULE_ID.to_string(),
        ],
    };
    crate::auth::store_session_grant(&home.data, session.clone()).unwrap();
    crate::api::gateway::issue_home_launch_token_for_auth_grant(
        &home.data,
        crate::api::gateway::SYSTEM_CAPSULE_ID,
        &session,
    )
    .unwrap()
}

async fn home_http(addr: &str, token: &str, method: reqwest::Method, path: &str) -> (u16, String) {
    let mut request = reqwest::Client::new()
        .request(method.clone(), format!("http://{addr}{path}"))
        .header("host", addr)
        .header("origin", "null")
        .header("x-elastos-home-token", token);
    if method != reqwest::Method::GET {
        request = request
            .header("content-type", "application/json")
            .body("{}");
    }
    let response = request.send().await.unwrap();
    let status = response.status().as_u16();
    (status, response.text().await.unwrap())
}

/// The owner turns agents on, with the passkey.
async fn turn_agents_on(addr: &str, data: &Path, token: &str) -> (u16, String) {
    let proof = crate::api::gateway::issue_passkey_step_up_token_for_test(
        data,
        token,
        crate::api::gateway::SYSTEM_CAPSULE_ID,
        "agents.enable",
        &json!({ "enabled": true }),
    )
    .unwrap();
    let response = reqwest::Client::new()
        .post(format!("http://{addr}/api/apps/system/agents/enable"))
        .header("host", addr)
        .header("origin", "null")
        .header("x-elastos-home-token", token)
        .json(&json!({ "step_up_token": proof }))
        .send()
        .await
        .unwrap();
    (response.status().as_u16(), response.text().await.unwrap())
}

/// The step-up token and body that remove the account behind `target`, asked
/// with the System token `token`. Upstream v2.0.2 refuses removing an
/// account's last passkey as a plain revoke ("Keep a passkey on this account,
/// or choose Remove account."), so a last-passkey loss is an account removal
/// approved by a passkey step-up.
fn account_removal(data: &Path, token: &str, target: &str) -> (String, String) {
    let account = crate::auth::load_principal_for_proof_binding(data, target)
        .unwrap()
        .principal_id;
    let step_up = crate::api::gateway::issue_passkey_step_up_token_for_test(
        data,
        token,
        crate::api::gateway::SYSTEM_CAPSULE_ID,
        "auth.account.remove",
        &json!({"proof_binding_id": target, "account_id": account, "remove_account": true}),
    )
    .unwrap();
    let body = json!({"remove_account": true, "account_id": account}).to_string();
    (step_up, body)
}

/// An admin makes the account behind `target` an admin, with the passkey.
async fn make_admin(addr: &str, data: &Path, token: &str, target: &str) -> (u16, String) {
    let proof = crate::api::gateway::issue_passkey_step_up_token_for_test(
        data,
        token,
        crate::api::gateway::SYSTEM_CAPSULE_ID,
        "auth.account.promote",
        &json!({ "proof_binding_id": target }),
    )
    .unwrap();
    let response = reqwest::Client::new()
        .post(format!(
            "http://{addr}/api/auth/passkeys/{target}/promote-admin"
        ))
        .header("host", addr)
        .header("origin", "null")
        .header("x-elastos-home-token", token)
        .header("x-elastos-step-up-token", proof)
        .send()
        .await
        .unwrap();
    let status = response.status().as_u16();
    (status, response.text().await.unwrap())
}

/// Sends an account removal `account_removal` prepared. Answers the status,
/// whether a cookie was set, and the body.
async fn post_account_removal(
    addr: &str,
    token: &str,
    target: &str,
    (step_up, body): (String, String),
) -> (u16, bool, String) {
    let response = reqwest::Client::new()
        .post(format!("http://{addr}/api/auth/passkeys/{target}/revoke"))
        .header("host", addr)
        .header("origin", "null")
        .header("x-elastos-home-token", token)
        .header("x-elastos-step-up-token", step_up)
        .header("content-type", "application/json")
        .body(body)
        .send()
        .await
        .unwrap();
    let status = response.status().as_u16();
    let cookie = response.headers().contains_key(reqwest::header::SET_COOKIE);
    (status, cookie, response.text().await.unwrap())
}

/// Removes the account behind `target`: the only way v2.0.2 takes an
/// account's last passkey.
async fn remove_account(addr: &str, data: &Path, token: &str, target: &str) -> (u16, String) {
    let removal = account_removal(data, token, target);
    let (status, _, body) = post_account_removal(addr, token, target, removal).await;
    (status, body)
}

/// `other` takes `owner`'s admin standing by `route`: demote-guest, or
/// revoke, which for the owner's last passkey is an account removal.
async fn owner_loss(
    gateway: &Gateway,
    home: &Home,
    other: &super::TestPasskeyAuthority,
    owner: &super::TestPasskeyAuthority,
    route: &str,
) -> (u16, String) {
    if route == "revoke" {
        return remove_account(
            &gateway.addr,
            &home.data,
            &other.system_token,
            &owner.proof_binding_id,
        )
        .await;
    }
    home_http(
        &gateway.addr,
        &other.system_token,
        reqwest::Method::POST,
        &format!("/api/auth/passkeys/{}/{route}", owner.proof_binding_id),
    )
    .await
}

fn cause_of(data: &Path, request_id: &str, result: &str) -> String {
    let event = grant_events(data, request_id)
        .into_iter()
        .find(|event| event.result == result)
        .unwrap_or_else(|| panic!("no {result} row"));
    serde_json::from_str::<serde_json::Value>(&event.reason).unwrap()["cause"]
        .as_str()
        .unwrap_or("")
        .to_string()
}

#[tokio::test]
async fn a_crash_after_the_mint_is_unresolved_and_the_guest_file_stays() {
    let home = Home::open();
    let dir = home._temp.path().join("probe");
    let cid = sign_probe(&dir);
    let agent = home.create_agent("Notes", &cid);
    let gateway = Gateway::start(&home.data).await;
    let session = home.launch(&agent, &dir).await;
    let request_id = plant_pending(&home, &session, &agent).await;
    let token = inbox_token(&home.data, &home.owner, &home.proof);
    super::seams::arm_grant_kind(&home.data, "after-mint");
    let (status, body) = http_approve(&gateway.addr, &token, &request_id).await;
    assert_ne!(status, 200, "{body}");
    assert!(body.contains("crash after the mint"), "{body}");
    assert!(usable_grant(&home.data, &request_id).await);
    let root = crate::auth::stored_principal_record(&home.data, &agent)
        .unwrap()
        .unwrap()
        .localhost_root;
    let target = format!("{root}/Documents/guest.txt");
    let path = elastos_common::localhost::rooted_localhost_fs_path(&home.data, &target).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    crate::auth::write_principal_root_object(&home.data, &agent, &root, &target, &path, b"guest")
        .unwrap();
    super::super::gateway_inbox::settle_unminted_agent_grants(&home.data)
        .await
        .unwrap();
    let rows = grant_events(&home.data, &request_id);
    let settled = rows
        .iter()
        .find(|event| event.result == "unresolved")
        .expect("unresolved");
    assert_eq!(
        cause_of(&home.data, &request_id, "unresolved"),
        "crash after the mint"
    );
    assert!(rows.iter().all(|event| event.result != "not_granted"));
    assert_copied(settled, &home.owner, &session, &agent);
    assert!(path.is_file());
    assert!(!std::fs::read(&path).unwrap().is_empty());
    assert_eq!(
        crate::auth::read_principal_root_object(&home.data, &agent, &root, &target, &path).unwrap(),
        b"guest"
    );
    assert!(usable_grant(&home.data, &request_id).await);
    gateway.shutdown().await;
}

#[tokio::test]
async fn a_failed_minted_row_is_unresolved_and_the_grant_stays() {
    let home = Home::open();
    let dir = home._temp.path().join("probe");
    let cid = sign_probe(&dir);
    let agent = home.create_agent("Notes", &cid);
    let gateway = Gateway::start(&home.data).await;
    let session = home.launch(&agent, &dir).await;
    let request_id = plant_pending(&home, &session, &agent).await;
    let token = inbox_token(&home.data, &home.owner, &home.proof);
    super::seams::arm_grant_kind(&home.data, "minted-row");
    let (status, body) = http_approve(&gateway.addr, &token, &request_id).await;
    assert_ne!(status, 200, "{body}");
    assert!(body.contains("the minted row failed"), "{body}");
    let rows = grant_audit(&home.data, &request_id);
    assert!(
        !rows
            .iter()
            .any(|row| row.1 == "minted" || row.1 == "not_granted"),
        "{rows:?}"
    );
    assert_eq!(
        cause_of(&home.data, &request_id, "unresolved"),
        "the minted row failed"
    );
    assert!(usable_grant(&home.data, &request_id).await);
    let copied = grant_events(&home.data, &request_id)
        .into_iter()
        .find(|event| event.result == "unresolved")
        .unwrap();
    assert_copied(&copied, &home.owner, &session, &agent);
    super::super::gateway_inbox::settle_unminted_agent_grants(&home.data)
        .await
        .unwrap();
    assert_eq!(
        grant_events(&home.data, &request_id)
            .iter()
            .filter(|event| event.result == "unresolved")
            .count(),
        1
    );
    gateway.shutdown().await;
}

#[tokio::test]
async fn a_plane_timeout_is_unresolved() {
    let home = Home::open();
    let agent = home.create_agent("Notes", "bafkreitimeout");
    let gateway = Gateway::start(&home.data).await;
    let request_id = plant_pending(&home, "capsule:timeout", &agent).await;
    let token = inbox_token(&home.data, &home.owner, &home.proof);
    super::seams::arm_grant_kind(&home.data, "timeout");
    let (status, body) = http_approve(&gateway.addr, &token, &request_id).await;
    assert_ne!(status, 200, "{body}");
    assert!(body.contains("the plane timed out"), "{body}");
    let rows = grant_audit(&home.data, &request_id);
    assert!(rows.iter().any(|row| row.1 == "sent"), "{rows:?}");
    assert!(!rows.iter().any(|row| row.1 == "not_granted"), "{rows:?}");
    assert_eq!(
        cause_of(&home.data, &request_id, "unresolved"),
        "the plane timed out"
    );
    let copied = grant_events(&home.data, &request_id)
        .into_iter()
        .find(|event| event.result == "unresolved")
        .unwrap();
    assert_copied(&copied, &home.owner, "capsule:timeout", &agent);
    gateway.shutdown().await;
}

#[tokio::test]
async fn a_failed_grant_settle_does_not_refuse_the_home() {
    let home = Home::open();
    crate::auth::append_audit_event(
        &home.data,
        elastos_runtime::auth::RuntimeAuditEventV1 {
            schema: elastos_runtime::auth::RuntimeAuditEventV1::SCHEMA.to_string(),
            event_id: "audit:plant-settle-fail".to_string(),
            event_type: "agent.grant.approved".to_string(),
            principal_id: Some(home.owner.clone()),
            proof_binding_id: None,
            session_id: Some("session-settle".to_string()),
            challenge_id: Some("req-settle-fail".to_string()),
            capsule_id: Some("agent-settle".to_string()),
            result: "approved".to_string(),
            reason: serde_json::json!({
                "cause": "approved",
                "principal": home.owner,
                "session": "session-settle",
                "agent": "agent-settle",
                "capsule": "agent-settle",
                "resource": "localhost://UsersAI/notes/journal",
            })
            .to_string(),
            occurred_at: 1,
            signer_did: None,
            signature: None,
        },
    )
    .unwrap();
    super::seams::arm_grant_fault(&home.data, false);
    let gateway = Gateway::start(&home.data).await;
    gateway.health().await;
    assert!(grant_events(&home.data, "req-settle-fail")
        .iter()
        .all(|event| event.result != "not_sent" && event.result != "not_granted"));
    gateway.shutdown().await;
    let again = Gateway::start(&home.data).await;
    let settled = grant_events(&home.data, "req-settle-fail")
        .into_iter()
        .find(|event| event.result == "not_sent")
        .expect("the next start settles the open row");
    assert_copied(&settled, &home.owner, "session-settle", "agent-settle");
    again.shutdown().await;
}

struct IdleCompute;

#[async_trait::async_trait]
impl elastos_compute::ComputeProvider for IdleCompute {
    async fn load(
        &self,
        _: &std::path::Path,
        _: elastos_common::CapsuleManifest,
    ) -> elastos_common::Result<elastos_compute::CapsuleHandle> {
        Err(elastos_common::ElastosError::InvalidManifest("idle".into()))
    }

    async fn start(&self, _: &elastos_compute::CapsuleHandle) -> elastos_common::Result<()> {
        Err(elastos_common::ElastosError::InvalidManifest("idle".into()))
    }

    async fn stop(&self, _: &elastos_compute::CapsuleHandle) -> elastos_common::Result<()> {
        Err(elastos_common::ElastosError::InvalidManifest("idle".into()))
    }

    async fn status(
        &self,
        _: &elastos_compute::CapsuleHandle,
    ) -> elastos_common::Result<elastos_common::CapsuleStatus> {
        Err(elastos_common::ElastosError::InvalidManifest("idle".into()))
    }

    async fn info(
        &self,
        _: &elastos_compute::CapsuleHandle,
    ) -> elastos_common::Result<elastos_compute::CapsuleInfo> {
        Err(elastos_common::ElastosError::InvalidManifest("idle".into()))
    }

    fn supports(&self, _: &elastos_common::CapsuleType) -> bool {
        false
    }
}

#[tokio::test]
async fn off_then_on_waits_until_the_old_plane_is_idle() {
    let home = Home::open();
    let dir = home._temp.path().join("probe");
    let cid = sign_probe(&dir);
    let agent = home.create_agent("Live", &cid);
    let gateway = Gateway::start(&home.data).await;
    let session = home.launch(&agent, &dir).await;
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).unwrap();
    runtime.bind_plan_instance(&session, &agent);
    let guard = crate::runtime::Runtime::try_enter_plan_effect(
        &runtime.plan_book(),
        &session,
        &agent,
        "step-held",
    )
    .expect("effect hold");
    let token = passkey_system_token(&home);
    let (off, off_body) = home_http(
        &gateway.addr,
        &token,
        reqwest::Method::POST,
        "/api/apps/system/agents/disable",
    )
    .await;
    assert_eq!(off, 200, "{off_body}");
    let before_enable = std::fs::read(crate::agents::agent_file_path(&home.data).unwrap()).unwrap();
    let enable_ok_before = enable_ok_count(&home.data);
    assert!(!crate::agents::home_enabled(&home.data));
    let (on, on_body) = turn_agents_on(&gateway.addr, &home.data, &token).await;
    assert_eq!(on, 409, "{on_body}");
    assert!(
        on_body.contains("the previous agent runtime is still stopping"),
        "{on_body}"
    );
    let after_refuse = std::fs::read(crate::agents::agent_file_path(&home.data).unwrap()).unwrap();
    assert_eq!(
        after_refuse, before_enable,
        "a refused start does not write the file"
    );
    assert!(!crate::agents::home_enabled(&home.data));
    assert_eq!(enable_ok_count(&home.data), enable_ok_before);
    let started = crate::api::agent_plane::start(&home.data, None).await;
    let error = started.expect_err("start while the old plane is busy");
    assert!(
        error
            .to_string()
            .contains("the previous agent runtime is still stopping"),
        "{error}"
    );
    let _ = home_http(
        &gateway.addr,
        &token,
        reqwest::Method::GET,
        "/api/apps/system/agents",
    )
    .await;
    assert_eq!(stopped_ok_count(&home.data, &session), 0);
    let other = Home::open();
    let other_gateway = Gateway::start(&other.data).await;
    let mine = crate::api::agent_plane::watched_runtimes(&home.data);
    let theirs = crate::api::agent_plane::watched_runtimes(&other.data);
    assert!(!mine.is_empty() && !theirs.is_empty());
    assert!(mine.iter().all(|runtime| {
        theirs
            .iter()
            .all(|other_runtime| !Arc::ptr_eq(runtime, other_runtime))
    }));
    assert_eq!(stopped_ok_count(&home.data, &session), 0);
    guard.release();
    let (again, again_body) = turn_agents_on(&gateway.addr, &home.data, &token).await;
    assert_eq!(again, 200, "{again_body}");
    assert!(crate::agents::home_enabled(&home.data));
    assert_eq!(enable_ok_count(&home.data), enable_ok_before + 1);
    let _ = home_http(
        &gateway.addr,
        &token,
        reqwest::Method::GET,
        "/api/apps/system/agents",
    )
    .await;
    assert_eq!(stopped_ok_count(&home.data, &session), 1);
    stop_plane(&home.data).await;
    gateway.shutdown().await;
    other_gateway.shutdown().await;
}

#[tokio::test]
async fn a_live_plane_does_not_hide_a_retiring_effect_or_stop() {
    let home = Home::open();
    let plane = home.plane().await;
    let storage = home.data.join("shadow-storage");
    std::fs::create_dir_all(&storage).unwrap();
    let retiring = Arc::new(crate::runtime::Runtime::new(
        Arc::new(
            elastos_storage::providers::LocalFSProvider::new(storage)
                .await
                .unwrap(),
        ),
        Arc::new(IdleCompute),
    ));
    let session = "shadow-session";
    retiring.bind_plan_instance(session, "agent-shadow");
    let guard = crate::runtime::Runtime::try_enter_plan_effect(
        &retiring.plan_book(),
        session,
        "agent-shadow",
        "step-shadow",
    )
    .expect("effect hold");
    retiring
        .register_capsule(crate::runtime::RunningCapsuleInfo {
            bundle_cid: None,
            id: session.to_string(),
            name: "shadow".to_string(),
            status: crate::runtime::CAPSULE_RUNNING.to_string(),
            capsule_type: elastos_common::CapsuleType::Wasm,
            handle: None,
            session_id: session.to_string(),
            principal: Some("agent-shadow".to_string()),
            cause: None,
            authority_settled: false,
            wipe_failed: false,
            ended_at: None,
        })
        .await;
    crate::api::agent_plane::plant_retiring_runtime(&home.data, Arc::clone(&retiring));
    crate::agent_record_audit::append_agent_row(
        &home.data,
        elastos_runtime::auth::RuntimeAuditEventV1 {
            schema: elastos_runtime::auth::RuntimeAuditEventV1::SCHEMA.to_string(),
            event_id: "audit:shadow-stopping".to_string(),
            event_type: "agent.stopped".to_string(),
            principal_id: Some(home.owner.clone()),
            proof_binding_id: None,
            session_id: Some(session.to_string()),
            challenge_id: None,
            capsule_id: None,
            result: "stopping".to_string(),
            reason: "both halves".to_string(),
            occurred_at: 1,
            signer_did: None,
            signature: None,
        },
    )
    .unwrap();
    super::super::gateway_agents::confirm_stopping_rows(&home.data)
        .await
        .unwrap();
    assert_eq!(stopped_ok_count(&home.data, session), 0, "effect half");
    guard.release();
    super::super::gateway_agents::confirm_stopping_rows(&home.data)
        .await
        .unwrap();
    assert_eq!(stopped_ok_count(&home.data, session), 0, "stop half");
    retiring.unregister_capsule(session).await;
    super::super::gateway_agents::confirm_stopping_rows(&home.data)
        .await
        .unwrap();
    assert_eq!(stopped_ok_count(&home.data, session), 1);
    assert!(crate::api::agent_plane::watched_runtimes(&home.data)
        .iter()
        .all(|runtime| !Arc::ptr_eq(runtime, &retiring)));
    plane.shutdown().await;
}

/// Agents that run and give no answer have a card in Inbox that says what is not
/// known. Agents that are off, or only still end, ask for nothing, and a
/// card about them would stand there without an end.
#[tokio::test]
async fn inbox_speaks_of_unread_agents_only_while_they_run() {
    let home = Home::open();
    let said = async || {
        super::super::gateway_inbox::inbox_request_entries_for_test(
            &home.data,
            &home.owner,
            Some(&home.proof),
            crate::auth::PrincipalKind::Human,
        )
        .await
        .into_iter()
        .find(|(_, kind, _)| kind == "agents_unreadable")
        .map(|(_, _, body)| body)
    };
    home.plane().await;
    assert_eq!(said().await, None);
    let runs = crate::api::agent_plane::plane_runtime(&home.data).unwrap();
    std::fs::remove_file(crate::api::agent_plane::coords_path(&home.data)).unwrap();
    let body = said()
        .await
        .expect("nobody hears that agents gave no answer");
    assert!(body.starts_with("Your agents wait until then."), "{body}");
    stop_plane(&home.data).await;
    crate::api::agent_plane::plant_retiring_runtime(&home.data, runs);
    assert!(!crate::api::agent_plane::watched_runtimes(&home.data).is_empty());
    assert_eq!(said().await, None, "agents that are off have a card");
}

#[tokio::test]
async fn two_enables_at_once_share_one_plane() {
    let home = Home::open();
    let gateway = Gateway::start(&home.data).await;
    let token = passkey_system_token(&home);
    let (off, off_body) = home_http(
        &gateway.addr,
        &token,
        reqwest::Method::POST,
        "/api/apps/system/agents/disable",
    )
    .await;
    assert_eq!(off, 200, "{off_body}");
    let first = turn_agents_on(&gateway.addr, &home.data, &token);
    let second = turn_agents_on(&gateway.addr, &home.data, &token);
    let (left, right) = tokio::join!(first, second);
    assert_eq!(left.0, 200, "{left:?}");
    assert_eq!(right.0, 200, "{right:?}");
    assert!(
        left.1.contains("true") && right.1.contains("true"),
        "{left:?} {right:?}"
    );
    assert!(crate::agents::home_enabled(&home.data));
    assert_eq!(
        crate::api::agent_plane::watched_runtimes(&home.data).len(),
        1
    );
    let coords = wait_coords(&home.data).await;
    plain_launch_refused(&home.data).await;
    let still = crate::api::agent_plane::live_coords(&home.data)
        .await
        .expect("the one plane kept its coordinates");
    assert_eq!(still.api_url, coords.api_url);
    gateway.shutdown().await;
}

#[tokio::test]
async fn enable_racing_startup_shares_one_plane() {
    let home = Home::open();
    let gateway = Gateway::start(&home.data).await;
    stop_plane(&home.data).await;
    assert!(crate::agents::home_enabled(&home.data));
    assert!(crate::api::agent_plane::plane_runtime(&home.data).is_none());
    let token = passkey_system_token(&home);
    let enable = turn_agents_on(&gateway.addr, &home.data, &token);
    let startup = crate::api::agent_plane::ensure_running(&home.data, None);
    let (http, started) = tokio::join!(enable, startup);
    assert_eq!(http.0, 200, "{http:?}");
    assert!(http.1.contains("true"), "{http:?}");
    started.expect("startup shares the enable");
    assert_eq!(
        crate::api::agent_plane::watched_runtimes(&home.data).len(),
        1
    );
    plain_launch_refused(&home.data).await;
    gateway.shutdown().await;
}

#[tokio::test]
async fn disable_racing_list_keeps_the_stopping_plane() {
    let home = Home::open();
    let dir = home._temp.path().join("probe");
    let cid = sign_probe(&dir);
    let agent = home.create_agent("Live", &cid);
    let gateway = Gateway::start(&home.data).await;
    let session = home.launch(&agent, &dir).await;
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).unwrap();
    runtime.bind_plan_instance(&session, &agent);
    let guard = crate::runtime::Runtime::try_enter_plan_effect(
        &runtime.plan_book(),
        &session,
        &agent,
        "step-held",
    )
    .expect("effect hold");
    plain_launch_refused(&home.data).await;
    crate::api::agent_plane::arm_stop_gap(&home.data);
    let token = system_token(&home);
    let disable = home_http(
        &gateway.addr,
        &token,
        reqwest::Method::POST,
        "/api/apps/system/agents/disable",
    );
    let listing = async {
        let mut saw_plane = false;
        for _ in 0..40 {
            let _ = home_http(
                &gateway.addr,
                &token,
                reqwest::Method::GET,
                "/api/apps/system/agents",
            )
            .await;
            if !crate::api::agent_plane::watched_runtimes(&home.data).is_empty() {
                saw_plane = true;
            }
            assert_eq!(stopped_ok_count(&home.data, &session), 0);
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        saw_plane
    };
    let ((off, off_body), saw_plane) = tokio::join!(disable, listing);
    assert_eq!(off, 200, "{off_body}");
    assert!(saw_plane, "the list ran while neither plane was registered");
    assert_eq!(stopped_ok_count(&home.data, &session), 0);
    guard.release();
    let _ = home_http(
        &gateway.addr,
        &token,
        reqwest::Method::GET,
        "/api/apps/system/agents",
    )
    .await;
    assert_eq!(stopped_ok_count(&home.data, &session), 1);
    gateway.shutdown().await;
}

#[tokio::test]
async fn a_pending_plan_stays_when_its_capsule_is_still_running() {
    let home = Home::open();
    let storage = home.data.join("still-running");
    std::fs::create_dir_all(&storage).unwrap();
    let runtime = Arc::new(crate::runtime::Runtime::new(
        Arc::new(
            elastos_storage::providers::LocalFSProvider::new(storage)
                .await
                .unwrap(),
        ),
        Arc::new(IdleCompute),
    ));
    let capsule = "capsule:still-running";
    runtime
        .register_capsule(crate::runtime::RunningCapsuleInfo {
            bundle_cid: None,
            id: capsule.to_string(),
            name: "still".to_string(),
            status: crate::runtime::CAPSULE_RUNNING.to_string(),
            capsule_type: elastos_common::CapsuleType::Wasm,
            handle: None,
            session_id: "session:still".to_string(),
            principal: Some(home.owner.clone()),
            cause: None,
            authority_settled: false,
            wipe_failed: false,
            ended_at: None,
        })
        .await;
    crate::api::agent_plane::plant_retiring_runtime(&home.data, Arc::clone(&runtime));
    let plan = serde_json::json!({
        "steps": [{ "scheme": "availability", "operation": "status", "request": {} }]
    });
    let created = super::super::gateway_inspect_actions::submit_pending_agent_plan(
        &home.data,
        &home.owner,
        "agent:v2:0123456789abcdef0123456789abcdef",
        capsule,
        "session:still",
        &plan,
        1,
    )
    .unwrap();
    let request_id = created["request_id"].as_str().unwrap().to_string();
    super::super::gateway_inspect_actions::settle_agent_plans_lost_before_start(&home.data)
        .unwrap();
    let stored = std::fs::read_dir(home.data.join("inspect-actions"))
        .unwrap()
        .filter_map(|entry| entry.ok())
        .find_map(|entry| {
            let body = std::fs::read(entry.path()).ok()?;
            let value: serde_json::Value = serde_json::from_slice(&body).ok()?;
            (value["request_id"].as_str() == Some(request_id.as_str())).then_some(value)
        })
        .expect("the pending plan");
    assert_eq!(stored["status"], "pending");
}

/// An agent that does not end keeps its Runtime and the context of its plan on
/// record. A Home that ends lets go of both.
#[tokio::test]
async fn a_home_that_ends_keeps_nothing_of_an_agent_that_did_not_end() {
    let home = Home::open();
    let storage = home.data.join("not-ended");
    std::fs::create_dir_all(&storage).unwrap();
    let storage = elastos_storage::providers::LocalFSProvider::new(storage);
    let runtime = Arc::new(crate::runtime::Runtime::new(
        Arc::new(storage.await.unwrap()),
        Arc::new(IdleCompute),
    ));
    crate::api::agent_plane::plant_retiring_runtime(&home.data, Arc::clone(&runtime));
    let (agent, capsule, session) = ("agent:requester", "capsule:agent-host", "session:agent-1");
    let bridge = crate::resource_bridge::tests::plan_wait_bridge_for_test(
        &home.data, agent, capsule, session,
    );
    let step = serde_json::json!({"scheme": "availability", "operation": "status", "request": {}});
    let plan = "plan:not-ended";
    crate::resource_bridge::retain_agent_plan_dispatch_authority(plan, &home.owner, &bridge, &step)
        .unwrap();
    super::super::gateway_agents::finish_gateway_stop(&home.data).await;
    assert_eq!(Arc::strong_count(&runtime), 1);
    assert!(!crate::resource_bridge::agent_plan_authority_is_held(plan));
}

fn passkey_context(auth: &super::TestPasskeyAuthority) -> HomeLaunchTokenContext {
    HomeLaunchTokenContext::for_test(
        auth.principal_id.clone(),
        auth.session_id.clone(),
        Some(auth.proof_binding_id.clone()),
        auth.grant_id.clone(),
        crate::auth::PrincipalKind::Human,
    )
}

fn create_owned_agent(data: &Path, auth: &super::TestPasskeyAuthority, cid: &str) -> String {
    let record = crate::auth::stored_principal_record(data, &auth.principal_id)
        .unwrap()
        .unwrap();
    crate::auth::store_test_principal_root_protection_for(
        data,
        &auth.principal_id,
        &record.localhost_root,
    );
    let caller = crate::agents::Caller {
        principal_id: &auth.principal_id,
        proof_binding_id: &auth.proof_binding_id,
        session_id: &auth.session_id,
    };
    let id = crate::agents::create(
        data,
        &caller,
        &crate::agents::CreateRequest {
            display_name: "Owner".to_string(),
            agent_host: HOST.to_string(),
            request_id: "request-Owner".to_string(),
        },
        |host| {
            Ok(
                crate::agent_admission::VerifiedAgentHost::unchecked_for_test(
                    host,
                    REGISTRY_CID,
                    cid,
                ),
            )
        },
        1,
    )
    .unwrap()
    .agent_id;
    crate::agents::set_active(data, &caller, &id, true, 1).unwrap();
    id
}

async fn post_json(addr: &str, token: &str, path: &str, body: &str) -> (u16, String) {
    let response = reqwest::Client::new()
        .post(format!("http://{addr}{path}"))
        .header("host", addr)
        .header("origin", "null")
        .header("x-elastos-home-token", token)
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .unwrap();
    let status = response.status().as_u16();
    (status, response.text().await.unwrap())
}

fn plan_file(data: &Path, request_id: &str) -> serde_json::Value {
    let path = data
        .join("inspect-actions")
        .join(format!("{request_id}.json"));
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

fn stop_cause(data: &Path, agent_id: &str, event_type: &str) -> (String, String, String) {
    let event = crate::auth::load_auth_state(data)
        .unwrap()
        .audit
        .into_iter()
        .find(|event| {
            if event.event_type != event_type {
                return false;
            }
            let reason: serde_json::Value =
                serde_json::from_str(&event.reason).unwrap_or(json!({}));
            event.capsule_id.as_deref() == Some(agent_id)
                || reason["agent_id"].as_str() == Some(agent_id)
        })
        .unwrap_or_else(|| panic!("no {event_type} row"));
    let reason: serde_json::Value = serde_json::from_str(&event.reason).unwrap();
    (
        event.principal_id.unwrap_or_default(),
        reason["cause"].as_str().unwrap_or("").to_string(),
        event.capsule_id.clone().unwrap_or_default(),
    )
}

fn step_plan() -> serde_json::Value {
    json!({ "steps": [{ "scheme": "availability", "operation": "status", "request": {} }] })
}

#[tokio::test]
async fn demotion_stops_the_running_agent_and_closes_its_plans() {
    let home = Home::open();
    let owner = super::passkey_authority_with_name_role_credential(
        &home.data,
        Some("Owner"),
        crate::auth::RuntimePrincipalRole::Admin,
        "r11-owner",
    );
    let other = super::passkey_authority_with_name_role_credential(
        &home.data,
        Some("Other"),
        crate::auth::RuntimePrincipalRole::Admin,
        "r11-other",
    );
    let dir = home._temp.path().join("probe");
    let agent = create_owned_agent(&home.data, &owner, &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let context = passkey_context(&owner);
    let grant = super::super::gateway_home_token::issue_home_agent_launch_token_with_context(
        &home.data, &agent, HOST, &context,
    )
    .unwrap();
    let session =
        super::super::gateway_home_runtime::launch_runtime_agent(&home.data, &dir, &agent, &grant)
            .await
            .unwrap()
            .session_id;
    assert!(capsule_live(&gateway.agent_url, &gateway.secret, &session).await);
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).unwrap();
    let root = crate::auth::stored_principal_record(&home.data, &agent)
        .unwrap()
        .unwrap()
        .localhost_root;
    let (store, _, _) = runtime.instance_authority_plane().unwrap();
    let ask = store
        .create_request_with_reason(
            elastos_runtime::session::SessionId::from_string(&session),
            elastos_runtime::capability::ResourceId::new(format!("{root}/.AppData/journal")),
            elastos_runtime::capability::Action::Write,
            "write the journal".to_string(),
        )
        .await;
    let now = crate::auth::now_ts();
    let pending = super::super::gateway_inspect_actions::submit_pending_agent_plan(
        &home.data,
        &owner.principal_id,
        &agent,
        HOST,
        &session,
        &step_plan(),
        now,
    )
    .unwrap();
    let inflight = super::super::gateway_inspect_actions::submit_pending_agent_plan(
        &home.data,
        &owner.principal_id,
        &agent,
        HOST,
        &session,
        &step_plan(),
        now + 1,
    )
    .unwrap();
    let pending_id = pending["request_id"].as_str().unwrap().to_string();
    let inflight_id = inflight["request_id"].as_str().unwrap().to_string();
    let mut flying = plan_file(&home.data, &inflight_id);
    flying["status"] = json!("dispatching");
    std::fs::write(
        home.data
            .join("inspect-actions")
            .join(format!("{inflight_id}.json")),
        serde_json::to_vec_pretty(&flying).unwrap(),
    )
    .unwrap();
    let (blocked, blocked_body) = post_json(
        &gateway.addr,
        &other.system_token,
        "/api/apps/system/agents/stop",
        &json!({ "agent_id": agent }).to_string(),
    )
    .await;
    assert_eq!(blocked, 409, "{blocked_body}");
    assert!(capsule_live(&gateway.agent_url, &gateway.secret, &session).await);
    let (status, body) = home_http(
        &gateway.addr,
        &other.system_token,
        reqwest::Method::POST,
        &format!("/api/auth/passkeys/{}/demote-guest", owner.proof_binding_id),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert!(!capsule_live(&gateway.agent_url, &gateway.secret, &session).await);
    let pending_stored = plan_file(&home.data, &pending_id);
    assert_eq!(
        pending_stored["status"], "owner demoted",
        "{pending_stored}"
    );
    assert_eq!(pending_stored["audit_recorded"], true, "{pending_stored}");
    // A claimed dispatching step is not overwritten as "owner demoted"; it
    // stays for the stop settle path (unknown / unresolved) once.
    let flying_stored = plan_file(&home.data, &inflight_id);
    assert_ne!(flying_stored["status"], "owner demoted", "{flying_stored}");
    assert_ne!(flying_stored["status"], "completed", "{flying_stored}");
    let (signer, cause, _) = stop_cause(&home.data, &agent, "agent.stop.requested");
    assert_eq!(signer, other.principal_id);
    assert_eq!(cause, "owner demoted");
    let (stopped_by, stopped_cause, capsule) = stop_cause(&home.data, &agent, "agent.stopped");
    assert_eq!(stopped_by, other.principal_id);
    assert_eq!(stopped_cause, "owner demoted");
    assert_eq!(capsule, HOST);
    assert!(!store
        .get_request(ask.id.as_str())
        .await
        .unwrap()
        .is_pending());
    let guest_inbox = inbox_token(&home.data, &owner.principal_id, &owner.proof_binding_id);
    let (seen, summary) = home_http(
        &gateway.addr,
        &guest_inbox,
        reqwest::Method::GET,
        "/api/apps/inbox/summary",
    )
    .await;
    assert_eq!(seen, 200, "{summary}");
    assert!(!summary.contains("agent_plan"), "{summary}");
    assert!(!summary.contains("capability-request:agent:"), "{summary}");
    let (answer, answer_body) = http_approve(&gateway.addr, &guest_inbox, ask.id.as_str()).await;
    assert_eq!(answer, 403, "{answer_body}");
    assert_eq!(answer_body, crate::agents::OWNER_NOT_ADMIN);
    assert!(!store
        .get_request(ask.id.as_str())
        .await
        .unwrap()
        .is_granted());
    let (stop, stop_body) = post_json(
        &gateway.addr,
        &owner.system_token,
        "/api/apps/system/agents/stop",
        &json!({ "agent_id": agent }).to_string(),
    )
    .await;
    assert_eq!(stop, 403, "{stop_body}");
    assert!(stop_body.contains("admin passkey required"), "{stop_body}");
    let (other_seen, other_summary) = home_http(
        &gateway.addr,
        &super::app_token_for_authority(&home.data, "inbox", &other),
        reqwest::Method::GET,
        "/api/apps/inbox/summary",
    )
    .await;
    assert_eq!(other_seen, 200, "{other_summary}");
    assert!(!other_summary.contains(&pending_id), "{other_summary}");
    gateway.shutdown().await;
}

#[tokio::test]
async fn agents_off_stops_the_guest_when_the_record_audit_fails() {
    let (home, dir) = live_home();
    let agent = home.create_agent("Live", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let session = home.launch(&agent, &dir).await;
    let mut up = false;
    for _ in 0..50 {
        if capsule_live(&gateway.agent_url, &gateway.secret, &session).await {
            up = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(up, "guest is up before agents off");
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).expect("plane");
    super::seams::arm_record_audit(&home.data);
    let (status, body) = post_json(
        &gateway.addr,
        &system_token(&home),
        "/api/apps/system/agents/disable",
        "{}",
    )
    .await;
    assert_ne!(status, 200, "{body}");
    assert!(
        body.contains("injected agent record audit failure"),
        "{body}"
    );
    let running = runtime
        .list_capsules()
        .await
        .iter()
        .any(|info| info.session_id == session && info.ended_at.is_none());
    assert!(
        !running,
        "agents off left the guest running after the record audit failed"
    );
    gateway.shutdown().await;
}

#[tokio::test]
async fn agent_off_stops_the_guest_when_the_record_audit_fails() {
    let (home, dir) = live_home();
    let agent = home.create_agent("Live", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let session = home.launch(&agent, &dir).await;
    let mut up = false;
    for _ in 0..50 {
        if capsule_live(&gateway.agent_url, &gateway.secret, &session).await {
            up = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(up, "guest is up before agent off");
    super::seams::arm_record_audit(&home.data);
    let (status, body) = post_json(
        &gateway.addr,
        &system_token(&home),
        "/api/apps/system/agents/activate",
        &json!({ "agent_id": agent, "active": false }).to_string(),
    )
    .await;
    assert_ne!(status, 200, "{body}");
    assert!(
        body.contains("injected agent record audit failure"),
        "{body}"
    );
    assert!(
        !capsule_live(&gateway.agent_url, &gateway.secret, &session).await,
        "agent off left the guest running after the record audit failed"
    );
    gateway.shutdown().await;
}

#[tokio::test]
async fn agents_off_stops_the_guest_when_the_record_audit_keeps_failing() {
    let (home, dir) = live_home();
    let agent = home.create_agent("Live", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let session = home.launch(&agent, &dir).await;
    let mut up = false;
    for _ in 0..50 {
        if capsule_live(&gateway.agent_url, &gateway.secret, &session).await {
            up = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(up, "guest is up before agents off");
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).expect("plane");
    super::seams::arm_persistent_record_fault(&home.data, "audit");
    let (status, body) = post_json(
        &gateway.addr,
        &system_token(&home),
        "/api/apps/system/agents/disable",
        "{}",
    )
    .await;
    assert_ne!(status, 200, "{body}");
    assert!(
        body.contains("injected persistent agent record audit failure"),
        "{body}"
    );
    let running = runtime
        .list_capsules()
        .await
        .iter()
        .any(|info| info.session_id == session && info.ended_at.is_none());
    assert!(
        !running,
        "agents off left the guest running when the record audit kept failing"
    );
    gateway.shutdown().await;
}

#[tokio::test]
async fn agent_off_stops_the_guest_when_the_confirmation_write_keeps_failing() {
    let (home, dir) = live_home();
    let agent = home.create_agent("Live", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let session = home.launch(&agent, &dir).await;
    let mut up = false;
    for _ in 0..50 {
        if capsule_live(&gateway.agent_url, &gateway.secret, &session).await {
            up = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(up, "guest is up before agent off");
    super::seams::arm_persistent_record_fault(&home.data, "confirm");
    let (status, body) = post_json(
        &gateway.addr,
        &system_token(&home),
        "/api/apps/system/agents/activate",
        &json!({ "agent_id": agent, "active": false }).to_string(),
    )
    .await;
    assert_ne!(status, 200, "{body}");
    assert!(
        body.contains("injected persistent agent record confirmation failure"),
        "{body}"
    );
    assert!(
        !capsule_live(&gateway.agent_url, &gateway.secret, &session).await,
        "agent off left the guest running when the confirmation write kept failing"
    );
    gateway.shutdown().await;
}

#[tokio::test]
async fn an_inflight_start_cannot_register_after_agents_off_returns() {
    let (home, dir) = live_home();
    let agent = home.create_agent("Loading", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).expect("plane");
    let started = runtime.arm_live_run_await("before-epoch");
    let off = crate::api::agent_plane::arm_off_window(&home.data);
    let grant = super::super::gateway_home_token::issue_home_agent_launch_token_with_context(
        &home.data,
        &agent,
        HOST,
        &home.context,
    )
    .unwrap();
    let launch_dir = dir.clone();
    let launch_agent = agent.clone();
    let launch_url = gateway.agent_url.clone();
    let launch_secret = gateway.secret.clone();
    let mut launch = tokio::spawn(async move {
        post_launch(
            &launch_url,
            &launch_secret,
            &launch_dir,
            &launch_agent,
            &grant,
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(20), started.entered.notified())
        .await
        .expect("the start did not reach the gate");
    let addr = gateway.addr.clone();
    let token = system_token(&home);
    let disabled = tokio::spawn(async move {
        post_json(&addr, &token, "/api/apps/system/agents/disable", "{}").await
    });
    tokio::time::timeout(Duration::from_secs(20), off.entered.notified())
        .await
        .expect("agents off did not reach its window");
    started.release.notify_one();
    let early = tokio::time::timeout(Duration::from_secs(20), &mut launch).await;
    off.release.notify_one();
    let (status, body) = tokio::time::timeout(Duration::from_secs(20), disabled)
        .await
        .expect("agents off did not finish")
        .expect("off task");
    assert_eq!(status, 200, "{body}");
    let (launch_status, launch_body) = match early {
        Ok(finished) => finished.expect("start task"),
        Err(_) => tokio::time::timeout(Duration::from_secs(20), launch)
            .await
            .expect("the start did not finish")
            .expect("start task"),
    };
    assert_ne!(launch_status, 200, "{launch_body}");
    assert!(
        launch_body.contains(&agent),
        "the refusal did not name the agent: {launch_body}"
    );
    let running = runtime
        .list_capsules()
        .await
        .iter()
        .any(|info| info.ended_at.is_none());
    assert!(!running, "a start registered after agents off returned");
    gateway.shutdown().await;
}

#[tokio::test]
async fn a_start_cannot_register_after_one_agent_is_turned_off() {
    let (home, dir) = live_home();
    let agent = home.create_agent("One", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let off = crate::api::agent_plane::arm_off_window(&home.data);
    let addr = gateway.addr.clone();
    let token = system_token(&home);
    let agent_id = agent.clone();
    let disabled = tokio::spawn(async move {
        post_json(
            &addr,
            &token,
            "/api/apps/system/agents/activate",
            &json!({ "agent_id": agent_id, "active": false }).to_string(),
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(20), off.entered.notified())
        .await
        .expect("agent off did not reach its window");
    let grant = super::super::gateway_home_token::issue_home_agent_launch_token_with_context(
        &home.data,
        &agent,
        HOST,
        &home.context,
    )
    .unwrap();
    let launch_dir = dir.clone();
    let launch_agent = agent.clone();
    let launch_url = gateway.agent_url.clone();
    let launch_secret = gateway.secret.clone();
    let mut launch = tokio::spawn(async move {
        post_launch(
            &launch_url,
            &launch_secret,
            &launch_dir,
            &launch_agent,
            &grant,
        )
        .await
    });
    let early = tokio::time::timeout(Duration::from_secs(20), &mut launch).await;
    off.release.notify_one();
    let (status, body) = tokio::time::timeout(Duration::from_secs(20), disabled)
        .await
        .expect("agent off did not finish")
        .expect("off task");
    assert_eq!(status, 200, "{body}");
    let (launch_status, launch_body) = match early {
        Ok(finished) => finished.expect("start task"),
        Err(_) => tokio::time::timeout(Duration::from_secs(20), launch)
            .await
            .expect("the start did not finish")
            .expect("start task"),
    };
    assert_ne!(launch_status, 200, "{launch_body}");
    assert!(
        launch_body.contains(&agent),
        "the refusal did not name the agent: {launch_body}"
    );
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).expect("plane");
    let running = runtime
        .list_capsules()
        .await
        .iter()
        .any(|info| info.ended_at.is_none());
    assert!(
        !running,
        "a start registered after one agent was turned off"
    );
    gateway.shutdown().await;
}

#[tokio::test]
async fn agent_off_keeps_the_owed_stop_when_confirmation_keeps_failing() {
    let (home, dir) = live_home();
    let agent = home.create_agent("Live", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let session = home.launch(&agent, &dir).await;
    let mut up = false;
    for _ in 0..50 {
        if capsule_live(&gateway.agent_url, &gateway.secret, &session).await {
            up = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(up, "guest is up before agent off");
    let plan = super::super::gateway_inspect_actions::submit_pending_agent_plan(
        &home.data,
        &home.owner,
        &agent,
        HOST,
        &session,
        &step_plan(),
        crate::auth::now_ts(),
    )
    .unwrap();
    let plan_id = plan["request_id"].as_str().unwrap().to_string();
    super::seams::arm_persistent_record_fault(&home.data, "confirm");
    let (status, body) = post_json(
        &gateway.addr,
        &system_token(&home),
        "/api/apps/system/agents/activate",
        &json!({ "agent_id": agent, "active": false }).to_string(),
    )
    .await;
    assert_ne!(status, 200, "{body}");
    assert!(
        !capsule_live(&gateway.agent_url, &gateway.secret, &session).await,
        "agent off left the guest running"
    );
    let owed = crate::agents::owed_stop_rows(&home.data);
    let signed = crate::auth::load_auth_state(&home.data)
        .unwrap()
        .audit
        .iter()
        .any(|event| {
            event.event_type == "agent.stopped" && event.session_id.as_deref() == Some(&session)
        });
    let plan_status = plan_file(&home.data, &plan_id)["status"]
        .as_str()
        .unwrap_or("")
        .to_string();
    assert!(
        (!owed.is_empty() || signed) && plan_status == "agent off",
        "owed {} signed {signed} plan {plan_status}",
        owed.len()
    );
    super::seams::clear_persistent_record_fault(&home.data);
    super::super::gateway_agents::confirm_stopping_rows(&home.data)
        .await
        .unwrap();
    let signed_after = crate::auth::load_auth_state(&home.data)
        .unwrap()
        .audit
        .iter()
        .any(|event| {
            event.event_type == "agent.stopped" && event.session_id.as_deref() == Some(&session)
        });
    assert!(
        signed_after,
        "the next audit did not sign the owed agent.stopped row"
    );
    gateway.shutdown().await;
}

#[tokio::test]
async fn a_corrupt_agent_file_refuses_agent_off_as_unavailable() {
    let (home, dir) = live_home();
    let agent = home.create_agent("Live", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let path = crate::agents::agent_file_path(&home.data).unwrap();
    std::fs::write(&path, b"{").unwrap();
    let (status, body) = post_json(
        &gateway.addr,
        &system_token(&home),
        "/api/apps/system/agents/activate",
        &json!({ "agent_id": agent, "active": false }).to_string(),
    )
    .await;
    assert_ne!(status, 200, "{body}");
    assert!(
        body.contains("agents are unavailable"),
        "a corrupt agent file was answered as turned off: {body}"
    );
    assert!(
        !body.contains(crate::agents::NOT_ENABLED),
        "a corrupt agent file was answered as not enabled: {body}"
    );
    gateway.shutdown().await;
}

#[tokio::test]
async fn an_unauthenticated_or_guest_caller_cannot_turn_agents_off() {
    let (home, dir) = live_home();
    let agent = home.create_agent("Live", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let session = home.launch(&agent, &dir).await;
    let mut up = false;
    for _ in 0..50 {
        if capsule_live(&gateway.agent_url, &gateway.secret, &session).await {
            up = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(up, "guest is up before the refused Off");
    // A detached launch returns before the guest's first capability request.
    // Park the guest before agents go Off: a slow guest that asked after the
    // Off would be refused as inactive and exit, which would look like a
    // refused Off stopping it.
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).expect("plane");
    let (store, _, _) = runtime.instance_authority_plane().expect("authority plane");
    let parked = tokio::time::Instant::now() + Duration::from_secs(30);
    while store.list_session_pending(&session).await.is_empty() {
        assert!(
            tokio::time::Instant::now() < parked,
            "the guest did not park a pending capability request within 30 seconds"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let plan = super::super::gateway_inspect_actions::submit_pending_agent_plan(
        &home.data,
        &home.owner,
        &agent,
        HOST,
        &session,
        &step_plan(),
        crate::auth::now_ts(),
    )
    .unwrap();
    let plan_id = plan["request_id"].as_str().unwrap();
    crate::agents::set_enabled(&home.data, &home.caller(), false, crate::auth::now_ts()).unwrap();
    let anonymous = reqwest::Client::new()
        .post(format!(
            "http://{}/api/apps/system/agents/disable",
            gateway.addr
        ))
        .header("host", &gateway.addr)
        .header("origin", "null")
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .unwrap();
    let status = anonymous.status().as_u16();
    let body = anonymous.text().await.unwrap();
    assert_eq!(status, 403, "{body}");
    assert!(
        body.contains("missing home launch token")
            || body == "Gateway request requires an admitted host and caller",
        "{body}"
    );
    let guest = super::passkey_authority_with_name_role_credential(
        &home.data,
        Some("Guest"),
        crate::auth::RuntimePrincipalRole::Guest,
        "r30-off-guest",
    );
    let (status, body) = post_json(
        &gateway.addr,
        &guest.system_token,
        "/api/apps/system/agents/disable",
        "{}",
    )
    .await;
    assert_eq!(status, 403, "{body}");
    assert!(body.contains("admin passkey required"), "{body}");
    let stored = plan_file(&home.data, plan_id);
    assert_eq!(stored["status"], "pending", "{stored}");
    assert!(
        capsule_live(&gateway.agent_url, &gateway.secret, &session).await,
        "a refused Off stopped the guest"
    );
    gateway.shutdown().await;
}

#[tokio::test]
async fn last_passkey_revoke_stops_the_guest_when_the_follow_up_fails() {
    let home = Home::open();
    let owner = super::passkey_authority_with_name_role_credential(
        &home.data,
        Some("Owner"),
        crate::auth::RuntimePrincipalRole::Admin,
        "r11-revoke-followup-owner",
    );
    let other = super::passkey_authority_with_name_role_credential(
        &home.data,
        Some("Other"),
        crate::auth::RuntimePrincipalRole::Admin,
        "r11-revoke-followup-other",
    );
    let dir = home._temp.path().join("probe");
    let agent = create_owned_agent(&home.data, &owner, &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let context = passkey_context(&owner);
    let grant = super::super::gateway_home_token::issue_home_agent_launch_token_with_context(
        &home.data, &agent, HOST, &context,
    )
    .unwrap();
    let session =
        super::super::gateway_home_runtime::launch_runtime_agent(&home.data, &dir, &agent, &grant)
            .await
            .unwrap()
            .session_id;
    let mut up = false;
    for _ in 0..50 {
        if capsule_live(&gateway.agent_url, &gateway.secret, &session).await {
            up = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(up, "guest is up before the last passkey is revoked");
    crate::api::auth_gateway::fail_next_passkey_revoke_followup(&home.data);
    let (status, body) = remove_account(
        &gateway.addr,
        &home.data,
        &other.system_token,
        &owner.proof_binding_id,
    )
    .await;
    assert_ne!(status, 200, "{body}");
    assert!(
        body.contains("injected passkey revoke follow-up failure"),
        "{body}"
    );
    assert!(
        !capsule_live(&gateway.agent_url, &gateway.secret, &session).await,
        "last passkey revoke left the guest running after the follow-up failed"
    );
    gateway.shutdown().await;
}

#[tokio::test]
async fn agents_off_refuses_a_start_that_is_still_loading() {
    let (home, dir) = live_home();
    let agent = home.create_agent("Loading", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).expect("plane");
    let pause = runtime.arm_live_run_await("load");
    let data = home.data.clone();
    let grant = super::super::gateway_home_token::issue_home_agent_launch_token_with_context(
        &home.data,
        &agent,
        HOST,
        &home.context,
    )
    .unwrap();
    let launch_dir = dir.clone();
    let launch_agent = agent.clone();
    let started = tokio::spawn(async move {
        super::super::gateway_home_runtime::launch_runtime_agent(
            &data,
            &launch_dir,
            &launch_agent,
            &grant,
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(20), pause.entered.notified())
        .await
        .expect("the start did not reach load");
    let token = system_token(&home);
    let (status, body) = post_json(
        &gateway.addr,
        &token,
        "/api/apps/system/agents/disable",
        "{}",
    )
    .await;
    assert_eq!(status, 200, "{body}");
    pause.release.notify_one();
    let result = tokio::time::timeout(Duration::from_secs(20), started)
        .await
        .expect("the start did not finish")
        .expect("start task");
    assert!(
        result.is_err(),
        "a start still loading registered after agents off"
    );
    let running = runtime
        .list_capsules()
        .await
        .iter()
        .any(|info| info.ended_at.is_none());
    assert!(
        !running,
        "a start still loading was left running after agents off"
    );
    gateway.shutdown().await;
}

#[tokio::test]
async fn agent_off_refuses_a_start_that_is_still_loading() {
    let (home, dir) = live_home();
    let agent = home.create_agent("Loading", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).expect("plane");
    let pause = runtime.arm_live_run_await("load");
    let data = home.data.clone();
    let grant = super::super::gateway_home_token::issue_home_agent_launch_token_with_context(
        &home.data,
        &agent,
        HOST,
        &home.context,
    )
    .unwrap();
    let launch_dir = dir.clone();
    let launch_agent = agent.clone();
    let started = tokio::spawn(async move {
        super::super::gateway_home_runtime::launch_runtime_agent(
            &data,
            &launch_dir,
            &launch_agent,
            &grant,
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(20), pause.entered.notified())
        .await
        .expect("the start did not reach load");
    let (status, body) = post_json(
        &gateway.addr,
        &system_token(&home),
        "/api/apps/system/agents/activate",
        &json!({ "agent_id": agent, "active": false }).to_string(),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    pause.release.notify_one();
    let result = tokio::time::timeout(Duration::from_secs(20), started)
        .await
        .expect("the start did not finish")
        .expect("start task");
    assert!(
        result.is_err(),
        "a start still loading registered after agent off"
    );
    let running = runtime
        .list_capsules()
        .await
        .iter()
        .any(|info| info.ended_at.is_none());
    assert!(
        !running,
        "a start still loading was left running after agent off"
    );
    gateway.shutdown().await;
}

/// Start is past admission and still loading. `route` is demote-guest or revoke.
async fn loading_start_must_refuse_after_owner_loss(route: &'static str) {
    let home = Home::open();
    let owner = super::passkey_authority_with_name_role_credential(
        &home.data,
        Some("Owner"),
        crate::auth::RuntimePrincipalRole::Admin,
        "r5-load-owner",
    );
    let other = super::passkey_authority_with_name_role_credential(
        &home.data,
        Some("Other"),
        crate::auth::RuntimePrincipalRole::Admin,
        "r5-load-other",
    );
    let dir = home._temp.path().join("probe");
    let agent = create_owned_agent(&home.data, &owner, &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).expect("plane");
    let pause = runtime.arm_live_run_await("load");
    let context = passkey_context(&owner);
    let grant = super::super::gateway_home_token::issue_home_agent_launch_token_with_context(
        &home.data, &agent, HOST, &context,
    )
    .unwrap();
    let launch_url = gateway.agent_url.clone();
    let launch_secret = gateway.secret.clone();
    let launch_dir = dir.clone();
    let launch_agent = agent.clone();
    let started = tokio::spawn(async move {
        post_launch(
            &launch_url,
            &launch_secret,
            &launch_dir,
            &launch_agent,
            &grant,
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(20), pause.entered.notified())
        .await
        .expect("the start did not reach load");
    let (status, body) = owner_loss(&gateway, &home, &other, &owner, route).await;
    assert_eq!(status, 200, "{body}");
    pause.release.notify_one();
    let (launch_status, launch_body) = tokio::time::timeout(Duration::from_secs(20), started)
        .await
        .expect("the start did not finish")
        .expect("start task");
    assert_ne!(launch_status, 200, "{launch_body}");
    assert!(
        launch_body.contains("not an admin"),
        "the loading start was not refused for the owner's authority: {launch_body}"
    );
    let running = runtime
        .list_capsules()
        .await
        .iter()
        .any(|info| info.ended_at.is_none());
    assert!(
        !running,
        "a start still loading was left running after the owner lost admin"
    );
    gateway.shutdown().await;
}

#[tokio::test]
async fn a_start_loading_when_its_owner_is_demoted_refuses() {
    loading_start_must_refuse_after_owner_loss("demote-guest").await;
}

#[tokio::test]
async fn a_start_loading_when_its_owners_last_passkey_is_revoked_refuses() {
    loading_start_must_refuse_after_owner_loss("revoke").await;
}

#[tokio::test]
async fn a_start_during_retire_is_not_running_when_retire_returns() {
    let (home, dir) = live_home();
    let agent = home.create_agent("Retiring", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).expect("plane");
    let gap = super::super::gateway_agents::arm_route_pause(&home.data, "retire-gap");
    let addr = gateway.addr.clone();
    let token = system_token(&home);
    let retire_agent = agent.clone();
    let retired = tokio::spawn(async move {
        post_json(
            &addr,
            &token,
            "/api/apps/system/agents/retire",
            &json!({ "agent_id": retire_agent }).to_string(),
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(20), gap.entered.notified())
        .await
        .expect("retire did not reach the tombstone");
    let grant = super::super::gateway_home_token::issue_home_agent_launch_token_with_context(
        &home.data,
        &agent,
        HOST,
        &home.context,
    )
    .unwrap();
    // Retire's hold refuses this Start at once, while the tombstone is still
    // unwritten. It neither loads nor waits for the tombstone.
    let (launch_status, launch_body) = tokio::time::timeout(
        Duration::from_secs(20),
        post_launch(&gateway.agent_url, &gateway.secret, &dir, &agent, &grant),
    )
    .await
    .expect("a start during retire waited for the tombstone");
    assert_ne!(launch_status, 200, "{launch_body}");
    assert!(
        launch_body.contains("being turned off, retired or stopped"),
        "{launch_body}"
    );
    gap.release.notify_one();
    let (status, body) = tokio::time::timeout(Duration::from_secs(20), retired)
        .await
        .expect("retire did not finish")
        .expect("retire task");
    assert_eq!(status, 200, "{body}");
    let running = runtime
        .list_capsules()
        .await
        .iter()
        .any(|info| info.ended_at.is_none());
    assert!(!running, "a session was running after retire returned");
    gateway.shutdown().await;
}

#[tokio::test]
async fn a_start_loading_when_retire_begins_is_refused_and_retire_answers() {
    let (home, dir) = live_home();
    let agent = home.create_agent("Loading", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).expect("plane");
    let load = runtime.arm_live_run_await("load");
    let started = spawn_post_launch(&home, &gateway, &dir, &agent);
    tokio::time::timeout(Duration::from_secs(20), load.entered.notified())
        .await
        .expect("the start did not reach load");
    let (status, body) = tokio::time::timeout(
        Duration::from_secs(15),
        post_json(
            &gateway.addr,
            &system_token(&home),
            "/api/apps/system/agents/retire",
            &json!({ "agent_id": agent }).to_string(),
        ),
    )
    .await
    .expect("retire waited on a start that was loading");
    assert_eq!(status, 200, "{body}");
    load.release.notify_one();
    let (launch_status, launch_body) = tokio::time::timeout(Duration::from_secs(15), started)
        .await
        .expect("the loading start did not finish")
        .expect("start task");
    assert_ne!(launch_status, 200, "{launch_body}");
    let running = runtime
        .list_capsules()
        .await
        .iter()
        .any(|info| info.ended_at.is_none());
    assert!(!running, "a loading start registered after retire");
    gateway.shutdown().await;
}

#[tokio::test]
async fn agent_off_signs_the_stop_when_the_owed_record_fails() {
    let (home, dir) = live_home();
    let agent = home.create_agent("Live", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let session = home.launch(&agent, &dir).await;
    let mut up = false;
    for _ in 0..50 {
        if capsule_live(&gateway.agent_url, &gateway.secret, &session).await {
            up = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(up, "guest is up before agent off");
    super::seams::arm_grant_kind(&home.data, "owe-reported");
    let (status, body) = post_json(
        &gateway.addr,
        &system_token(&home),
        "/api/apps/system/agents/activate",
        &json!({ "agent_id": agent, "active": false }).to_string(),
    )
    .await;
    assert_ne!(status, 200, "{body}");
    assert!(body.contains("injected owed stop record failure"), "{body}");
    assert!(
        !capsule_live(&gateway.agent_url, &gateway.secret, &session).await,
        "agent off left the guest running when the owed record failed"
    );
    let signed_ok = crate::auth::load_auth_state(&home.data)
        .unwrap()
        .audit
        .iter()
        .any(|event| {
            event.event_type == "agent.stopped"
                && event.result == "ok"
                && event.session_id.as_deref() == Some(&session)
        });
    assert!(
        signed_ok,
        "agent.stopped ok was skipped when the owed record failed"
    );
    gateway.shutdown().await;
}

#[tokio::test]
async fn a_stopping_audit_row_is_not_the_kept_stop() {
    let home = Home::open();
    let session = "session-stopping-only";
    crate::agent_record_audit::append_agent_row(
        &home.data,
        elastos_runtime::auth::RuntimeAuditEventV1 {
            schema: elastos_runtime::auth::RuntimeAuditEventV1::SCHEMA.to_string(),
            event_id: "audit:stopping-only".to_string(),
            event_type: "agent.stopped".to_string(),
            principal_id: Some(home.owner.clone()),
            proof_binding_id: Some(home.proof.clone()),
            session_id: Some(session.to_string()),
            challenge_id: None,
            capsule_id: Some(HOST.to_string()),
            result: "stopping".to_string(),
            reason: "{}".to_string(),
            occurred_at: 1,
            signer_did: None,
            signature: None,
        },
    )
    .unwrap();
    let kept = crate::agent_record_audit::signed_stop_kept(&home.data, session).unwrap();
    assert!(!kept, "a stopping row counted as the finished stop");
}

/// A Start straight to the agent plane with a fresh grant, as its own task.
fn spawn_post_launch(
    home: &Home,
    gateway: &Gateway,
    dir: &Path,
    agent: &str,
) -> tokio::task::JoinHandle<(u16, String)> {
    let grant = super::super::gateway_home_token::issue_home_agent_launch_token_with_context(
        &home.data,
        agent,
        HOST,
        &home.context,
    )
    .unwrap();
    let url = gateway.agent_url.clone();
    let secret = gateway.secret.clone();
    let dir = dir.to_path_buf();
    let agent = agent.to_string();
    tokio::spawn(async move { post_launch(&url, &secret, &dir, &agent, &grant).await })
}

/// A failed `agent off` stop owed for this agent, as a stop whose Runtime
/// hop failed leaves it. The next confirm retries it under cause `agent off`.
fn owe_failed_agent_off(home: &Home, agent: &str) {
    crate::agent_record_audit::append_agent_row(
        &home.data,
        elastos_runtime::auth::RuntimeAuditEventV1 {
            schema: elastos_runtime::auth::RuntimeAuditEventV1::SCHEMA.to_string(),
            event_id: format!("audit:failed-off-{agent}"),
            event_type: "agent.stopped".to_string(),
            principal_id: Some(home.owner.clone()),
            proof_binding_id: Some(home.proof.clone()),
            session_id: None,
            challenge_id: None,
            capsule_id: Some(HOST.to_string()),
            result: "failed".to_string(),
            reason: json!({ "agent_id": agent, "cause": "agent off" }).to_string(),
            occurred_at: 1,
            signer_did: None,
            signature: None,
        },
    )
    .unwrap();
    assert!(
        crate::agent_record_audit::latest_failed_agent_stops(&home.data)
            .unwrap()
            .iter()
            .any(|stop| stop.agent_id == agent),
        "the failed agent off is owed"
    );
}

/// How long a deadlock test waits for a route to answer. It bounds a hang
/// only: a deadlocked route never answers, while a host running 24-32 test
/// threads answers late. 15s was too short under that load.
const ROUTE_HANG_BOUND: Duration = Duration::from_secs(60);

async fn wait_live_run_released(runtime: &crate::runtime::Runtime, agent: &str) {
    for _ in 0..500 {
        if !runtime.agent_live_run_held(agent) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the first session kept its live run");
}

#[tokio::test]
async fn an_off_hold_refuses_starts_and_keeps_no_lock() {
    use crate::api::agent_plane::{hold_off, starts_closed};
    let home = Home::open();
    let first = hold_off(&home.data, Some("agent-a")).await;
    let second = tokio::time::timeout(
        Duration::from_secs(5),
        hold_off(&home.data, Some("agent-a")),
    )
    .await
    .expect("a hold kept the start gate");
    assert!(starts_closed(&home.data, "agent-a"));
    assert!(!starts_closed(&home.data, "agent-b"));
    drop(first);
    assert!(
        starts_closed(&home.data, "agent-a"),
        "the first hold to end reopened Starts under the second"
    );
    drop(second);
    assert!(!starts_closed(&home.data, "agent-a"));
    let plane = hold_off(&home.data, None).await;
    assert!(starts_closed(&home.data, "agent-b"));
    drop(plane);
    assert!(!starts_closed(&home.data, "agent-b"));
}

/// The earlier implementation kept the Off gate from Agents Off into the confirm, whose retry
/// of a failed `agent off` took that same gate again and never answered.
#[tokio::test]
async fn agents_off_answers_with_a_failed_agent_off_owed() {
    let (home, dir) = live_home();
    let agent = home.create_agent("Owed", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    owe_failed_agent_off(&home, &agent);
    // A hang bound only: a deadlock never answers, a slow host answers late.
    let (status, body) = tokio::time::timeout(
        ROUTE_HANG_BOUND,
        home_http(
            &gateway.addr,
            &system_token(&home),
            reqwest::Method::POST,
            "/api/apps/system/agents/disable",
        ),
    )
    .await
    .expect("agents off hung on a failed agent off row");
    assert_eq!(status, 200, "{body}");
    assert!(!crate::agents::home_enabled(&home.data));
    gateway.shutdown().await;
}

/// The earlier implementation retried a failed `agent off` with the Off gate held across the
/// Runtime stop, which waits on the launch turn of a Start still loading,
/// while that Start waits on the gate to register.
#[tokio::test]
async fn a_failed_agent_off_retry_does_not_deadlock_a_loading_start() {
    let (home, dir) = live_home();
    let agent = home.create_agent("Retry", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).expect("plane");
    let load = runtime.arm_live_run_await("load");
    let started = spawn_post_launch(&home, &gateway, &dir, &agent);
    tokio::time::timeout(Duration::from_secs(20), load.entered.notified())
        .await
        .expect("the start did not reach load");
    owe_failed_agent_off(&home, &agent);
    let stop = super::super::gateway_agents::arm_route_pause(&home.data, "runtime-stop");
    let addr = gateway.addr.clone();
    let token = system_token(&home);
    let listed = tokio::spawn(async move {
        home_http(
            &addr,
            &token,
            reqwest::Method::GET,
            "/api/apps/system/agents",
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(20), stop.entered.notified())
        .await
        .expect("the retry did not reach its stop");
    stop.release.notify_one();
    load.release.notify_one();
    let (status, body) = tokio::time::timeout(ROUTE_HANG_BOUND, listed)
        .await
        .expect("the retry deadlocked against a loading start")
        .expect("list task");
    assert_eq!(status, 200, "{body}");
    let (launch_status, launch_body) = tokio::time::timeout(ROUTE_HANG_BOUND, started)
        .await
        .expect("the loading start deadlocked against the retry")
        .expect("start task");
    assert_ne!(launch_status, 200, "{launch_body}");
    let running = runtime
        .list_capsules()
        .await
        .iter()
        .any(|info| info.ended_at.is_none());
    assert!(!running, "a start registered under the agent off retry");
    gateway.shutdown().await;
}

/// The route sees a live session, then that session ends before the route's
/// Stop reaches the Runtime. A second Start, admitted before the route began,
/// loads under its launch turn. The earlier implementation held the gate across that Stop, which
/// waits on the turn, while the Start waited on the gate to register.
async fn a_stop_must_not_deadlock_a_start_loading_after_the_session_ends(retire: bool) {
    let (home, dir) = live_home();
    let agent = home.create_agent("Turn", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).expect("plane");
    let first = home.launch(&agent, &dir).await;
    let mut up = false;
    // A hang bound only (10s): the loop ends as soon as the session is live.
    for _ in 0..500 {
        if capsule_live(&gateway.agent_url, &gateway.secret, &first).await {
            up = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(up, "the first session is up");
    let admitted = runtime.arm_live_run_await("admitted");
    let started = spawn_post_launch(&home, &gateway, &dir, &agent);
    tokio::time::timeout(Duration::from_secs(20), admitted.entered.notified())
        .await
        .expect("the second start did not read the gate");
    let load = runtime.arm_live_run_await("load");
    let stop = super::super::gateway_agents::arm_route_pause(&home.data, "runtime-stop");
    let addr = gateway.addr.clone();
    let token = system_token(&home);
    let route_agent = agent.clone();
    let routed = tokio::spawn(async move {
        let (path, body) = if retire {
            (
                "/api/apps/system/agents/retire",
                json!({ "agent_id": route_agent }),
            )
        } else {
            (
                "/api/apps/system/agents/activate",
                json!({ "agent_id": route_agent, "active": false }),
            )
        };
        post_json(&addr, &token, path, &body.to_string()).await
    });
    tokio::time::timeout(Duration::from_secs(20), stop.entered.notified())
        .await
        .expect("the route did not reach its stop");
    runtime
        .stop_capsule_with_reason(&first, "owner")
        .await
        .expect("the first session stops");
    wait_live_run_released(&runtime, &agent).await;
    admitted.release.notify_one();
    tokio::time::timeout(Duration::from_secs(20), load.entered.notified())
        .await
        .expect("the second start did not load");
    load.release.notify_one();
    stop.release.notify_one();
    let (status, body) = tokio::time::timeout(ROUTE_HANG_BOUND, routed)
        .await
        .expect("the route deadlocked against a loading start")
        .expect("route task");
    assert_eq!(status, 200, "{body}");
    let (launch_status, launch_body) = tokio::time::timeout(ROUTE_HANG_BOUND, started)
        .await
        .expect("the loading start deadlocked against the route")
        .expect("start task");
    assert_ne!(launch_status, 200, "{launch_body}");
    let running = runtime
        .list_capsules()
        .await
        .iter()
        .any(|info| info.ended_at.is_none());
    assert!(!running, "a start registered under the route's hold");
    gateway.shutdown().await;
}

#[tokio::test]
async fn retire_does_not_deadlock_a_start_loading_after_the_session_ends() {
    a_stop_must_not_deadlock_a_start_loading_after_the_session_ends(true).await;
}

#[tokio::test]
async fn agent_off_does_not_deadlock_a_start_loading_after_the_session_ends() {
    a_stop_must_not_deadlock_a_start_loading_after_the_session_ends(false).await;
}

#[tokio::test]
async fn a_second_start_dropped_while_waiting_cannot_let_the_first_register_after_off() {
    let (home, dir) = live_home();
    let agent = home.create_agent("Loading", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).expect("plane");
    let first = runtime.arm_live_run_await("load");
    let data = home.data.clone();
    let grant = super::super::gateway_home_token::issue_home_agent_launch_token_with_context(
        &home.data,
        &agent,
        HOST,
        &home.context,
    )
    .unwrap();
    let launch_dir = dir.clone();
    let launch_agent = agent.clone();
    let started = tokio::spawn(async move {
        super::super::gateway_home_runtime::launch_runtime_agent(
            &data,
            &launch_dir,
            &launch_agent,
            &grant,
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(20), first.entered.notified())
        .await
        .expect("the first start did not reach load");
    let second = runtime.arm_live_run_await("admitted");
    let data = home.data.clone();
    let grant = super::super::gateway_home_token::issue_home_agent_launch_token_with_context(
        &home.data,
        &agent,
        HOST,
        &home.context,
    )
    .unwrap();
    let launch_dir = dir.clone();
    let launch_agent = agent.clone();
    let dropped = tokio::spawn(async move {
        super::super::gateway_home_runtime::launch_runtime_agent(
            &data,
            &launch_dir,
            &launch_agent,
            &grant,
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(20), second.entered.notified())
        .await
        .expect("the second start did not reach admitted");
    dropped.abort();
    let _ = tokio::time::timeout(Duration::from_secs(5), dropped).await;
    let (status, body) = post_json(
        &gateway.addr,
        &system_token(&home),
        "/api/apps/system/agents/disable",
        "{}",
    )
    .await;
    assert_eq!(status, 200, "{body}");
    first.release.notify_one();
    let result = tokio::time::timeout(Duration::from_secs(20), started)
        .await
        .expect("the first start did not finish")
        .expect("start task");
    assert!(
        result.is_err(),
        "the first Start registered after a second Start was dropped"
    );
    let running = runtime
        .list_capsules()
        .await
        .iter()
        .any(|info| info.ended_at.is_none());
    assert!(!running, "a guest registered after Off");
    gateway.shutdown().await;
}

#[tokio::test]
async fn another_admin_stops_an_agent_whose_owner_was_demoted_directly() {
    let home = Home::open();
    let owner = super::passkey_authority_with_name_role_credential(
        &home.data,
        Some("Owner"),
        crate::auth::RuntimePrincipalRole::Admin,
        "r11-plant-owner",
    );
    let other = super::passkey_authority_with_name_role_credential(
        &home.data,
        Some("Other"),
        crate::auth::RuntimePrincipalRole::Admin,
        "r11-plant-other",
    );
    let dir = home._temp.path().join("probe");
    let agent = create_owned_agent(&home.data, &owner, &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let context = passkey_context(&owner);
    let grant = super::super::gateway_home_token::issue_home_agent_launch_token_with_context(
        &home.data, &agent, HOST, &context,
    )
    .unwrap();
    let session =
        super::super::gateway_home_runtime::launch_runtime_agent(&home.data, &dir, &agent, &grant)
            .await
            .unwrap()
            .session_id;
    // `Home::open` gives the Home's own device owner record a live admin
    // passkey (the agent routes admit only a passkey person). That record is
    // stored first, so the direct demote would pick it as the other admin.
    // Here it is a guest, as on main where it had no passkey: `other` is the
    // one remaining admin, and the stop row must name `other`. It goes
    // through the same stop wrapper as every demote; the Home's record owns
    // no agent, so no stop runs for it.
    let home_record = crate::agents::demote_passkey_and_stop_owner(
        &home.data,
        &home.proof,
        crate::auth::now_ts(),
    )
    .unwrap();
    assert_eq!(home_record.role, crate::auth::RuntimePrincipalRole::Guest);
    assert_eq!(
        crate::agent_record_audit::another_live_admin(&home.data, &owner.principal_id)
            .map(|admin| admin.principal_id),
        Some(other.principal_id.clone()),
        "`other` is the one admin left to sign the stop"
    );
    let demoted = crate::agents::demote_passkey_and_stop_owner(
        &home.data,
        &owner.proof_binding_id,
        crate::auth::now_ts(),
    )
    .unwrap();
    assert_eq!(demoted.role, crate::auth::RuntimePrincipalRole::Guest);
    let mut stopped = false;
    for _ in 0..50 {
        if !capsule_live(&gateway.agent_url, &gateway.secret, &session).await {
            stopped = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(stopped, "a direct demote stops the guest");
    let mut signed = false;
    for _ in 0..50 {
        let present = crate::auth::load_auth_state(&home.data)
            .unwrap()
            .audit
            .into_iter()
            .any(|event| event.event_type == "agent.stopped");
        if present {
            signed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(signed, "a direct demote signs agent.stopped");
    let (signer, cause, capsule) = stop_cause(&home.data, &agent, "agent.stopped");
    assert_eq!(signer, other.principal_id);
    assert_eq!(cause, "owner demoted");
    assert_eq!(capsule, HOST);
    let (guest, guest_body) = post_json(
        &gateway.addr,
        &owner.system_token,
        "/api/apps/system/agents/stop",
        &json!({ "agent_id": agent }).to_string(),
    )
    .await;
    assert_eq!(guest, 403, "{guest_body}");
    gateway.shutdown().await;
}

#[tokio::test]
async fn the_last_passkey_revocation_stops_the_agent_and_one_of_two_does_not() {
    let home = Home::open();
    let owner = super::passkey_authority_with_name_role_credential(
        &home.data,
        Some("Owner"),
        crate::auth::RuntimePrincipalRole::Admin,
        "r11-revoke-owner",
    );
    let other = super::passkey_authority_with_name_role_credential(
        &home.data,
        Some("Other"),
        crate::auth::RuntimePrincipalRole::Admin,
        "r11-revoke-other",
    );
    let dir = home._temp.path().join("probe");
    let agent = create_owned_agent(&home.data, &owner, &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let context = passkey_context(&owner);
    let grant = super::super::gateway_home_token::issue_home_agent_launch_token_with_context(
        &home.data, &agent, HOST, &context,
    )
    .unwrap();
    let session =
        super::super::gateway_home_runtime::launch_runtime_agent(&home.data, &dir, &agent, &grant)
            .await
            .unwrap()
            .session_id;
    super::add_second_active_passkey(
        &home.data,
        &owner.principal_id,
        crate::auth::RuntimePrincipalRole::Admin,
    );
    let second = crate::auth::load_auth_state(&home.data)
        .unwrap()
        .principals
        .into_iter()
        .find(|record| {
            record.principal_id == owner.principal_id
                && record.proof_binding_id != owner.proof_binding_id
        })
        .unwrap();
    let (kept, kept_body) = home_http(
        &gateway.addr,
        &other.system_token,
        reqwest::Method::POST,
        &format!("/api/auth/passkeys/{}/revoke", second.proof_binding_id),
    )
    .await;
    assert_eq!(kept, 200, "{kept_body}");
    assert!(capsule_live(&gateway.agent_url, &gateway.secret, &session).await);
    assert!(crate::agents::owner_is_admin_now(&home.data, &owner.principal_id).unwrap());
    let now = crate::auth::now_ts();
    let plan = super::super::gateway_inspect_actions::submit_pending_agent_plan(
        &home.data,
        &owner.principal_id,
        &agent,
        HOST,
        &session,
        &step_plan(),
        now,
    )
    .unwrap();
    let plan_id = plan["request_id"].as_str().unwrap();
    let (status, body) = remove_account(
        &gateway.addr,
        &home.data,
        &other.system_token,
        &owner.proof_binding_id,
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert!(!capsule_live(&gateway.agent_url, &gateway.secret, &session).await);
    assert!(!crate::agents::owner_is_admin_now(&home.data, &owner.principal_id).unwrap());
    let stored = plan_file(&home.data, plan_id);
    assert_eq!(stored["status"], "passkey revoked", "{stored}");
    let (signer, cause, capsule) = stop_cause(&home.data, &agent, "agent.stopped");
    assert_eq!(signer, other.principal_id);
    assert_eq!(cause, "passkey revoked");
    assert_eq!(capsule, HOST);
    gateway.shutdown().await;
}

/// From the failed owner-role read on, neither the sign-in file nor the agent
/// file can be read.
fn lose_both_files(data: &Path) {
    for path in [
        crate::auth::auth_state_path(data).unwrap(),
        crate::agents::agent_file_path(data).unwrap(),
    ] {
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
    }
    crate::auth::invalidate_verified_auth_state_cache_for_test(data);
}

fn restore_both_files(data: &Path) {
    for path in [
        crate::auth::auth_state_path(data).unwrap(),
        crate::agents::agent_file_path(data).unwrap(),
    ] {
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    crate::auth::invalidate_verified_auth_state_cache_for_test(data);
}

/// Two owners, each with one live agent. The revoke of `owner`'s passkey
/// fails its owner-role read on purpose, and `then` runs at that moment.
async fn revoke_with_failed_admin_read(
    then: Option<fn(&Path)>,
) -> (Home, Gateway, Vec<String>, u16, String) {
    let home = Home::open();
    let owner = super::passkey_authority_with_name_role_credential(
        &home.data,
        Some("Owner"),
        crate::auth::RuntimePrincipalRole::Admin,
        "r13-unread-owner",
    );
    let other = super::passkey_authority_with_name_role_credential(
        &home.data,
        Some("Other"),
        crate::auth::RuntimePrincipalRole::Admin,
        "r13-unread-other",
    );
    let dir = home._temp.path().join("probe");
    let cid = sign_probe(&dir);
    let agent = create_owned_agent(&home.data, &owner, &cid);
    let kept = create_owned_agent(&home.data, &other, &cid);
    let gateway = Gateway::start(&home.data).await;
    let mut sessions = Vec::new();
    for (id, auth) in [(&agent, &owner), (&kept, &other)] {
        let grant = super::super::gateway_home_token::issue_home_agent_launch_token_with_context(
            &home.data,
            id,
            HOST,
            &passkey_context(auth),
        )
        .unwrap();
        let launched =
            super::super::gateway_home_runtime::launch_runtime_agent(&home.data, &dir, id, &grant)
                .await
                .unwrap();
        sessions.push(launched.session_id);
    }
    // Detached launch returns before the guest's first capability request. Park
    // both guests before the failed read can make their agent records unreadable.
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).expect("plane");
    let (store, _, _) = runtime.instance_authority_plane().expect("authority plane");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let mut waiting = Vec::new();
        for session in &sessions {
            if store.list_session_pending(session).await.is_empty() {
                waiting.push(session);
            }
        }
        if waiting.is_empty() {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "agent sessions did not park a pending capability request within 30 seconds: {waiting:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // The owner's only passkey goes by account removal; its approval is
    // issued before the owner-role read is armed to fail.
    let removal = account_removal(&home.data, &other.system_token, &owner.proof_binding_id);
    crate::agents::fail_owner_admin_read(&home.data);
    if let Some(then) = then {
        crate::agents::tests::after_failed_owner_admin_read(&home.data, then);
    }
    let (status, _, body) = post_account_removal(
        &gateway.addr,
        &other.system_token,
        &owner.proof_binding_id,
        removal,
    )
    .await;
    (home, gateway, sessions, status, body)
}

/// The revoke's owner-role read fails, and from then on neither the sign-in
/// file nor the agent file can be read, so no owner can be looked up. The
/// revoke answers with an error and fails closed for the whole Home: every
/// live agent stops, the other owner's too. Each stop's owed row survives
/// both files being out: once they read again, the signed `agent.stopped`
/// row follows for every stopped session.
#[tokio::test]
async fn a_revoke_whose_files_cannot_be_read_stops_every_agent_and_signs_each_stop_later() {
    let (home, gateway, sessions, status, body) =
        revoke_with_failed_admin_read(Some(lose_both_files)).await;
    restore_both_files(&home.data);
    assert_ne!(status, 200, "{body}");
    for session in &sessions {
        assert!(
            !capsule_live(&gateway.agent_url, &gateway.secret, session).await,
            "live agent session {session} kept running with no owner to look up"
        );
    }
    super::super::gateway_agents::confirm_stopping_rows(&home.data)
        .await
        .expect("the owed stops were signed");
    let audit = crate::auth::load_auth_state(&home.data).unwrap().audit;
    for session in &sessions {
        assert!(
            audit.iter().any(|event| event.event_type == "agent.stopped"
                && event.result == "ok"
                && event.session_id.as_deref() == Some(session.as_str())),
            "no signed agent.stopped row for session {session}: the owed stop was lost"
        );
    }
    assert!(crate::agents::owed_stop_rows(&home.data).is_empty());
    gateway.shutdown().await;
}

/// From the failed owner-role read on, the agent file cannot be read. The
/// sign-in file still reads. The stop then crashes before it signs, so only
/// an owed row can bring the signed stop later.
fn lose_agent_file(data: &Path) {
    let path = crate::agents::agent_file_path(data).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
    super::seams::arm_grant_kind(data, "after-stop");
}

/// The revoke's owner-role read fails, and from then on only the agent file
/// cannot be read. No owner can be looked up, so every live agent stops, and
/// the stop crashes before it signs. Each stop's owed row is kept aside while
/// the agent file is out: once it reads again, the signed `agent.stopped` row
/// follows for every stopped session.
#[tokio::test]
async fn a_revoke_whose_agent_file_cannot_be_read_keeps_each_owed_stop_and_signs_it_later() {
    let (home, gateway, sessions, status, body) =
        revoke_with_failed_admin_read(Some(lose_agent_file)).await;
    let path = crate::agents::agent_file_path(&home.data).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_ne!(status, 200, "{body}");
    for session in &sessions {
        assert!(
            !capsule_live(&gateway.agent_url, &gateway.secret, session).await,
            "live agent session {session} kept running with no owner to look up"
        );
    }
    super::super::gateway_agents::confirm_stopping_rows(&home.data)
        .await
        .expect("the owed stops were signed");
    let audit = crate::auth::load_auth_state(&home.data).unwrap().audit;
    for session in &sessions {
        assert!(
            audit.iter().any(|event| event.event_type == "agent.stopped"
                && event.result == "ok"
                && event.session_id.as_deref() == Some(session.as_str())),
            "no signed agent.stopped row for session {session}: the owed stop was lost"
        );
    }
    assert!(crate::agents::owed_stop_rows(&home.data).is_empty());
    gateway.shutdown().await;
}

/// The revoke's owner-role read fails, but both files still read. The owner
/// is looked up as before: the revoke answers with an error, the revoked
/// owner's agent stops, and another owner's agent stays live.
#[tokio::test]
async fn a_revoke_whose_admin_read_fails_with_readable_files_stops_only_the_owners_agent() {
    let (_home, gateway, sessions, status, body) = revoke_with_failed_admin_read(None).await;
    assert_ne!(status, 200, "{body}");
    assert!(
        !capsule_live(&gateway.agent_url, &gateway.secret, &sessions[0]).await,
        "the revoked owner's agent kept running"
    );
    assert!(
        capsule_live(&gateway.agent_url, &gateway.secret, &sessions[1]).await,
        "another owner's agent was stopped"
    );
    gateway.shutdown().await;
}

/// No Runtime is watched here and no coordinates name one, so the revoked
/// owner's agent cannot be running. The stop writes no stop-requested row.
#[tokio::test]
async fn a_revoke_with_no_runtime_anywhere_writes_no_stop_request() {
    let home = Home::open();
    let owner = super::passkey_authority_with_name_role_credential(
        &home.data,
        Some("Owner"),
        crate::auth::RuntimePrincipalRole::Admin,
        "r13-idle-owner",
    );
    let other = super::passkey_authority_with_name_role_credential(
        &home.data,
        Some("Other"),
        crate::auth::RuntimePrincipalRole::Admin,
        "r13-idle-other",
    );
    let dir = home._temp.path().join("probe");
    let agent = create_owned_agent(&home.data, &owner, &sign_probe(&dir));
    assert!(crate::api::agent_plane::watched_runtimes(&home.data).is_empty());
    assert!(crate::api::agent_plane::live_coords(&home.data)
        .await
        .is_none());
    let signer = crate::auth::stored_principal_record(&home.data, &other.principal_id)
        .unwrap()
        .unwrap();
    let root =
        crate::auth::ResolvedPrincipalRoot::resolve(&home.data, &home.data, &signer.principal_id)
            .unwrap();
    let context = super::super::gateway_home_token::agent_stop_signer_context(
        root,
        &signer.principal_id,
        Some(signer.proof_binding_id.clone()),
        "revoke",
    );
    crate::api::gateway::stop_agents_after_admin_lost(
        &home.data,
        &context,
        &signer,
        &owner.principal_id,
        "passkey revoked",
    )
    .await
    .expect("the revoke stop finished");
    let requested = crate::auth::load_auth_state(&home.data)
        .unwrap()
        .audit
        .into_iter()
        .filter(|event| {
            event.event_type == "agent.stop.requested"
                && event.capsule_id.as_deref() == Some(agent.as_str())
        })
        .count();
    assert_eq!(requested, 0, "an idle agent got a stop-requested row");
}

async fn http_deny(addr: &str, token: &str, request_id: &str) -> (u16, String) {
    let response = reqwest::Client::new()
        .post(format!("http://{addr}/api/apps/inbox/actions"))
        .header("host", addr)
        .header("origin", "null")
        .header("x-elastos-home-token", token)
        .header("content-type", "application/json")
        .body(
            json!({
                "action_id": format!("capability-deny-request:agent:{request_id}"),
            })
            .to_string(),
        )
        .send()
        .await
        .unwrap();
    let status = response.status().as_u16();
    (status, response.text().await.unwrap())
}

#[tokio::test]
async fn an_audit_failure_on_a_sent_grant_names_the_next_start() {
    let home = Home::open();
    let agent = home.create_agent("Notes", "bafkreiauditsent");
    let gateway = Gateway::start(&home.data).await;
    let request_id = plant_pending(&home, "capsule:audit-sent", &agent).await;
    let token = inbox_token(&home.data, &home.owner, &home.proof);
    super::seams::arm_grant_kind(&home.data, "sent");
    let (status, body) = http_approve(&gateway.addr, &token, &request_id).await;
    assert_ne!(status, 200, "{body}");
    assert_eq!(
        body,
        "Nothing ran. This approval is settled the next time Home starts."
    );
    assert!(!body.contains(&home.data.display().to_string()), "{body}");
    let kinds: Vec<_> = grant_events(&home.data, &request_id)
        .into_iter()
        .map(|event| event.event_type)
        .collect();
    assert!(
        kinds.iter().any(|kind| kind == "agent.grant.approved"),
        "{kinds:?}"
    );
    assert!(
        !kinds.iter().any(|kind| kind == "agent.grant.sent"),
        "{kinds:?}"
    );
    gateway.shutdown().await;
}

#[tokio::test]
async fn an_audit_failure_on_a_denied_ask_names_the_retry() {
    let home = Home::open();
    let agent = home.create_agent("Notes", "bafkreiauditdeny");
    let gateway = Gateway::start(&home.data).await;
    let request_id = plant_pending(&home, "capsule:audit-deny", &agent).await;
    let token = inbox_token(&home.data, &home.owner, &home.proof);
    super::seams::arm_grant_fault(&home.data, false);
    let (status, body) = http_deny(&gateway.addr, &token, &request_id).await;
    assert_ne!(status, 200, "{body}");
    assert_eq!(body, "Nothing ran. Deny this ask again.");
    assert!(!body.contains(&home.data.display().to_string()), "{body}");
    gateway.shutdown().await;
}

fn live_home() -> (Home, PathBuf) {
    let home = Home::open();
    let dir = home._temp.path().join("probe");
    (home, dir)
}

#[tokio::test]
async fn a_failed_stop_row_on_disable_is_the_answer() {
    let (home, dir) = live_home();
    let agent = home.create_agent("Live", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let _session = home.launch(&agent, &dir).await;
    super::super::gateway_agents::fail_next_agent_audit(&home.data);
    let (status, body) = post_json(
        &gateway.addr,
        &system_token(&home),
        "/api/apps/system/agents/disable",
        "{}",
    )
    .await;
    assert_ne!(status, 200, "{body}");
    assert!(
        body.contains("the signed stop row was not recorded"),
        "{body}"
    );
    assert!(!body.contains(&home.data.display().to_string()), "{body}");
    gateway.shutdown().await;
}

#[tokio::test]
async fn a_failed_stop_row_on_retire_is_the_answer() {
    let (home, dir) = live_home();
    let agent = home.create_agent("Live", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let _session = home.launch(&agent, &dir).await;
    super::super::gateway_agents::fail_next_agent_audit(&home.data);
    let (status, body) = post_json(
        &gateway.addr,
        &system_token(&home),
        "/api/apps/system/agents/retire",
        &json!({ "agent_id": agent }).to_string(),
    )
    .await;
    assert_ne!(status, 200, "{body}");
    assert!(
        body.contains("the signed stop row was not recorded"),
        "{body}"
    );
    assert!(!body.contains(&home.data.display().to_string()), "{body}");
    gateway.shutdown().await;
}

#[tokio::test]
async fn a_failed_stop_row_on_activate_false_is_the_answer() {
    let (home, dir) = live_home();
    let agent = home.create_agent("Live", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let session = home.launch(&agent, &dir).await;
    let mut up = false;
    for _ in 0..50 {
        if capsule_live(&gateway.agent_url, &gateway.secret, &session).await {
            up = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(up, "guest is up before activate");
    super::super::gateway_agents::fail_next_agent_audit(&home.data);
    let (status, body) = post_json(
        &gateway.addr,
        &system_token(&home),
        "/api/apps/system/agents/activate",
        &json!({ "agent_id": agent, "active": false }).to_string(),
    )
    .await;
    assert_ne!(status, 200, "{body}");
    assert!(
        body.contains("the signed stop row was not recorded"),
        "{body}"
    );
    assert!(!body.contains(&home.data.display().to_string()), "{body}");
    gateway.shutdown().await;
}

#[tokio::test]
async fn a_failed_plan_close_on_disable_is_the_answer() {
    let (home, dir) = live_home();
    let agent = home.create_agent("Live", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    super::super::gateway_inspect_actions::submit_pending_agent_plan(
        &home.data,
        &home.owner,
        &agent,
        HOST,
        "session:plan-close",
        &step_plan(),
        crate::auth::now_ts(),
    )
    .unwrap();
    super::seams::arm_grant_fault(&home.data, false);
    let (status, body) = post_json(
        &gateway.addr,
        &system_token(&home),
        "/api/apps/system/agents/disable",
        "{}",
    )
    .await;
    assert_ne!(status, 200, "{body}");
    assert!(
        body.contains("the signed plan close was not recorded"),
        "{body}"
    );
    assert!(!body.contains(&home.data.display().to_string()), "{body}");
    gateway.shutdown().await;
}

#[tokio::test]
async fn shutdown_signs_stopping_for_an_ended_session_with_an_inflight_effect() {
    let (home, dir) = live_home();
    let agent = home.create_agent("Live", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let session = home.launch(&agent, &dir).await;
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).expect("plane");
    runtime.bind_plan_instance(&session, &agent);
    let book = runtime.plan_book();
    let _guard =
        crate::runtime::Runtime::try_enter_plan_effect(&book, &session, &agent, "hold-the-effect")
            .expect("the effect is in flight");
    runtime.end_planted_session_for_test(&session).await;
    let (status, body) = post_json(
        &gateway.addr,
        &system_token(&home),
        "/api/apps/system/agents/disable",
        "{}",
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let row = crate::auth::load_auth_state(&home.data)
        .unwrap()
        .audit
        .into_iter()
        .find(|event| {
            event.event_type == "agent.stopped"
                && event.session_id.as_deref() == Some(session.as_str())
        })
        .expect("stopping row");
    assert_eq!(row.result, "stopping");
    assert_eq!(row.capsule_id.as_deref(), Some(HOST));
    gateway.shutdown().await;
}

#[tokio::test]
async fn retire_of_an_idle_agent_succeeds_while_the_plane_is_down() {
    let (home, dir) = live_home();
    let agent = home.create_agent("Idle", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    stop_plane(&home.data).await;
    assert!(crate::api::agent_plane::plane_runtime(&home.data).is_none());
    std::fs::write(
        crate::runtime_control::home_runtime_coord_path(&home.data),
        br#"{"api_url":"http://127.0.0.1:9","attach_secret":"not-the-agent-plane"}"#,
    )
    .unwrap();
    let error =
        match super::super::gateway_home_runtime::stop_runtime_agent(&home.data, &agent).await {
            Err(error) => error,
            Ok(_) => panic!("a down plane still stopped the agent"),
        };
    assert_eq!(error.to_string(), "agent runtime is not running");
    let (status, body) = post_json(
        &gateway.addr,
        &system_token(&home),
        "/api/apps/system/agents/retire",
        &json!({ "agent_id": agent }).to_string(),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let record = crate::auth::stored_principal_record(&home.data, &agent)
        .unwrap()
        .unwrap();
    assert!(record.retired_at.is_some(), "{record:?}");
    gateway.shutdown().await;
}

#[tokio::test]
async fn retire_does_not_report_retired_when_the_listener_ended_with_a_live_guest() {
    let (home, dir) = live_home();
    let agent = home.create_agent("Live", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let session = home.launch(&agent, &dir).await;
    let mut up = false;
    for _ in 0..50 {
        if capsule_live(&gateway.agent_url, &gateway.secret, &session).await {
            up = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(up, "guest is up before the listener ends");
    assert!(crate::api::agent_plane::end_live_listener_for_test(
        &home.data
    ));
    port_closed(&gateway.agent_url).await;
    assert!(crate::api::agent_plane::task_fault(&home.data).is_none());
    assert!(crate::api::agent_plane::plane_runtime(&home.data).is_some());
    let (status, body) = post_json(
        &gateway.addr,
        &system_token(&home),
        "/api/apps/system/agents/retire",
        &json!({ "agent_id": agent }).to_string(),
    )
    .await;
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).expect("runtime still held");
    let still = runtime.live_sessions_for_agent(&agent).await;
    let inflight = runtime.inflight_plan_sessions(&agent);
    let record = crate::auth::stored_principal_record(&home.data, &agent)
        .unwrap()
        .unwrap();
    if still.is_empty() && inflight.is_empty() {
        assert_eq!(status, 200, "{body}");
        assert!(record.retired_at.is_some(), "{record:?}");
        let signed: Vec<_> = stopped_rows(&home.data)
            .into_iter()
            .filter(|row| row.session_id.as_deref() == Some(session.as_str()))
            .collect();
        assert_eq!(signed.len(), 1, "{signed:?}");
        assert_eq!(signed[0].result, "ok", "{signed:?}");
    } else {
        assert_ne!(
            status, 200,
            "retired while the guest is still active: {body}"
        );
        assert!(record.retired_at.is_none(), "{record:?}");
        assert!(body.contains("wait"), "{body}");
    }
    gateway.shutdown().await;
}

#[tokio::test]
async fn stop_of_one_agent_leaves_the_other_when_the_listener_is_gone() {
    let (home, dir) = live_home();
    let cid = sign_probe(&dir);
    let agent_a = home.create_agent("A", &cid);
    let agent_b = home.create_agent("B", &cid);
    let gateway = Gateway::start(&home.data).await;
    let session_a = home.launch(&agent_a, &dir).await;
    let session_b = home.launch(&agent_b, &dir).await;
    for session in [&session_a, &session_b] {
        let mut up = false;
        for _ in 0..50 {
            if capsule_live(&gateway.agent_url, &gateway.secret, session).await {
                up = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(up, "{session} was not up");
    }
    assert!(crate::api::agent_plane::end_live_listener_for_test(
        &home.data
    ));
    port_closed(&gateway.agent_url).await;
    let (status, body) = post_json(
        &gateway.addr,
        &system_token(&home),
        "/api/apps/system/agents/stop",
        &json!({ "agent_id": agent_a }).to_string(),
    )
    .await;
    assert!(status == 200 || status == 202, "{status} {body}");
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).expect("runtime");
    let b_live = runtime.live_sessions_for_agent(&agent_b).await;
    assert!(
        b_live.iter().any(|id| id == &session_b),
        "stopping A ended B: {b_live:?} {body}"
    );
    let b_row = runtime.get_capsule(&session_b).await.expect("B's row");
    assert!(b_row.ended_at.is_none(), "B ended: {b_row:?}");
    let signed: Vec<_> = stopped_rows(&home.data)
        .into_iter()
        .filter(|row| row.reason.contains(&agent_a))
        .collect();
    assert_eq!(signed.len(), 1, "{signed:?}");
    assert!(
        signed[0].result == "ok" || signed[0].result == "stopping",
        "{signed:?}"
    );
    assert!(
        stopped_rows(&home.data)
            .iter()
            .all(|row| !row.reason.contains(&agent_b)),
        "B was signed"
    );
    gateway.shutdown().await;
}

/// Listener gone, Stop agent A. The answer and the signed row are the settle
/// stop: the waiting ask is denied, the unknown step is named, and B stays up.
#[tokio::test]
async fn listener_gone_stop_of_agent_a_is_the_settled_stop() {
    let (home, dir) = live_home();
    let cid = sign_probe(&dir);
    let agent_a = home.create_agent("A", &cid);
    let agent_b = home.create_agent("B", &cid);
    let gateway = Gateway::start(&home.data).await;
    let session_a = home.launch(&agent_a, &dir).await;
    let session_b = home.launch(&agent_b, &dir).await;
    let ask = plant_pending(&home, &session_a, &agent_a).await;
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).expect("runtime");
    runtime.remember_unknown_for_test(&session_a, &agent_a, "step-unknown-a");
    assert!(crate::api::agent_plane::end_live_listener_for_test(
        &home.data
    ));
    port_closed(&gateway.agent_url).await;
    let (status, body) = post_json(
        &gateway.addr,
        &system_token(&home),
        "/api/apps/system/agents/stop",
        &json!({ "agent_id": agent_a }).to_string(),
    )
    .await;
    assert!(status == 200 || status == 202, "{status} {body}");
    let reply: Value = serde_json::from_str(&body).unwrap();
    let named = reply["unknown"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|step| step["request_id"] == "step-unknown-a" && step["session_id"] == session_a);
    assert!(named, "the unknown step was dropped: {body}");
    let in_stopped = reply["stopped"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|row| row["session_id"] == session_a);
    let in_stopping = reply["stopping"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|row| row["session_id"] == session_a);
    assert!(
        in_stopped || in_stopping,
        "stop did not report A's session: {body}"
    );
    let (store, _, _) = runtime.instance_authority_plane().unwrap();
    let request = store.get_request(&ask).await.unwrap();
    let elastos_runtime::capability::RequestStatus::Denied { reason, .. } = &request.status else {
        panic!("the waiting ask stayed open: {:?}", request.status);
    };
    assert!(
        reason.contains(&agent_a),
        "the denial did not name the agent: {reason}"
    );
    let b_live = runtime.live_sessions_for_agent(&agent_b).await;
    assert!(
        b_live.iter().any(|id| id == &session_b),
        "stopping A ended B: {b_live:?}"
    );
    let signed: Vec<_> = stopped_rows(&home.data)
        .into_iter()
        .filter(|row| row.session_id.as_deref() == Some(session_a.as_str()))
        .collect();
    assert_eq!(signed.len(), 1, "{signed:?}");
    let expected = if in_stopping { "stopping" } else { "ok" };
    assert_eq!(signed[0].result, expected, "{signed:?}");
    gateway.shutdown().await;
}

/// A failed settle is an error and a `failed` row. It is not signed as stopping.
#[tokio::test]
async fn listener_gone_stop_reports_a_failed_stop() {
    failed_stop_denies_ask(false).await;
}

/// Coordinates for a different HTTP server cannot take ownership of Stop.
#[tokio::test]
async fn listener_gone_stop_reports_a_failed_stop_with_reused_port() {
    failed_stop_denies_ask(true).await;
}

async fn failed_stop_denies_ask(reuse_port: bool) {
    let (home, dir) = live_home();
    let agent = home.create_agent("Fail", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).expect("runtime");
    let session = "session-stop-fails";
    let manifest: elastos_common::CapsuleManifest = serde_json::from_str(
        &crate::runtime::tests::component_manifest_json("listener-stop"),
    )
    .unwrap();
    let mut guest = planted_capsule(session, &agent, false);
    guest.handle = Some(elastos_compute::CapsuleHandle {
        id: elastos_common::CapsuleId(session.to_string()),
        manifest,
        args: Vec::new(),
    });
    runtime.register_capsule(guest).await;
    let ask = plant_pending(&home, session, &agent).await;
    runtime.arm_failing_capsule_stop(session);
    assert!(crate::api::agent_plane::end_live_listener_and_wait_for_test(&home.data).await);
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let replacement = if reuse_port {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let path = crate::api::agent_plane::coords_path(&home.data);
        let mut coords: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        coords["api_url"] = json!(format!("http://{}", listener.local_addr().unwrap()));
        std::fs::write(&path, serde_json::to_vec(&coords).unwrap()).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let counted = hits.clone();
        let app = axum::Router::new().fallback(move |request: axum::extract::Request| {
            let counted = counted.clone();
            async move {
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                match request.uri().path() {
                    "/api/auth/attach" => axum::Json(json!({ "token": "fake" })),
                    "/api/capsules/stop-agent" => axum::Json(json!({ "stopped": [] })),
                    _ => axum::Json(json!({ "status": "ok" })),
                }
            }
        });
        let (close, closed) = oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = closed.await;
                })
                .await
                .unwrap();
        });
        Some((close, server))
    } else {
        None
    };
    let (status, body) = post_json(
        &gateway.addr,
        &system_token(&home),
        "/api/apps/system/agents/stop",
        &json!({ "agent_id": agent }).to_string(),
    )
    .await;
    assert_eq!(status, 500, "{body}");
    assert!(
        !body.contains("so it was stopped"),
        "a failed stop was reported as stopped: {body}"
    );
    let still = runtime.get_capsule(session).await.expect("guest");
    assert!(still.ended_at.is_none(), "the failed stop ended the guest");
    let (store, _, _) = runtime.instance_authority_plane().unwrap();
    assert!(
        store.get_request(&ask).await.unwrap().is_denied(),
        "the waiting ask stayed open"
    );
    assert!(body.contains("provider stop failed"), "{body}");
    let failed: Vec<_> = stopped_rows(&home.data)
        .into_iter()
        .filter(|row| row.result == "failed" && row.reason.contains(&agent))
        .collect();
    assert_eq!(failed.len(), 1, "{failed:?}");
    if let Some((close, server)) = replacement {
        let _ = close.send(());
        server.await.unwrap();
    }
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0);
    gateway.shutdown().await;
}

/// An error before the plane Stop still closes the owner's waiting ask.
#[tokio::test]
async fn stop_task_fault_denies_the_waiting_ask() {
    let (home, dir) = live_home();
    let agent = home.create_agent("Fault", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).expect("runtime");
    let session = "session-stop-task-fault";
    runtime
        .register_capsule(planted_capsule(session, &agent, false))
        .await;
    let ask = plant_pending(&home, session, &agent).await;
    crate::api::agent_plane::arm_task_fault(&home.data, "the plane did not stop the agent");
    let (status, body) = post_json(
        &gateway.addr,
        &system_token(&home),
        "/api/apps/system/agents/stop",
        &json!({ "agent_id": agent }).to_string(),
    )
    .await;
    crate::api::agent_plane::clear_task_fault(&home.data);
    assert_eq!(status, 500, "{body}");
    assert!(body.contains("the plane did not stop the agent"), "{body}");
    let (store, _, _) = runtime.instance_authority_plane().unwrap();
    assert!(
        store.get_request(&ask).await.unwrap().is_denied(),
        "the waiting ask stayed open"
    );
    gateway.shutdown().await;
}

/// The cause on a dead-listener stop is the reason the ask is denied.
#[tokio::test]
async fn listener_gone_stop_denies_the_ask_with_the_cause() {
    let (home, dir) = live_home();
    let agent = home.create_agent("Cause", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).expect("runtime");
    let session = "session-cause";
    runtime
        .register_capsule(planted_capsule(session, &agent, false))
        .await;
    let ask = plant_pending(&home, session, &agent).await;
    assert!(crate::api::agent_plane::end_live_listener_for_test(
        &home.data
    ));
    port_closed(&gateway.agent_url).await;
    super::super::gateway_home_runtime::stop_runtime_agent_for_cause(
        &home.data,
        &agent,
        "owner demoted",
    )
    .await
    .expect("the settle stop");
    let (store, _, _) = runtime.instance_authority_plane().unwrap();
    let request = store.get_request(&ask).await.unwrap();
    let elastos_runtime::capability::RequestStatus::Denied { reason, .. } = &request.status else {
        panic!("the waiting ask stayed open: {:?}", request.status);
    };
    assert!(
        reason.contains("owner demoted") && reason.contains(&agent),
        "the cause was dropped: {reason}"
    );
    gateway.shutdown().await;
}

#[tokio::test]
async fn stop_refuses_an_invalid_agent_id_before_a_denial_row() {
    let (home, _dir) = live_home();
    let gateway = Gateway::start(&home.data).await;
    let before = crate::auth::load_auth_state(&home.data)
        .unwrap()
        .audit
        .len();
    let ids = [
        format!("agent:v2:{}", "a".repeat(4_096)),
        "agent:v2:ABCDEF0123456789ABCDEF0123456789".to_string(),
        "agent:v2:abc".to_string(),
        format!("agent:v2:{}", "\u{0001}".repeat(32)),
    ];
    for agent_id in &ids {
        let (status, body) = post_json(
            &gateway.addr,
            &system_token(&home),
            "/api/apps/system/agents/stop",
            &json!({ "agent_id": agent_id }).to_string(),
        )
        .await;
        assert_eq!(status, 409, "{body}");
        assert!(body.contains("invalid agent id"), "{body}");
        assert!(!body.contains(agent_id), "{body}");
    }
    let state = crate::auth::load_auth_state(&home.data).unwrap();
    assert_eq!(
        state.audit.len(),
        before,
        "a denial row was recorded for an invalid agent id"
    );
    let stored = std::fs::read(crate::auth::auth_state_path(&home.data).unwrap()).unwrap();
    let stored = String::from_utf8_lossy(&stored);
    for agent_id in &ids {
        assert!(
            !stored.contains(agent_id),
            "the invalid agent id was written into auth state"
        );
    }
    gateway.shutdown().await;
}

#[tokio::test]
async fn a_guest_malformed_stop_is_forbidden_and_names_no_id() {
    let (home, _dir) = live_home();
    let gateway = Gateway::start(&home.data).await;
    let guest = super::passkey_authority_with_name_role_credential(
        &home.data,
        Some("Guest"),
        crate::auth::RuntimePrincipalRole::Guest,
        "r26-stop-guest",
    );
    let ids = [
        "agent-host".to_string(),
        format!("agent:v2:{}", "a".repeat(4_096)),
    ];
    for agent_id in &ids {
        let (status, body) = post_json(
            &gateway.addr,
            &guest.system_token,
            "/api/apps/system/agents/stop",
            &json!({ "agent_id": agent_id }).to_string(),
        )
        .await;
        assert_eq!(status, 403, "{body}");
        assert!(body.contains("admin passkey required"), "{body}");
        assert!(!body.contains("invalid agent id"), "{body}");
        assert!(!body.contains(agent_id), "{body}");
    }
    let state = crate::auth::load_auth_state(&home.data).unwrap();
    let denials: Vec<_> = state
        .audit
        .iter()
        .filter(|event| {
            event.event_type == "agent.stop.denied"
                && event.principal_id.as_deref() == Some(guest.principal_id.as_str())
        })
        .collect();
    assert_eq!(denials.len(), ids.len(), "{denials:?}");
    for denial in denials {
        let reason: Value = serde_json::from_str(&denial.reason).unwrap();
        assert_eq!(reason["agent_id"], "");
        assert!(denial
            .signature
            .as_deref()
            .is_some_and(|sig| !sig.is_empty()));
    }
    let stored = std::fs::read(crate::auth::auth_state_path(&home.data).unwrap()).unwrap();
    let stored = String::from_utf8_lossy(&stored);
    for agent_id in &ids {
        assert!(
            !stored.contains(agent_id),
            "the malformed agent id was written into auth state"
        );
    }
    gateway.shutdown().await;
}

fn planted_capsule(id: &str, agent: &str, ended: bool) -> crate::runtime::RunningCapsuleInfo {
    crate::runtime::RunningCapsuleInfo {
        bundle_cid: None,
        id: id.to_string(),
        name: HOST.to_string(),
        status: if ended {
            crate::runtime::CAPSULE_STOPPED.to_string()
        } else {
            crate::runtime::CAPSULE_RUNNING.to_string()
        },
        capsule_type: elastos_common::CapsuleType::Wasm,
        handle: None,
        session_id: id.to_string(),
        principal: Some(agent.to_string()),
        cause: None,
        authority_settled: ended,
        wipe_failed: false,
        ended_at: ended.then(std::time::Instant::now),
    }
}

async fn retire_agent(gateway: &Gateway, home: &Home, agent: &str) -> (u16, String) {
    post_json(
        &gateway.addr,
        &system_token(home),
        "/api/apps/system/agents/retire",
        &json!({ "agent_id": agent }).to_string(),
    )
    .await
}

#[tokio::test]
async fn retire_waits_while_a_guest_is_still_stopping() {
    let (home, dir) = live_home();
    let agent = home.create_agent("Stopping", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).expect("runtime");
    let session = "session-still-stopping";
    runtime
        .register_capsule(planted_capsule(session, &agent, false))
        .await;
    runtime
        .insert_agent_session_for_test(crate::runtime::AgentSessionRecord {
            agent_id: agent.clone(),
            owner: home.owner.clone(),
            host_cid: REGISTRY_CID.to_string(),
            launch_id: "launch-still-stopping".to_string(),
            session_id: session.to_string(),
        })
        .await;
    runtime.plant_activation_stop_for_test(session);
    let _limit = runtime.limit_stop_wait_for_test(Duration::ZERO);
    assert!(crate::api::agent_plane::end_live_listener_for_test(
        &home.data
    ));
    port_closed(&gateway.agent_url).await;
    let (status, body) = retire_agent(&gateway, &home, &agent).await;
    assert_eq!(status, 409, "{body}");
    assert!(body.contains("stopping") && body.contains("wait"), "{body}");
    let record = crate::auth::stored_principal_record(&home.data, &agent)
        .unwrap()
        .unwrap();
    assert!(record.retired_at.is_none(), "{record:?}");
    let still = runtime.get_capsule(session).await.expect("guest");
    assert!(
        still.ended_at.is_none(),
        "the stopping guest was treated as ended"
    );
    runtime.end_planted_session_for_test(session).await;
    let (again, again_body) = retire_agent(&gateway, &home, &agent).await;
    assert_eq!(again, 200, "{again_body}");
    let retired = crate::auth::stored_principal_record(&home.data, &agent)
        .unwrap()
        .unwrap();
    assert!(retired.retired_at.is_some(), "{retired:?}");
    gateway.shutdown().await;
}

#[tokio::test]
async fn retire_waits_while_a_plan_effect_is_in_flight() {
    let (home, dir) = live_home();
    let agent = home.create_agent("Effect", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).expect("runtime");
    let session = "session-effect-inflight";
    runtime
        .register_capsule(planted_capsule(session, &agent, true))
        .await;
    runtime.bind_plan_instance(session, &agent);
    let guard = crate::runtime::Runtime::try_enter_plan_effect(
        &runtime.plan_book(),
        session,
        &agent,
        "effect-1",
    )
    .expect("effect");
    assert!(runtime.live_sessions_for_agent(&agent).await.is_empty());
    assert!(!runtime.inflight_plan_sessions(&agent).is_empty());
    assert!(crate::api::agent_plane::end_live_listener_for_test(
        &home.data
    ));
    port_closed(&gateway.agent_url).await;
    let (status, body) = retire_agent(&gateway, &home, &agent).await;
    assert_eq!(status, 409, "{body}");
    assert!(body.contains("stopping") && body.contains("wait"), "{body}");
    let record = crate::auth::stored_principal_record(&home.data, &agent)
        .unwrap()
        .unwrap();
    assert!(record.retired_at.is_none(), "{record:?}");
    guard.release();
    assert!(runtime.inflight_plan_sessions(&agent).is_empty());
    let (again, again_body) = retire_agent(&gateway, &home, &agent).await;
    assert_eq!(again, 200, "{again_body}");
    let retired = crate::auth::stored_principal_record(&home.data, &agent)
        .unwrap()
        .unwrap();
    assert!(retired.retired_at.is_some(), "{retired:?}");
    gateway.shutdown().await;
}

#[tokio::test]
async fn a_failed_role_read_does_not_stop_another_admins_agent() {
    let home = Home::open();
    let owner = super::passkey_authority_with_name_role_credential(
        &home.data,
        Some("Owner"),
        crate::auth::RuntimePrincipalRole::Admin,
        "r12-read-owner",
    );
    let other = super::passkey_authority_with_name_role_credential(
        &home.data,
        Some("Other"),
        crate::auth::RuntimePrincipalRole::Admin,
        "r12-read-other",
    );
    let dir = home._temp.path().join("probe");
    let agent = create_owned_agent(&home.data, &owner, &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let context = passkey_context(&owner);
    let grant = super::super::gateway_home_token::issue_home_agent_launch_token_with_context(
        &home.data, &agent, HOST, &context,
    )
    .unwrap();
    let session =
        super::super::gateway_home_runtime::launch_runtime_agent(&home.data, &dir, &agent, &grant)
            .await
            .unwrap()
            .session_id;
    crate::agents::fail_owner_admin_read(&home.data);
    let (status, body) = post_json(
        &gateway.addr,
        &other.system_token,
        "/api/apps/system/agents/stop",
        &json!({ "agent_id": agent }).to_string(),
    )
    .await;
    assert_ne!(status, 200, "{body}");
    assert!(
        body.contains("the owner's role could not be read"),
        "{body}"
    );
    assert!(!body.contains(&home.data.display().to_string()), "{body}");
    assert!(capsule_live(&gateway.agent_url, &gateway.secret, &session).await);
    let stopped = crate::auth::load_auth_state(&home.data)
        .unwrap()
        .audit
        .into_iter()
        .any(|event| event.event_type == "agent.stopped");
    assert!(!stopped, "a failed role read signed a stop");
    gateway.shutdown().await;
}

#[tokio::test]
async fn a_failed_demote_stop_is_signed_and_retried_at_the_next_start() {
    let home = Home::open();
    let owner = super::passkey_authority_with_name_role_credential(
        &home.data,
        Some("Owner"),
        crate::auth::RuntimePrincipalRole::Admin,
        "r12-stop-owner",
    );
    let other = super::passkey_authority_with_name_role_credential(
        &home.data,
        Some("Other"),
        crate::auth::RuntimePrincipalRole::Admin,
        "r12-stop-other",
    );
    let dir = home._temp.path().join("probe");
    let agent = create_owned_agent(&home.data, &owner, &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let context = passkey_context(&owner);
    let grant = super::super::gateway_home_token::issue_home_agent_launch_token_with_context(
        &home.data, &agent, HOST, &context,
    )
    .unwrap();
    let session =
        super::super::gateway_home_runtime::launch_runtime_agent(&home.data, &dir, &agent, &grant)
            .await
            .unwrap()
            .session_id;
    crate::api::agent_plane::arm_task_fault(&home.data, "the plane did not stop the agent");
    let (status, body) = home_http(
        &gateway.addr,
        &other.system_token,
        reqwest::Method::POST,
        &format!("/api/auth/passkeys/{}/demote-guest", owner.proof_binding_id),
    )
    .await;
    assert_ne!(status, 200, "{body}");
    assert!(body.contains("did not stop"), "{body}");
    assert!(!body.contains(&home.data.display().to_string()), "{body}");
    // The parked ask is denied in the same failure, and that denial ends this
    // probe. The signed failed row is what the next start retries.
    let (signer, cause, capsule) = stop_cause(&home.data, &agent, "agent.stopped");
    assert_eq!(signer, other.principal_id);
    assert_eq!(cause, "owner demoted");
    assert_eq!(capsule, HOST);
    let failed = crate::auth::load_auth_state(&home.data)
        .unwrap()
        .audit
        .into_iter()
        .find(|event| event.event_type == "agent.stopped")
        .unwrap();
    assert_eq!(failed.result, "failed");
    crate::api::agent_plane::clear_task_fault(&home.data);
    super::super::gateway_agents::confirm_stopping_rows(&home.data)
        .await
        .unwrap();
    assert!(!capsule_live(&gateway.agent_url, &gateway.secret, &session).await);
    let retried = crate::auth::load_auth_state(&home.data)
        .unwrap()
        .audit
        .into_iter()
        .rfind(|event| event.event_type == "agent.stopped")
        .unwrap();
    assert_ne!(retried.result, "failed");
    gateway.shutdown().await;
}

static ROW: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn audit_row(
    principal: &str,
    session: Option<&str>,
    event_type: &str,
    result: &str,
    reason: String,
) -> elastos_runtime::auth::RuntimeAuditEventV1 {
    elastos_runtime::auth::RuntimeAuditEventV1 {
        schema: elastos_runtime::auth::RuntimeAuditEventV1::SCHEMA.to_string(),
        event_id: format!(
            "audit:r16:{event_type}:{}",
            ROW.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ),
        event_type: event_type.to_string(),
        principal_id: Some(principal.to_string()),
        proof_binding_id: None,
        session_id: session.map(str::to_string),
        challenge_id: None,
        capsule_id: None,
        result: result.to_string(),
        reason,
        occurred_at: crate::auth::now_ts(),
        signer_did: None,
        signature: None,
    }
}

/// A failed demote stop and an open `stopping` row, then 600 unrelated audit
/// rows push both out of the sign-in file's 512-row list. The agent file still
/// owes them: the retry runs once and the stopping row settles once.
#[tokio::test]
async fn owed_stops_outlive_a_full_audit_list() {
    let home = Home::open();
    let (owner, other) = admins(&home, "ring-wrap");
    let dir = home._temp.path().join("probe");
    let agent = create_owned_agent(&home.data, &owner, &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let session = launch_owned(&home, &owner, &agent).await;
    crate::api::agent_plane::arm_task_fault(&home.data, "the plane did not stop the agent");
    let (status, body) = home_http(
        &gateway.addr,
        &other.system_token,
        reqwest::Method::POST,
        &format!("/api/auth/passkeys/{}/demote-guest", owner.proof_binding_id),
    )
    .await;
    assert_ne!(status, 200, "{body}");
    crate::api::agent_plane::clear_task_fault(&home.data);
    let reason = json!({ "agent_id": "agent-elsewhere" }).to_string();
    let stopping = audit_row(
        &owner.principal_id,
        Some("session-gone"),
        "agent.stopped",
        "stopping",
        reason,
    );
    crate::agent_record_audit::append_agent_row(&home.data, stopping).unwrap();
    for _ in 0..600 {
        let pad = audit_row(
            &owner.principal_id,
            None,
            "audit.pad",
            "ok",
            "pad".to_string(),
        );
        crate::auth::append_audit_event(&home.data, pad).unwrap();
    }
    assert!(
        stopped_rows(&home.data).is_empty(),
        "the pad did not wrap the list"
    );
    for _ in 0..2 {
        super::super::gateway_agents::confirm_stopping_rows(&home.data)
            .await
            .unwrap();
    }
    assert!(!capsule_live(&gateway.agent_url, &gateway.secret, &session).await);
    let rows = stopped_rows(&home.data);
    let settled = |id: &str| rows.iter().filter(|row| row.reason.contains(id)).count();
    assert_eq!(
        settled(&agent),
        1,
        "the failed stop is retried once: {rows:?}"
    );
    assert_eq!(
        settled("agent-elsewhere"),
        1,
        "the stopping row settles once: {rows:?}"
    );
    assert!(rows.iter().all(|row| row.result == "ok"), "{rows:?}");
    assert!(crate::agents::owed_stop_rows(&home.data).is_empty());
    gateway.shutdown().await;
}

/// Agents Off while the guest is in a call it does not leave, then a demote:
/// the stop reaches the guest on the retiring plane and is signed once.
#[tokio::test]
async fn a_demote_after_agents_off_stops_the_guest_on_the_retiring_plane() {
    let home = Home::open();
    let (owner, other) = admins(&home, "retiring-demote");
    let dir = home._temp.path().join("probe");
    let agent = create_owned_agent(&home.data, &owner, &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let session = launch_owned(&home, &owner, &agent).await;
    let runtime = crate::api::agent_plane::retire_live_plane_for_test(&home.data)
        .await
        .unwrap();
    assert!(!crate::api::agent_plane::coords_path(&home.data).exists());
    assert!(!crate::api::agent_plane::listener_is_listening(&home.data));
    assert!(crate::api::agent_plane::live_coords(&home.data)
        .await
        .is_none());
    let (status, body) = home_http(
        &gateway.addr,
        &other.system_token,
        reqwest::Method::POST,
        &format!("/api/auth/passkeys/{}/demote-guest", owner.proof_binding_id),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let info = runtime.get_capsule(&session).await;
    assert!(
        info.is_none_or(|info| info.ended_at.is_some()),
        "the guest still runs"
    );
    let rows = stopped_rows(&home.data);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].result, "ok", "{rows:?}");
    crate::api::agent_plane::release_idle_retiring(&home.data).await;
    gateway.shutdown().await;
}

/// A stop the plane answers 409 is a failed stop: signed `failed` and owed a
/// retry, not taken for "nothing to end".
#[tokio::test]
async fn a_409_stop_answer_is_signed_failed_and_owed() {
    let home = Home::open();
    let (owner, other) = admins(&home, "stop-409");
    let dir = home._temp.path().join("probe");
    let agent = create_owned_agent(&home.data, &owner, &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).unwrap();
    runtime
        .register_capsule(crate::runtime::RunningCapsuleInfo {
            bundle_cid: None,
            id: "session-no-start".to_string(),
            name: "no start record".to_string(),
            status: crate::runtime::CAPSULE_RUNNING.to_string(),
            capsule_type: elastos_common::CapsuleType::Wasm,
            handle: None,
            session_id: "session-no-start".to_string(),
            principal: Some(agent.clone()),
            cause: None,
            authority_settled: false,
            wipe_failed: false,
            ended_at: None,
        })
        .await;
    let (status, body) = home_http(
        &gateway.addr,
        &other.system_token,
        reqwest::Method::POST,
        &format!("/api/auth/passkeys/{}/demote-guest", owner.proof_binding_id),
    )
    .await;
    assert_ne!(status, 200, "{body}");
    let rows = stopped_rows(&home.data);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].result, "failed", "{rows:?}");
    let owed = crate::agents::owed_stop_rows(&home.data);
    assert!(owed.iter().any(|row| row.result == "failed"), "{owed:?}");
    super::super::gateway_agents::confirm_stopping_rows(&home.data)
        .await
        .unwrap();
    assert_eq!(
        stopped_rows(&home.data).len(),
        1,
        "a 409 retry is not signed ok"
    );
    runtime.unregister_capsule("session-no-start").await;
    gateway.shutdown().await;
}

/// A crash after the owed `stopping` row and before its signed row, then two
/// real gateway starts: the row is signed once and settles once as `ok`.
#[tokio::test]
async fn a_crash_between_the_owed_and_signed_stop_rows_settles_once_after_restart() {
    let home = Home::open();
    let (owner, _) = admins(&home, "crash-owed");
    let reason = json!({ "agent_id": "agent-crashed" }).to_string();
    let stopping = audit_row(
        &owner.principal_id,
        Some("session-crashed"),
        "agent.stopped",
        "stopping",
        reason,
    );
    crate::agents::note_stop_rows(&home.data, std::slice::from_ref(&stopping)).unwrap();
    assert!(stopped_rows(&home.data).is_empty());
    for _ in 0..2 {
        let gateway = Gateway::start(&home.data).await;
        gateway.shutdown().await;
    }
    let rows = stopped_rows(&home.data);
    let count = |result: &str| rows.iter().filter(|row| row.result == result).count();
    assert_eq!((count("stopping"), count("ok")), (1, 1), "{rows:?}");
    assert!(rows.iter().any(|row| row.event_id == stopping.event_id));
    assert!(crate::agents::owed_stop_rows(&home.data).is_empty());
}

/// A crash after the signed `ok` settle and before its owed stop is cleared,
/// with the open `stopping` row already pushed out of the kept list: two real
/// starts leave that stop signed `ok` exactly once and owe nothing.
#[tokio::test]
async fn a_crash_after_the_signed_ok_settle_signs_the_stop_once_after_restart() {
    let home = Home::open();
    let (owner, _) = admins(&home, "crash-ok");
    let reason = json!({ "agent_id": "agent-settled" }).to_string();
    let stopping = audit_row(
        &owner.principal_id,
        Some("session-settled"),
        "agent.stopped",
        "stopping",
        reason,
    );
    crate::agent_record_audit::append_agent_row(&home.data, stopping).unwrap();
    for _ in 0..600 {
        let pad = audit_row(&owner.principal_id, None, "audit.pad", "ok", "pad".into());
        crate::auth::append_audit_event(&home.data, pad).unwrap();
    }
    assert!(stopped_rows(&home.data).is_empty(), "the pad did not wrap");
    super::seams::arm_grant_kind(&home.data, "after-signed-stop");
    let crashed = crate::agent_record_audit::confirm_stopping_rows(&home.data, |_| true);
    assert!(
        crashed.is_err(),
        "the crash between the two writes did not fire"
    );
    assert_eq!(
        stopped_rows(&home.data).len(),
        1,
        "the ok settle is signed before its owed stop is cleared"
    );
    for _ in 0..2 {
        let gateway = Gateway::start(&home.data).await;
        gateway.shutdown().await;
    }
    let rows = stopped_rows(&home.data);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].result, "ok", "{rows:?}");
    assert!(crate::agents::owed_stop_rows(&home.data).is_empty());
}

/// The owed `stopping` row was never signed. The `ok` stop is signed, then
/// the process dies before that owed row is cleared. Two real starts leave
/// exactly one `ok` and no later `stopping` row for that session.
#[tokio::test]
async fn a_restart_leaves_one_ok_and_no_stopping_row_after_a_landed_stop() {
    let home = Home::open();
    let (owner, _) = admins(&home, "landed-restart");
    let session = "session-landed-restart";
    let stopping = audit_row(
        &owner.principal_id,
        Some(session),
        "agent.stopped",
        "stopping",
        json!({ "agent_id": "agent-landed-restart" }).to_string(),
    );
    crate::agents::note_stop_rows(&home.data, std::slice::from_ref(&stopping)).unwrap();
    let ok = audit_row(
        &owner.principal_id,
        Some(session),
        "agent.stopped",
        "ok",
        json!({ "agent_id": "agent-landed-restart" }).to_string(),
    );
    super::seams::arm_grant_kind(&home.data, "after-signed-stop");
    let crashed = crate::agent_record_audit::append_agent_row(&home.data, ok);
    assert!(
        crashed.is_err(),
        "the crash after the signed ok did not fire"
    );
    let before = stopped_rows(&home.data);
    assert_eq!(before.len(), 1, "{before:?}");
    assert_eq!(before[0].result, "ok");
    for _ in 0..2 {
        let gateway = Gateway::start(&home.data).await;
        gateway.shutdown().await;
    }
    let rows = stopped_rows(&home.data);
    let for_session: Vec<_> = rows
        .iter()
        .filter(|row| row.session_id.as_deref() == Some(session))
        .collect();
    assert_eq!(for_session.len(), 1, "{rows:?}");
    assert_eq!(for_session[0].result, "ok", "{rows:?}");
    assert!(
        rows.iter().all(|row| row.result != "stopping"),
        "restart signed stopping after ok: {rows:?}"
    );
    assert!(crate::agents::owed_stop_rows(&home.data).is_empty());
}

async fn register_live(home: &Home, session: &str, agent: &str) {
    crate::api::agent_plane::plane_runtime(&home.data)
        .expect("plane")
        .register_capsule(crate::runtime::RunningCapsuleInfo {
            bundle_cid: None,
            id: session.to_string(),
            name: "planted".to_string(),
            status: crate::runtime::CAPSULE_RUNNING.to_string(),
            capsule_type: elastos_common::CapsuleType::Wasm,
            handle: None,
            session_id: session.to_string(),
            principal: Some(agent.to_string()),
            cause: None,
            authority_settled: false,
            wipe_failed: false,
            ended_at: None,
        })
        .await;
}

/// A demotion committed while the owner's Inbox approval waits on its answer
/// gate: the approval reads the role again under the gate, is refused by
/// name, and signs no row and makes no grant.
#[tokio::test]
async fn a_demotion_while_the_approval_waits_on_its_gate_refuses_it_by_name() {
    let home = Home::open();
    let (owner, _) = admins(&home, "gate-demote");
    let agent = create_owned_agent(&home.data, &owner, "bafkreigatedemote");
    let gateway = Gateway::start(&home.data).await;
    register_live(&home, "capsule:gate-demote", &agent).await;
    let request_id = plant_pending(&home, "capsule:gate-demote", &agent).await;
    let token = inbox_token(&home.data, &owner.principal_id, &owner.proof_binding_id);
    let pause = super::seams::arm_answer_gate_pause(&home.data);
    let (addr, id) = (gateway.addr.clone(), request_id.clone());
    let approve = tokio::spawn(async move { http_approve(&addr, &token, &id).await });
    tokio::time::timeout(Duration::from_secs(15), pause.entered.notified())
        .await
        .expect("the approval did not reach its gate");
    let now = crate::auth::now_ts();
    crate::agents::demote_passkey_and_stop_owner(&home.data, &owner.proof_binding_id, now).unwrap();
    pause.release.notify_one();
    let (status, body) = approve.await.unwrap();
    assert_ne!(status, 200, "{body}");
    assert!(body.contains(crate::agents::OWNER_NOT_ADMIN), "{body}");
    let rows = grant_audit(&home.data, &request_id);
    assert!(rows.is_empty(), "a refused approval signed {rows:?}");
    assert!(!usable_grant(&home.data, &request_id).await);
    gateway.shutdown().await;
}

/// One window says No while the other's Yes gives the right. The No comes too
/// late: its page is told, and the signed record does not end with a refusal
/// that never happened.
#[tokio::test]
async fn a_no_after_a_yes_signs_no_refusal() {
    let home = Home::open();
    let agent = home.create_agent("Notes", "bafkreiyesandno");
    let gateway = Gateway::start(&home.data).await;
    register_live(&home, "capsule:yes-and-no", &agent).await;
    let request_id = plant_pending(&home, "capsule:yes-and-no", &agent).await;
    let token = inbox_token(&home.data, &home.owner, &home.proof);
    let pause = super::seams::arm_answer_gate_pause(&home.data);
    let (addr, other, id) = (gateway.addr.clone(), token.clone(), request_id.clone());
    let no = tokio::spawn(async move { http_answer(&addr, &other, "deny", &id).await });
    tokio::time::timeout(Duration::from_secs(15), pause.entered.notified())
        .await
        .expect("the No did not reach its gate");
    let (status, body) = http_approve(&gateway.addr, &token, &request_id).await;
    assert_eq!(status, 200, "{body}");
    pause.release.notify_one();
    let (status, body) = no.await.unwrap();
    let rows = grant_audit(&home.data, &request_id);
    assert_eq!(rows.last().unwrap().1, "minted", "{rows:?}");
    assert_eq!(status, 409, "{body}");
    assert_eq!(body, "This question is over.");
    assert!(usable_grant(&home.data, &request_id).await);
    gateway.shutdown().await;
}

/// Its time runs out, or its agent takes it back, while an answer is on its
/// way. Nobody answered it, so nobody is told so, and no answer is signed.
#[tokio::test]
async fn an_answer_to_a_question_that_ended_by_itself_says_that_it_is_over() {
    let home = Home::open();
    let agent = home.create_agent("Notes", "bafkreiranout");
    let gateway = Gateway::start(&home.data).await;
    register_live(&home, "capsule:ran-out", &agent).await;
    let (store, manager, _) = crate::api::agent_plane::plane_runtime(&home.data)
        .unwrap()
        .instance_authority_plane()
        .unwrap();
    for (answer, taken_back) in [("deny", false), ("approve", false), ("deny", true)] {
        let request_id = plant_pending(&home, "capsule:ran-out", &agent).await;
        let token = inbox_token(&home.data, &home.owner, &home.proof);
        let pause = super::seams::arm_answer_gate_pause(&home.data);
        let (addr, id) = (gateway.addr.clone(), request_id.clone());
        let late = tokio::spawn(async move { http_answer(&addr, &token, answer, &id).await });
        tokio::time::timeout(Duration::from_secs(15), pause.entered.notified())
            .await
            .expect("the answer did not reach its gate");
        if taken_back {
            let why = crate::api::handlers::capability::NO_LONGER_WAITING;
            let cancel = crate::api::handlers::capability::cancel_pending_request;
            cancel(&store, &manager, &request_id, why).await.unwrap();
        } else {
            store.expire_request_for_test(&request_id).await;
        }
        pause.release.notify_one();
        let (status, body) = late.await.unwrap();
        assert_eq!(status, 409, "{answer}: {body}");
        assert_eq!(body, "This question is over.", "{answer}");
        assert!(grant_audit(&home.data, &request_id).is_empty(), "{answer}");
        assert!(!usable_grant(&home.data, &request_id).await);
    }
    gateway.shutdown().await;
}

/// A grant that reaches the plane for an agent whose owner is no longer an
/// admin is refused by name, and no grant is made. The row holds the window
/// after the demotion commits and before the owner's agents stop: the stop
/// is held off, so the asker stays live and only the owner check can answer.
/// Once the stop ends the session, the plane refuses as a dead asker instead.
#[tokio::test]
async fn the_plane_refuses_a_grant_when_the_owner_is_not_an_admin() {
    let home = Home::open();
    let (owner, _) = admins(&home, "plane-demote");
    let agent = create_owned_agent(&home.data, &owner, "bafkreiplanedemote");
    let gateway = Gateway::start(&home.data).await;
    register_live(&home, "capsule:plane-demote", &agent).await;
    let request_id = plant_pending(&home, "capsule:plane-demote", &agent).await;
    {
        let _hold = crate::agents::OwnerDemotedHold::suppress();
        let now = crate::auth::now_ts();
        crate::agents::demote_passkey_and_stop_owner(&home.data, &owner.proof_binding_id, now)
            .unwrap();
    }
    let shell = shell_token(&gateway.agent_url, &gateway.secret).await;
    let response = reqwest::Client::new()
        .post(format!("{}/api/capability/grant", gateway.agent_url))
        .header("authorization", format!("Bearer {shell}"))
        .json(&json!({"request_id": request_id, "duration": "session"}))
        .send()
        .await
        .unwrap();
    let status = response.status().as_u16();
    let text = response.text().await.unwrap();
    assert_eq!(status, 403, "{text}");
    assert_eq!(text, crate::agents::OWNER_NOT_ADMIN);
    let asker = crate::api::agent_plane::plane_runtime(&home.data)
        .expect("plane")
        .get_capsule("capsule:plane-demote")
        .await;
    assert!(
        asker.is_some_and(|info| info.ended_at.is_none()),
        "the asker ended, so the owner check was not the one that answered"
    );
    assert!(!usable_grant(&home.data, &request_id).await);
    gateway.shutdown().await;
}

/// The demote route commits under the Inbox answer gate: while the gate is
/// held the owner stays an admin, and the demotion lands once it is free.
#[tokio::test]
async fn the_demote_route_commits_under_the_answer_gate() {
    let home = Home::open();
    let (owner, other) = admins(&home, "route-gate");
    let gateway = Gateway::start(&home.data).await;
    let held = super::super::grant_answer_gate().lock().await;
    let addr = gateway.addr.clone();
    let token = other.system_token.clone();
    let path = format!("/api/auth/passkeys/{}/demote-guest", owner.proof_binding_id);
    let demote =
        tokio::spawn(async move { home_http(&addr, &token, reqwest::Method::POST, &path).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        crate::agents::owner_is_admin_now(&home.data, &owner.principal_id).unwrap(),
        "the demotion committed while the answer gate was held"
    );
    drop(held);
    let (status, body) = demote.await.unwrap();
    assert_eq!(status, 200, "{body}");
    assert!(!crate::agents::owner_is_admin_now(&home.data, &owner.principal_id).unwrap());
    gateway.shutdown().await;
}

/// Agents Off for an agent whose guest exits after the grant revoke, between
/// the stop's list of live rows and its read of them: the stop finds nothing
/// to end, and Off still signs that session stopped, once.
#[tokio::test]
async fn an_agent_that_exits_between_the_revoke_and_the_stop_is_signed_stopped_once() {
    let home = Home::open();
    let agent = home.create_agent("Exits", "bafkreiexits");
    let gateway = Gateway::start(&home.data).await;
    let token = system_token(&home);
    register_live(&home, "session-exits", &agent).await;
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).unwrap();
    let after_list = runtime.arm_stop_before_rows(&agent);
    let before_rows = runtime.arm_stop_before_rows(&agent);
    let addr = gateway.addr.clone();
    let body = json!({ "agent_id": agent, "active": false }).to_string();
    let off = tokio::spawn(async move {
        post_json(&addr, &token, "/api/apps/system/agents/activate", &body).await
    });
    tokio::time::timeout(Duration::from_secs(15), before_rows.entered.notified())
        .await
        .expect("the stop did not reach its mark");
    before_rows.release.notify_one();
    tokio::time::timeout(Duration::from_secs(15), after_list.entered.notified())
        .await
        .expect("the stop did not list the session");
    runtime.end_planted_session_for_test("session-exits").await;
    after_list.release.notify_one();
    let (status, body) = off.await.unwrap();
    assert_eq!(status, 200, "{body}");
    let rows: Vec<_> = stopped_rows(&home.data)
        .into_iter()
        .filter(|row| row.session_id.as_deref() == Some("session-exits"))
        .collect();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].result, "ok", "{rows:?}");
    gateway.shutdown().await;
}

/// A plane stop that names one session denies only that session's waiting
/// asks. Another live session of the same agent keeps its ask.
#[tokio::test]
async fn a_stop_for_one_session_leaves_another_sessions_ask_waiting() {
    let home = Home::open();
    let (owner, _) = admins(&home, "one-session");
    let dir = home._temp.path().join("probe");
    let agent = create_owned_agent(&home.data, &owner, &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).unwrap();
    runtime
        .register_capsule(crate::runtime::RunningCapsuleInfo {
            bundle_cid: None,
            id: "session-kept".to_string(),
            name: "kept".to_string(),
            status: crate::runtime::CAPSULE_RUNNING.to_string(),
            capsule_type: elastos_common::CapsuleType::Wasm,
            handle: None,
            session_id: "session-kept".to_string(),
            principal: Some(agent.clone()),
            cause: None,
            authority_settled: false,
            wipe_failed: false,
            ended_at: None,
        })
        .await;
    let kept = plant_pending(&home, "session-kept", &agent).await;
    crate::api::agent_plane::plant_retiring_runtime(&home.data, Arc::clone(&runtime));
    let body = json!({ "agent_id": agent, "session_id": "session-other" }).to_string();
    let answer = crate::api::agent_plane::stop_on_retiring(&home.data, body.into_bytes()).await;
    assert!(answer.is_some_and(|answer| answer.status() != 200));
    let (store, _, _) = runtime.instance_authority_plane().unwrap();
    assert!(
        store.get_request(&kept).await.unwrap().is_pending(),
        "a stop for another session denied this ask"
    );
    let body = json!({ "agent_id": agent, "session_id": "session-kept" }).to_string();
    let _ = crate::api::agent_plane::stop_on_retiring(&home.data, body.into_bytes()).await;
    assert!(store.get_request(&kept).await.unwrap().is_denied());
    runtime.unregister_capsule("session-kept").await;
    gateway.shutdown().await;
}

fn stopped_rows(data: &Path) -> Vec<elastos_runtime::auth::RuntimeAuditEventV1> {
    crate::auth::load_auth_state(data)
        .unwrap()
        .audit
        .into_iter()
        .filter(|event| event.event_type == "agent.stopped")
        .collect()
}

fn admins(home: &Home, tag: &str) -> (super::TestPasskeyAuthority, super::TestPasskeyAuthority) {
    let owner = super::passkey_authority_with_name_role_credential(
        &home.data,
        Some("Owner"),
        crate::auth::RuntimePrincipalRole::Admin,
        &format!("r15-{tag}-owner"),
    );
    let other = super::passkey_authority_with_name_role_credential(
        &home.data,
        Some("Other"),
        crate::auth::RuntimePrincipalRole::Admin,
        &format!("r15-{tag}-other"),
    );
    (owner, other)
}

async fn launch_owned(home: &Home, owner: &super::TestPasskeyAuthority, agent: &str) -> String {
    let dir = home._temp.path().join("probe");
    let grant = super::super::gateway_home_token::issue_home_agent_launch_token_with_context(
        &home.data,
        agent,
        HOST,
        &passkey_context(owner),
    )
    .unwrap();
    super::super::gateway_home_runtime::launch_runtime_agent(&home.data, &dir, agent, &grant)
        .await
        .unwrap()
        .session_id
}

/// Demote and revoke when the owner's agent has nothing to stop (idle, off,
/// retired, or agents off on this Home) answer 200 and sign no stop. A live
/// agent is stopped and its stop is signed once.
#[tokio::test]
async fn admin_loss_stops_only_a_live_agent_and_signs_it_once() {
    for state in ["idle", "off", "retired", "home off", "live"] {
        for route in ["demote-guest", "revoke"] {
            let home = Home::open();
            let (owner, other) = admins(&home, &format!("{state}-{route}").replace(' ', "-"));
            let dir = home._temp.path().join("probe");
            let agent = create_owned_agent(&home.data, &owner, &sign_probe(&dir));
            let gateway = Gateway::start(&home.data).await;
            let caller = crate::agents::Caller {
                principal_id: &owner.principal_id,
                proof_binding_id: &owner.proof_binding_id,
                session_id: &owner.session_id,
            };
            let mut session = None;
            match state {
                "off" => {
                    crate::agents::set_active(&home.data, &caller, &agent, false, 2).unwrap();
                }
                "retired" => {
                    crate::agents::retire(&home.data, &caller, &agent, 2).unwrap();
                }
                "home off" => {
                    let (status, body) = post_json(
                        &gateway.addr,
                        &system_token(&home),
                        "/api/apps/system/agents/disable",
                        "{}",
                    )
                    .await;
                    assert_eq!(status, 200, "{body}");
                }
                "live" => session = Some(launch_owned(&home, &owner, &agent).await),
                _ => {}
            }
            let (status, body) = owner_loss(&gateway, &home, &other, &owner, route).await;
            assert_eq!(status, 200, "{state} {route}: {body}");
            let rows = stopped_rows(&home.data);
            assert!(
                rows.iter().all(|row| row.result != "failed"),
                "{state} {route}: {rows:?}"
            );
            match session {
                Some(session) => {
                    assert_eq!(rows.len(), 1, "{state} {route}: {rows:?}");
                    assert!(!capsule_live(&gateway.agent_url, &gateway.secret, &session).await);
                }
                None => assert!(rows.is_empty(), "{state} {route}: {rows:?}"),
            }
            gateway.shutdown().await;
        }
    }
}

/// A self-revoke with an idle agent answers as before agents: 200, and the
/// cookie of the revoked passkey is cleared.
#[tokio::test]
async fn a_self_revoke_with_an_idle_agent_clears_the_cookie() {
    let home = Home::open();
    let (owner, _other) = admins(&home, "self-revoke");
    let dir = home._temp.path().join("probe");
    create_owned_agent(&home.data, &owner, &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    // The owner's only passkey: v2.0.2 takes it by removing the account.
    let removal = account_removal(&home.data, &owner.system_token, &owner.proof_binding_id);
    let (status, cleared, body) = post_account_removal(
        &gateway.addr,
        &owner.system_token,
        &owner.proof_binding_id,
        removal,
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert!(cleared, "a self-revoke did not clear the cookie: {body}");
    assert!(stopped_rows(&home.data).is_empty());
    gateway.shutdown().await;
}

/// A failed demote stop, then the owner is an admin again and starts a new
/// run: the list load that retries failed stops leaves the new run alive.
#[tokio::test]
async fn a_failed_stop_is_not_retried_against_a_later_run() {
    let home = Home::open();
    let (owner, other) = admins(&home, "retry-new-run");
    let dir = home._temp.path().join("probe");
    let agent = create_owned_agent(&home.data, &owner, &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let first = launch_owned(&home, &owner, &agent).await;
    crate::api::agent_plane::arm_task_fault(&home.data, "the plane did not stop the agent");
    let (status, body) = home_http(
        &gateway.addr,
        &other.system_token,
        reqwest::Method::POST,
        &format!("/api/auth/passkeys/{}/demote-guest", owner.proof_binding_id),
    )
    .await;
    assert_ne!(status, 200, "{body}");
    crate::api::agent_plane::clear_task_fault(&home.data);
    assert_eq!(stopped_rows(&home.data)[0].result, "failed");
    let (status, body) = make_admin(
        &gateway.addr,
        &home.data,
        &other.system_token,
        &owner.proof_binding_id,
    )
    .await;
    assert_eq!(status, 200, "{body}");
    for _ in 0..100 {
        if !capsule_live(&gateway.agent_url, &gateway.secret, &first).await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let second = launch_owned(&home, &owner, &agent).await;
    crate::agent_record_audit::append_agent_row(
        &home.data,
        elastos_runtime::auth::RuntimeAuditEventV1 {
            schema: elastos_runtime::auth::RuntimeAuditEventV1::SCHEMA.to_string(),
            event_id: format!("audit:r15-start:{second}"),
            event_type: "agent.start.completed".to_string(),
            principal_id: Some(owner.principal_id.clone()),
            proof_binding_id: Some(owner.proof_binding_id.clone()),
            session_id: Some(second.clone()),
            challenge_id: None,
            capsule_id: Some(HOST.to_string()),
            result: "ok".to_string(),
            reason: json!({ "agent_id": agent }).to_string(),
            occurred_at: crate::auth::now_ts(),
            signer_did: None,
            signature: None,
        },
    )
    .unwrap();
    let (listed, list_body) = home_http(
        &gateway.addr,
        &owner.system_token,
        reqwest::Method::GET,
        "/api/apps/system/agents",
    )
    .await;
    assert_eq!(listed, 200, "{list_body}");
    assert!(
        capsule_live(&gateway.agent_url, &gateway.secret, &second).await,
        "the list load stopped the new run"
    );
    let rows = stopped_rows(&home.data);
    assert_eq!(rows.len(), 1, "{rows:?}");
    gateway.shutdown().await;
}

/// A failed demote stop is not retried once the owner is an admin again.
#[tokio::test]
async fn a_failed_demote_stop_is_not_retried_after_the_owner_is_promoted() {
    let home = Home::open();
    let (owner, other) = admins(&home, "retry-promoted");
    let dir = home._temp.path().join("probe");
    let agent = create_owned_agent(&home.data, &owner, &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    launch_owned(&home, &owner, &agent).await;
    crate::api::agent_plane::arm_task_fault(&home.data, "the plane did not stop the agent");
    let (status, body) = home_http(
        &gateway.addr,
        &other.system_token,
        reqwest::Method::POST,
        &format!("/api/auth/passkeys/{}/demote-guest", owner.proof_binding_id),
    )
    .await;
    assert_ne!(status, 200, "{body}");
    crate::api::agent_plane::clear_task_fault(&home.data);
    crate::auth::promote_passkey_to_admin(
        &home.data,
        &owner.proof_binding_id,
        crate::auth::now_ts(),
    )
    .unwrap();
    super::super::gateway_agents::confirm_stopping_rows(&home.data)
        .await
        .unwrap();
    let rows = stopped_rows(&home.data);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].result, "failed");
    gateway.shutdown().await;
}

/// Two list loads at once retry one failed stop once.
#[tokio::test]
async fn two_list_loads_retry_a_failed_stop_once() {
    let home = Home::open();
    let (owner, other) = admins(&home, "retry-twice");
    let dir = home._temp.path().join("probe");
    let agent = create_owned_agent(&home.data, &owner, &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    launch_owned(&home, &owner, &agent).await;
    crate::api::agent_plane::arm_task_fault(&home.data, "the plane did not stop the agent");
    let (status, body) = home_http(
        &gateway.addr,
        &other.system_token,
        reqwest::Method::POST,
        &format!("/api/auth/passkeys/{}/demote-guest", owner.proof_binding_id),
    )
    .await;
    assert_ne!(status, 200, "{body}");
    crate::api::agent_plane::clear_task_fault(&home.data);
    let (first, second) = tokio::join!(
        super::super::gateway_agents::confirm_stopping_rows(&home.data),
        super::super::gateway_agents::confirm_stopping_rows(&home.data),
    );
    first.unwrap();
    second.unwrap();
    let rows = stopped_rows(&home.data);
    assert_eq!(rows.len(), 2, "one failed row and one retry: {rows:?}");
    assert_eq!(rows[0].result, "failed");
    assert_ne!(rows[1].result, "failed");
    gateway.shutdown().await;
}

fn ok_stops(data: &Path, session: &str) -> usize {
    stopped_rows(data)
        .iter()
        .filter(|event| event.result == "ok" && event.session_id.as_deref() == Some(session))
        .count()
}

async fn two_live_agents(home: &Home) -> (Gateway, String, String) {
    let dir = home._temp.path().join("probe");
    let cid = sign_probe(&dir);
    let first = home.create_agent("One", &cid);
    let second = home.create_agent("Two", &cid);
    let gateway = Gateway::start(&home.data).await;
    let one = home.launch(&first, &dir).await;
    let two = home.launch(&second, &dir).await;
    (gateway, one, two)
}

/// The owner's list names the agent that runs, from Start until Stop.
#[tokio::test]
async fn the_list_says_which_agent_runs() {
    let home = Home::open();
    let dir = home._temp.path().join("probe");
    let cid = sign_probe(&dir);
    let first = home.create_agent("One", &cid);
    let second = home.create_agent("Two", &cid);
    let gateway = Gateway::start(&home.data).await;
    let token = system_token(&home);
    let running = || async {
        let (status, body) = home_http(
            &gateway.addr,
            &token,
            reqwest::Method::GET,
            "/api/apps/system/agents",
        )
        .await;
        assert_eq!(status, 200, "{body}");
        let body: Value = serde_json::from_str(&body).unwrap();
        let row = |id: &str| {
            let rows = body["agents"].as_array().unwrap();
            rows.iter().find(|row| row["agent_id"] == id).unwrap()["running"].clone()
        };
        (row(&first), row(&second))
    };
    assert_eq!(running().await, (Value::Null, Value::Null));
    home.launch(&first, &dir).await;
    assert_eq!(running().await, (json!(true), Value::Null));
    let (status, body) = post_json(
        &gateway.addr,
        &token,
        "/api/apps/system/agents/stop",
        &json!({ "agent_id": first }).to_string(),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(running().await, (Value::Null, Value::Null));
    gateway.shutdown().await;
}

#[tokio::test]
async fn the_list_keeps_an_ended_guest_stopping_until_its_effect_lands() {
    let (home, dir) = live_home();
    let agent = home.create_agent("Live", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let token = system_token(&home);
    let session = home.launch(&agent, &dir).await;
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).unwrap();
    runtime.bind_plan_instance(&session, &agent);
    let guard = crate::runtime::Runtime::try_enter_plan_effect(
        &runtime.plan_book(),
        &session,
        &agent,
        "step-held-for-agents-list",
    )
    .expect("effect hold");
    let listed = || async {
        let (status, body) = home_http(
            &gateway.addr,
            &token,
            reqwest::Method::GET,
            "/api/apps/system/agents",
        )
        .await;
        assert_eq!(status, 200, "{body}");
        let body: Value = serde_json::from_str(&body).unwrap();
        let row = &body["agents"][0];
        assert_eq!(row["agent_id"], agent);
        (row["running"].clone(), row["stopping"].clone())
    };
    assert_eq!(listed().await, (json!(true), Value::Null));
    let (status, body) = post_json(
        &gateway.addr,
        &token,
        "/api/apps/system/agents/stop",
        &json!({ "agent_id": agent }).to_string(),
    )
    .await;
    assert_eq!(status, 202, "{body}");
    let reply: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(reply["stopped"], json!([]));
    assert_eq!(reply["stopping"][0]["session_id"], session);
    assert!(runtime.live_sessions_for_agent(&agent).await.is_empty());
    assert!(runtime.plan_effect_inflight(&session));
    assert_eq!(listed().await, (Value::Null, json!(true)));
    guard.release();
    assert_eq!(listed().await, (Value::Null, Value::Null));
    gateway.shutdown().await;
}

/// Sign fails on the first of two running agents. Both stops were owed before
/// the stop. The loop signs the other one. A retry of Agents Off signs the
/// one that failed, once.
#[tokio::test]
async fn a_failed_first_stop_signature_owes_both_and_signs_each_once() {
    let home = Home::open();
    let (gateway, one, two) = two_live_agents(&home).await;
    super::super::gateway_agents::fail_next_agent_audit(&home.data);
    let (status, body) = post_json(
        &gateway.addr,
        &system_token(&home),
        "/api/apps/system/agents/disable",
        "{}",
    )
    .await;
    assert_ne!(status, 200, "{body}");
    let owed = crate::agents::owed_stop_rows(&home.data);
    let owed_one = owed
        .iter()
        .any(|row| row.session_id.as_deref() == Some(one.as_str()));
    let owed_two = owed
        .iter()
        .any(|row| row.session_id.as_deref() == Some(two.as_str()));
    let signed = |session: &str| {
        stopped_rows(&home.data)
            .iter()
            .any(|row| row.session_id.as_deref() == Some(session))
    };
    assert!(
        (owed_one || signed(&one)) && (owed_two || signed(&two)),
        "a running session was neither owed nor signed: owed={owed:?}"
    );
    assert!(
        owed_one || owed_two,
        "the failed signature left nothing owed: {owed:?}"
    );
    assert!(
        signed(&one) || signed(&two),
        "Agents Off stopped at the first signature failure"
    );
    let (retry, retry_body) = post_json(
        &gateway.addr,
        &system_token(&home),
        "/api/apps/system/agents/disable",
        "{}",
    )
    .await;
    assert_eq!(retry, 200, "{retry_body}");
    assert_eq!(
        ok_stops(&home.data, &one),
        1,
        "session one was not signed once"
    );
    assert_eq!(
        ok_stops(&home.data, &two),
        1,
        "session two was not signed once"
    );
    assert!(crate::agents::owed_stop_rows(&home.data).is_empty());
    let (again, again_body) = post_json(
        &gateway.addr,
        &system_token(&home),
        "/api/apps/system/agents/disable",
        "{}",
    )
    .await;
    assert_eq!(again, 200, "{again_body}");
    assert_eq!(
        ok_stops(&home.data, &one),
        1,
        "retry signed session one twice"
    );
    assert_eq!(
        ok_stops(&home.data, &two),
        1,
        "retry signed session two twice"
    );
    gateway.shutdown().await;
}

/// Both guests are stopped and the process dies before either stop is signed.
/// Restart signs each once.
#[tokio::test]
async fn a_crash_after_agents_off_stops_signs_both_once_on_restart() {
    let home = Home::open();
    let (gateway, one, two) = two_live_agents(&home).await;
    super::seams::arm_grant_kind(&home.data, "after-off-stop");
    let (status, body) = post_json(
        &gateway.addr,
        &system_token(&home),
        "/api/apps/system/agents/disable",
        "{}",
    )
    .await;
    assert_ne!(status, 200, "{body}");
    assert_eq!(ok_stops(&home.data, &one), 0);
    assert_eq!(ok_stops(&home.data, &two), 0);
    let owed = crate::agents::owed_stop_rows(&home.data);
    assert!(
        owed.iter()
            .any(|row| row.session_id.as_deref() == Some(one.as_str())),
        "the first stop was not owed: {owed:?}"
    );
    assert!(
        owed.iter()
            .any(|row| row.session_id.as_deref() == Some(two.as_str())),
        "the second stop was not owed: {owed:?}"
    );
    let owed_ids: Vec<String> = owed.iter().map(|row| row.event_id.clone()).collect();
    gateway.shutdown().await;
    // Agents are off, so the restarted gateway has no plane address.
    for _ in 0..2 {
        let mut restarted = Gateway::start(&home.data).await;
        let _ = restarted.stop.take().unwrap().send(());
        restarted.task.await.unwrap().unwrap();
    }
    assert_eq!(
        ok_stops(&home.data, &one),
        1,
        "restart signed session one twice or not at all"
    );
    assert_eq!(
        ok_stops(&home.data, &two),
        1,
        "restart signed session two twice or not at all"
    );
    let signed = stopped_rows(&home.data);
    for id in &owed_ids {
        assert_eq!(
            signed.iter().filter(|row| row.event_id == *id).count(),
            1,
            "owed stop {id} was not signed once: {signed:?}"
        );
    }
    assert!(crate::agents::owed_stop_rows(&home.data).is_empty());
}

async fn restart_twice(data: &Path) {
    for _ in 0..2 {
        let mut restarted = Gateway::start(data).await;
        let _ = restarted.stop.take().unwrap().send(());
        restarted.task.await.unwrap().unwrap();
    }
}

fn one_owed_session(data: &Path, session: &str) -> String {
    let owed = crate::agents::owed_stop_rows(data);
    let ids: Vec<String> = owed
        .iter()
        .filter(|row| row.result == "stopping" && row.session_id.as_deref() == Some(session))
        .map(|row| row.event_id.clone())
        .collect();
    assert_eq!(ids.len(), 1, "the stop was not owed once: {owed:?}");
    assert_eq!(
        ok_stops(data, session),
        0,
        "a stop was signed before restart"
    );
    ids[0].clone()
}

fn assert_owed_settled_once(data: &Path, session: &str, owed_id: &str) {
    assert_eq!(
        ok_stops(data, session),
        1,
        "restart did not sign the stop once"
    );
    let signed = stopped_rows(data);
    assert_eq!(
        signed.iter().filter(|row| row.event_id == owed_id).count(),
        1,
        "the owed stop was not signed once: {signed:?}"
    );
    assert!(
        crate::agents::owed_stop_rows(data).is_empty(),
        "the owed stop was left open"
    );
}

async fn crash_one_stop(home: &Home, gateway: Gateway, session: &str, path: &str, body: &str) {
    super::seams::arm_grant_kind(&home.data, "after-stop");
    let (status, text) = post_json(&gateway.addr, &system_token(home), path, body).await;
    assert_ne!(status, 200, "{text}");
    assert!(text.contains("crash after the stop"), "{text}");
    let owed_id = one_owed_session(&home.data, session);
    gateway.shutdown().await;
    restart_twice(&home.data).await;
    assert_owed_settled_once(&home.data, session, &owed_id);
}

#[tokio::test]
async fn a_crash_after_owner_stop_signs_once_on_restart() {
    let (home, dir) = live_home();
    let agent = home.create_agent("Live", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let session = home.launch(&agent, &dir).await;
    crash_one_stop(
        &home,
        gateway,
        &session,
        "/api/apps/system/agents/stop",
        &json!({ "agent_id": agent }).to_string(),
    )
    .await;
}

#[tokio::test]
async fn a_crash_after_activate_false_signs_once_on_restart() {
    let (home, dir) = live_home();
    let agent = home.create_agent("Live", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let session = home.launch(&agent, &dir).await;
    crash_one_stop(
        &home,
        gateway,
        &session,
        "/api/apps/system/agents/activate",
        &json!({ "agent_id": agent, "active": false }).to_string(),
    )
    .await;
}

#[tokio::test]
async fn a_crash_after_retire_signs_once_on_restart() {
    let (home, dir) = live_home();
    let agent = home.create_agent("Live", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let session = home.launch(&agent, &dir).await;
    crash_one_stop(
        &home,
        gateway,
        &session,
        "/api/apps/system/agents/retire",
        &json!({ "agent_id": agent }).to_string(),
    )
    .await;
}

#[tokio::test]
async fn a_crash_after_admin_loss_signs_once_on_restart() {
    let home = Home::open();
    let (owner, other) = admins(&home, "crash-demote");
    let dir = home._temp.path().join("probe");
    let agent = create_owned_agent(&home.data, &owner, &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let session = launch_owned(&home, &owner, &agent).await;
    super::seams::arm_grant_kind(&home.data, "after-stop");
    let (status, body) = home_http(
        &gateway.addr,
        &other.system_token,
        reqwest::Method::POST,
        &format!("/api/auth/passkeys/{}/demote-guest", owner.proof_binding_id),
    )
    .await;
    assert_ne!(status, 200, "{body}");
    let owed_id = one_owed_session(&home.data, &session);
    gateway.shutdown().await;
    restart_twice(&home.data).await;
    assert_owed_settled_once(&home.data, &session, &owed_id);
}

#[tokio::test]
async fn a_crash_after_gateway_stop_signs_once_on_restart() {
    let (home, dir) = live_home();
    let agent = home.create_agent("Live", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let session = home.launch(&agent, &dir).await;
    super::seams::arm_grant_kind(&home.data, "after-stop");
    gateway.shutdown().await;
    let owed_id = one_owed_session(&home.data, &session);
    restart_twice(&home.data).await;
    assert_owed_settled_once(&home.data, &session, &owed_id);
}

#[tokio::test]
async fn a_crash_after_a_failed_stop_retry_signs_once_on_restart() {
    let (home, dir) = live_home();
    let agent = home.create_agent("Live", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let session = home.launch(&agent, &dir).await;
    let failed = audit_row(
        &home.owner,
        None,
        "agent.stopped",
        "failed",
        json!({ "agent_id": agent, "cause": "retry" }).to_string(),
    );
    crate::agent_record_audit::append_agent_row(&home.data, failed).unwrap();
    super::seams::arm_grant_kind(&home.data, "after-stop");
    super::super::gateway_agents::confirm_stopping_rows(&home.data)
        .await
        .unwrap();
    let owed_id = one_owed_session(&home.data, &session);
    gateway.shutdown().await;
    restart_twice(&home.data).await;
    assert_owed_settled_once(&home.data, &session, &owed_id);
}

#[tokio::test]
async fn a_panicked_runtime_signs_the_stop_and_stop_reports_it() {
    let (home, dir) = live_home();
    let agent = home.create_agent("Live", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let session = home.launch(&agent, &dir).await;
    let done = crate::api::agent_plane::plant_task_panic(&home.data);
    // A hang bound only: the notice fires once Home has finished the ended
    // task. The product path bounds its own wait for the leaving guest, so
    // this outer bound must stay above that wait plus signing, even on a
    // saturated machine.
    tokio::time::timeout(Duration::from_secs(120), done.notified())
        .await
        .expect("the planted panic did not end the task");
    let signed = stopped_rows(&home.data)
        .iter()
        .any(|row| row.session_id.as_deref() == Some(session.as_str()));
    assert!(signed, "the panic path did not sign the stop");
    let before = stopped_rows(&home.data).len();
    let (status, body) = post_json(
        &gateway.addr,
        &system_token(&home),
        "/api/apps/system/agents/stop",
        &json!({ "agent_id": agent }).to_string(),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let reply: Value = serde_json::from_str(&body).unwrap();
    let listed = reply["stopped"]
        .as_array()
        .into_iter()
        .flatten()
        .chain(reply["stopping"].as_array().into_iter().flatten())
        .any(|row| row["session_id"] == session);
    assert!(listed, "stop did not report the ended session: {body}");
    let (again, again_body) = post_json(
        &gateway.addr,
        &system_token(&home),
        "/api/apps/system/agents/stop",
        &json!({ "agent_id": agent }).to_string(),
    )
    .await;
    assert_eq!(again, 200, "{again_body}");
    assert_eq!(
        stopped_rows(&home.data).len(),
        before,
        "stop signed a second row"
    );
    gateway.shutdown().await;
}

/// The panic watcher runs while the guest is still leaving. After that
/// guest records its end, Retire finishes and Stop reports the session
/// stopped. This calls the watcher's own finish, so it does not take the
/// process-wide panic flag the other panic row uses.
#[tokio::test]
async fn a_slow_panic_stop_reports_stopped_after_the_guest_exits() {
    let (home, dir) = live_home();
    let agent = home.create_agent("Slow", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).expect("runtime");
    let session = "session-slow-panic";
    runtime
        .register_capsule(planted_capsule(session, &agent, false))
        .await;
    runtime
        .insert_agent_session_for_test(crate::runtime::AgentSessionRecord {
            agent_id: agent.clone(),
            owner: home.owner.clone(),
            host_cid: REGISTRY_CID.to_string(),
            launch_id: "launch-slow-panic".to_string(),
            session_id: session.to_string(),
        })
        .await;
    runtime.plant_activation_stop_for_test(session);
    let _limit = runtime.limit_stop_wait_for_test(Duration::ZERO);
    crate::api::agent_plane::arm_task_fault(&home.data, crate::api::agent_plane::TASK_ENDED);
    crate::api::gateway::finish_task_ended(&home.data).await;
    let remembered = crate::api::agent_plane::ended_guests(&home.data)
        .iter()
        .any(|guest| guest.session_id == session && !guest.ended);
    assert!(
        remembered,
        "the panic path did not remember a guest still exiting"
    );
    let (waiting, waiting_body) = retire_agent(&gateway, &home, &agent).await;
    assert_eq!(waiting, 409, "{waiting_body}");
    assert!(
        waiting_body.contains("stopping") && waiting_body.contains("wait"),
        "{waiting_body}"
    );
    runtime.end_planted_session_for_test(session).await;
    let exited = runtime.get_capsule(session).await.expect("guest");
    assert!(
        exited.ended_at.is_some(),
        "the guest did not finish exiting"
    );
    let (status, body) = retire_agent(&gateway, &home, &agent).await;
    assert_eq!(status, 200, "{body}");
    let retired = crate::auth::stored_principal_record(&home.data, &agent)
        .unwrap()
        .unwrap();
    assert!(retired.retired_at.is_some(), "{retired:?}");
    let (stop, stop_body) = post_json(
        &gateway.addr,
        &system_token(&home),
        "/api/apps/system/agents/stop",
        &json!({ "agent_id": agent }).to_string(),
    )
    .await;
    assert_eq!(stop, 200, "{stop_body}");
    let reply: Value = serde_json::from_str(&stop_body).unwrap();
    let reported = reply["stopped"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|row| row["session_id"] == session && row["status"] == "stopped");
    assert!(
        reported,
        "stop did not report the guest stopped: {stop_body}"
    );
    let still_stopping = reply["stopping"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|row| row["session_id"] == session);
    assert!(
        !still_stopping,
        "stop still reports the guest stopping: {stop_body}"
    );
    gateway.shutdown().await;
}

#[tokio::test]
async fn a_failed_note_after_the_signed_ok_does_not_append_again() {
    let home = Home::open();
    let (owner, _) = admins(&home, "note-ok");
    let reason = json!({ "agent_id": "agent-noted" }).to_string();
    let stopping = audit_row(
        &owner.principal_id,
        Some("session-noted"),
        "agent.stopped",
        "stopping",
        reason,
    );
    crate::agent_record_audit::append_agent_row(&home.data, stopping).unwrap();
    super::seams::arm_grant_kind(&home.data, "after-signed-stop");
    let crashed = crate::agent_record_audit::confirm_stopping_rows(&home.data, |_| true);
    assert!(
        crashed.is_err(),
        "the note after the signed ok did not fail"
    );
    let once = stopped_rows(&home.data)
        .iter()
        .filter(|row| row.result == "ok" && row.session_id.as_deref() == Some("session-noted"))
        .count();
    assert_eq!(once, 1, "the ok row was not signed");
    crate::agent_record_audit::confirm_stopping_rows(&home.data, |_| true).unwrap();
    let retry = stopped_rows(&home.data)
        .iter()
        .filter(|row| row.result == "ok" && row.session_id.as_deref() == Some("session-noted"))
        .count();
    assert_eq!(retry, 1, "the retry appended a second ok row");
    for _ in 0..600 {
        let pad = audit_row(&owner.principal_id, None, "audit.pad", "ok", "pad".into());
        crate::auth::append_audit_event(&home.data, pad).unwrap();
    }
    assert!(
        stopped_rows(&home.data)
            .iter()
            .all(|row| row.session_id.as_deref() != Some("session-noted")),
        "the pad did not roll the ok row off"
    );
    let marked = audit_row(
        &owner.principal_id,
        Some("session-rolled"),
        "agent.stopped",
        "stopping",
        json!({ "agent_id": "agent-rolled" }).to_string(),
    );
    crate::agent_record_audit::append_agent_row(&home.data, marked).unwrap();
    super::seams::arm_grant_kind(&home.data, "after-signed-stop");
    let rolled = crate::agent_record_audit::confirm_stopping_rows(&home.data, |_| true);
    assert!(rolled.is_err(), "the rolled note did not fail");
    for _ in 0..600 {
        let pad = audit_row(&owner.principal_id, None, "audit.pad", "ok", "pad".into());
        crate::auth::append_audit_event(&home.data, pad).unwrap();
    }
    assert!(
        stopped_rows(&home.data).is_empty(),
        "the second pad did not wrap"
    );
    crate::agent_record_audit::confirm_stopping_rows(&home.data, |_| true).unwrap();
    assert!(
        stopped_rows(&home.data).is_empty(),
        "a rolled-off ok was appended again"
    );
    assert!(crate::agents::owed_stop_rows(&home.data).is_empty());
}

/// Coordinates cannot redirect a held listening plane to a different server.
#[tokio::test]
async fn listening_plane_rejects_mismatched_coords_without_http() {
    let (home, _dir) = live_home();
    let gateway = Gateway::start(&home.data).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = hits.clone();
    let app = axum::Router::new().fallback(move || {
        let counted = counted.clone();
        async move {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            axum::Json(json!({ "status": "ok" }))
        }
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let path = crate::api::agent_plane::coords_path(&home.data);
    let original = std::fs::read(&path).unwrap();
    let mut coords: Value = serde_json::from_slice(&original).unwrap();
    coords["api_url"] = json!(url);
    std::fs::write(&path, serde_json::to_vec(&coords).unwrap()).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let found = crate::api::agent_plane::live_coords(&home.data).await;
    std::fs::write(&path, original).unwrap();
    server.abort();
    let _ = server.await;
    assert!(
        found.is_none(),
        "accepted coordinates for a different listener"
    );
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0);
    gateway.shutdown().await;
}

/// A retiring plane owns its lookup even while its coordinates remain on disk.
#[tokio::test]
async fn retiring_plane_refuses_live_coords_without_http() {
    let (home, _dir) = live_home();
    let gateway = Gateway::start(&home.data).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = hits.clone();
    let app = axum::Router::new().fallback(move || {
        let counted = counted.clone();
        async move {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            axum::Json(json!({ "status": "ok" }))
        }
    });
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let path = crate::api::agent_plane::coords_path(&home.data);
    let original = std::fs::read(&path).unwrap();
    let mut coords: Value = serde_json::from_slice(&original).unwrap();
    coords["api_url"] = json!(url);
    std::fs::write(&path, serde_json::to_vec(&coords).unwrap()).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let gap = crate::api::agent_plane::arm_off_window(&home.data);
    let data = home.data.clone();
    let stopping = tokio::spawn(async move { crate::api::agent_plane::stop_running(&data).await });
    tokio::time::timeout(Duration::from_secs(20), gap.entered.notified())
        .await
        .unwrap();
    assert!(
        path.exists(),
        "the test exercises coordinates held during shutdown"
    );
    let found = crate::api::agent_plane::live_coords(&home.data).await;
    std::fs::write(&path, original).unwrap();
    server.abort();
    let _ = server.await;
    assert!(
        found.is_none(),
        "accepted coordinates for a different listener"
    );
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0);
    gap.release.notify_one();
    stopping.await.unwrap().1.unwrap();
    assert!(!path.exists(), "shutdown removes owned coordinates");
    gateway.shutdown().await;
}

#[tokio::test]
async fn stop_listener_exits_before_attach() {
    stop_listener_exits_at("stop-before-attach", false).await;
}

#[tokio::test]
async fn stop_listener_exits_before_send() {
    stop_listener_exits_at("stop-before-send", false).await;
}

#[tokio::test]
async fn stop_task_ends_after_coords_before_attach() {
    stop_listener_exits_at("stop-before-attach", true).await;
}

async fn stop_listener_exits_at(point: &'static str, task_ended: bool) {
    let (home, dir) = live_home();
    let agent = home.create_agent("Race", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).unwrap();
    let session = "session-stop-listener-race";
    runtime
        .register_capsule(planted_capsule(session, &agent, false))
        .await;
    // Listener-loss cases exercise ask denial. The panic case exercises the
    // remembered result, after its guest has already ended.
    let ask = if task_ended {
        None
    } else {
        Some(plant_pending(&home, session, &agent).await)
    };
    super::seams::arm_grant_kind(&home.data, "stop-new-connection");
    let gap = super::super::gateway_agents::arm_route_pause(&home.data, point);
    let addr = gateway.addr.clone();
    let token = system_token(&home);
    let stopping_agent = agent.clone();
    let stop = tokio::spawn(async move {
        post_json(
            &addr,
            &token,
            "/api/apps/system/agents/stop",
            &json!({ "agent_id": stopping_agent }).to_string(),
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(20), gap.entered.notified())
        .await
        .unwrap();
    // Use the panic end operation directly: finish_task_ended would wait on
    // finish_live_stop's lock, held by the paused Stop.
    if task_ended {
        crate::api::agent_plane::arm_task_fault(&home.data, crate::api::agent_plane::TASK_ENDED);
        let ended = crate::api::agent_plane::end_plane_guests_after_task_panic(&home.data).await;
        assert!(ended
            .iter()
            .any(|guest| guest.session_id == session && guest.ended));
    }
    assert!(crate::api::agent_plane::end_live_listener_and_wait_for_test(&home.data).await);
    gap.release.notify_one();
    let (status, body) = stop.await.unwrap();
    crate::api::agent_plane::clear_task_fault(&home.data);
    assert_eq!(status, 200, "{body}");
    assert!(body.contains(session), "lost the stopped session: {body}");
    assert!(runtime
        .get_capsule(session)
        .await
        .is_none_or(|guest| guest.ended_at.is_some()));
    let (store, _, _) = runtime.instance_authority_plane().unwrap();
    if let Some(ask) = ask {
        assert!(store.get_request(&ask).await.unwrap().is_denied());
    }
    assert!(stopped_rows(&home.data)
        .iter()
        .any(|row| row.result == "ok" && row.reason.contains(&agent)));
    gateway.shutdown().await;
}

/// A live listener's attach refusal remains an error and leaves the guest running.
#[tokio::test]
async fn stop_does_not_bypass_live_attach_refusal() {
    let (home, dir) = live_home();
    let agent = home.create_agent("Attach", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).unwrap();
    let session = "session-attach-refusal";
    runtime
        .register_capsule(planted_capsule(session, &agent, false))
        .await;
    let ask = plant_pending(&home, session, &agent).await;
    let path = crate::api::agent_plane::coords_path(&home.data);
    let original = std::fs::read(&path).unwrap();
    let mut coords: Value = serde_json::from_slice(&original).unwrap();
    coords["attach_secret"] = json!("wrong-secret");
    std::fs::write(&path, serde_json::to_vec(&coords).unwrap()).unwrap();
    let (status, body) = post_json(
        &gateway.addr,
        &system_token(&home),
        "/api/apps/system/agents/stop",
        &json!({ "agent_id": agent }).to_string(),
    )
    .await;
    std::fs::write(&path, original).unwrap();
    assert_eq!(status, 500, "{body}");
    assert!(runtime
        .get_capsule(session)
        .await
        .unwrap()
        .ended_at
        .is_none());
    let (store, _, _) = runtime.instance_authority_plane().unwrap();
    assert!(store.get_request(&ask).await.unwrap().is_denied());
    assert!(stopped_rows(&home.data)
        .iter()
        .any(|row| row.result == "failed" && row.reason.contains(&agent)));
    gateway.shutdown().await;
}

#[tokio::test]
async fn stop_dropped_reply_is_failed_on_a_live_listener() {
    dropped_stop_reply(false, false, false).await;
}

#[tokio::test]
async fn retire_dropped_reply_keeps_the_agent_on_a_live_listener() {
    dropped_stop_reply(true, false, false).await;
}

#[tokio::test]
async fn stop_dropped_reply_is_failed_after_listener_exit() {
    dropped_stop_reply(false, true, false).await;
}

#[tokio::test]
async fn retire_dropped_reply_keeps_the_agent_after_listener_exit() {
    dropped_stop_reply(true, true, false).await;
}

#[tokio::test]
async fn stop_dropped_reply_with_task_ended_is_failed() {
    dropped_stop_reply(false, true, true).await;
}

#[tokio::test]
async fn retire_dropped_reply_with_task_ended_keeps_agent() {
    dropped_stop_reply(true, true, true).await;
}

async fn dropped_stop_reply(retire: bool, end_listener: bool, task_ended: bool) {
    let (home, dir) = live_home();
    let agent = home.create_agent("Reply", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).unwrap();
    let session = "session-dropped-stop-reply";
    runtime
        .register_capsule(planted_capsule(session, &agent, false))
        .await;
    let ask = plant_pending(&home, session, &agent).await;
    super::seams::arm_grant_kind(&home.data, "drop-stop-reply");
    let gap = end_listener
        .then(|| super::super::gateway_agents::arm_route_pause(&home.data, "stop-send-error"));
    let addr = gateway.addr.clone();
    let token = system_token(&home);
    let stopping_agent = agent.clone();
    let stop = tokio::spawn(async move {
        let route = if retire {
            "/api/apps/system/agents/retire"
        } else {
            "/api/apps/system/agents/stop"
        };
        post_json(
            &addr,
            &token,
            route,
            &json!({ "agent_id": stopping_agent }).to_string(),
        )
        .await
    });
    if let Some(gap) = gap {
        tokio::time::timeout(Duration::from_secs(20), gap.entered.notified())
            .await
            .unwrap();
        assert!(crate::api::agent_plane::end_live_listener_and_wait_for_test(&home.data).await);
        if task_ended {
            crate::api::agent_plane::arm_task_fault(
                &home.data,
                crate::api::agent_plane::TASK_ENDED,
            );
        }
        gap.release.notify_one();
    }
    let (status, body) = stop.await.unwrap();
    if task_ended {
        crate::api::agent_plane::clear_task_fault(&home.data);
    }
    assert_eq!(status, 500, "{body}");
    assert_eq!(
        crate::api::agent_plane::listener_is_listening(&home.data),
        !end_listener
    );
    assert!(crate::api::agent_plane::task_fault(&home.data).is_none());
    assert!(runtime
        .get_capsule(session)
        .await
        .is_none_or(|guest| guest.ended_at.is_some()));
    let (store, _, _) = runtime.instance_authority_plane().unwrap();
    assert!(store.get_request(&ask).await.unwrap().is_denied());
    if retire {
        let record = crate::auth::stored_principal_record(&home.data, &agent)
            .unwrap()
            .unwrap();
        assert!(record.retired_at.is_none());
    } else {
        assert!(stopped_rows(&home.data)
            .iter()
            .any(|row| row.result == "failed" && row.reason.contains(&agent)));
    }
    gateway.shutdown().await;
}

#[tokio::test]
async fn retire_task_fault_denies_the_waiting_ask() {
    let (home, dir) = live_home();
    let agent = home.create_agent("Fault", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).unwrap();
    let session = "session-retire-task-fault";
    runtime
        .register_capsule(planted_capsule(session, &agent, false))
        .await;
    let ask = plant_pending(&home, session, &agent).await;
    crate::api::agent_plane::arm_task_fault(&home.data, "the plane did not stop the agent");
    let (status, body) = retire_agent(&gateway, &home, &agent).await;
    crate::api::agent_plane::clear_task_fault(&home.data);
    assert_eq!(status, 500, "{body}");
    let (store, _, _) = runtime.instance_authority_plane().unwrap();
    assert!(store.get_request(&ask).await.unwrap().is_denied());
    gateway.shutdown().await;
}

#[tokio::test]
async fn deny_agent_asks_keeps_other_sessions_pending() {
    let (home, dir) = live_home();
    let agent = home.create_agent("Scoped", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).unwrap();
    let session_a = "session-scoped-a";
    let session_b = "session-scoped-b";
    runtime
        .register_capsule(planted_capsule(session_a, &agent, false))
        .await;
    runtime
        .register_capsule(planted_capsule(session_b, &agent, false))
        .await;
    let ask_a = plant_pending(&home, session_a, &agent).await;
    let ask_b = plant_pending(&home, session_b, &agent).await;
    crate::api::agent_plane::deny_agent_asks(
        &home.data,
        &agent,
        Some(session_a),
        "unrecorded_start",
    )
    .await;
    let (store, _, _) = runtime.instance_authority_plane().unwrap();
    assert!(store.get_request(&ask_a).await.unwrap().is_denied());
    assert!(store.get_request(&ask_b).await.unwrap().is_pending());
    gateway.shutdown().await;
}

#[tokio::test]
async fn idle_stop_connect_error_after_listener_exit_returns_no_session() {
    stop_send_error_after_listener_exit(false).await;
}

#[tokio::test]
async fn stop_non_connect_error_after_listener_exit_settles_live_guest() {
    stop_send_error_after_listener_exit(true).await;
}

async fn stop_send_error_after_listener_exit(live: bool) {
    let (home, dir) = live_home();
    let agent = home.create_agent("Send", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).unwrap();
    let session = "session-before-stop-settle";
    let ask = if live {
        runtime
            .register_capsule(planted_capsule(session, &agent, false))
            .await;
        Some(plant_pending(&home, session, &agent).await)
    } else {
        None
    };
    let point = if live {
        super::seams::arm_grant_kind(&home.data, "drop-stop-before-settle");
        "stop-send-error"
    } else {
        super::seams::arm_grant_kind(&home.data, "stop-new-connection");
        "stop-before-send"
    };
    let gap = super::super::gateway_agents::arm_route_pause(&home.data, point);
    let addr = gateway.addr.clone();
    let token = system_token(&home);
    let stopping_agent = agent.clone();
    let stop = tokio::spawn(async move {
        post_json(
            &addr,
            &token,
            "/api/apps/system/agents/stop",
            &json!({ "agent_id": stopping_agent }).to_string(),
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(20), gap.entered.notified())
        .await
        .unwrap();
    if live {
        assert!(runtime
            .get_capsule(session)
            .await
            .unwrap()
            .ended_at
            .is_none());
    }
    assert!(crate::api::agent_plane::end_live_listener_and_wait_for_test(&home.data).await);
    gap.release.notify_one();
    let (status, body) = stop.await.unwrap();
    if let Some(ask) = ask {
        assert_eq!(status, 200, "{body}");
        let answer: Value = serde_json::from_str(&body).unwrap();
        assert!(
            answer["stopped"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["session_id"] == session),
            "{body}"
        );
        assert!(runtime
            .get_capsule(session)
            .await
            .is_none_or(|guest| guest.ended_at.is_some()));
        let (store, _, _) = runtime.instance_authority_plane().unwrap();
        assert!(store.get_request(&ask).await.unwrap().is_denied());
        assert!(stopped_rows(&home.data)
            .iter()
            .any(|row| row.session_id.as_deref() == Some(session) && row.result == "ok"));
    } else {
        assert_eq!(status, 409, "{body}");
        assert!(body.contains("agent_no_session"), "{body}");
        assert!(stopped_rows(&home.data)
            .iter()
            .all(|row| row.result != "failed"));
    }
    gateway.shutdown().await;
}

#[tokio::test]
async fn stop_before_settle_drop_on_live_listener_fails_closed() {
    live_listener_stop_failure(false).await;
}

#[tokio::test]
async fn stop_with_mismatched_live_coords_fails_closed() {
    live_listener_stop_failure(true).await;
}

async fn live_listener_stop_failure(mismatch: bool) {
    let (home, dir) = live_home();
    let agent = home.create_agent("Unreachable", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).unwrap();
    let session = "session-live-listener-failure";
    runtime
        .register_capsule(planted_capsule(session, &agent, false))
        .await;
    let ask = plant_pending(&home, session, &agent).await;
    let path = crate::api::agent_plane::coords_path(&home.data);
    let original = std::fs::read(&path).unwrap();
    if mismatch {
        let mut coords: Value = serde_json::from_slice(&original).unwrap();
        coords["api_url"] = json!("http://127.0.0.1:0");
        std::fs::write(&path, serde_json::to_vec(&coords).unwrap()).unwrap();
    } else {
        super::seams::arm_grant_kind(&home.data, "drop-stop-before-settle");
    }
    let (status, body) = post_json(
        &gateway.addr,
        &system_token(&home),
        "/api/apps/system/agents/stop",
        &json!({ "agent_id": agent }).to_string(),
    )
    .await;
    std::fs::write(&path, original).unwrap();
    assert_eq!(status, 500, "{body}");
    assert!(crate::api::agent_plane::listener_is_listening(&home.data));
    assert!(runtime
        .get_capsule(session)
        .await
        .unwrap()
        .ended_at
        .is_none());
    let (store, _, _) = runtime.instance_authority_plane().unwrap();
    assert!(store.get_request(&ask).await.unwrap().is_denied());
    assert!(stopped_rows(&home.data)
        .iter()
        .any(|row| row.result == "failed" && row.reason.contains(&agent)));
    gateway.shutdown().await;
}

#[tokio::test]
async fn stop_post_dispatch_already_stopped_fails_closed() {
    post_dispatch_already_stopped(false).await;
}

#[tokio::test]
async fn retire_post_dispatch_already_stopped_keeps_agent() {
    post_dispatch_already_stopped(true).await;
}

async fn post_dispatch_already_stopped(retire: bool) {
    let (home, dir) = live_home();
    let agent = home.create_agent("Already", &sign_probe(&dir));
    let gateway = Gateway::start(&home.data).await;
    let runtime = crate::api::agent_plane::plane_runtime(&home.data).unwrap();
    let session = "session-post-dispatch-already-stopped";
    runtime
        .register_capsule(planted_capsule(session, &agent, false))
        .await;
    let ask = plant_pending(&home, session, &agent).await;
    super::seams::arm_grant_kind(&home.data, "drop-stop-before-settle");
    let gap = super::super::gateway_agents::arm_route_pause(&home.data, "stop-send-error");
    let addr = gateway.addr.clone();
    let token = system_token(&home);
    let stopping_agent = agent.clone();
    let stop = tokio::spawn(async move {
        let route = if retire {
            "/api/apps/system/agents/retire"
        } else {
            "/api/apps/system/agents/stop"
        };
        post_json(
            &addr,
            &token,
            route,
            &json!({ "agent_id": stopping_agent }).to_string(),
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(20), gap.entered.notified())
        .await
        .unwrap();
    assert!(crate::api::agent_plane::end_live_listener_and_wait_for_test(&home.data).await);
    let first = runtime.arm_stop_before_rows(&agent);
    gap.release.notify_one();
    tokio::time::timeout(Duration::from_secs(20), first.entered.notified())
        .await
        .unwrap();
    let second = runtime.arm_stop_before_rows(&agent);
    first.release.notify_one();
    tokio::time::timeout(Duration::from_secs(20), second.entered.notified())
        .await
        .unwrap();
    // The retiring stop has collected the live ID. End it before ready is read,
    // forcing 200 already: stopped rather than the earlier no-session 404.
    runtime.end_planted_session_for_test(session).await;
    second.release.notify_one();
    let (status, body) = stop.await.unwrap();
    let (store, _, _) = runtime.instance_authority_plane().unwrap();
    let denied = store.get_request(&ask).await.unwrap().is_denied();
    let kept = if retire {
        crate::auth::stored_principal_record(&home.data, &agent)
            .unwrap()
            .unwrap()
            .retired_at
            .is_none()
    } else {
        stopped_rows(&home.data)
            .iter()
            .any(|row| row.result == "failed" && row.reason.contains(&agent))
    };
    gateway.shutdown().await;
    assert_eq!(status, 500, "{body}");
    assert!(denied, "the waiting ask is denied");
    assert!(kept, "the failed stop is recorded or retirement stays open");
}

/// Home's agent Runtime, started as Home starts it. A guest it runs is in a
/// process of its own, below this one.
#[cfg(all(
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_started_agent_runtime_runs_a_guest_in_its_own_process() {
    use crate::worker_load_installed_tests::{
        children, install_worker, parked_guest, worker_binary,
    };
    use elastos_compute::ComputeProvider;
    let name = "api::gateway::gateway_tests::agent_plane::the_started_agent_runtime_runs_a_guest_in_its_own_process";
    if !crate::binaries::run_isolated_with(name, &[crate::binaries::Needs::Worker]) {
        return;
    }
    let home = Home::open();
    install_worker(&home.data, worker_binary());
    let plane = crate::api::agent_plane::start(&home.data, None)
        .await
        .unwrap();
    let guests = plane.runtime.component_guests().unwrap();
    let mut manifest: elastos_common::CapsuleManifest = serde_json::from_str(
        &crate::runtime::tests::component_manifest_json("agent-guest"),
    )
    .unwrap();
    elastos_common::name_app_interfaces(&mut manifest);
    let before = children();
    let handle = guests
        .load_admitted(parked_guest(), manifest)
        .await
        .unwrap();
    guests.start(&handle).await.unwrap();
    assert_eq!(children().difference(&before).count(), 1);
    guests.stop(&handle).await.unwrap();
    assert_eq!(children(), before);
    plane.shutdown().await;
}
