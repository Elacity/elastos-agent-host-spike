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
    run(false)
}

#[test]
fn guest_write_is_encrypted_until_detach() -> anyhow::Result<()> {
    run(true)
}

// Keep the WAT offsets and the launch fixture together.
fn run(live: bool) -> anyhow::Result<()> {
    use std::sync::Arc;
    let home = tempfile::tempdir()?;
    let data = home.path().join(if cfg!(target_os = "macos") {
        "Library/Application Support/elastos"
    } else {
        ".local/share/elastos"
    });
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
        Group(
            Command::new(env!("CARGO_BIN_EXE_elastos"))
                .args(args.split_whitespace())
                .current_dir(home.path())
                .env_clear()
                .env("ELASTOS_COMPONENTS_MANIFEST", &config)
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", home.path())
                .process_group(0)
                .spawn()
                .unwrap(),
        )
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
    if !live {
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
    let coords: Value = serde_json::from_slice(&fs::read(data.join("runtime-coords.json"))?)?;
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
    let root = data.join("enclaves");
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
    for caller in [attach(), token.clone()] {
        assert_eq!(post("auth/detach", &caller, Value::Null).status(), 204);
        assert_eq!(slot.exists(), caller != token);
    }
    assert_eq!(held.metadata()?.len(), 0);
    assert!(client.get(url("health")).send()?.status().is_success());
    Ok(())
}
