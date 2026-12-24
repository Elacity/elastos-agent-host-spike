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
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::{env, fs, os::unix::process::CommandExt, time::Duration};

#[path = "fixtures/app_worker.rs"]
mod app_worker;
#[path = "fixtures/copied_program.rs"]
mod copied_program;
#[path = "fixtures/held_port.rs"]
mod held_port;

/// The guest's file. Its name must not outlive it either.
const FILE: &str = "tax-return.pdf";
const FILE_URI: &str = "localhost://Local/tax-return.pdf";
/// On the disk a guest's file has a number. Its name stays in memory.
const ON_DISK: &str = "0";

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
fn managed_serve_leaves_the_gateway_update_journal_to_its_owner() -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    visitor_env();
    let temp = tempfile::tempdir()?;
    let parent = temp.path().canonicalize()?;
    // Not in the data folder itself: on a Mac its name is that of `ElastOS`.
    let program = parent.join("program");
    fs::create_dir(&program)?;
    let binary = program.join("elastos");
    copied_program::copy_program(env!("CARGO_BIN_EXE_elastos").as_ref(), &binary, 0o755);
    let journal = program.join(".elastos.update-journal.json");
    let record = json!({"schema":"elastos.install-transaction/v3","transaction_id":"a".repeat(32),
        "phase":"committed","binary_basename":"elastos","data_dir":parent,"entries":[]})
    .to_string();
    fs::write(&journal, &record)?;
    fs::set_permissions(&journal, fs::Permissions::from_mode(0o600))?;
    let home = parent.join("managed-runtimes/home/home");
    let data = home.join(if cfg!(target_os = "macos") {
        "Library/Application Support/elastos"
    } else {
        ".local/share/elastos"
    });
    let slots = data.join("enclaves");
    fs::create_dir_all(&slots)?;
    fs::set_permissions(&slots, fs::Permissions::from_mode(0o700))?;
    let abandoned = slots.join("stray");
    fs::write(&abandoned, b"abandoned")?;
    let run = |subordinate: bool| -> anyhow::Result<String> {
        let stderr = parent.join("error");
        let mut command = Command::new(&binary);
        command
            .env_clear()
            .env("HOME", &home)
            .env("XDG_DATA_HOME", home.join(".local/share"))
            .env("PATH", "/usr/bin:/bin")
            .current_dir(&parent)
            .args(["serve", "--capsule", "missing"])
            .stderr(fs::File::create(&stderr)?)
            .process_group(0);
        if subordinate {
            command
                .env("ELASTOS_ALLOW_SUBORDINATE_RUNTIME_HOST", "1")
                .env("ELASTOS_RUNTIME_KIND", "managed-home")
                .env("ELASTOS_HOME_LAUNCH_TRUSTED_AUTH_DATA_DIR", &parent);
        }
        let mut child = Group(command.spawn()?);
        assert!(!wait(|| child.0.try_wait().unwrap()).success());
        Ok(fs::read_to_string(stderr)?)
    };
    let ordinary = run(false)?;
    assert!(
        ordinary.contains("Installation recovery belongs to a different Home."),
        "{ordinary}"
    );
    let lock = elastos_server::host_lock::acquire_host_process_lock(&data, "serve", "fixture")?;
    fs::write(&abandoned, b"abandoned")?;
    let refused = run(true)?;
    assert!(
        refused.contains("another ElastOS host already owns"),
        "{refused}"
    );
    assert!(abandoned.exists());
    let left = |root: &Path| -> anyhow::Result<PathBuf> {
        let copies = root.join("provider-copies");
        let stale = copies.join("elastos-provider-ABC123");
        fs::create_dir_all(&stale)?;
        for dir in [&copies, &stale] {
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        }
        let marker = stale.join(".copy-live.lock");
        fs::write(&marker, b"")?;
        fs::set_permissions(&marker, fs::Permissions::from_mode(0o600))?;
        Ok(marker)
    };
    let (own, marker) = (left(&data)?, left(&parent)?);
    drop(lock);
    let result = run(true)?;
    assert!(!abandoned.exists(), "{result}");
    assert!(
        !own.exists(),
        "a managed Runtime clears what its last run left under its own root"
    );
    assert!(
        marker.exists(),
        "only the primary host recovers its provider copies"
    );
    assert_eq!(fs::read_to_string(&journal)?, record);
    // The same environment cannot exempt a redirected data root.
    let outside = parent.join("other");
    fs::rename(&data, &outside)?;
    std::os::unix::fs::symlink(&outside, &data)?;
    let redirected = run(true)?;
    assert!(
        redirected.contains("Installation recovery belongs to a different Home."),
        "{redirected}"
    );
    assert!(marker.exists());
    assert!(elastos_server::host_lock::active_host_process(&data)?.is_none());
    Ok(())
}

#[test]
fn guest_without_manager() -> anyhow::Result<()> {
    run(Launch::Missing, End::Session)
}

#[test]
fn guest_write_is_encrypted_until_detach() -> anyhow::Result<()> {
    run(Launch::Standalone, End::Session)
}

#[test]
fn managed_guest_wipes_when_parent_revokes_session() -> anyhow::Result<()> {
    run(Launch::Managed, End::Session)
}

#[test]
fn signed_guest_runtime_wipes_idle_slot_on_revocation() -> anyhow::Result<()> {
    run(Launch::Router, End::Session)
}

#[test]
fn killed_host_leaves_ciphertext_that_the_next_start_wipes() -> anyhow::Result<()> {
    run(Launch::Standalone, End::HostKilled)
}

#[test]
fn killed_managed_guest_is_wiped_when_home_starts_without_an_app() -> anyhow::Result<()> {
    run(Launch::Managed, End::HostKilled)
}

#[test]
fn stopped_host_wipes_guest_files_before_it_exits() -> anyhow::Result<()> {
    run(Launch::Standalone, End::HostStopped)
}

#[test]
fn guest_app_reads_back_what_it_wrote() -> anyhow::Result<()> {
    run(Launch::Standalone, End::ReadBack)
}

#[test]
fn crashed_guest_app_is_wiped_while_home_keeps_running() -> anyhow::Result<()> {
    run(Launch::Standalone, End::AppTrapped)
}

#[test]
fn installed_home_wipes_guest_files_at_sign_out() -> anyhow::Result<()> {
    installed_home(End::Session)
}

#[test]
fn installed_home_killed_mid_session_leaves_nothing_readable() -> anyhow::Result<()> {
    installed_home(End::HostKilled)
}

#[test]
fn managed_runtime_wipes_guest_files_when_its_gateway_is_killed() -> anyhow::Result<()> {
    installed_home(End::HostStopped)
}

#[test]
fn ordinary_home_still_opens_a_guests_app_without_guest_storage() -> anyhow::Result<()> {
    run(Launch::Everyday, End::Session)
}

enum Launch {
    Missing,
    Router,
    Standalone,
    Managed,
    Everyday,
}

#[derive(PartialEq)]
enum End {
    Session,
    ReadBack,
    AppTrapped,
    HostStopped,
    HostKilled,
}

/// What a scan of a Home that runs meanwhile reads. A file that vanished holds
/// nothing. Any other error fails the test, because a scan with a gap proves
/// nothing.
fn seen<T>(result: std::io::Result<T>) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => panic!("the scan has a gap: {error}"),
    }
}

/// Every file under `dir` that holds `needle` in its bytes or its name, links
/// not followed.
fn readable_copies(dir: &std::path::Path, needle: &[u8]) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    for item in seen(fs::read_dir(dir)).into_iter().flatten() {
        let item = item.unwrap();
        let path = item.path();
        let Some(kind) = seen(item.file_type()) else {
            continue;
        };
        let holds = |bytes: &[u8]| bytes.windows(needle.len()).any(|w| w == needle);
        if holds(item.file_name().as_encoded_bytes()) {
            found.push(path);
        } else if kind.is_dir() {
            found.extend(readable_copies(&path, needle));
        } else if kind.is_file() && seen(fs::read(&path)).is_some_and(|b| holds(&b)) {
            found.push(path);
        }
    }
    found
}

/// A new passkey's answer to `challenge`. The key is the P-256 base point: only
/// signing in again would need its private half.
fn new_passkey(challenge: &str, origin: &str, id: &str) -> Value {
    use base64::{prelude::BASE64_URL_SAFE_NO_PAD as B64, Engine};
    use sha2::{Digest, Sha256};
    let mut data = Sha256::digest(b"localhost").to_vec();
    data.push(0x45);
    data.extend([0; 20]);
    data.extend((id.len() as u16).to_be_bytes());
    data.extend(id.as_bytes());
    data.extend(
        hex::decode(concat!(
            "a5010203262001215820",
            "6b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296",
            "225820",
            "4fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5"
        ))
        .unwrap(),
    );
    // CBOR: {"fmt": "none", "attStmt": {}, "authData": bytes}.
    let mut attestation = b"\xa3\x63fmt\x64none\x67attStmt\xa0\x68authData".to_vec();
    attestation.extend([0x58, u8::try_from(data.len()).unwrap()]);
    attestation.extend(data);
    let client = json!({"type":"webauthn.create","challenge":challenge,
        "origin":origin,"crossOrigin":false});
    let id = B64.encode(id);
    json!({"id":id,"rawId":id,"type":"public-key","response":{
        "clientDataJson":B64.encode(client.to_string()),
        "attestationObject":B64.encode(attestation)}})
}

/// Runtime's list of events says that a guest's app was given and used storage,
/// and names no file.
fn audit_names_no_file(events: &str) {
    for step in ["capability_requested", "capability_grant", "capability_use"] {
        assert!(events.contains(step), "{step}: {events}");
    }
    assert!(events.contains("\"localhost://Local\""), "{events}");
    assert!(!events.contains(FILE), "{events}");
}

/// Every file under `root`, by its path below it. Home removes the private copy
/// of an ended program in its own time, so a folder can vanish meanwhile.
fn tree(root: &std::path::Path) -> std::collections::BTreeSet<std::path::PathBuf> {
    fn walk(dir: &std::path::Path, found: &mut Vec<std::path::PathBuf>) {
        for item in seen(fs::read_dir(dir)).into_iter().flatten() {
            let item = item.unwrap();
            match seen(item.file_type()).map(|kind| kind.is_dir()) {
                Some(true) => walk(&item.path(), found),
                Some(false) => found.push(item.path()),
                None => {}
            }
        }
    }
    let mut found = Vec::new();
    walk(root, &mut found);
    let below = |path: std::path::PathBuf| path.strip_prefix(root).unwrap().to_owned();
    found.into_iter().map(below).collect()
}

fn find(dir: &std::path::Path, name: &str) -> Option<std::path::PathBuf> {
    fs::read_dir(dir).ok()?.flatten().find_map(|item| {
        let path = item.path();
        if item.file_name() == name {
            return Some(path);
        }
        path.is_dir().then(|| find(&path, name)).flatten()
    })
}

fn visitor_binding(now: u64) -> ProofBinding {
    ProofBinding::evm_account(20, &format!("0x{}", "1".repeat(40)), now)
}

/// Launch tokens read the visitor from this process's environment. Every test
/// calls this first, so no child starts while the environment changes.
fn visitor_env() {
    static ENV: std::sync::Once = std::sync::Once::new();
    ENV.call_once(|| {
        env::set_var("ELASTOS_GATEWAY_OWNED_HOME_TERMINAL", "1");
        env::set_var(
            HOME_CLI_AUTH_CONTEXT_PRINCIPAL_ID_ENV,
            "person:local:visitor",
        );
        env::set_var(HOME_CLI_AUTH_CONTEXT_SESSION_ID_ENV, "auth:visitor");
        env::set_var(HOME_CLI_AUTH_CONTEXT_GRANT_ID_ENV, "grant:visitor");
        env::set_var(
            HOME_CLI_AUTH_CONTEXT_PROOF_BINDING_ID_ENV,
            visitor_binding(0).id(),
        );
    });
}

/// Store one signed-in guest. Launch tokens for that session come from the
/// same environment the gateway's own Terminal uses.
fn sign_in_visitor(data: &std::path::Path) -> anyhow::Result<()> {
    let now = auth::now_ts();
    let binding = visitor_binding(now);
    let guest = auth::upsert_principal_for_binding_as_role(
        data,
        binding,
        "person:local:visitor".into(),
        auth::RuntimePrincipalRole::Guest,
        now,
    )?;
    auth::store_session_grant(
        data,
        AuthSessionGrantV1 {
            principal_did: None,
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
    assert_eq!(guest.proof_binding_id, visitor_binding(0).id());
    Ok(())
}

// Keep the WAT offsets and the launch fixture together.
fn run(launch: Launch, end: End) -> anyhow::Result<()> {
    visitor_env();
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
    app_worker::install_binary(&data);
    let components = json!({"external":{"localhost-provider":{
        "install_path":"bin/localhost-provider","platforms":{(platform):{
            "checksum":"sha256:fe4d4ae6392aba6ebd7b7b954f970c4f96b28335d86da2aa1eff3dfa1bfe0dcf",
            "install_path":"bin/localhost-provider"}},
        "provider_runtime":{"role":"provider","substrate":"native","runtime_abi":"elastos.provider-stdio/v1",
            "execution":"native-provider","provides":"localhost://"}}},"capsules":{},"profiles":{}});
    let config = data.join("components.json");
    fs::write(&config, components.to_string())?;
    let cli = |args: &str, as_child: bool| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_elastos"));
        command
            .args(args.split_whitespace())
            .current_dir(home.path())
            .env_clear()
            .env("ELASTOS_COMPONENTS_MANIFEST", &config)
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", home.path())
            .process_group(0);
        if as_child {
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
        if matches!(launch, Launch::Everyday) && args.starts_with("setup ") {
            continue;
        }
        let mut child = cli(args, false);
        assert!(wait(|| child.0.try_wait().unwrap()).success());
    }
    sign_in_visitor(&data)?;
    let grant = issue_gateway_owned_home_cli_launch_token(&data, "bus-v1-conformance")?.unwrap();
    let kept = data.join("Users/resident/kept.txt");
    fs::create_dir_all(kept.parent().unwrap())?;
    fs::write(&kept, b"resident file")?;
    let app = home.path().join("guest");
    fs::create_dir(&app)?;
    let mut manifest: Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/components/bus-v1/capsule.json"
    ))?;
    manifest["capabilities"] = json!([FILE_URI]);
    fs::write(app.join("capsule.json"), manifest.to_string())?;
    let secret = "private!".repeat(4096);
    let body = json!({"content":secret}).to_string();
    // Reuse the v1 canonical ABI. The guest writes, asks to read, reads, and
    // compares. A wrong expectation makes it trap, so the comparison is real.
    // 4096: read options. 32768: the write. 131072: the expected text, as the
    // read returns it. 262144: everything the host hands back.
    let src = include_str!("../../../tests/fixtures/components/non-agent-model.wat");
    let (head, tail) = src.split_once("    (data (i32.const 256)").unwrap();
    let (_, tail) = tail.split_once("    (func $copy").unwrap();
    let (middle, tail) = tail.split_once("    (func (export \"run\")").unwrap();
    let (_, rest) = tail.split_once("  (core instance $guest-i").unwrap();
    let mut expected = base64::Engine::encode(&base64::prelude::BASE64_STANDARD, &secret);
    if end == End::AppTrapped {
        expected.replace_range(..1, "_");
    }
    let wat = format!(
        r#"{head}
    (data (i32.const 256) "{FILE_URI}")
    (data (i32.const 288) "write")
    (data (i32.const 296) "read")
    (data (i32.const 4096) "{{\22check_revision\22:true}}")
    (data (i32.const 32768) "{body}")
    (data (i32.const 131072) "{expected}")
    (func $same (param $at i32) (result i32)
      (local $i i32)
      (loop $next
        local.get $i i32.const {expected_len} i32.eq if i32.const 1 return end
        local.get $at local.get $i i32.add i32.load8_u
        local.get $i i32.load8_u offset=131072
        i32.ne if i32.const 0 return end
        local.get $i i32.const 1 i32.add local.set $i
        br $next)
      unreachable)
    (func $returned (result i32)
      (local $at i32)
      i32.const 262144 local.set $at
      (loop $next
        local.get $at i32.const {expected_len} i32.add global.get $heap i32.gt_u
        if i32.const 0 return end
        local.get $at call $same if i32.const 1 return end
        local.get $at i32.const 1 i32.add local.set $at
        br $next)
      unreachable)
    (func $copy{middle}
    (func (export "run") (result i32)
      (i32.store (i32.const 352) (i32.const 288)) (i32.store (i32.const 356) (i32.const 5))
      i32.const 256 i32.const 32 i32.const 352 i32.const 1 i32.const 288 i32.const 5 i32.const 512 call $request
      i32.const 512 i32.load8_u if unreachable end
      i32.const 256 i32.const 32 i32.const 288 i32.const 5 i32.const 32768 i32.const {body_len}
      i32.const 1 i32.const 520 i32.load i32.const 524 i32.load i32.const 768 call $invoke
      i32.const 768 i32.load8_u if unreachable end
      (i32.store (i32.const 352) (i32.const 296)) (i32.store (i32.const 356) (i32.const 4))
      i32.const 256 i32.const 32 i32.const 352 i32.const 1 i32.const 296 i32.const 4 i32.const 512 call $request
      i32.const 512 i32.load8_u if unreachable end
      i32.const 256 i32.const 32 i32.const 296 i32.const 4 i32.const 4096 i32.const 23
      i32.const 1 i32.const 520 i32.load i32.const 524 i32.load i32.const 768 call $invoke
      i32.const 768 i32.load8_u if unreachable end
      call $returned i32.eqz if unreachable end
      i32.const 0))
  (core instance $guest-i{rest}"#,
        body = body.replace('"', "\\22"),
        body_len = body.len(),
        expected_len = expected.len(),
    )
    .replace("(export \"memory\") 1", "(export \"memory\") 8")
    .replace(
        "(global $heap (mut i32) (i32.const 4096))",
        "(global $heap (mut i32) (i32.const 262144))",
    );
    assert!(wat.contains("(i32.const 262144))"));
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
        app_worker::install_binary(&runtime_data);
    }
    // Home answers a launch when the app has started, and a request has 3 s. So
    // these tests start one Home and its app at a time, not all of them at once.
    static STARTING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let starting = STARTING.lock().unwrap_or_else(|error| error.into_inner());
    // The second start below needs the same port again.
    let port = held_port::HeldPort::new();
    let addr = port.addr();
    let mut server = cli(&format!("serve -a {addr} --storage-path storage"), managed);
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
    let launched = client
        .post(url("capsules"))
        .bearer_auth(&token)
        .json(&request)
        .send()?;
    drop(starting);
    if matches!(launch, Launch::Everyday) {
        assert!(launched.status().is_success(), "{}", launched.text()?);
        assert!(!runtime_data.join("enclaves").exists());
        assert!(readable_copies(&data, &secret.as_bytes()[..32]).is_empty());
        return Ok(());
    }
    assert!(launched.status().is_success(), "{}", launched.text()?);
    let id = launched.json::<Value>()?["id"].clone();
    let root = runtime_data.join("enclaves");
    assert!(root.is_dir(), "guest admission did not create an enclave");
    assert_eq!(fs::read_dir(&root)?.count(), 1);
    let slot = fs::read_dir(&root)?.next().unwrap()?.path();
    // The guest asks to write, then to read. Each grant answers one ask.
    let grant_next = || {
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
    };
    grant_next();
    let file = slot.join(ON_DISK);
    let held = wait(|| fs::File::open(&file).ok());
    let raw = fs::read(&file)?;
    assert!(raw.starts_with(b"ELENCF01\x01") && raw.len() == secret.len() + 37);
    for item in fs::read_dir(&slot)? {
        assert!(!fs::read(item?.path())?
            .windows(32)
            .any(|w| w == &secret.as_bytes()[..32]));
    }
    assert!(!data.join("Local").join(FILE).exists());
    // Nor does it name the file while the guest is there.
    let named = || readable_copies(&data, FILE.as_bytes());
    assert_eq!(named(), Vec::<std::path::PathBuf>::new());
    let audit = client.get(url("audit?limit=1000")).bearer_auth(&token);
    audit_names_no_file(&audit.send()?.error_for_status()?.text()?);
    // Nothing the live Home wrote holds the plaintext. The app's own package,
    // outside the Home data folder, is the only place it exists.
    let copies = || readable_copies(&data, &secret.as_bytes()[..32]);
    assert_eq!(copies(), Vec::<std::path::PathBuf>::new());
    if matches!(end, End::HostKilled | End::HostStopped) {
        let killed = end == End::HostKilled;
        let signal = if killed { libc::SIGKILL } else { libc::SIGTERM };
        unsafe { libc::kill(-(server.0.id() as i32), signal) };
        wait(|| server.0.try_wait().unwrap());
        assert_eq!(copies(), Vec::<std::path::PathBuf>::new());
        assert_eq!(slot.exists(), killed);
        if killed {
            // The key died with the process. What is left is the same ciphertext.
            assert_eq!(fs::read(&file)?, raw);
            // Start the gateway's own Home. No app reopens the managed Runtime.
            server = cli(&format!("serve -a {addr} --storage-path storage"), false);
            wait(|| {
                assert!(server.0.try_wait().unwrap().is_none());
                client.get(url("health")).send().ok()
            });
        }
        assert_eq!(fs::read_dir(&root)?.count(), 0);
    } else if matches!(end, End::AppTrapped | End::ReadBack) {
        grant_next();
        wait(|| (!slot.exists()).then_some(()));
        // The guest ends well only when it read its own text back.
        let status = wait(|| {
            let url = url("capsules");
            let rows = client.get(url).bearer_auth(&token).send().ok()?;
            let rows = rows.json::<Value>().ok()?;
            let row = rows["capsules"]
                .as_array()?
                .iter()
                .find(|r| r["id"] == id)?;
            let status = row["status"].as_str()?.to_owned();
            (!matches!(status.as_str(), "starting" | "running")).then_some(status)
        });
        let expected = if end == End::ReadBack {
            "stopped"
        } else {
            "failed"
        };
        assert_eq!(status, expected);
    } else if managed {
        assert!(!runtime_data.join("Local").join(FILE).exists());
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
    // The held file was cut to nothing, not only unlinked. The unit tests in
    // `enclave::wipe` show the zeros written before that.
    assert_eq!(held.metadata()?.len(), 0);
    assert_eq!(copies(), Vec::<std::path::PathBuf>::new());
    // Audit records and logs stay. They must not name the guest's file.
    assert_eq!(named(), Vec::<std::path::PathBuf>::new());
    assert_eq!(fs::read(&kept)?, b"resident file");
    if end != End::HostStopped {
        assert!(client.get(url("health")).send()?.status().is_success());
    }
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
    let providers = Arc::new(ProviderRegistry::new());
    rt.set_provider_registry(
        providers.clone(),
        manager.clone(),
        pending.clone(),
        data.clone(),
    )
    .await;
    let frames = elastos_server::api::handlers::attach::AttachShells::default();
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
        ))
        .layer(Extension(frames.clone()));
    let unbound = sessions.create_session(SessionType::Shell, None).await;
    sessions
        .get_session_mut(&unbound.token, |s| {
            s.set_owner("person:local:visitor".into())
        })
        .await
        .unwrap();
    sessions
        .set_default_owner(elastos_identity::load_existing_did(&data)?.1)
        .await;
    let frame = sessions.create_session(SessionType::Shell, None).await;
    frames.note_frame(&frame.token, "person:local:visitor");
    for unbound in [unbound, frame] {
        let unsigned = Request::post("/api/capsules")
            .header("authorization", format!("Bearer {}", unbound.token))
            .header("content-type", "application/json")
            .body(Body::from(json!({"path":request["path"]}).to_string()))?;
        let refused = router.clone().oneshot(unsigned).await.unwrap();
        assert_eq!(refused.status(), 403);
        assert_eq!(
            axum::body::to_bytes(refused.into_body(), 4096).await?,
            "Guest launches require a signed Home grant."
        );
        assert!(rt.list_capsules().await.is_empty());
        assert!(!data.join("enclaves").exists());
    }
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
        let file = slot.join(ON_DISK);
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

/// The whole installed path. A resident and a visitor sign up with passkeys, and
/// `elastos gateway` takes the visitor's launch over HTTP, starts its own managed
/// Runtime, and that Runtime runs the visitor's app.
fn installed_home(end: End) -> anyhow::Result<()> {
    let home = tempfile::tempdir()?;
    let relative = if cfg!(target_os = "macos") {
        "Library/Application Support/elastos"
    } else {
        ".local/share/elastos"
    };
    let data = home.path().join(relative);
    let child = data.join("managed-runtimes/home/home").join(relative);
    let app = data.join("capsules/guest-notes");
    for dir in [&data.join("bin"), &child, &app] {
        fs::create_dir_all(dir)?;
    }
    // Home keeps its folder to its owner, as the installer makes it.
    for dir in [&data, &child] {
        fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
    }
    // Inert providers: a write that missed guest storage could not succeed.
    let provider = |name: &str, scheme: &str| {
        fs::write(data.join("bin").join(name), b"localhost-provider-stub\n").unwrap();
        json!({"install_path":format!("bin/{name}"),"platforms":{(elastos_server::setup::detect_platform()):{
            "checksum":"sha256:fe4d4ae6392aba6ebd7b7b954f970c4f96b28335d86da2aa1eff3dfa1bfe0dcf",
            "install_path":format!("bin/{name}")}},
            "provider_runtime":{"role":"provider","substrate":"native",
                "runtime_abi":"elastos.provider-stdio/v1","execution":"native-provider","provides":scheme}})
    };
    let worker = app_worker::install_binary(&data);
    let components = json!({"external":{
        (app_worker::WORKER):worker,
        "localhost-provider":provider("localhost-provider","localhost://*"),
        "did-provider":provider("did-provider","localhost://did/*"),
        "guest-notes":{"install_path":"capsules/guest-notes","platforms":{}}},
        "capsules":{},"profiles":{}});
    fs::write(data.join("components.json"), components.to_string())?;
    fs::write(child.join("config.toml"), "dev_mode = true\n")?;
    let secret = "private!".repeat(4096);
    let body = json!({"content":secret}).to_string();
    let mut wat = include_str!("../../../tests/fixtures/components/v2-grant.wat")
        // Admission lets core modules import only by an interface name.
        .replace("\"host\"", "\"elastos:bus/types@2.0.0\"");
    // Ask to write one file, write it, then ask again and stay open.
    for (from, to) in [
        (
            "localhost://Local/SharedByLocalUsersAndBots/Home/note.txt".to_owned(),
            FILE_URI.to_owned(),
        ),
        ("(data (i32.const 192) \"read\")".into(), "(data (i32.const 192) \"write\")".into()),
        ("\\c0\\00\\00\\00\\04".into(), "\\c0\\00\\00\\00\\05".into()),
        ("i32.const 68 i32.const 57".into(), "i32.const 68 i32.const 32".into()),
        ("i32.const 1404 i32.const 57".into(), "i32.const 1404 i32.const 32".into()),
        ("i32.const 76 i32.const 4".into(), "i32.const 76 i32.const 5".into()),
        ("i32.const 92 i32.const 224".into(), "i32.const 92 i32.const 65536".into()),
        ("i32.const 96 i32.const 16".into(), format!("i32.const 96 i32.const {}", body.len())),
        ("(memory (export \"memory\") 1)".into(), format!(
            "(memory (export \"memory\") 3) (data (i32.const 65536) \"{}\")",
            body.replace('"', "\\22"),
        )),
        (
            "i32.const 260 i32.load i32.const 264 i32.load i32.const 856".into(),
            "call $begin-request return\n      i32.const 260 i32.load i32.const 264 i32.load i32.const 856".into(),
        ),
    ] {
        assert_eq!(wat.matches(&from).count(), 1, "{from}");
        wat = wat.replace(&from, &to);
    }
    fs::write(app.join("guest-notes.wasm"), wat::parse_str(wat)?)?;
    let manifest = json!({"schema":"elastos.capsule/v1","name":"guest-notes","version":"0.1.0",
        "description":"Guest scratch fixture","author":"elastos","role":"app","type":"wasm",
        "runtime_abi":"elastos.component/v1","bus_contract":elastos_common::ELASTOS_BUS_V2_CONTRACT,
        "wit_world_sha256":elastos_common::elastos_bus_v2_wit_sha256(),"execution":"component",
        "entrypoint":"guest-notes.wasm",
        "asks":[{"resource":FILE_URI,"actions":["write"]}]});
    fs::write(app.join("capsule.json"), manifest.to_string())?;
    let log = home.path().join("gateway.log");
    let cli = |args: &str| {
        let output = fs::File::options()
            .create(true)
            .append(true)
            .open(&log)
            .unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_elastos"));
        command
            .args(args.split_whitespace())
            .current_dir(home.path())
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", home.path())
            .stdout(output.try_clone().unwrap())
            .stderr(output)
            .process_group(0);
        Group(command.spawn().unwrap())
    };
    for args in [
        "config set dev_mode true",
        "setup --host-trust wci-operated --max-storage-bytes 67108864 --list --isolated",
    ] {
        let mut done = cli(args);
        assert!(wait(|| done.0.try_wait().unwrap()).success());
    }
    // The passkeys belong to this address, also after a second start.
    let port = held_port::HeldPort::new();
    let addr = port.addr();
    let origin = format!("http://localhost:{}", addr.port());
    let client = reqwest::blocking::Client::builder()
        .no_proxy()
        .resolve("localhost", addr)
        .timeout(Duration::from_secs(60))
        .build()?;
    let start = || {
        let mut gateway = cli(&format!("gateway --addr {addr}"));
        wait(|| {
            assert!(
                gateway.0.try_wait().unwrap().is_none(),
                "{}",
                fs::read_to_string(&log).unwrap()
            );
            client.get(format!("{origin}/api/health")).send().ok()
        });
        gateway
    };
    let mut gateway = start();
    let post = |path: &str, token: &str, cookies: &str, body: Value| {
        client
            .post(format!("{origin}{path}"))
            .header("origin", &origin)
            .header("referer", format!("{origin}/home/"))
            .header("sec-fetch-site", "same-origin")
            .header("cookie", cookies)
            .header("x-elastos-home-token", token)
            .json(&body)
            .send()
            .unwrap()
    };
    // Sign up with a passkey, as Home's own page does.
    let sign_up = |name: &str| -> anyhow::Result<(String, String)> {
        let intent = json!({"purpose":"create","public_name":name});
        let begin = post(
            "/api/auth/passkey/register/begin",
            "",
            "",
            json!({"intent":intent}),
        );
        assert!(begin.status().is_success(), "{}", begin.text()?);
        let cookies: Vec<_> = begin
            .headers()
            .get_all("set-cookie")
            .iter()
            .filter_map(|c| Some(c.to_str().ok()?.split(';').next()?.to_owned()))
            .collect();
        let begin: Value = begin.json()?;
        let challenge = begin["options"]["publicKey"]["challenge"].as_str().unwrap();
        let done = post(
            "/api/auth/passkey/register/complete",
            "",
            &cookies.join("; "),
            json!({"ceremony_id":begin["ceremony_id"],"intent":intent,
                "response":new_passkey(challenge, &origin, name)}),
        );
        assert!(done.status().is_success(), "{}", done.text()?);
        let done: Value = done.json()?;
        let text = |key: &str| done[key].as_str().unwrap().to_owned();
        Ok((text("home_token"), text("principal_id")))
    };
    // The resident owns this Home, and has a protected file of their own.
    let (resident, resident_id) = sign_up("Resident")?;
    // Setup ends with a passphrase. What people save is encrypted from then on.
    let chosen = json!({"passphrase":"the Home of this test","without_recovery_kit":true});
    for step in ["wrap-keys", "unlock"] {
        let path = format!("/api/auth/home/{step}");
        let set = post(&path, &resident, "", chosen.clone());
        assert!(set.status().is_success(), "{step}: {}", set.text()?);
    }
    let state = json!({"layout":{"note":"guest-notes"}});
    let saved = post("/api/apps/home/state", &resident, "", state.clone());
    assert!(saved.status().is_success(), "{}", saved.text()?);
    let kept = find(&data.join("Users"), "browser-state.json").expect("the resident's file");
    let kept_bytes = fs::read(&kept)?;
    let plain = b"guest-notes";
    assert!(!kept_bytes.windows(plain.len()).any(|w| w == plain));
    // The owner lets guests sign up. A visitor does.
    auth::set_guest_registration_enabled(&data, true, auth::now_ts())?;
    let before = tree(&data);
    let (token, visitor_id) = sign_up("Visitor")?;
    assert_ne!(resident_id, visitor_id);
    let from_home = |path: &str, body: Value| post(path, &token, "", body);
    // Web apps save nothing for a visitor, and an upload leaves no copy.
    for (path, body) in [
        ("/api/apps/home/state", state),
        ("/api/provider/object/upload/start", json!({})),
    ] {
        let refused = from_home(path, body);
        assert_eq!(refused.status(), 403);
        assert_eq!(
            refused.json::<Value>()?["message"],
            "Guests cannot save on this Home."
        );
    }
    assert!(!data.join("Runtime/ObjectUploadSessions").exists());
    let launched = from_home("/api/apps/home/launch", json!({"target":"guest-notes"}));
    let status = launched.status();
    let launched = launched.text()?;
    let report = || {
        let runtime = fs::read_to_string(data.join("logs/runtime.log")).unwrap_or_default();
        format!(
            "{status} {launched}\n{}\n{runtime}",
            fs::read_to_string(&log).unwrap()
        )
    };
    assert!(
        status.is_success() && launched.contains("\"launch_status\":\"launched\""),
        "{}",
        report()
    );
    let coords: Value = serde_json::from_slice(&fs::read(data.join("home-runtime-coords.json"))?)?;
    let api = coords["api_url"].as_str().unwrap().to_owned();
    let runtime_pid = coords["pid"].as_i64().unwrap() as i32;
    let shell = client
        .post(format!("{api}/api/auth/attach"))
        .json(&json!({"secret":coords["attach_secret"],"scope":"shell"}))
        .send()?
        .json::<Value>()?["token"]
        .as_str()
        .unwrap()
        .to_owned();
    let pending = wait(|| {
        let rows = client
            .get(format!("{api}/api/capability/pending"))
            .bearer_auth(&shell)
            .send()
            .ok()?
            .json::<Value>()
            .ok()?;
        rows["requests"].as_array()?.first().cloned()
    });
    let granted = client
        .post(format!("{api}/api/capability/grant"))
        .bearer_auth(&shell)
        .json(&json!({"request_id":pending["request_id"]}))
        .send()?;
    assert!(granted.status().is_success(), "{}", granted.text()?);
    let root = child.join("enclaves");
    let slot = fs::read_dir(&root)?.next().unwrap()?.path();
    let file = slot.join(ON_DISK);
    let held = wait(|| fs::File::open(&file).ok());
    let raw = fs::read(&file)?;
    assert!(raw.starts_with(b"ELENCF01\x01") && raw.len() == secret.len() + 37);
    // The app's own package carries the text it writes. Nothing else may.
    let copies = || {
        let mut found = readable_copies(&data, &secret.as_bytes()[..32]);
        found.retain(|path| path != &app.join("guest-notes.wasm"));
        found
    };
    // The whole Home, its logs included, names the file only in the app package.
    let named = || {
        let mut found = readable_copies(home.path(), FILE.as_bytes());
        found.retain(|path| !path.starts_with(&app));
        found
    };
    let none = Vec::<std::path::PathBuf>::new();
    assert_eq!(copies(), none);
    assert_eq!(named(), none);
    let audit = |shell: &str| -> anyhow::Result<()> {
        let url = format!("{api}/api/audit?limit=1000");
        let events = client.get(url).bearer_auth(shell).send()?;
        audit_names_no_file(&events.error_for_status()?.text()?);
        Ok(())
    };
    audit(&shell)?;
    if end == End::HostKilled {
        for pid in [runtime_pid, gateway.0.id() as i32] {
            unsafe { libc::kill(-pid, libc::SIGKILL) };
        }
        wait(|| gateway.0.try_wait().unwrap());
        wait(|| {
            client
                .get(format!("{api}/api/health"))
                .send()
                .is_err()
                .then_some(())
        });
        assert_eq!(fs::read(&file)?, raw);
        assert_eq!(copies(), none);
        // Home starts again. Nobody signs in or opens an app.
        gateway = start();
    } else if end == End::HostStopped {
        // Only the gateway dies. Its Runtime notices, wipes and exits.
        unsafe { libc::kill(-(gateway.0.id() as i32), libc::SIGKILL) };
        wait(|| gateway.0.try_wait().unwrap());
        wait(|| (!slot.exists()).then_some(()));
    } else {
        let signed_out = from_home("/api/auth/sessions/sign-out", json!({}));
        assert!(signed_out.status().is_success(), "{}", signed_out.text()?);
        wait(|| (!slot.exists()).then_some(()));
        // Runtime's list of events goes on after the visit.
        audit(&shell)?;
    }
    assert_eq!(fs::read_dir(&root)?.count(), 0);
    assert_eq!(held.metadata()?.len(), 0);
    assert_eq!(copies(), none);
    assert_eq!(named(), none);
    assert_eq!(fs::read(&kept)?, kept_bytes);
    // What stays after a visit, as SECURITY.md lists it: the account, Profile,
    // session and audit records, and no file the visitor made. The passkey's
    // public half stays too, in a file encrypted with the device key.
    let mut stays: Vec<_> = [visitor_id.as_str(), "Visitor"]
        .iter()
        .flat_map(|mark| readable_copies(&data, mark.as_bytes()))
        // The app worker is a program with the word "Visitor" in it. A kill can
        // leave the copy that ran. Only its exact bytes are left out.
        .filter(|path| seen(fs::read(path)).is_some_and(|b| b != app_worker::worker_binary()))
        .map(|path| {
            let path = path.strip_prefix(&data).unwrap();
            // A kill can interrupt a save and leave its unfinished copy.
            let name = path.file_name().unwrap().to_str().unwrap();
            match name.starts_with(".auth-state.json.") {
                true => path.with_file_name("auth-state.json"),
                false => path.to_owned(),
            }
        })
        .collect();
    stays.sort();
    stays.dedup();
    let folder = kept.strip_prefix(&data)?.components().nth(1).unwrap();
    let profile = stays.iter().find(|p| p.starts_with("Users")).cloned();
    let profile = profile.expect("the visitor's Profile record");
    assert!(profile.components().nth(1) != Some(folder));
    assert!(profile.ends_with(".AppData/ElastOS/Profile/profile-authority.json"));
    let records = "ElastOS/System/Auth/auth-state.json";
    let mut listed = vec![
        records.into(),
        profile.clone(),
        child.strip_prefix(&data)?.join(records),
    ];
    listed.sort();
    assert_eq!(stays, listed);
    // Where Home and its second Runtime keep people's data, the Profile is the
    // only new file. The rest is that Runtime's own set-up.
    let below = child.strip_prefix(&data)?;
    let mut added: Vec<_> = tree(&data).difference(&before).cloned().collect();
    added.retain(|path| {
        let path = path.strip_prefix(below).unwrap_or(path);
        ["Users", "Local", "Runtime"]
            .iter()
            .any(|dir| path.starts_with(dir))
    });
    assert_eq!(added, std::slice::from_ref(&profile));
    assert_eq!(gateway.0.try_wait()?.is_none(), end != End::HostStopped);
    if end == End::Session {
        unsafe { libc::kill(-runtime_pid, libc::SIGKILL) };
    }
    Ok(())
}
