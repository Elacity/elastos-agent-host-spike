//! The publisher Home, the consumer gateway, and the managed Runtime are
//! separate `elastos` processes. A broken gateway or `elastos serve` fails
//! these tests.
#![cfg(unix)]

use anyhow::{ensure, Context, Result};
use elastos_server::{
    app_catalog::AppCatalogPayload,
    app_install::{install_or_update_staged_app, list_installed_apps},
    auth,
    publisher_key::open_publisher_key,
    runtime::Runtime,
    runtime_control::{attach_to_runtime, home_runtime_coord_path},
    sources::{save_trusted_sources, TrustedSource, TrustedSourcesConfig},
};
use elastos_storage::{providers::LocalFSProvider, StorageProvider};
use serde_json::{json, Value};
use std::{
    fs,
    io::{BufRead, BufReader},
    net::TcpListener,
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

fn isolated(mut cmd: Command, home: &Path) -> Command {
    cmd.env("HOME", home)
        .env("XDG_DATA_HOME", home)
        .env("ELASTOS_CARRIER_NETWORK", "direct")
        .env("ELASTOS_CARRIER_MDNS", "0")
        .env("ELASTOS_QUIET_RUNTIME_NOTICES", "1")
        .env_remove("ELASTOS_RELAY_URL")
        .env_remove("ELASTOS_RELAY_SPKI_SHA256")
        .env_remove("ELASTOS_HOME_LAUNCH_TRUSTED_AUTH_DATA_DIR")
        .env_remove("ELASTOS_GATEWAY_OWNED_HOME_TERMINAL")
        .env_remove("ELASTOS_HOME_CLI_AUTH_CONTEXT_PRINCIPAL_ID")
        .env_remove("ELASTOS_HOME_CLI_AUTH_CONTEXT_SESSION_ID")
        .env_remove("ELASTOS_HOME_CLI_AUTH_CONTEXT_PROOF_BINDING_ID")
        .env_remove("ELASTOS_HOME_CLI_AUTH_CONTEXT_GRANT_ID")
        .env("NO_PROXY", "*");
    cmd
}

fn data(home: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support/elastos")
    } else {
        home.join("elastos")
    }
}

fn elastos(home: &Path) -> Command {
    isolated(Command::new(env!("CARGO_BIN_EXE_elastos")), home)
}

fn run(cmd: &mut Command) -> Result<Value> {
    let output = cmd.output()?;
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(serde_json::from_slice(&output.stdout)?)
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

struct Held {
    child: Child,
    data: PathBuf,
    log: Arc<Mutex<String>>,
}

impl Held {
    fn still_running(&mut self) -> Result<()> {
        ensure!(
            self.child.try_wait()?.is_none(),
            "process exited\n{}",
            self.log.lock().unwrap()
        );
        Ok(())
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        if let Ok(bytes) = fs::read(self.data.join("home-runtime-coords.json")) {
            if let Ok(coords) = serde_json::from_slice::<Value>(&bytes) {
                if let Some(pid) = coords["pid"].as_u64() {
                    unsafe { libc::kill(pid as i32, libc::SIGKILL) };
                }
            }
        }
        let pid = self.child.id() as i32;
        unsafe { libc::kill(-pid, libc::SIGKILL) };
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn pump_pipe(pipe: impl std::io::Read + Send + 'static, log: Arc<Mutex<String>>) {
    std::thread::spawn(move || {
        for line in BufReader::new(pipe).lines() {
            let Ok(line) = line else { break };
            let mut slot = log.lock().unwrap();
            slot.push_str(&line);
            slot.push('\n');
        }
    });
}

fn pump(child: &mut Child) -> Arc<Mutex<String>> {
    let log = Arc::new(Mutex::new(String::new()));
    if let Some(pipe) = child.stdout.take() {
        pump_pipe(pipe, Arc::clone(&log));
    }
    if let Some(pipe) = child.stderr.take() {
        pump_pipe(pipe, Arc::clone(&log));
    }
    log
}

fn wait_log(held: &mut Held, needle: &str, limit: Duration) -> Result<String> {
    let start = Instant::now();
    loop {
        held.still_running()?;
        let text = held.log.lock().unwrap().clone();
        if let Some(line) = text.lines().find(|line| line.contains(needle)) {
            return Ok(line.to_string());
        }
        ensure!(start.elapsed() < limit, "no {needle}\n{text}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn platform() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "linux-amd64",
        ("linux", "aarch64") => "linux-arm64",
        ("macos", "aarch64") => "darwin-arm64",
        ("macos", "x86_64") => "darwin-amd64",
        (os, arch) => panic!("unsupported test platform {os}-{arch}"),
    }
}

fn stamp_providers(dir: &Path) -> Result<()> {
    let bin = dir.join("bin");
    fs::create_dir_all(&bin)?;
    let mut external = serde_json::Map::new();
    for (name, provides) in [
        ("localhost-provider", "localhost://*"),
        ("did-provider", "elastos://did/*"),
    ] {
        let bytes = format!("{name}-binary").into_bytes();
        let path = bin.join(name);
        fs::write(&path, &bytes)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
        external.insert(name.to_string(), provider_row(name, &bytes, Some(provides)));
    }
    let shell = b"shell-binary".to_vec();
    let path = bin.join("shell");
    fs::write(&path, &shell)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
    external.insert("shell".into(), provider_row("shell", &shell, None));
    fs::write(
        dir.join("components.json"),
        serde_json::to_vec_pretty(&json!({
            "external": external,
            "capsules": {},
            "profiles": {}
        }))?,
    )?;
    Ok(())
}

fn provider_row(name: &str, bytes: &[u8], provides: Option<&str>) -> Value {
    let checksum = format!("sha256:{}", hex_sha256(bytes));
    let mut row = json!({
        "install_path": format!("bin/{name}"),
        "platforms": {
            platform(): { "checksum": checksum, "install_path": format!("bin/{name}") }
        }
    });
    if let Some(provides) = provides {
        row["provider_runtime"] = json!({
            "role": "provider",
            "substrate": "native",
            "runtime_abi": "elastos.provider-stdio/v1",
            "execution": "native-provider",
            "provides": provides
        });
    }
    row
}

fn hex_sha256(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn notes_folder(dir: &Path, version: &str) -> Result<PathBuf> {
    let folder = dir.join(version);
    fs::create_dir_all(&folder)?;
    let wasm = wat::parse_str(include_str!(
        "../../../tests/fixtures/components/v2-resident.wat"
    ))?;
    let manifest = json!({
        "schema": "elastos.capsule/v1",
        "version": version,
        "name": "notes-app",
        "role": "app",
        "type": "wasm",
        "runtime_abi": "elastos.component/v1",
        "bus_contract": elastos_common::ELASTOS_BUS_V2_CONTRACT,
        "wit_world_sha256": elastos_common::elastos_bus_v2_wit_sha256(),
        "execution": "component",
        "projections": ["cli"],
        "entrypoint": "app.component.wasm"
    });
    fs::write(folder.join("capsule.json"), manifest.to_string())?;
    fs::write(folder.join("app.component.wasm"), wasm)?;
    Ok(folder)
}

fn start_gateway(home: &Path, dir: &Path) -> Result<Held> {
    let port = free_port();
    let mut cmd = elastos(home);
    cmd.args(["gateway", "--addr", &format!("127.0.0.1:{port}")])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    let mut child = cmd.spawn()?;
    let log = pump(&mut child);
    let mut held = Held {
        child,
        data: dir.to_path_buf(),
        log,
    };
    let line = wait_log(&mut held, "Bind:", Duration::from_secs(90))?;
    let url = line
        .split_whitespace()
        .find(|word| word.starts_with("http://"))
        .context("gateway did not print its bind address")?
        .to_string();
    held.log.lock().unwrap().insert_str(0, &format!("{url}\n"));
    Ok(held)
}

fn bind_url(held: &Held) -> String {
    held.log
        .lock()
        .unwrap()
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .to_string()
}

struct Lab {
    publisher_home: tempfile::TempDir,
    consumer_home: tempfile::TempDir,
    remote: PathBuf,
    dir: PathBuf,
    _publisher: Held,
    did: String,
    cid: String,
}

async fn lab() -> Result<Lab> {
    let publisher_home = tempfile::tempdir()?;
    let consumer_home = tempfile::tempdir()?;
    let remote = data(publisher_home.path());
    let dir = data(consumer_home.path());
    fs::create_dir_all(&remote)?;
    fs::create_dir_all(&dir)?;
    let key = open_publisher_key(&remote)?;
    let did = key.did().to_string();
    let folder = notes_folder(&remote, "0.1.0")?;
    let mut refresh = elastos(consumer_home.path());
    refresh.args(["catalog", "refresh", "--publisher", &did]);
    let refused = refresh.output()?;
    ensure!(
        !refused.status.success(),
        "refresh without a source succeeded"
    );
    let reason = String::from_utf8(refused.stderr)?;
    ensure!(reason.contains("No trusted source"), "{reason}");
    fs::write(
        remote.join("config.toml"),
        "dev_mode = true\ncarrier_bind_addr = \"127.0.0.1:0\"\n",
    )?;
    let published = run(elastos(publisher_home.path())
        .args(["catalog", "publish"])
        .arg(&folder))?;
    let catalog: AppCatalogPayload = serde_json::from_value(published)?;
    ensure!(catalog.sequence == 1, "{catalog:?}");
    let entry = catalog
        .entries
        .into_iter()
        .next()
        .context("no catalog entry")?;
    let publisher = start_gateway(publisher_home.path(), &remote)?;
    let ticket: Value = wait_file(&remote.join("dev-carrier.json"), &publisher)?;
    let node = ticket["node_id"]
        .as_str()
        .context("carrier receipt has no node id")?
        .to_string();
    let connect = ticket["connect_ticket"]
        .as_str()
        .context("carrier receipt has no ticket")?
        .to_string();
    let mut sources = TrustedSourcesConfig::empty();
    sources.upsert_source(TrustedSource {
        name: "publisher".into(),
        publisher_dids: vec![did.clone()],
        channel: String::new(),
        discovery_uri: String::new(),
        connect_ticket: connect,
        gateways: Vec::new(),
        install_path: String::new(),
        installed_version: String::new(),
        head_cid: String::new(),
        publisher_node_id: node,
        ipns_name: String::new(),
    });
    let routes = elastos_server::carrier::source_carrier_addrs(&sources.sources[0]);
    ensure!(
        !routes.is_empty() && routes.iter().all(|addr| addr.starts_with("127.0.0.1:")),
        "publisher ticket is not loopback: {routes:?}"
    );
    save_trusted_sources(&dir, &sources)?;
    fs::write(
        dir.join("config.toml"),
        format!(
            "dev_mode = true\ncarrier_bind_addr = \"127.0.0.1:0\"\n\n[[trusted_publishers]]\ndid = {:?}\nfingerprint = {:?}\napproved_at = 1\n",
            key.did(),
            key.fingerprint()
        ),
    )?;
    stamp_providers(&dir)?;
    let refreshed =
        run(elastos(consumer_home.path()).args(["catalog", "refresh", "--publisher", &did]))?;
    ensure!(refreshed["sequence"] == 1, "{refreshed}");
    let signature = dir.join("signature.json");
    fs::write(&signature, &entry.bundle_signature_json)?;
    let staged = run(elastos(consumer_home.path())
        .args(["stage-bundle", "--signature"])
        .arg(&signature)
        .arg(&folder))?;
    ensure!(staged["cid"] == entry.bundle_cid, "{staged}");
    let storage =
        Arc::new(LocalFSProvider::new(dir.join("storage")).await?) as Arc<dyn StorageProvider>;
    let runtime = Runtime::with_providers_and_component(storage, Vec::new(), None);
    runtime
        .configure_capsule_admission(&dir, &[], false)
        .await?;
    install_or_update_staged_app(&runtime, &dir, &entry.bundle_cid).await?;
    let installed = list_installed_apps(&dir)?.remove(0);
    ensure!(installed.active_version == "0.1.0", "{installed:?}");
    Ok(Lab {
        publisher_home,
        consumer_home,
        remote,
        dir,
        _publisher: publisher,
        did,
        cid: installed.active_cid,
    })
}

fn wait_file(path: &Path, held: &Held) -> Result<Value> {
    let start = Instant::now();
    loop {
        if path.is_file() {
            return Ok(serde_json::from_slice(&fs::read(path)?)?);
        }
        ensure!(
            start.elapsed() < Duration::from_secs(20),
            "missing {}\n{}",
            path.display(),
            held.log.lock().unwrap()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

struct RestoredEnv {
    key: &'static str,
    previous: Option<std::ffi::OsString>,
}

impl Drop for RestoredEnv {
    fn drop(&mut self) {
        match self.previous.take() {
            Some(value) => unsafe { std::env::set_var(self.key, value) },
            None => unsafe { std::env::remove_var(self.key) },
        }
    }
}

fn set_env(key: &'static str, value: &str) -> RestoredEnv {
    let previous = std::env::var_os(key);
    unsafe { std::env::set_var(key, value) };
    RestoredEnv { key, previous }
}

fn owner_token(dir: &Path, app: &str) -> Result<String> {
    // A proofless device token is Home's own shell. An installed app needs the
    // owner's proof-bound session, which the Home CLI mint already signs.
    static MINT: Mutex<()> = Mutex::new(());
    let _held = MINT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let now = elastos_server::auth::now_ts();
    let binding = elastos_runtime::auth::ProofBinding::passkey_webauthn(
        elastos_runtime::auth::PasskeyWebAuthnBinding {
            credential_id: "notes-owner".into(),
            public_key: "notes-owner-test-key".into(),
            sign_count: 1,
            user_verified: true,
            origin: "http://127.0.0.1".into(),
            rp_id: "localhost".into(),
            created_at: now,
            last_used_at: now,
            revoked_at: None,
        },
    );
    let principal = elastos_server::auth::upsert_principal_for_binding_as_role(
        dir,
        binding,
        elastos_server::auth::passkey_credential_principal_id("localhost", "notes-owner")?,
        elastos_server::auth::RuntimePrincipalRole::Admin,
        now,
    )?;
    let session_id = "auth:notes-owner".to_string();
    let grant_id = "grant:notes-owner".to_string();
    elastos_server::auth::store_session_grant(
        dir,
        elastos_runtime::auth::AuthSessionGrantV1 {
            schema: elastos_runtime::auth::AuthSessionGrantV1::SCHEMA.to_string(),
            grant_id: grant_id.clone(),
            session_id: session_id.clone(),
            principal_id: principal.principal_id.clone(),
            proof_binding_id: principal.proof_binding_id.clone(),
            issued_at: now,
            expires_at: now.saturating_add(3600),
            apps: vec!["home".to_string(), "system".to_string()],
        },
    )?;
    let _terminal = set_env("ELASTOS_GATEWAY_OWNED_HOME_TERMINAL", "1");
    let _principal = set_env(
        "ELASTOS_HOME_CLI_AUTH_CONTEXT_PRINCIPAL_ID",
        &principal.principal_id,
    );
    let _session = set_env("ELASTOS_HOME_CLI_AUTH_CONTEXT_SESSION_ID", &session_id);
    let _proof = set_env(
        "ELASTOS_HOME_CLI_AUTH_CONTEXT_PROOF_BINDING_ID",
        &principal.proof_binding_id,
    );
    let _grant = set_env("ELASTOS_HOME_CLI_AUTH_CONTEXT_GRANT_ID", &grant_id);
    elastos_server::api::gateway::issue_gateway_owned_home_cli_launch_token(dir, app)?
        .context("owner session did not mint a Home token")
}

fn owner_only_directories(root: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(root)?;
    if !metadata.is_dir() {
        return Ok(());
    }
    fs::set_permissions(root, fs::Permissions::from_mode(0o700))?;
    for entry in fs::read_dir(root)? {
        owner_only_directories(&entry?.path())?;
    }
    Ok(())
}

async fn save_protected_draft(origin: &str, dir: &Path) -> Result<impl Fn(&Path) -> Result<()>> {
    // Profile protection refuses a data root other accounts can read.
    // create_dir_all follows umask, so the fixture makes the tree owner-only.
    owner_only_directories(dir)?;
    // The owner's first Profile save activates root protection in the gateway.
    let response = elastos_server::tls_provider::reqwest_client_builder()
        .no_proxy()
        .timeout(Duration::from_secs(60))
        .build()?
        .post(format!("{origin}/api/apps/people/profile"))
        .header("origin", "null")
        .header("x-elastos-home-token", owner_token(dir, "people")?)
        .json(&json!({"display_name":"Notes Owner"}))
        .send()
        .await?;
    ensure!(
        response.status().is_success(),
        "Profile setup failed: {}",
        response.status()
    );
    let session = auth::load_active_session_grant(dir, "auth:notes-owner", auth::now_ts())?;
    let owner = auth::load_principal_for_proof_binding(dir, &session.proof_binding_id)?;
    ensure!(owner.principal_id == session.principal_id);
    let user = owner.principal_id;
    let root = owner.localhost_root;
    let uri = format!("{root}/.AppData/notes-app/state.json");
    let path =
        elastos_common::localhost::rooted_localhost_fs_path(dir, &uri).context("notes path")?;
    let draft = br#"{"draft":"first note"}"#;
    ensure!(auth::load_principal_root_protection(dir, &user, &root)?.is_some());
    auth::write_principal_root_object(dir, &user, &root, &uri, &path, draft)?;
    let sealed = fs::read(&path)?;
    ensure!(!sealed.windows(draft.len()).any(|bytes| bytes == draft));
    Ok(move |dir: &Path| {
        ensure!(fs::read(&path)? == sealed, "protected draft changed");
        ensure!(
            auth::read_principal_root_object(dir, &user, &root, &uri, &path)? == draft,
            "the owner could not recover the original draft"
        );
        Ok(())
    })
}

async fn launch(origin: &str, dir: &Path, target: &str) -> Result<(u16, Value)> {
    let token = owner_token(dir, "home")?;
    let host = origin.trim_start_matches("http://");
    let client = elastos_server::tls_provider::reqwest_client_builder()
        .no_proxy()
        .timeout(Duration::from_secs(60))
        .build()?;
    let response = client
        .post(format!("{origin}/api/apps/home/launch"))
        .header("host", host)
        .header("origin", origin)
        .header("sec-fetch-site", "same-origin")
        .header("referer", format!("{origin}/home/"))
        .header("x-elastos-home-token", token)
        .json(&json!({"target": target}))
        .send()
        .await?;
    let status = response.status().as_u16();
    let text = response.text().await?;
    let body = serde_json::from_str(&text).unwrap_or(json!({"error": text}));
    Ok((status, body))
}

async fn runtime_capsule(dir: &Path, cid: &str, status: &str) -> Result<String> {
    let coords = serde_json::from_slice(&fs::read(home_runtime_coord_path(dir))?)?;
    let shell = attach_to_runtime(&coords).await?.shell_token;
    let client = elastos_server::tls_provider::reqwest_client_builder()
        .no_proxy()
        .build()?;
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let listed: Value = client
                .get(format!("{}/api/capsules", coords.api_url))
                .bearer_auth(&shell)
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            if let Some(row) = listed["capsules"].as_array().unwrap().iter().find(|row| {
                row["bundle_cid"] == cid
                    && row["status"] == status
                    && (status != "stopped" || row["cause"] == "revoked")
            }) {
                return Ok(row["id"].as_str().context("missing capsule id")?.to_owned());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .with_context(|| format!("waiting for {cid} to be {status}"))?
}

#[tokio::test]
async fn installed_home_updates_and_refuses_revoked_bundle() -> Result<()> {
    let lab = lab().await?;
    let mut gateway = start_gateway(lab.consumer_home.path(), &lab.dir)?;
    let origin = bind_url(&gateway);
    let (status, body) = launch(&origin, &lab.dir, "notes-app").await?;
    ensure!(
        status == 200,
        "launch {status} {body}\n{}",
        gateway.log.lock().unwrap()
    );
    runtime_capsule(&lab.dir, &lab.cid, "running").await?;
    let check_draft = save_protected_draft(&origin, &lab.dir).await?;
    check_draft(&lab.dir)?;
    let folder = notes_folder(&lab.remote, "0.2.0")?;
    let published = run(elastos(lab.publisher_home.path())
        .args(["catalog", "publish"])
        .arg(&folder))?;
    let refreshed = run(elastos(lab.consumer_home.path()).args([
        "catalog",
        "refresh",
        "--publisher",
        &lab.did,
    ]))?;
    ensure!(refreshed["sequence"] == 2, "{refreshed}");
    let updated = list_installed_apps(&lab.dir)?.remove(0);
    ensure!(updated.active_version == "0.2.0", "{updated:?}");
    ensure!(
        published["entries"][0]["bundle_cid"] == updated.active_cid,
        "{published}"
    );
    let (status, body) = launch(&origin, &lab.dir, "notes-app").await?;
    ensure!(status == 200, "updated launch {status} {body}");
    runtime_capsule(&lab.dir, &updated.active_cid, "running").await?;
    check_draft(&lab.dir)?;
    run(elastos(lab.publisher_home.path()).args([
        "catalog",
        "revoke",
        &updated.active_cid,
        "--reason",
        "Withdrawn",
    ]))?;
    let refreshed = run(elastos(lab.consumer_home.path()).args([
        "catalog",
        "refresh",
        "--publisher",
        &lab.did,
    ]))?;
    ensure!(refreshed["sequence"] == 3, "{refreshed}");
    runtime_capsule(&lab.dir, &updated.active_cid, "stopped").await?;
    drop(gateway);
    fs::remove_file(home_runtime_coord_path(&lab.dir)).ok();
    gateway = start_gateway(lab.consumer_home.path(), &lab.dir)?;
    let origin = bind_url(&gateway);
    let (status, body) = launch(&origin, &lab.dir, "notes-app").await?;
    ensure!(status == 403, "revoked launch {status} {body}");
    ensure!(body["code"] == "bundle_revoked", "{body}");
    check_draft(&lab.dir)?;
    Ok(())
}

#[tokio::test]
async fn installed_app_launches_through_the_gateway_runtime_http_path() -> Result<()> {
    let lab = lab().await?;
    let gateway = start_gateway(lab.consumer_home.path(), &lab.dir)?;
    let origin = bind_url(&gateway);
    let (status, body) = launch(&origin, &lab.dir, "notes-app").await?;
    ensure!(
        status == 200,
        "launch {status} {body}\n{}",
        gateway.log.lock().unwrap()
    );
    let id = body["capsule_id"].as_str().unwrap_or("");
    ensure!(!id.is_empty(), "{body}");
    ensure!(runtime_capsule(&lab.dir, &lab.cid, "running").await? == id);
    Ok(())
}

#[tokio::test]
async fn gateway_restart_stops_revoked_bundle_in_surviving_managed_runtime() -> Result<()> {
    use elastos_server::runtime_control::{
        read_runtime_coords, RuntimeCoords, RUNTIME_KIND_MANAGED_HOME,
    };
    let lab = lab().await?;
    let home = lab.consumer_home.path();
    let dir = &lab.dir;
    let gateway = start_gateway(home, dir)?;
    // A gateway-owned child's watchdog exits with its owner. The fixture owns
    // this managed serve process so it can outlive the first gateway.
    let path = home_runtime_coord_path(dir);
    let mut child = elastos(home)
        .args(["serve", "--addr", &format!("127.0.0.1:{}", free_port())])
        .env("ELASTOS_ALLOW_SUBORDINATE_RUNTIME_HOST", "1")
        .env("ELASTOS_RUNTIME_KIND", RUNTIME_KIND_MANAGED_HOME)
        .env("ELASTOS_RUNTIME_COORDS_FILE", &path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()?;
    let mut runtime = Held {
        log: pump(&mut child),
        child,
        data: dir.clone(),
    };
    wait_log(&mut runtime, "Attach commands", Duration::from_secs(90))?;
    let coords = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            runtime.still_running()?;
            if let Some(coords) = read_runtime_coords(&path).await {
                return Ok::<_, anyhow::Error>(coords);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .context("waiting for managed Home to accept connections")??;
    ensure!(coords.pid == runtime.child.id() && coords.runtime_kind == RUNTIME_KIND_MANAGED_HOME);
    let shell = attach_to_runtime(&coords).await?.shell_token;
    let grant = owner_token(dir, &format!("bundle:{}", lab.cid))?;
    let started: Value = elastos_server::tls_provider::reqwest_client_builder()
        .no_proxy()
        .timeout(Duration::from_secs(60))
        .build()?
        .post(format!("{}/api/capsules", coords.api_url))
        .bearer_auth(shell)
        .json(&json!({"bundle_cid": lab.cid, "launch_grant": grant}))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let id = runtime_capsule(dir, &lab.cid, "running").await?;
    ensure!(started["id"] == id);
    // Keep the Runtime out of reach during the durable refresh. Only the
    // replacement gateway can send the missed stop.
    let offline = dir.join("offline-coords.json");
    fs::rename(&path, &offline)?;
    drop(gateway);
    run(elastos(lab.publisher_home.path()).args([
        "catalog",
        "revoke",
        &lab.cid,
        "--reason",
        "Withdrawn",
    ]))?;
    let refreshed = run(elastos(home).args(["catalog", "refresh", "--publisher", &lab.did]))?;
    ensure!(refreshed["sequence"] == 2);
    fs::rename(&offline, &path)?;
    ensure!(runtime_capsule(dir, &lab.cid, "running").await? == id);
    let _restarted = start_gateway(home, dir)?;
    ensure!(runtime_capsule(dir, &lab.cid, "stopped").await? == id);
    runtime.still_running()?;
    let after: RuntimeCoords = serde_json::from_slice(&fs::read(path)?)?;
    ensure!(after == coords, "gateway replaced the surviving Runtime");
    Ok(())
}
