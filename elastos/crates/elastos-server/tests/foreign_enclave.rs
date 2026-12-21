//! The signed launch, write and detach all run in the built server.
#![cfg(all(
    unix,
    not(elastos_unsupported_os_check),
    any(target_os = "macos", target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
use elastos_runtime::auth::{AuthSessionGrantV1, ProofBinding};
use elastos_server::{api::gateway::*, auth};
use serde_json::{json, Value};
use std::process::{Child, Command};
use std::{env, fs, net::TcpListener, os::unix::process::CommandExt, time::Duration};

struct Group(Child);
impl Drop for Group {
    fn drop(&mut self) {
        unsafe { libc::kill(-(self.0.id() as i32), libc::SIGKILL) };
        let _ = self.0.wait();
    }
}
fn wait<T>(mut poll: impl FnMut() -> Option<T>) -> T {
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    while std::time::Instant::now() < deadline {
        if let Some(value) = poll() {
            return value;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("Home did not reach the expected state")
}

#[test]
fn guest_without_manager() -> anyhow::Result<()> {
    run(Launch::Missing)
}

#[test]
fn guest_write_is_encrypted_until_detach() -> anyhow::Result<()> {
    run(Launch::Standalone)
}

#[test]
fn managed_guest_wipes_when_parent_revokes_session() -> anyhow::Result<()> {
    run(Launch::Managed)
}

#[test]
fn signed_guest_runtime_wipes_idle_slot_on_revocation() -> anyhow::Result<()> {
    run(Launch::Router)
}

enum Launch {
    Missing,
    Router,
    Standalone,
    Managed,
}

// Keep the WAT offsets and the launch fixture together.
fn run(launch: Launch) -> anyhow::Result<()> {
    let managed = matches!(launch, Launch::Managed);
    use std::sync::Arc;
    let home = tempfile::tempdir()?;
    let relative = if cfg!(target_os = "macos") {
        "Library/Application Support/elastos"
    } else {
        ".local/share/elastos"
    };
    let data = home.path().join(relative);
    let child = data.join("managed-runtimes/home/home");
    let runtime_data = if managed {
        child.join(relative)
    } else {
        data.clone()
    };
    fs::create_dir_all(data.join("bin"))?;
    // An inert provider makes fall-through incapable of satisfying the proof.
    fs::write(
        data.join("bin/localhost-provider"),
        b"localhost-provider-stub\n",
    )?;
    let platform = elastos_server::setup::detect_platform();
    let components = json!({"external":{"localhost-provider":{
        "install_path":"bin/localhost-provider","platforms":{(platform):{
            "checksum":"sha256:fe4d4ae6392aba6ebd7b7b954f970c4f96b28335d86da2aa1eff3dfa1bfe0dcf",
            "install_path":"bin/localhost-provider"}},
        "provider_runtime":{"role":"provider","substrate":"native","runtime_abi":"elastos.provider-stdio/v1",
            "execution":"native-provider","provides":"localhost://"}}},"capsules":{},"profiles":{}});
    let config = data.join("components.json");
    fs::write(&config, components.to_string())?;
    let cli = |args: &str| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_elastos"));
        command
            .args(args.split_whitespace())
            .current_dir(home.path())
            .env_clear()
            .env("ELASTOS_COMPONENTS_MANIFEST", &config)
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", home.path())
            .process_group(0);
        if managed && args.starts_with("serve ") {
            let (_, did) = elastos_identity::load_or_create_did(&data).unwrap();
            command
                .env("HOME", &child)
                .env("XDG_DATA_HOME", child.join(".local/share"))
                .env("ELASTOS_RUNTIME_KIND", "managed-home")
                .env("ELASTOS_ALLOW_SUBORDINATE_RUNTIME_HOST", "1")
                .env("ELASTOS_CAPSULE_BIN_DIR", data.join("bin"))
                .env("ELASTOS_HOME_LAUNCH_TRUSTED_AUTH_DATA_DIR", &data)
                .env("ELASTOS_HOME_LAUNCH_TRUSTED_SIGNER_DID", did);
        }
        Group(command.spawn().unwrap())
    };
    for args in [
        "config set dev_mode true",
        "setup --host-trust wci-operated --max-storage-bytes 67108864 --list --isolated",
    ] {
        let mut child = cli(args);
        assert!(wait(|| child.0.try_wait().unwrap()).success());
    }
    let now = auth::now_ts();
    let binding = ProofBinding::evm_account(20, &format!("0x{}", "1".repeat(40)), now);
    let guest = auth::upsert_principal_for_binding_as_role(
        &data,
        binding,
        "person:local:visitor".into(),
        auth::RuntimePrincipalRole::Guest,
        now,
    )?;
    auth::store_session_grant(
        &data,
        AuthSessionGrantV1 {
            schema: AuthSessionGrantV1::SCHEMA.into(),
            grant_id: "grant:visitor".into(),
            session_id: "auth:visitor".into(),
            principal_id: guest.principal_id.clone(),
            proof_binding_id: guest.proof_binding_id.clone(),
            issued_at: now,
            expires_at: now + 600,
            apps: vec!["home".into()],
        },
    )?;
    static ENV: std::sync::Once = std::sync::Once::new();
    ENV.call_once(|| {
        env::set_var("ELASTOS_GATEWAY_OWNED_HOME_TERMINAL", "1");
        env::set_var(HOME_CLI_AUTH_CONTEXT_PRINCIPAL_ID_ENV, guest.principal_id);
        env::set_var(HOME_CLI_AUTH_CONTEXT_SESSION_ID_ENV, "auth:visitor");
        env::set_var(HOME_CLI_AUTH_CONTEXT_GRANT_ID_ENV, "grant:visitor");
        env::set_var(
            HOME_CLI_AUTH_CONTEXT_PROOF_BINDING_ID_ENV,
            guest.proof_binding_id,
        );
    });
    let grant = issue_gateway_owned_home_cli_launch_token(&data, "bus-v1-conformance")?.unwrap();
    let app = home.path().join("guest");
    fs::create_dir(&app)?;
    let mut manifest: Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/components/bus-v1/capsule.json"
    ))?;
    manifest["capabilities"] = json!(["localhost://Local/note"]);
    fs::write(app.join("capsule.json"), manifest.to_string())?;
    let secret = "private!".repeat(4096);
    let body = json!({"content":secret}).to_string();
    // Reuse the v1 canonical ABI. A second, ungranted read keeps the writer alive.
    let src = include_str!("../../../tests/fixtures/components/non-agent-model.wat");
    let (head, tail) = src.split_once("    (data (i32.const 256)").unwrap();
    let (_, tail) = tail.split_once("    (func $copy").unwrap();
    let (middle, tail) = tail.split_once("    (func (export \"run\")").unwrap();
    let (_, end) = tail.split_once("  (core instance $guest-i").unwrap();
    let wat=format!(r#"{head}
    (data (i32.const 256) "localhost://Local/note")
    (data (i32.const 288) "write")
    (data (i32.const 296) "read")
    (data (i32.const 32768) "{}")
    (func $copy{middle}
    (func (export "run") (result i32)
      (i32.store (i32.const 352) (i32.const 288)) (i32.store (i32.const 356) (i32.const 5))
      i32.const 256 i32.const 22 i32.const 352 i32.const 1 i32.const 288 i32.const 5 i32.const 512 call $request
      i32.const 512 i32.load8_u if unreachable end
      i32.const 256 i32.const 22 i32.const 288 i32.const 5 i32.const 32768 i32.const {}
      i32.const 1 i32.const 520 i32.load i32.const 524 i32.load i32.const 768 call $invoke
      i32.const 768 i32.load8_u if unreachable end
      (i32.store (i32.const 352) (i32.const 296)) (i32.store (i32.const 356) (i32.const 4))
      i32.const 256 i32.const 22 i32.const 352 i32.const 1 i32.const 296 i32.const 4 i32.const 512 call $request
      i32.const 0))
  (core instance $guest-i{end}"#,body.replace('"',"\\22"),body.len()).replace("(export \"memory\") 1","(export \"memory\") 2");
    fs::write(
        app.join(manifest["entrypoint"].as_str().unwrap()),
        wat::parse_str(wat)?,
    )?;
    let request = json!({"path":app,"launch_grant":grant});
    if matches!(launch, Launch::Missing | Launch::Router) {
        use axum::{Extension, Json};
        use elastos_server::{api::routes, runtime::Runtime};
        return tokio::runtime::Runtime::new()?.block_on(async {
            let storage =
                elastos_storage::providers::LocalFSProvider::new(data.join("storage")).await?;
            let component = elastos_compute::providers::ComponentProvider::new();
            let rt = Arc::new(Runtime::with_providers_and_component(
                Arc::new(storage),
                vec![],
                Some(Arc::new(component)),
            ));
            rt.configure_capsule_admission(&data, &[], true).await?;
            let audit = Arc::new(elastos_runtime::primitives::audit::AuditLog::new());
            if matches!(launch, Launch::Router) {
                return router_guest(rt, audit, data, request, secret).await;
            }
            let result = routes::launch_capsule(
                Extension(rt.clone()),
                Extension(audit),
                Extension(Some(data.clone())),
                None,
                Json(serde_json::from_value(request)?),
            )
            .await;
            assert_eq!(
                result.err().map(|e| e.1).as_deref(),
                Some("Guest storage is unavailable.")
            );
            assert!(rt.list_capsules().await.is_empty());
            Ok(())
        });
    }
    if managed {
        fs::create_dir_all(&runtime_data)?;
        fs::copy(&config, runtime_data.join("components.json"))?;
        fs::write(runtime_data.join("config.toml"), "dev_mode = true\n")?;
    }
    let addr = TcpListener::bind("127.0.0.1:0")?.local_addr()?;
    let mut server = cli(&format!("serve -a {addr} --storage-path storage"));
    // A 3 s HTTP request fits inside the 60 s polling deadline.
    let client = reqwest::blocking::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()?;
    let url = |path: &str| format!("http://{addr}/api/{path}");
    wait(|| {
        assert!(server.0.try_wait().unwrap().is_none());
        client.get(url("health")).send().ok()
    });
    let coords: Value =
        serde_json::from_slice(&fs::read(runtime_data.join("runtime-coords.json"))?)?;
    let post = |path: &str, token: &str, body: Value| {
        let req = client.post(url(path)).json(&body);
        let response = if token.is_empty() {
            req
        } else {
            req.bearer_auth(token)
        }
        .send()
        .unwrap();
        assert!(
            response.status().is_success(),
            "{path} {}",
            response.text().unwrap()
        );
        response
    };
    let attach = || {
        let body = json!({"secret":coords["attach_secret"],"scope":"shell"});
        post("auth/attach", "", body).json::<Value>().unwrap()["token"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let token = attach();
    let id = post("capsules", &token, request).json::<Value>()?["id"].clone();
    let root = runtime_data.join("enclaves");
    assert!(root.is_dir(), "guest admission did not create an enclave");
    assert_eq!(fs::read_dir(&root)?.count(), 1);
    let slot = fs::read_dir(&root)?.next().unwrap()?.path();
    let pending = wait(|| {
        let rows = client
            .get(url("capability/pending"))
            .bearer_auth(&token)
            .send()
            .ok()?
            .json::<Value>()
            .ok()?;
        rows["requests"]
            .as_array()?
            .iter()
            .find(|r| r["session_id"] == id)
            .cloned()
    });
    post(
        "capability/grant",
        &token,
        json!({"request_id":pending["request_id"]}),
    );
    let file = slot.join("note");
    let held = wait(|| fs::File::open(&file).ok());
    let raw = fs::read(&file)?;
    assert!(raw.starts_with(b"ELENCF01\x01") && raw.len() == secret.len() + 37);
    for item in fs::read_dir(&slot)? {
        assert!(!fs::read(item?.path())?
            .windows(32)
            .any(|w| w == &secret.as_bytes()[..32]));
    }
    assert!(!data.join("Local/note").exists());
    if managed {
        assert!(!runtime_data.join("Local/note").exists());
        auth::revoke_session_grant(&data, "auth:visitor", auth::now_ts())?;
        wait(|| (!slot.exists()).then_some(()));
        assert_eq!(
            client
                .get(url("capability/pending"))
                .bearer_auth(&token)
                .send()?
                .status(),
            401
        );
    } else {
        for caller in [attach(), token.clone()] {
            assert_eq!(post("auth/detach", &caller, Value::Null).status(), 204);
            assert_eq!(slot.exists(), caller != token);
        }
    }
    assert_eq!(held.metadata()?.len(), 0);
    assert!(client.get(url("health")).send()?.status().is_success());
    Ok(())
}

// Drive the same bearer middleware, signed launch and Component worker without a TCP listener.
async fn router_guest(
    rt: std::sync::Arc<elastos_server::runtime::Runtime>,
    audit: std::sync::Arc<elastos_runtime::primitives::audit::AuditLog>,
    data: std::path::PathBuf,
    request: Value,
    secret: String,
) -> anyhow::Result<()> {
    use axum::{body::Body, http::Request, Extension};
    use elastos_runtime::{
        capability::{
            pending::GrantDuration, CapabilityManager, CapabilityStore, PendingRequestStore,
            TokenConstraints,
        },
        primitives::metrics::MetricsManager,
        provider::ProviderRegistry,
        session::{SessionRegistry, SessionType},
    };
    use elastos_server::api::{
        middleware::{auth_middleware, ApiState},
        routes,
    };
    use std::sync::Arc;
    use tower::ServiceExt;
    let host = elastos_server::enclave::start_host_enclaves(&data).unwrap();
    assert!(rt.enclaves.set(host.manager.clone()).is_ok());
    let sessions = Arc::new(SessionRegistry::new(audit.clone()));
    let shell = sessions.create_session(SessionType::Shell, None).await;
    let manager = Arc::new(CapabilityManager::new(
        Arc::new(CapabilityStore::new()),
        audit.clone(),
        Arc::new(MetricsManager::new()),
    ));
    let pending = Arc::new(PendingRequestStore::new(audit.clone()));
    rt.set_provider_registry(
        Arc::new(ProviderRegistry::new()),
        manager.clone(),
        pending.clone(),
        data.clone(),
    )
    .await;
    let router = axum::Router::new()
        .route("/api/capsules", axum::routing::post(routes::launch_capsule))
        .layer(Extension(rt.clone()))
        .layer(Extension(audit))
        .layer(Extension(Some(data.clone())))
        .layer(axum::middleware::from_fn_with_state(
            ApiState {
                session_registry: sessions.clone(),
            },
            auth_middleware,
        ));
    let req = Request::post("/api/capsules")
        .header("authorization", format!("Bearer {}", shell.token))
        .header("content-type", "application/json")
        .body(Body::from(request.to_string()))?;
    // One 30 s deadline covers launch, one write and the 1 s idle check.
    tokio::time::timeout(Duration::from_secs(30), async {
        let response = router.oneshot(req).await.unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 4096).await?;
        assert!(
            status.is_success(),
            "{status} {}",
            String::from_utf8_lossy(&body)
        );
        let launched: Value = serde_json::from_slice(&body)?;
        let id = launched["id"].as_str().unwrap();
        let ask = loop {
            if let Some(ask) = pending.list_session_pending(id).await.pop() {
                break ask;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        let token = manager.grant(
            id,
            ask.resource,
            ask.action,
            TokenConstraints::default(),
            None,
        );
        pending
            .grant_request(ask.id.as_str(), token.clone(), GrantDuration::Session)
            .await
            .unwrap();
        let slot = fs::read_dir(data.join("enclaves"))?.next().unwrap()?.path();
        let file = slot.join("note");
        while !file.try_exists()? {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let held = fs::File::open(&file)?;
        let raw = fs::read(&file)?;
        assert!(raw.starts_with(b"ELENCF01\x01") && raw.len() == secret.len() + 37);
        assert!(!raw.windows(32).any(|w| w == &secret.as_bytes()[..32]));
        auth::revoke_session_grant(&data, "auth:visitor", auth::now_ts())?;
        while slot.try_exists()? || manager.can_still_validate(&token).await {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(held.metadata()?.len(), 0);
        assert!(sessions.validate_token(&shell.token).await.is_some());
        Ok(())
    })
    .await?
}
