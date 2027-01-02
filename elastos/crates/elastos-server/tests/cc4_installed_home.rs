//! The publisher Home, the consumer gateway, and the managed Runtime are
//! separate `elastos` processes. A broken gateway or `elastos serve` fails
//! these tests.
#![cfg(unix)]

use anyhow::{ensure, Context, Result};
use elastos_common::test_process::TestCommand as _;
use elastos_server::{
    app_catalog::AppCatalogPayload,
    app_install::list_installed_apps,
    auth,
    publisher_key::open_publisher_key,
    runtime_control::{attach_to_runtime, home_runtime_coord_path},
    sources::{save_trusted_sources, TrustedSource, TrustedSourcesConfig},
};
use serde_json::{json, Value};
use std::{
    fs,
    io::{BufRead, BufReader},
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[path = "fixtures/app_worker.rs"]
mod app_worker;
#[path = "fixtures/held_port.rs"]
mod held_port;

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
    let output = cmd.test_output()?;
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(serde_json::from_slice(&output.stdout)?)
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
    let worker = app_worker::install_binary(dir);
    external.insert(app_worker::WORKER.into(), worker);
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
    app_folder(dir, "notes-app", version, json!({}))
}

/// One app that shows a line of text and waits. `extra` adds manifest fields.
fn app_folder(dir: &Path, name: &str, version: &str, extra: Value) -> Result<PathBuf> {
    let folder = dir.join(format!("{name}-{version}"));
    fs::create_dir_all(&folder)?;
    let wasm = wat::parse_str(include_str!(
        "../../../tests/fixtures/components/v2-present-text.wat"
    ))?;
    let mut manifest = json!({
        "schema": "elastos.capsule/v1",
        "version": version,
        "name": name,
        "role": "app",
        "type": "wasm",
        "runtime_abi": "elastos.component/v1",
        "wit_interfaces": elastos_common::app_interfaces(),
        "execution": "component",
        "projections": ["cli"],
        "entrypoint": "app.component.wasm"
    });
    for (key, value) in extra.as_object().context("manifest fields")? {
        manifest[key] = value.clone();
    }
    fs::write(folder.join("capsule.json"), manifest.to_string())?;
    fs::write(folder.join("app.component.wasm"), wasm)?;
    Ok(folder)
}

fn start_gateway(home: &Path, dir: &Path) -> Result<Held> {
    // Home takes a free port and says which.
    let mut cmd = elastos(home);
    cmd.args(["gateway", "--addr", "127.0.0.1:0"])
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
    _publisher: Option<Held>,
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
    let refused = refresh.test_output()?;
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
    ensure!(list_installed_apps(&dir)?.is_empty());
    Ok(Lab {
        publisher_home,
        consumer_home,
        remote,
        dir,
        _publisher: Some(publisher),
        did,
        cid: entry.bundle_cid,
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
            principal_did: None,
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

async fn save_protected_draft(origin: &str, lab: &Lab) -> Result<impl Fn() -> Result<()>> {
    let dir = &lab.dir;
    // Profile protection refuses a data root other accounts can read.
    // create_dir_all follows umask, so the fixture makes the tree owner-only.
    owner_only_directories(dir)?;
    // Setup ends with a passphrase. It protects what people save from then on.
    passphrase(origin, dir, "wrap-keys").await?;
    passphrase(origin, dir, "unlock").await?;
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
    let person = auth::load_principal_for_proof_binding(dir, &session.proof_binding_id)?;
    ensure!(person.principal_id == session.principal_id);
    let user = person.principal_id;
    let root = person.localhost_root;
    ensure!(auth::load_principal_root_protection(dir, &user, &root)?.is_some());
    // Home saves for the owner, and only a Home that they opened reads it.
    let draft = json!({"layout": {"note": DRAFT}});
    let (status, body) = owner(origin, dir, "home", "/api/apps/home/state", Some(draft)).await?;
    ensure!(status == 200, "{status} {body}");
    reads_draft(origin, dir).await?;
    let folder = elastos_common::localhost::rooted_localhost_fs_path(dir, &root).context("root")?;
    let kept = find(&folder, "browser-state.json").context("the owner's file")?;
    let sealed = fs::read(&kept)?;
    ensure!(!sealed
        .windows(DRAFT.len())
        .any(|bytes| bytes == DRAFT.as_bytes()));
    // The app's folder holds such a file too. No update may touch either.
    let uri = format!("{root}/.AppData/{}/state.json", app_folder_name(&lab.did));
    let path =
        elastos_common::localhost::rooted_localhost_fs_path(dir, &uri).context("notes path")?;
    fs::create_dir_all(path.parent().context("folder")?)?;
    fs::write(&path, &sealed)?;
    Ok(move || {
        ensure!(fs::read(&path)? == sealed, "protected draft changed");
        ensure!(fs::read(&kept)? == sealed, "the owner's file changed");
        Ok(())
    })
}

const DRAFT: &str = "first note";

/// The owner recovers the draft through Home.
async fn reads_draft(origin: &str, dir: &Path) -> Result<()> {
    let (status, body) = owner(origin, dir, "home", "/api/apps/home/state", None).await?;
    ensure!(
        status == 200 && body.to_string().contains(DRAFT),
        "the owner could not recover the original draft: {status} {body}"
    );
    Ok(())
}

fn find(folder: &Path, name: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(folder).ok()?.filter_map(Result::ok);
    entries.map(|entry| entry.path()).find_map(|path| {
        if path.is_dir() {
            find(&path, name)
        } else {
            path.ends_with(name).then_some(path)
        }
    })
}

/// What the owner does on Home's pages: choose the passphrase, or type it again
/// after a restart.
async fn passphrase(origin: &str, dir: &Path, action: &str) -> Result<()> {
    let path = format!("/api/auth/home/{action}");
    let body = json!({"passphrase": "the Home of this test", "without_recovery_kit": true});
    let (status, body) = owner(origin, dir, "home", &path, Some(body)).await?;
    ensure!(status == 200, "{action}: {status} {body}");
    Ok(())
}

/// The folder of this publisher's notes app, worked out here and not asked from
/// the program: a change of the rule would leave everybody's saved data behind.
fn app_folder_name(publisher_did: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    for part in ["elastos.app-data/v1", publisher_did, "notes-app"] {
        digest.update((part.len() as u64).to_be_bytes());
        digest.update(part);
    }
    format!("notes-app.{}", &hex::encode(digest.finalize())[..32])
}

/// Wait until this instance runs.
async fn is_running(dir: &Path, id: &str) -> Result<()> {
    let start = Instant::now();
    loop {
        let rows = runtime_rows(dir).await?;
        if rows
            .iter()
            .any(|row| row["id"] == id && row["status"] == "running")
        {
            return Ok(());
        }
        ensure!(start.elapsed() < Duration::from_secs(20), "{id}: {rows:?}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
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

/// One owner request to the running gateway, as Home sends it.
async fn owner(
    origin: &str,
    dir: &Path,
    app: &str,
    path: &str,
    body: Option<Value>,
) -> Result<(u16, Value)> {
    let client = elastos_server::tls_provider::reqwest_client_builder()
        .no_proxy()
        .timeout(Duration::from_secs(60))
        .build()?;
    let url = format!("{origin}{path}");
    let request = match body {
        Some(body) => client.post(url).json(&body),
        None => client.get(url),
    };
    let request = if app == "home" {
        request
            .header("origin", origin)
            .header("sec-fetch-site", "same-origin")
            .header("referer", format!("{origin}/home/"))
    } else {
        request.header("origin", "null")
    };
    let response = request
        .header("x-elastos-home-token", owner_token(dir, app)?)
        .send()
        .await?;
    let status = response.status().as_u16();
    let text = response.text().await?;
    let body = serde_json::from_str(&text).unwrap_or(json!({"error": text}));
    Ok((status, body))
}

async fn install(origin: &str, dir: &Path, cid: &str) -> Result<(u16, Value)> {
    let body = json!({"cid": cid});
    owner(origin, dir, "home", "/api/home/apps/install", Some(body)).await
}

async fn install_ok(origin: &str, dir: &Path, cid: &str) -> Result<()> {
    let (status, body) = install(origin, dir, cid).await?;
    ensure!(
        status == 200 && body["active_cid"] == cid,
        "{status} {body}"
    );
    Ok(())
}

async fn launch_ok(origin: &str, dir: &Path, app: &str, cid: &str) -> Result<String> {
    let (status, body) = launch(origin, dir, app).await?;
    ensure!(status == 200, "launch {status} {body}");
    let id = body["capsule_id"].as_str().context("capsule id")?;
    ensure!(!id.is_empty(), "{body}");
    // The same version may be open twice, so look for this one by its id.
    let start = Instant::now();
    while !runtime_rows(dir)
        .await?
        .iter()
        .any(|row| row["id"] == id && row["bundle_cid"] == cid && row["status"] == "running")
    {
        ensure!(
            start.elapsed() < Duration::from_secs(20),
            "not running: {body}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Ok(id.to_string())
}

/// The nodes Home draws for one running app.
async fn frame(origin: &str, dir: &Path, id: &str) -> Result<Value> {
    let path = format!("/api/apps/home/frame?app={id}");
    let (status, body) = owner(origin, dir, "home", &path, None).await?;
    ensure!(status == 200, "frame {status} {body}");
    Ok(body)
}

async fn shows_text(origin: &str, dir: &Path, id: &str) -> Result<()> {
    shows(origin, dir, id, "v2-resident!").await
}

async fn shows(origin: &str, dir: &Path, id: &str, text: &str) -> Result<()> {
    let start = Instant::now();
    loop {
        let body = frame(origin, dir, id).await?;
        if body["nodes"].to_string().contains(text) {
            return Ok(());
        }
        ensure!(
            start.elapsed() < Duration::from_secs(20),
            "no frame: {body}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Every capsule the managed Runtime reports now, read once.
async fn runtime_rows(dir: &Path) -> Result<Vec<Value>> {
    let coords = serde_json::from_slice(&fs::read(home_runtime_coord_path(dir))?)?;
    let shell = attach_to_runtime(&coords).await?.shell_token;
    let listed: Value = elastos_server::tls_provider::reqwest_client_builder()
        .no_proxy()
        .build()?
        .get(format!("{}/api/capsules", coords.api_url))
        .bearer_auth(&shell)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    Ok(listed["capsules"].as_array().context("capsules")?.clone())
}

/// Ask the managed Runtime itself to start a bundle, past Home's own check.
async fn runtime_start(dir: &Path, cid: &str) -> Result<(u16, Value)> {
    let coords = serde_json::from_slice(&fs::read(home_runtime_coord_path(dir))?)?;
    let shell = attach_to_runtime(&coords).await?.shell_token;
    let grant = owner_token(dir, &format!("bundle:{cid}"))?;
    let response = elastos_server::tls_provider::reqwest_client_builder()
        .no_proxy()
        .timeout(Duration::from_secs(60))
        .build()?
        .post(format!("{}/api/capsules", coords.api_url))
        .bearer_auth(shell)
        .json(&json!({"bundle_cid": cid, "launch_grant": grant}))
        .send()
        .await?;
    let status = response.status().as_u16();
    let text = response.text().await?;
    let body = serde_json::from_str(&text).unwrap_or(json!({"error": text}));
    Ok((status, body))
}

/// Home's other launch route opens a staged bundle by its CID.
async fn open_by_cid(origin: &str, dir: &Path, cid: &str) -> Result<(u16, Value)> {
    let body = json!({"cid": cid});
    owner(
        origin,
        dir,
        "home",
        "/api/apps/home/launch/resident",
        Some(body),
    )
    .await
}

fn stays_closed(answer: (u16, Value)) -> Result<()> {
    let reason = answer.1["error"].as_str().unwrap_or_default();
    ensure!(
        answer.0 == 403 && reason.contains("bundle_not_active_version"),
        "a version that is not active opened: {answer:?}"
    );
    Ok(())
}

fn runtime_pid(dir: &Path) -> Result<i32> {
    let coords: Value = serde_json::from_slice(&fs::read(home_runtime_coord_path(dir))?)?;
    Ok(coords["pid"].as_i64().context("Runtime pid")? as i32)
}

fn is_revoked(answer: &(u16, Value)) -> Result<()> {
    ensure!(
        answer.0 == 403 && answer.1["code"] == "bundle_revoked",
        "expected a refusal: {answer:?}"
    );
    Ok(())
}

impl Lab {
    fn publisher(&self, args: &[&str]) -> Result<Value> {
        run(elastos(self.publisher_home.path()).args(args))
    }

    fn publish(&self, folder: &Path) -> Result<String> {
        let folder = folder.to_str().context("folder")?;
        let catalog: AppCatalogPayload =
            serde_json::from_value(self.publisher(&["catalog", "publish", folder])?)?;
        let entry = catalog.entries.into_iter().find(|e| e.name == "notes-app");
        Ok(entry.context("published entry")?.bundle_cid)
    }

    fn revoke(&self, cid: &str) -> Result<()> {
        self.publisher(&["catalog", "revoke", cid, "--reason", "Withdrawn"])?;
        Ok(())
    }

    /// Sign a folder on the publisher Home and stage it on this Home.
    fn stage(&self, folder: &Path) -> Result<String> {
        let signature = self.dir.join("stage-signature.json");
        let _ = fs::remove_file(&signature);
        run(elastos(self.publisher_home.path())
            .arg("sign-bundle")
            .arg(folder)
            .arg("--out")
            .arg(&signature))?;
        let staged = run(elastos(self.consumer_home.path())
            .args(["stage-bundle", "--signature"])
            .arg(&signature)
            .arg(folder))?;
        Ok(staged["cid"].as_str().context("staged CID")?.to_string())
    }

    fn refresh_output(&self) -> Result<std::process::Output> {
        let mut refresh = elastos(self.consumer_home.path());
        refresh.args(["catalog", "refresh", "--publisher", &self.did]);
        Ok(refresh.test_output()?)
    }

    fn refresh(&self, sequence: u64) -> Result<()> {
        let output = self.refresh_output()?;
        ensure!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let body: Value = serde_json::from_slice(&output.stdout)?;
        ensure!(body["sequence"] == sequence, "{body}");
        Ok(())
    }

    fn refresh_fails(&self) -> Result<String> {
        let output = self.refresh_output()?;
        ensure!(!output.status.success(), "refresh accepted a bad catalog");
        Ok(String::from_utf8(output.stderr)?)
    }

    fn active(&self) -> Result<String> {
        let apps = list_installed_apps(&self.dir)?;
        let app = apps.into_iter().find(|app| app.app_name == "notes-app");
        Ok(app.context("notes-app")?.active_cid)
    }
}

#[tokio::test]
async fn installed_home_updates_and_refuses_revoked_bundle() -> Result<()> {
    let lab = lab().await?;
    let mut gateway = start_gateway(lab.consumer_home.path(), &lab.dir)?;
    let origin = bind_url(&gateway);
    let check_draft = save_protected_draft(&origin, &lab).await?;
    install_ok(&origin, &lab.dir, &lab.cid).await?;
    let installed = list_installed_apps(&lab.dir)?.remove(0);
    ensure!(installed.active_version == "0.1.0", "{installed:?}");
    let (status, body) = launch(&origin, &lab.dir, "notes-app").await?;
    ensure!(
        status == 200,
        "launch {status} {body}\n{}",
        gateway.log.lock().unwrap()
    );
    let id = runtime_capsule(&lab.dir, &lab.cid, "running").await?;
    shows_text(&origin, &lab.dir, &id).await?;
    check_draft()?;
    reads_draft(&origin, &lab.dir).await?;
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
    let live = launch_ok(&origin, &lab.dir, "notes-app", &updated.active_cid).await?;
    let (_, catalog) = owner(&origin, &lab.dir, "home", "/api/capsules/catalog", None).await?;
    let shown = catalog["capsules"]
        .as_array()
        .and_then(|apps| apps.iter().find(|app| app["name"] == "notes-app"));
    ensure!(
        shown.is_some_and(|app| app["version"] == "0.2.0"
            && app["active_cid"] == updated.active_cid.as_str()
            && app["launchable"] == true),
        "Home shows another version: {shown:?}"
    );
    shows_text(&origin, &lab.dir, &live).await?;
    let rows = runtime_rows(&lab.dir).await?;
    let old = rows.iter().find(|row| row["id"] == id.as_str());
    ensure!(
        old.is_some_and(|row| row["cause"] == "stopped: replaced"),
        "the old version kept running beside the new one: {old:?}"
    );
    check_draft()?;
    reads_draft(&origin, &lab.dir).await?;
    // A second app shows below that the restarted Home starts a new Runtime.
    let other = lab.stage(&app_folder(&lab.remote, "tasks-app", "0.1.0", json!({}))?)?;
    install_ok(&origin, &lab.dir, &other).await?;
    lab.revoke(&updated.active_cid)?;
    lab.refresh(3)?;
    // Refresh returns after the stop. This reads the Runtime once.
    let rows = runtime_rows(&lab.dir).await?;
    let row = rows.iter().find(|row| row["id"] == live.as_str());
    let row = row.context("the withdrawn app left no record")?;
    ensure!(
        row["status"] == "stopped" && row["cause"] == "revoked",
        "{row}"
    );
    let gone = frame(&origin, &lab.dir, &live).await?;
    ensure!(
        gone["revision"] == 0 && gone["nodes"] == json!([]),
        "{gone}"
    );
    is_revoked(&launch(&origin, &lab.dir, "notes-app").await?)?;
    is_revoked(&runtime_start(&lab.dir, &updated.active_cid).await?)?;
    let (status, catalog) = owner(&origin, &lab.dir, "home", "/api/capsules/catalog", None).await?;
    let app = catalog["capsules"]
        .as_array()
        .and_then(|apps| apps.iter().find(|app| app["name"] == "notes-app"));
    ensure!(
        app.is_some_and(|app| app["launchable"] == false
            && app["description"] == "Revoked by publisher: Withdrawn"),
        "{status} {app:?}"
    );

    let before = runtime_pid(&lab.dir)?;
    drop(gateway);
    fs::remove_file(home_runtime_coord_path(&lab.dir))?;
    gateway = start_gateway(lab.consumer_home.path(), &lab.dir)?;
    let origin = bind_url(&gateway);
    passphrase(&origin, &lab.dir, "unlock").await?;
    is_revoked(&launch(&origin, &lab.dir, "notes-app").await?)?;
    launch_ok(&origin, &lab.dir, "tasks-app", &other).await?;
    ensure!(runtime_pid(&lab.dir)? != before, "the old Runtime answered");
    is_revoked(&runtime_start(&lab.dir, &updated.active_cid).await?)?;
    check_draft()?;
    reads_draft(&origin, &lab.dir).await?;
    Ok(())
}

#[tokio::test]
async fn installed_home_keeps_its_app_when_an_update_must_not_land() -> Result<()> {
    let lab = lab().await?;
    let dir = &lab.dir;
    let _gateway = start_gateway(lab.consumer_home.path(), dir)?;
    let origin = bind_url(&_gateway);
    install_ok(&origin, dir, &lab.cid).await?;

    // The archive is missing: the old version stays and still opens.
    let next = lab.publish(&notes_folder(&lab.remote, "0.2.0")?)?;
    let artifacts = elastos_common::localhost::publisher_artifacts_path(&lab.remote);
    let head = elastos_common::localhost::publisher_root_path(&lab.remote).join("app-catalog.json");
    let hidden = lab.remote.join("hidden-archives");
    fs::rename(&artifacts, &hidden)?;
    let check_draft = save_protected_draft(&origin, &lab).await?;
    let reason = lab.refresh_fails()?;
    ensure!(reason.contains("catalog_download_failed"), "{reason}");
    check_draft()?;
    reads_draft(&origin, dir).await?;
    ensure!(
        lab.active()? == lab.cid,
        "a failed download replaced the app"
    );
    launch_ok(&origin, dir, "notes-app", &lab.cid).await?;
    fs::rename(&hidden, &artifacts)?;
    lab.refresh(2)?;
    ensure!(lab.active()? == next);

    // An older version is refused.
    let (status, body) = install(&origin, dir, &lab.cid).await?;
    ensure!(status == 403, "downgrade {status} {body}");
    ensure!(lab.active()? == next, "a downgrade replaced the app");

    stays_closed(open_by_cid(&origin, dir, &lab.cid).await?)?;

    // A signed update that asks for more memory than a run may have cannot
    // open. The version that works stays.
    let broken = app_folder(&lab.remote, "notes-app", "0.2.5", json!({}))?;
    let source = include_str!("../../../tests/fixtures/components/v2-present-text.wat");
    let too_big = source.replace(
        "(memory (export \"memory\") 1)",
        "(memory (export \"memory\") 2049)",
    );
    ensure!(too_big != source, "the fixture was not patched");
    fs::write(broken.join("app.component.wasm"), wat::parse_str(&too_big)?)?;
    lab.publish(&broken)?;
    let reason = lab.refresh_fails()?;
    ensure!(reason.contains("bundle_start_failed"), "{reason}");
    ensure!(
        lab.active()? == next,
        "an update that cannot open replaced the app"
    );
    launch_ok(&origin, dir, "notes-app", &next).await?;

    // New permissions wait for the owner in Inbox. A declined update is not
    // offered again, and an approved one runs.
    let ask =
        json!({"asks":[{"resource":"localhost://Users/self/Documents/*","actions":["read"]}]});
    let wide = lab.publish(&app_folder(&lab.remote, "notes-app", "0.3.0", ask)?)?;
    let card = format!("app-update-request:{wide}");
    let waiting = async || -> Result<bool> {
        let (status, body) = owner(&origin, dir, "inbox", "/api/apps/inbox/summary", None).await?;
        ensure!(status == 200, "inbox {status} {body}");
        Ok(body["notifications"]["entries"]
            .as_array()
            .context("Inbox entries")?
            .iter()
            .any(|entry| entry["id"] == card.as_str()))
    };
    let decide = async |action: &str| -> Result<()> {
        let body = json!({"action_id": format!("app-update-{action}:{wide}")});
        let (status, body) =
            owner(&origin, dir, "inbox", "/api/apps/inbox/actions", Some(body)).await?;
        ensure!(status == 200, "{action} {status} {body}");
        Ok(())
    };
    lab.refresh(4)?;
    ensure!(lab.active()? == next && waiting().await?);
    stays_closed(open_by_cid(&origin, dir, &wide).await?)?;
    decide("deny").await?;
    stays_closed(open_by_cid(&origin, dir, &wide).await?)?;
    lab.refresh(4)?;
    ensure!(!waiting().await?, "a declined update came back");
    let (status, body) = install(&origin, dir, &wide).await?;
    ensure!(
        status == 403 && body["code"] == "app_update_pending",
        "{status} {body}"
    );
    ensure!(lab.active()? == next && waiting().await?);
    decide("approve").await?;
    ensure!(lab.active()? == wide);
    launch_ok(&origin, dir, "notes-app", &wide).await?;

    // Removing the app closes it and keeps the owner's draft. Installed again
    // it opens with that draft.
    let remove = async || {
        let apps = list_installed_apps(dir)?;
        let app = apps.iter().find(|app| app.app_name == "notes-app");
        let number = app.map_or(0, |app| app.install_number);
        let body = json!({"publisher_did": lab.did, "app_name": "notes-app",
            "install_number": number});
        owner(&origin, dir, "home", "/api/home/apps/remove", Some(body)).await
    };
    let open = launch_ok(&origin, dir, "notes-app", &wide).await?;
    let (status, body) = remove().await?;
    ensure!(
        status == 200 && body["saved_data"] == "kept",
        "{status} {body}"
    );
    let rows = runtime_rows(dir).await?;
    ensure!(
        rows.iter()
            .any(|row| row["id"] == open.as_str() && row["cause"] == "stopped: removed"),
        "the removed app kept running: {rows:?}"
    );
    let (status, body) = runtime_start(dir, &wide).await?;
    ensure!(
        status == 403,
        "Runtime opened a removed app: {status} {body}"
    );
    let (status, body) = launch(&origin, dir, "notes-app").await?;
    ensure!(
        status == 404 && body["error"] == "Home target not found",
        "{status} {body}"
    );
    lab.refresh(4)?;
    ensure!(lab.active().is_err(), "a refresh brought the app back");
    check_draft()?;
    reads_draft(&origin, dir).await?;
    install_ok(&origin, dir, &wide).await?;
    launch_ok(&origin, dir, "notes-app", &wide).await?;
    check_draft()?;
    reads_draft(&origin, dir).await?;

    // Withdrawing a pinned helper blocks the app that pins it. An older
    // catalog cannot bring either back.
    let pins = json!({"requires":[{"name":"notes-app","kind":"capsule","cid":next}]});
    let root = lab.stage(&app_folder(&lab.remote, "tasks-app", "0.1.0", pins)?)?;
    install_ok(&origin, dir, &root).await?;
    launch_ok(&origin, dir, "tasks-app", &root).await?;
    let replay = fs::read(&head)?;
    // The catalog lists only the newest version, and this one is older.
    let older = ["--reason", "Withdrawn", "--unlisted"];
    lab.publisher(&[&["catalog", "revoke", &next][..], &older].concat())?;
    lab.refresh(5)?;
    let stopped = |rows: Vec<Value>| {
        rows.iter()
            .any(|row| row["bundle_cid"] == root.as_str() && row["cause"] == "revoked")
    };
    ensure!(
        stopped(runtime_rows(dir).await?),
        "the pinned app kept running"
    );
    is_revoked(&runtime_start(dir, &root).await?)?;
    let current = fs::read(&head)?;
    fs::write(&head, replay)?;
    let reason = lab.refresh_fails()?;
    ensure!(reason.contains("Stale catalog"), "{reason}");
    is_revoked(&runtime_start(dir, &root).await?)?;
    fs::write(&head, current)?;

    // The unrelated version still runs, until the store cannot be read.
    let (status, body) = runtime_start(dir, &wide).await?;
    ensure!(status == 200, "{status} {body}");
    is_running(dir, body["id"].as_str().context("instance id")?).await?;
    let store = dir.join("ElastOS/System/Auth/bundle-revocations.json");
    let saved = fs::read(&store)?;
    let running = |rows: Vec<Value>| rows.iter().filter(|row| row["status"] == "running").count();
    let before = running(runtime_rows(dir).await?);
    fs::write(&store, b"{")?;
    let (status, body) = runtime_start(dir, &wide).await?;
    ensure!(
        status == 400 && body["error"] == "bundle_store_io",
        "a damaged store: {status} {body}"
    );
    let (status, body) = launch(&origin, dir, "notes-app").await?;
    ensure!(
        status >= 400 && body["capsule_id"].is_null(),
        "{status} {body}"
    );
    ensure!(
        running(runtime_rows(dir).await?) == before,
        "a damaged store opened an app"
    );
    fs::write(&store, saved)?;
    let (status, body) = runtime_start(dir, &wide).await?;
    ensure!(status == 200, "{status} {body}");

    // A withdrawn app stays blocked after it is removed and installed again.
    lab.revoke(&wide)?;
    lab.refresh(6)?;
    let (status, body) = remove().await?;
    ensure!(status == 200, "{status} {body}");
    let (status, body) = install(&origin, dir, &wide).await?;
    ensure!(
        status == 403
            && body["code"] == "bundle_revoked"
            && body["error"] == "The publisher withdrew this app. It was not installed.",
        "{status} {body}"
    );
    Ok(())
}

/// The version of the notes app that saves its note, or the one that shows it.
fn saving_app(dir: &Path, version: &str, saves: bool) -> Result<PathBuf> {
    let ask = json!({"asks":[{"resource":"localhost://Users/self/.AppData/notes-app/*",
        "actions":["read","write"]}]});
    let folder = app_folder(dir, "notes-app", version, ask)?;
    let source = include_str!("../../../tests/fixtures/components/v2-notes.wat");
    let shows = source.replace(
        "(global $save i32 (i32.const 1))",
        "(global $save i32 (i32.const 0))",
    );
    ensure!(shows != source, "the fixture was not patched");
    let source = if saves { source } else { &shows };
    fs::write(folder.join("app.component.wasm"), wat::parse_str(source)?)?;
    Ok(folder)
}

/// Wait for the app's request in Inbox. Returns the action that allows it.
async fn app_request(origin: &str, lab: &Lab, action: &str) -> Result<String> {
    let dir = &lab.dir;
    // The key of the publisher that signed the app, from that publisher's Home.
    let signer = open_publisher_key(&lab.remote)?;
    let expected = format!(
        "\"notes-app\" (publisher key {}) asks to {action} \"note.txt\" in its own folder. This lasts until you take it back in System under Security, the app ends, Home locks or you sign out everywhere. Closing its window does not end it.",
        signer.fingerprint()
    );
    let start = Instant::now();
    loop {
        let (status, body) = owner(origin, dir, "inbox", "/api/apps/inbox/summary", None).await?;
        ensure!(status == 200, "inbox {status} {body}");
        let entries = body["notifications"]["entries"]
            .as_array()
            .context("Inbox entries")?;
        let card = entries
            .iter()
            .find(|entry| entry["body"] == expected.as_str());
        if let Some(id) = card.and_then(|card| card["action_ref"]["action_id"].as_str()) {
            return Ok(id.to_string());
        }
        ensure!(
            start.elapsed() < Duration::from_secs(20),
            "no {action} request: {body}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn allow(origin: &str, lab: &Lab, action: &str) -> Result<()> {
    let dir = &lab.dir;
    let id = app_request(origin, lab, action).await?;
    let body = json!({"action_id": id});
    let (status, body) = owner(origin, dir, "inbox", "/api/apps/inbox/actions", Some(body)).await?;
    ensure!(status == 200, "allow {action}: {status} {body}");
    Ok(())
}

/// The app itself saves a note, and its next version shows that note. Each
/// version asks the owner in Inbox before it touches the note.
#[tokio::test]
async fn an_app_saves_its_note_and_the_next_version_shows_it() -> Result<()> {
    let lab = lab().await?;
    let dir = &lab.dir;
    let gateway = start_gateway(lab.consumer_home.path(), dir)?;
    let origin = bind_url(&gateway);
    let _check = save_protected_draft(&origin, &lab).await?;
    let first = lab.stage(&saving_app(&lab.remote, "0.4.0", true)?)?;
    install_ok(&origin, dir, &first).await?;
    let id = launch_ok(&origin, dir, "notes-app", &first).await?;
    allow(&origin, &lab, "write").await?;
    shows(&origin, dir, &id, "saved").await?;

    // The note sits in the owner's own files, in the folder of this publisher's
    // app, and only the owner can open it.
    let session = auth::load_active_session_grant(dir, "auth:notes-owner", auth::now_ts())?;
    let person = auth::load_principal_for_proof_binding(dir, &session.proof_binding_id)?;
    let uri = format!("{}/.AppData", person.localhost_root);
    let folder = elastos_common::localhost::rooted_localhost_fs_path(dir, &uri).context("data")?;
    let own: Vec<_> = fs::read_dir(folder)?
        .map(|entry| Ok(entry?.path().join("note.txt")))
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .filter(|note| note.exists())
        .collect();
    let [path] = own.as_slice() else {
        anyhow::bail!("expected one note: {own:?}");
    };
    let expected = Path::new(&app_folder_name(&lab.did)).join("note.txt");
    ensure!(path.ends_with(&expected), "{path:?} is not in {expected:?}");
    let sealed = fs::read(path)?;
    ensure!(!sealed.windows(10).any(|bytes| bytes == b"first note"));

    let files = saving_app(&lab.remote, "0.5.0", false)?;
    let next = lab.publish(&files)?;
    lab.refresh(2)?;
    ensure!(
        lab.active()? == next,
        "the update waits though it asks for nothing new"
    );
    let id = launch_ok(&origin, dir, "notes-app", &next).await?;
    allow(&origin, &lab, "read").await?;
    shows(&origin, dir, &id, "first note").await?;
    ensure!(fs::read(path)? == sealed, "showing the note changed it");

    // Another publisher the owner approves signs the very same files. They are
    // not stored again under that name, and the app keeps its publisher. Their
    // key is in a folder of their own: that of this Home is under its lock.
    let elsewhere = tempfile::tempdir()?;
    let other = open_publisher_key(elsewhere.path())?;
    let mut config = fs::read_to_string(dir.join("config.toml"))?;
    config.push_str(&format!(
        "\n[[trusted_publishers]]\ndid = {:?}\nfingerprint = {:?}\napproved_at = 1\n",
        other.did(),
        other.fingerprint()
    ));
    fs::write(dir.join("config.toml"), config)?;
    let signature = dir.join("other.sig.json");
    let sign =
        || elastos_server::publisher_key::sign_bundle(elsewhere.path(), &files, Some(&signature));
    // The app names its publisher, so nobody else can sign it as it is.
    let own = sign().err().context("signed over another's record")?;
    ensure!(own.to_string().contains("untrusted creator"), "{own}");
    let cid = elastos_server::stage_cmd::bundle_cid(&files)?;
    let (proof, signer_did) = elastos_server::crypto::domain_separated_sign(
        other.signing_key(),
        elastos_server::bundle_admission::BUNDLE_SIGNATURE_DOMAIN,
        cid.as_bytes(),
    );
    let signed = json!({"schema": elastos_server::bundle_admission::BUNDLE_SIGNATURE_SCHEMA, "cid": cid,
        "signer_did": signer_did, "signature": proof});
    fs::write(&signature, signed.to_string())?;
    let refused = elastos(lab.consumer_home.path())
        .args(["stage-bundle", "--signature"])
        .arg(&signature)
        .arg(&files)
        .test_output()?;
    let told = String::from_utf8(refused.stderr)?;
    ensure!(
        !refused.status.success() && told.contains("creator_did is not the bundle signer"),
        "{told}"
    );

    // After a restart the app still opens with its note.
    drop(gateway);
    let gateway = start_gateway(lab.consumer_home.path(), dir)?;
    let origin = bind_url(&gateway);
    passphrase(&origin, dir, "unlock").await?;
    let id = launch_ok(&origin, dir, "notes-app", &next).await?;
    allow(&origin, &lab, "read").await?;
    shows(&origin, dir, &id, "first note").await?;

    // The owner removes the app, which ends the running copy. The note stays
    // where it is, and the same app installed again shows it.
    let app = list_installed_apps(dir)?.remove(0);
    let body = json!({"publisher_did": lab.did, "app_name": "notes-app",
        "install_number": app.install_number});
    let (status, body) = owner(&origin, dir, "home", "/api/home/apps/remove", Some(body)).await?;
    ensure!(status == 200, "{status} {body}");
    ensure!(list_installed_apps(dir)?.is_empty());
    let rows = runtime_rows(dir).await?;
    ensure!(
        rows.iter()
            .any(|row| row["id"] == id.as_str() && row["cause"] == "stopped: removed"),
        "the removed app kept running: {rows:?}"
    );
    ensure!(fs::read(path)? == sealed, "the removal touched the note");
    install_ok(&origin, dir, &next).await?;
    let id = launch_ok(&origin, dir, "notes-app", &next).await?;
    allow(&origin, &lab, "read").await?;
    shows(&origin, dir, &id, "first note").await?;
    Ok(())
}

/// The publisher's Home has a new address, and the owner's Home knows it. The
/// withdrawal arrives with the command while Home runs. Without a running Home
/// the command says what to do.
#[tokio::test]
async fn the_refresh_command_reads_a_withdrawal_from_a_new_address() -> Result<()> {
    let mut lab = lab().await?;
    let sources = elastos_server::sources::load_trusted_sources(&lab.dir)?;
    let old = elastos_server::carrier::source_carrier_addrs(&sources.sources[0]).remove(0);
    let receipt = lab.remote.join("dev-carrier.json");
    lab._publisher = None;
    let _ = fs::remove_file(&receipt);
    // The new start cannot get the old address again.
    let _old = std::net::UdpSocket::bind(&old)?;
    let publisher = start_gateway(lab.publisher_home.path(), &lab.remote)?;
    let place = wait_file(&receipt, &publisher)?;
    lab._publisher = Some(publisher);
    lab.revoke(&lab.cid)?;
    let reason = lab.refresh_fails()?;
    let advice = "Start Home, then run this command again.";
    ensure!(reason.contains(advice), "{reason}");

    let ticket = place["connect_ticket"].as_str().context("ticket")?;
    let device = elastos_identity::load_or_create_did(&lab.remote)?.1;
    run(elastos(lab.consumer_home.path())
        .args(["node", "peer", "add", "--json", "--did", &device])
        .args(["--ticket", ticket]))?;
    let gateway = start_gateway(lab.consumer_home.path(), &lab.dir)?;
    lab.refresh(2)?;
    let (status, body) = install(&bind_url(&gateway), &lab.dir, &lab.cid).await?;
    ensure!(
        status == 403 && body["code"] == "bundle_revoked",
        "{status} {body}"
    );
    Ok(())
}

#[tokio::test]
async fn installed_app_launches_through_the_gateway_runtime_http_path() -> Result<()> {
    let lab = lab().await?;
    let gateway = start_gateway(lab.consumer_home.path(), &lab.dir)?;
    let origin = bind_url(&gateway);
    install_ok(&origin, &lab.dir, &lab.cid).await?;
    let (status, body) = launch(&origin, &lab.dir, "notes-app").await?;
    ensure!(
        status == 200,
        "launch {status} {body}\n{}",
        gateway.log.lock().unwrap()
    );
    let id = body["capsule_id"].as_str().unwrap_or("");
    let log = gateway.log.lock().unwrap().clone();
    ensure!(!id.is_empty(), "{body}\n{log}");
    ensure!(runtime_capsule(&lab.dir, &lab.cid, "running").await? == id);
    Ok(())
}

#[tokio::test]
async fn gateway_restart_ends_a_revoked_bundle_left_by_an_earlier_gateway() -> Result<()> {
    use elastos_server::runtime_control::{read_runtime_coords, RUNTIME_KIND_MANAGED_HOME};
    let lab = lab().await?;
    let home = lab.consumer_home.path();
    let dir = &lab.dir;
    let gateway = start_gateway(home, dir)?;
    install_ok(&bind_url(&gateway), dir, &lab.cid).await?;
    // A gateway-owned child's watchdog exits with its owner. The fixture owns
    // this managed serve process so it can outlive the first gateway.
    let path = home_runtime_coord_path(dir);
    // It runs in the folder that a gateway gives its managed Runtime.
    let child_home = dir.join("managed-runtimes/home/home");
    let child_share = child_home.join(".local/share");
    let child_data = if cfg!(target_os = "macos") {
        data(&child_home)
    } else {
        data(&child_share)
    };
    fs::create_dir_all(&child_data)?;
    for name in ["components.json", "config.toml"] {
        fs::copy(dir.join(name), child_data.join(name))?;
    }
    app_worker::install_binary(&child_data);
    let port = held_port::HeldPort::new();
    let mut child = elastos(&child_home)
        .args(["serve", "--addr", &port.addr().to_string()])
        .env("XDG_DATA_HOME", &child_share)
        .env("ELASTOS_ALLOW_SUBORDINATE_RUNTIME_HOST", "1")
        .env("ELASTOS_CAPSULE_BIN_DIR", dir.join("bin"))
        .env("ELASTOS_HOME_LAUNCH_TRUSTED_AUTH_DATA_DIR", dir)
        .env(
            "ELASTOS_HOME_LAUNCH_TRUSTED_SIGNER_DID",
            elastos_identity::load_or_create_did(dir)?.1,
        )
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
    // The first gateway recorded it as its own. A new one ends no other Runtime.
    let records = dir.join("gateway-owned-runtimes/earlier");
    fs::create_dir_all(&records)?;
    let record = records.join(format!("{}.json", coords.pid));
    let started = elastos_common::process_identity::process_identity(coords.pid)?;
    fs::write(
        &record,
        json!({"pid": coords.pid, "process_start": started, "coords_path": path}).to_string(),
    )?;
    fs::set_permissions(&record, fs::Permissions::from_mode(0o600))?;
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
    // A new gateway ends the apps' Runtime that an earlier one left, because
    // that Runtime has no way to reach it. The withdrawn app ends with it.
    let restarted = start_gateway(home, dir)?;
    tokio::time::timeout(Duration::from_secs(20), async {
        while runtime.child.try_wait()?.is_none() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await
    .context("the earlier Runtime is still running")??;
    ensure!(read_runtime_coords(&path).await.as_ref() != Some(&coords));
    // The Runtime that takes its place does not open the withdrawn app.
    is_revoked(&launch(&bind_url(&restarted), dir, "notes-app").await?)?;
    Ok(())
}
