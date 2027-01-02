//! SEC-NSU on an installed Home. The gateway, its managed Runtime, the wallet
//! provider and the object provider are the real programs. The owner signs in
//! with a software passkey over HTTP. No test-only feature is used.
#![cfg(all(
    any(target_os = "macos", target_os = "linux"),
    feature = "passphrase-unlock"
))]

use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use elastos_server::key_keeper::KEEPER;
use elastos_server::runtime_control::{attach_to_runtime, home_runtime_coord_path};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{btree_map::Entry, BTreeMap},
    fs,
    io::{BufRead, BufReader, Read},
    os::unix::{fs::PermissionsExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[path = "fixtures/app_worker.rs"]
mod app_worker;
use app_worker::WORKER;
#[path = "secnsu_installed_home/as_a_person.rs"]
mod as_a_person;
#[path = "fixtures/copied_program.rs"]
mod copied_program;
#[path = "fixtures/held_port.rs"]
mod held_port;
#[cfg(target_os = "linux")]
#[path = "fixtures/stand_in_key_store.rs"]
mod stand_in_key_store;

const PHRASE: &str = "  installed Home phrase  ";

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .unwrap()
        .to_owned()
}

/// `just prepare-providers` builds these. The test never runs Cargo.
fn built_provider(name: &str) -> PathBuf {
    let folder = match name {
        "localhost-provider" => "fence-localhost-provider",
        _ => "provider-fence-tests",
    };
    let path = repo().join("target").join(folder).join("debug").join(name);
    assert!(
        path.is_file(),
        "run `just prepare-providers` first; missing {}",
        path.display()
    );
    path
}

fn private_dirs(root: &Path) -> Result<()> {
    fs::set_permissions(root, fs::Permissions::from_mode(0o700))?;
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            private_dirs(&entry.path())?;
        }
    }
    Ok(())
}

fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            if entry.file_name() != "target" {
                copy_tree(&entry.path(), &target)?;
            }
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// Each Home gets the release manifest, icons and program. Build each app once.
fn lay_out_sealed(dir: &Path, name: &'static str) -> Result<()> {
    static BUILT: Mutex<BTreeMap<&str, Vec<u8>>> = Mutex::new(BTreeMap::new());
    // As scripts/publish-release.sh finds it: beside these two lies the page of an earlier version.
    let source = match name {
        "browser" => repo().join("capsules/browser/sealed"),
        "wallet" => repo().join("capsules/_next/wallet"),
        _ => elastos_server::api::capsule_source(repo().join("capsules").join(name)),
    };
    let place = dir.join("capsules").join(name);
    let program = format!("{name}.component.wasm");
    fs::create_dir_all(&place)?;
    copy_tree(&source.join("icons"), &place.join("icons"))?;
    fs::copy(source.join("capsule.json"), place.join("capsule.json"))?;
    let mut built = BUILT.lock().unwrap_or_else(|error| error.into_inner());
    if let Entry::Vacant(slot) = built.entry(name) {
        let work = tempfile::tempdir()?;
        let output = std::process::Command::new("bash")
            .arg(repo().join("scripts/build-component-capsule.sh"))
            .arg(&source)
            .current_dir(repo())
            .env("COMPONENT_CAPSULE_OUT_DIR", work.path())
            .env("CARGO_TARGET_DIR", work.path().join("cargo-target"))
            .env("CARGO_BUILD_BUILD_DIR", work.path().join("cargo-build"))
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .env_remove("RUSTC")
            .output()?;
        ensure!(
            output.status.success(),
            "{name} does not build: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        slot.insert(fs::read(work.path().join(&program))?);
    }
    fs::write(place.join(program), &built[name])?;
    Ok(())
}

fn descriptor(bytes: &[u8]) -> Result<Value> {
    let digest = Sha256::digest(bytes);
    let hash = cid::multihash::Multihash::<64>::wrap(0x12, digest.as_slice())?;
    Ok(json!({
        "cid": cid::Cid::new_v1(0x55, hash).to_string(),
        "sha256": hex::encode(digest), "size": bytes.len()
    }))
}

fn publisher() -> ed25519_dalek::SigningKey {
    ed25519_dalek::SigningKey::from_bytes(&[3; 32])
}

/// The release files the installer leaves behind: this program and the
/// component list, signed by the publisher this Home trusts.
fn sign_release(dir: &Path, components: &[u8], records: Vec<Value>) -> Result<()> {
    let program = dir.join("bin/elastos");
    copied_program::copy_program(env!("CARGO_BIN_EXE_elastos").as_ref(), &program, 0o755);
    let program = program.canonicalize()?;
    let key = publisher();
    let sign = |payload: Value, domain: &str| -> Result<Vec<u8>> {
        let (signature, signer_did) = elastos_server::crypto::domain_separated_sign(
            &key,
            domain,
            &serde_json::to_vec(&payload)?,
        );
        Ok(serde_json::to_vec(&json!({
            "payload": payload, "signature": signature, "signer_did": signer_did
        }))?)
    };
    let mut current = Vec::new();
    let mut older = Vec::new();
    for mut record in records {
        current.push(serde_json::from_slice::<Value>(&sign(
            record.clone(),
            "elastos.capsule.record.v2",
        )?)?);
        record["schema"] = json!("elastos.capsule.record/v1");
        record.as_object_mut().unwrap().remove("bundle_cid");
        older.push(serde_json::from_slice::<Value>(&sign(
            record,
            "elastos.capsule.record.v1",
        )?)?);
    }
    let version = env!("ELASTOS_VERSION");
    let platform = elastos_server::update::detect_release_platform();
    let release = sign(
        json!({
            "schema": "elastos.release/v1", "version": version, "channel": "stable",
            "capsule_records": older, "capsule_records_v2": current,
            "platforms": { platform: {
                "binary": descriptor(&fs::read(&program)?)?,
                "components": descriptor(components)?
            }}
        }),
        "elastos.release.v1",
    )?;
    let signed = descriptor(&release)?;
    let head = sign(
        json!({
            "schema": "elastos.release.head/v1", "version": version, "channel": "stable",
            "latest_release_cid": signed["cid"], "release_sha256": signed["sha256"]
        }),
        "elastos.release.head.v1",
    )?;
    let mut sources = elastos_server::sources::TrustedSourcesConfig::empty();
    sources.upsert_source(serde_json::from_value(json!({
        "name": "fixture", "channel": "stable", "installed_version": version,
        "publisher_dids": [elastos_server::crypto::encode_signing_key_did(&key)],
        "install_path": program
    }))?);
    elastos_server::sources::save_trusted_sources(dir, &sources)?;
    fs::create_dir_all(dir.join("installation"))?;
    for (path, bytes) in [
        (
            elastos_common::localhost::installation_release_head_path(dir),
            head,
        ),
        (
            elastos_common::localhost::installation_release_manifest_path(dir),
            release,
        ),
    ] {
        fs::write(&path, bytes)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

fn install(dir: &Path) -> Result<()> {
    let bin = dir.join("bin");
    fs::create_dir_all(&bin)?;
    let mut external = serde_json::Map::new();
    let mut records = Vec::new();
    let signer = elastos_server::crypto::encode_signing_key_did(&publisher());
    for (name, provides) in [
        ("localhost-provider", "localhost://*"),
        ("object-provider", "elastos://object/*"),
        ("wallet-provider", "elastos://wallet/meta/status"),
        ("did-provider", "elastos://did/*"),
        ("shell", ""),
        (WORKER, ""),
    ] {
        // The managed Runtime only starts when the shell and the DID provider are
        // installed. Nothing here calls them.
        let bytes = match name {
            "did-provider" | "shell" => b"#!/bin/sh\nexit 1\n".to_vec(),
            WORKER => app_worker::worker_binary().to_vec(),
            _ => fs::read(built_provider(name))?,
        };
        let path = bin.join(name);
        if name == WORKER {
            app_worker::install_binary(dir);
        } else {
            app_worker::write_from_child(&path, &bytes, 0o755);
        }
        let platform = elastos_server::setup::detect_platform();
        // A program is its own archive, so one CID names both.
        let program = descriptor(&bytes)?;
        records.push(json!({
            "schema": "elastos.capsule.record/v2", "name": name, "platform": platform,
            "capsule_version": null, "sha256": program["sha256"], "size": program["size"],
            "cid": program["cid"], "bundle_cid": program["cid"], "release_path": name,
            "signer_did": signer
        }));
        let mut row = json!({
            "install_path": format!("bin/{name}"),
            "platforms": { platform: {
                "checksum": format!("sha256:{}", program["sha256"].as_str().unwrap()),
                "size": program["size"], "cid": program["cid"], "release_path": name,
                "install_path": format!("bin/{name}")
            }}
        });
        // The shell and the app worker are programs, not providers.
        if !provides.is_empty() {
            row["provider_runtime"] = json!({
                "role": "provider", "substrate": "native",
                "runtime_abi": "elastos.provider-stdio/v1",
                "execution": "native-provider", "provides": provides
            });
        }
        external.insert(name.into(), row);
    }
    fs::create_dir_all(dir.join("capsules/wallet-provider"))?;
    fs::copy(
        repo().join("capsules/wallet-provider/capsule.json"),
        dir.join("capsules/wallet-provider/capsule.json"),
    )?;
    fs::write(
        dir.join("config.toml"),
        "dev_mode = true\ncarrier_bind_addr = \"127.0.0.1:0\"\n",
    )?;
    // Only Home's own page is a page in a release.
    let place = dir.join("capsules/home");
    let source = repo().join("capsules/home");
    copy_tree(&source.join("browser"), &place.join("browser"))?;
    fs::copy(source.join("capsule.json"), place.join("capsule.json"))?;
    for name in ["people", "library", "browser", "wallet"] {
        lay_out_sealed(dir, name)?;
    }
    // This release signs its providers as programs, not as app folders. It has no
    // Browser Engine: the Browser app only asks the wallet for a signature here.
    let path = dir.join("capsules/browser/capsule.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&path)?)?;
    manifest.as_object_mut().unwrap().remove("requires");
    fs::write(&path, manifest.to_string())?;
    let app = dir.join("capsules/notes-app");
    fs::create_dir_all(&app)?;
    fs::write(
        app.join("app.component.wasm"),
        wat::parse_str(include_str!(
            "../../../tests/fixtures/components/v2-resident.wat"
        ))?,
    )?;
    fs::write(
        app.join("capsule.json"),
        json!({
            "schema": "elastos.capsule/v1", "version": "0.1.0", "name": "notes-app",
            "role": "app", "type": "wasm", "runtime_abi": "elastos.component/v1",
            "wit_interfaces": elastos_common::app_interfaces(),
            "execution": "component", "projections": ["cli"],
            "entrypoint": "app.component.wasm"
        })
        .to_string(),
    )?;
    let mut installed = serde_json::Map::new();
    for name in [
        "home",
        "library",
        "people",
        "browser",
        "wallet",
        "notes-app",
    ] {
        let folder = dir.join("capsules").join(name);
        let mut packed = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        packed.append_dir_all(name, &folder)?;
        let packed = packed.into_inner()?.finish()?;
        let archive = descriptor(&packed)?;
        let (cid, sha256) = (&archive["cid"], &archive["sha256"]);
        let kept = dir.join("capsules/.archives");
        fs::create_dir_all(&kept)?;
        fs::write(kept.join(sha256.as_str().unwrap()), &packed)?;
        for (file, value) in [(".elastos-cid", cid), (".elastos-artifact-sha256", sha256)] {
            fs::write(folder.join(file), format!("{}\n", value.as_str().unwrap()))?;
        }
        // The signed record names the folder with the receipts setup writes.
        let bundle_cid = elastos_bundle_identity::lab_cid(&folder)
            .map_err(|refusal| anyhow::anyhow!("{refusal:?}"))?;
        installed.insert(
            folder.canonicalize()?.display().to_string(),
            json!(bundle_cid.to_string()),
        );
        let release_path = format!("{name}.tar.gz");
        external.insert(
            name.into(),
            json!({
                "install_path": format!("capsules/{name}"),
                "platforms": { "*": {
                    "cid": cid, "checksum": format!("sha256:{}", sha256.as_str().unwrap()),
                    "size": archive["size"], "release_path": release_path,
                    "extract_path": name, "install_path": format!("capsules/{name}")
                }}
            }),
        );
        records.push(json!({
            "schema": "elastos.capsule.record/v2", "name": name, "platform": "*",
            "capsule_version": null, "sha256": sha256, "size": archive["size"], "cid": cid,
            "bundle_cid": bundle_cid.to_string(), "release_path": release_path,
            "signer_did": signer
        }));
    }
    let components = serde_json::to_vec(&json!({
        "schema": "elastos.components/v1", "capsules": {}, "profiles": {},
        "external": external
    }))?;
    fs::write(dir.join("components.json"), &components)?;
    sign_release(dir, &components, records)?;
    fs::write(
        dir.join("capsules/install-cids.json"),
        serde_json::to_vec(&installed)?,
    )?;
    private_dirs(dir)
}

/// The fences name real paths, so the folder has no symlink above it.
fn installed_home() -> Result<(tempfile::TempDir, PathBuf, PathBuf)> {
    let folder = tempfile::tempdir()?;
    let home = folder.path().canonicalize()?;
    let dir = if cfg!(target_os = "macos") {
        home.join("Library/Application Support/elastos")
    } else {
        home.join("elastos")
    };
    fs::create_dir_all(&dir)?;
    install(&dir)?;
    Ok((folder, home, dir))
}

struct Gateway {
    child: Child,
    dir: PathBuf,
    origin: String,
    log: Arc<Mutex<String>>,
    _port: held_port::HeldPort,
}

impl Drop for Gateway {
    fn drop(&mut self) {
        if let Ok(bytes) = fs::read(home_runtime_coord_path(&self.dir)) {
            if let Some(pid) = serde_json::from_slice::<Value>(&bytes)
                .ok()
                .and_then(|coords| coords["pid"].as_i64())
            {
                // SAFETY: the managed Runtime this Home started.
                unsafe { libc::kill(pid as i32, libc::SIGKILL) };
            }
        }
        // SAFETY: the process group this test created.
        unsafe { libc::kill(-(self.child.id() as i32), libc::SIGKILL) };
        let _ = self.child.wait();
    }
}

fn pump(pipe: impl Read + Send + 'static, log: Arc<Mutex<String>>) {
    std::thread::spawn(move || {
        for line in BufReader::new(pipe).lines().map_while(|line| line.ok()) {
            let mut log = log.lock().unwrap();
            log.push_str(&line);
            log.push('\n');
        }
    });
}

impl Gateway {
    fn start(home: &Path, dir: &Path) -> Result<Self> {
        Self::run(home, dir, "gateway", "Bind:")
    }

    fn run(home: &Path, dir: &Path, command: &str, ready: &str) -> Result<Self> {
        // No test Home knows the key store of the person who runs the test.
        let store = [("ELASTOS_HOME_KEY_STORE", "off".as_ref())];
        Self::run_with(home, dir, command, ready, &store)
    }

    fn run_with(
        home: &Path,
        dir: &Path,
        command: &str,
        ready: &str,
        env: &[(&str, &std::ffi::OsStr)],
    ) -> Result<Self> {
        let port = held_port::HeldPort::new();
        let addr = port.addr();
        let mut child = Command::new(dir.join("bin/elastos"))
            .args([command, "--addr", &addr.to_string()])
            .env("HOME", home)
            .env("XDG_DATA_HOME", home)
            .env("ELASTOS_CARRIER_NETWORK", "direct")
            .env("ELASTOS_CARRIER_MDNS", "0")
            .env("ELASTOS_QUIET_RUNTIME_NOTICES", "1")
            .env("NO_PROXY", "*")
            .envs(env.iter().copied())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()?;
        let log = Arc::new(Mutex::new(String::new()));
        pump(child.stdout.take().unwrap(), log.clone());
        pump(child.stderr.take().unwrap(), log.clone());
        let mut gateway = Self {
            child,
            dir: dir.to_owned(),
            origin: format!("http://localhost:{}", addr.port()),
            log,
            _port: port,
        };
        let start = Instant::now();
        // `serve` says its line just before it listens, so the port has to answer too.
        while !gateway.log().contains(ready) || std::net::TcpStream::connect(addr).is_err() {
            ensure!(
                gateway.child.try_wait()?.is_none() && start.elapsed() < Duration::from_secs(90),
                "Home did not start\n{}",
                gateway.log()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(gateway)
    }

    /// This program's output, then the managed Runtime's own log.
    fn log(&self) -> String {
        let mut text = self.log.lock().unwrap().clone();
        if let Ok(managed) = fs::read_to_string(self.dir.join("logs/runtime.log")) {
            text.push_str("\n== managed Runtime\n");
            text.push_str(&managed);
        }
        text
    }

    fn stop(mut self) -> Result<()> {
        // SAFETY: our own running child.
        unsafe { libc::kill(self.child.id() as i32, libc::SIGTERM) };
        let start = Instant::now();
        let status = loop {
            if let Some(status) = self.child.try_wait()? {
                break status;
            }
            ensure!(
                start.elapsed() < Duration::from_secs(60),
                "Home did not stop\n{}",
                self.log()
            );
            std::thread::sleep(Duration::from_millis(50));
        };
        ensure!(
            status.success(),
            "Home stopped with {status}\n{}",
            self.log()
        );
        Ok(())
    }
}

struct Page {
    client: reqwest::Client,
    origin: String,
    /// Another number is another passkey, and so another person.
    passkey: u8,
}

impl Page {
    fn new(gateway: &Gateway) -> Result<Self> {
        Self::at(gateway.origin.clone())
    }

    fn at(origin: String) -> Result<Self> {
        Ok(Self {
            client: elastos_server::tls_provider::reqwest_client_builder()
                .no_proxy()
                .timeout(Duration::from_secs(90))
                .build()?,
            origin,
            passkey: 7,
        })
    }

    fn credential(&self) -> Vec<u8> {
        format!("installed-home-owner-{}", self.passkey).into_bytes()
    }

    async fn send(
        &self,
        path: &str,
        token: Option<&str>,
        app: bool,
        cookie: Option<&str>,
        body: Option<&Value>,
    ) -> Result<(u16, Option<String>, Value)> {
        let url = format!("{}{path}", self.origin);
        let mut request = match body {
            Some(body) => self.client.post(url).json(body),
            None => self.client.get(url),
        };
        request = if app {
            request.header("origin", "null")
        } else {
            request
                .header("origin", &self.origin)
                .header("referer", format!("{}/home/", self.origin))
                .header("sec-fetch-site", "same-origin")
        };
        if let Some(token) = token {
            request = request.header("x-elastos-home-token", token);
        }
        if let Some(cookie) = cookie {
            request = request.header("cookie", cookie);
        }
        let start = Instant::now();
        let response = request
            .send()
            .await
            .with_context(|| format!("{path} after {:?}", start.elapsed()))?;
        let status = response.status().as_u16();
        println!("{path} {status} in {:?}", start.elapsed());
        let cookie = response
            .headers()
            .get_all("set-cookie")
            .iter()
            .filter_map(|value| value.to_str().ok()?.split(';').next())
            .filter(|pair| !pair.ends_with('='))
            .collect::<Vec<_>>()
            .join("; ");
        let text = response.text().await?;
        Ok((
            status,
            (!cookie.is_empty()).then_some(cookie),
            serde_json::from_str(&text).unwrap_or(Value::String(text)),
        ))
    }

    async fn post(&self, path: &str, token: &str, body: Value) -> Result<(u16, Value)> {
        let (status, _, body) = self
            .send(path, Some(token), false, None, Some(&body))
            .await?;
        Ok((status, body))
    }

    async fn app_post(&self, path: &str, token: &str, body: Value) -> Result<(u16, Value)> {
        let (status, _, body) = self
            .send(path, Some(token), true, None, Some(&body))
            .await?;
        Ok((status, body))
    }

    async fn lock_status(&self) -> Result<Value> {
        let (status, _, body) = self
            .send("/api/auth/home/lock-status", None, false, None, None)
            .await?;
        ensure!(status == 200, "lock-status {status} {body}");
        Ok(body)
    }

    async fn register_owner(&self) -> Result<Owner> {
        let key = p256::ecdsa::SigningKey::from_slice(&[self.passkey; 32])?;
        let intent = json!({"purpose": "create", "public_name": "Home owner"});
        let (status, cookie, begin) = self
            .send(
                "/api/auth/passkey/register/begin",
                None,
                false,
                None,
                Some(&json!({"intent": intent})),
            )
            .await?;
        ensure!(status == 200, "register begin {status} {begin}");
        let options = &begin["options"]["publicKey"];
        let credential = self.credential();
        let id = URL_SAFE_NO_PAD.encode(&credential);
        let client = json!({
            "type": "webauthn.create", "challenge": options["challenge"],
            "origin": self.origin, "crossOrigin": false
        });
        let complete = json!({
            "ceremony_id": begin["ceremony_id"],
            "intent": intent,
            "response": {
                "id": id, "rawId": id, "type": "public-key",
                "response": {
                    "clientDataJson": URL_SAFE_NO_PAD.encode(client.to_string()),
                    "attestationObject":
                        URL_SAFE_NO_PAD.encode(attestation(&key, &credential)?)
                }
            }
        });
        let (status, _, body) = self
            .send(
                "/api/auth/passkey/register/complete",
                None,
                false,
                cookie.as_deref(),
                Some(&complete),
            )
            .await?;
        ensure!(status == 200, "register complete {status} {body}");
        let (again, _, replay) = self
            .send(
                "/api/auth/passkey/register/complete",
                None,
                false,
                cookie.as_deref(),
                Some(&complete),
            )
            .await?;
        ensure!(again >= 400, "the setup key worked twice: {replay}");
        Owner::read(&body)
    }

    async fn sign_in(&self) -> Result<Owner> {
        let (status, _, begin) = self
            .send(
                "/api/auth/passkey/authenticate/begin",
                None,
                false,
                None,
                Some(&json!({})),
            )
            .await?;
        ensure!(status == 200, "sign-in begin {status} {begin}");
        let (status, _, body) = self
            .send(
                "/api/auth/passkey/authenticate/complete",
                None,
                false,
                None,
                Some(&json!({
                    "ceremony_id": begin["ceremony_id"],
                    "response": self.passkey_answer(&begin)?
                })),
            )
            .await?;
        ensure!(status == 200, "sign-in {status} {body}");
        Owner::read(&body)
    }

    /// Sign out in the browser that holds this session cookie.
    async fn sign_out(&self, owner: &Owner) -> Result<()> {
        let response = self
            .client
            .post(format!("{}/api/auth/sessions/sign-out", self.origin))
            .header("origin", &self.origin)
            .header("referer", format!("{}/home/", self.origin))
            .header("sec-fetch-site", "same-origin")
            .header("x-elastos-home-token", &owner.home)
            .json(&json!({}))
            .send()
            .await?;
        ensure!(
            response.status() == 200,
            "sign-out {}",
            response.text().await?
        );
        let cleared = response
            .headers()
            .get_all("set-cookie")
            .iter()
            .any(|value| {
                value
                    .to_str()
                    .is_ok_and(|value| value.contains("=;") && value.contains("Max-Age=0"))
            });
        ensure!(cleared, "sign-out kept the session cookie");
        Ok(())
    }

    /// The owner's passkey answers one challenge.
    fn passkey_answer(&self, begin: &Value) -> Result<Value> {
        use p256::ecdsa::signature::Signer;
        static USES: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);
        let count = USES.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let key = p256::ecdsa::SigningKey::from_slice(&[self.passkey; 32])?;
        let client = json!({
            "type": "webauthn.get", "challenge": begin["options"]["publicKey"]["challenge"],
            "origin": self.origin, "crossOrigin": false
        })
        .to_string();
        let mut data = Sha256::digest(b"localhost").to_vec();
        data.push(0x05);
        data.extend_from_slice(&count.to_be_bytes());
        let mut signed = data.clone();
        signed.extend_from_slice(&Sha256::digest(client.as_bytes()));
        let signature: p256::ecdsa::Signature = key.sign(&signed);
        let id = URL_SAFE_NO_PAD.encode(self.credential());
        Ok(json!({
            "id": id, "rawId": id, "type": "public-key",
            "response": {
                "clientDataJson": URL_SAFE_NO_PAD.encode(client),
                "authenticatorData": URL_SAFE_NO_PAD.encode(data),
                "signature": URL_SAFE_NO_PAD.encode(signature.to_der().as_bytes())
            }
        }))
    }

    /// The Home page asks for the managed Runtime once the owner is signed in.
    /// The product allows that start 120 s after it has copied its own program.
    /// A debug program on a busy Mac needs up to a minute more for the copy.
    async fn start_runtime(&self, owner: &Owner) -> Result<()> {
        let start = Instant::now();
        let body: Value = elastos_server::tls_provider::reqwest_client_builder()
            .no_proxy()
            .timeout(Duration::from_secs(180))
            .build()?
            .post(format!("{}/api/apps/home/runtime/ensure", self.origin))
            .header("origin", &self.origin)
            .header("referer", format!("{}/home/", self.origin))
            .header("sec-fetch-site", "same-origin")
            .header("x-elastos-home-token", &owner.home)
            .send()
            .await
            .context("start the managed Runtime")?
            .error_for_status()?
            .json()
            .await?;
        println!("managed Runtime in {:?}", start.elapsed());
        ensure!(body["running"] == true, "managed Runtime {body}");
        Ok(())
    }

    async fn launch(&self, owner: &Owner, target: &str) -> Result<(u16, Value)> {
        self.post(
            "/api/apps/home/launch",
            &owner.home,
            json!({"target": target}),
        )
        .await
    }
}

struct Owner {
    home: String,
    system: String,
    person: String,
}

impl Owner {
    fn read(body: &Value) -> Result<Self> {
        let field = |name: &str| {
            body[name]
                .as_str()
                .map(str::to_owned)
                .with_context(|| format!("sign-in has no {name}: {body}"))
        };
        Ok(Self {
            home: field("home_token")?,
            system: field("system_token")?,
            person: field("principal_id")?,
        })
    }
}

fn attestation(key: &p256::ecdsa::SigningKey, credential: &[u8]) -> Result<Vec<u8>> {
    let point = key.verifying_key().to_encoded_point(false);
    let mut auth = Sha256::digest(b"localhost").to_vec();
    auth.push(0x45);
    auth.extend_from_slice(&[0; 4 + 16]);
    auth.extend_from_slice(&(credential.len() as u16).to_be_bytes());
    auth.extend_from_slice(credential);
    // CBOR: {1: 2, 3: -7, -1: 1, -2: x, -3: y}
    auth.extend_from_slice(&[0xa5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21, 0x58, 0x20]);
    auth.extend_from_slice(point.x().context("x")?);
    auth.extend_from_slice(&[0x22, 0x58, 0x20]);
    auth.extend_from_slice(point.y().context("y")?);
    // CBOR: {"fmt": "none", "attStmt": {}, "authData": auth}
    let mut object = vec![0xa3, 0x63];
    object.extend_from_slice(b"fmt");
    object.push(0x64);
    object.extend_from_slice(b"none");
    object.push(0x67);
    object.extend_from_slice(b"attStmt");
    object.extend_from_slice(&[0xa0, 0x68]);
    object.extend_from_slice(b"authData");
    object.push(0x59);
    object.extend_from_slice(&u16::try_from(auth.len())?.to_be_bytes());
    object.extend_from_slice(&auth);
    Ok(object)
}

/// `key` as a file could hold it: raw, hex in either case, or base64.
fn readable_forms(key: &[u8]) -> Vec<Vec<u8>> {
    use base64::engine::general_purpose::{STANDARD_NO_PAD, URL_SAFE_NO_PAD};
    vec![
        key.to_vec(),
        hex::encode(key).into_bytes(),
        hex::encode_upper(key).into_bytes(),
        STANDARD_NO_PAD.encode(key).into_bytes(),
        URL_SAFE_NO_PAD.encode(key).into_bytes(),
    ]
}

/// None when a file or folder of a Home that runs meanwhile is gone.
fn unless_gone<T>(result: std::io::Result<T>) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Every file in the data folder that holds one of `keys`. The programs and
/// their private copies are left out; they existed before the keys. Home saves
/// a file under another name first. So a folder in which a file is gone is read
/// again, and what the file held is found under its last name.
fn files_holding(dir: &Path, keys: &[&[u8]]) -> Result<Vec<String>> {
    let forms: Vec<Vec<u8>> = keys.iter().flat_map(|key| readable_forms(key)).collect();
    let mut found = std::collections::BTreeSet::new();
    let mut folders = vec![dir.to_owned()];
    while let Some(folder) = folders.pop() {
        let Some(entries) = unless_gone(fs::read_dir(&folder))? else {
            ensure!(folder != dir, "the data folder is gone");
            folders.extend(folder.parent().map(Path::to_owned));
            continue;
        };
        for entry in entries {
            let entry = entry?;
            let kind = unless_gone(entry.file_type())?;
            if kind.is_some_and(|kind| kind.is_dir()) {
                if entry.path() != dir.join("bin") && entry.file_name() != "provider-copies" {
                    folders.push(entry.path());
                }
            } else if kind.is_none_or(|kind| kind.is_file()) {
                let Some(bytes) = unless_gone(fs::read(entry.path()))? else {
                    folders.push(folder.clone());
                    break;
                };
                if forms
                    .iter()
                    .any(|form| memchr::memmem::find(&bytes, form).is_some())
                {
                    found.insert(entry.path().display().to_string());
                }
            }
        }
    }
    Ok(found.into_iter().collect())
}

/// No file has a plaintext key's name, and both wrapped files are sound.
fn assert_keys_wrapped(dir: &Path) -> Result<()> {
    fn walk(dir: &Path, found: &mut Vec<String>) -> Result<()> {
        // A folder that is gone holds no key. A name that was there counts.
        for entry in unless_gone(fs::read_dir(dir))?.into_iter().flatten() {
            let entry = entry?;
            let path = entry.path();
            if unless_gone(entry.file_type())?.is_some_and(|kind| kind.is_dir()) {
                walk(&path, found)?;
            } else if ["recovery-archive.key", "wallet-key.hex"]
                .iter()
                .any(|name| entry.file_name().eq_ignore_ascii_case(name))
            {
                found.push(path.display().to_string());
            }
        }
        Ok(())
    }
    let mut found = Vec::new();
    walk(dir, &mut found)?;
    ensure!(found.is_empty(), "not wrapped: {found:?}");
    for (path, purpose) in [
        (
            "ElastOS/System/Auth/recovery-archive.key.enc",
            "recovery-archive",
        ),
        (
            "ElastOS/SystemServices/Wallet/wallet-key.enc",
            "wallet-storage",
        ),
    ] {
        let path = dir.join(path);
        let envelope: Value = serde_json::from_slice(
            &fs::read(&path).with_context(|| format!("missing {}", path.display()))?,
        )?;
        ensure!(envelope["schema"] == "elastos.home.wrapped-key/v1");
        ensure!(envelope["key_purpose"] == purpose);
        ensure!(fs::metadata(&path)?.permissions().mode() & 0o7777 == 0o600);
    }
    Ok(())
}

fn audit_has(dir: &Path, event: &str) -> Result<bool> {
    let state: Value =
        serde_json::from_slice(&fs::read(dir.join("ElastOS/System/Auth/auth-state.json"))?)?;
    ensure!(
        state["owner_enrollment"].is_null(),
        "the setup key is still on disk"
    );
    Ok(state["audit"].as_array().is_some_and(|rows| {
        rows.iter()
            .any(|row| row["event_type"] == event && row["signature"].is_string())
    }))
}

struct Resident {
    id: String,
    status: String,
    cause: String,
}

/// The app rows of the separate managed Runtime process.
async fn residents(dir: &Path) -> Result<Vec<Resident>> {
    let coords = serde_json::from_slice(&fs::read(home_runtime_coord_path(dir))?)?;
    let shell = attach_to_runtime(&coords).await?.shell_token;
    let rows: Value = elastos_server::tls_provider::reqwest_client_builder()
        .no_proxy()
        .build()?
        .get(format!("{}/api/capsules", coords.api_url))
        .bearer_auth(shell)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    let text = |row: &Value, name: &str| row[name].as_str().unwrap_or_default().to_owned();
    Ok(rows["capsules"]
        .as_array()
        .context("no app rows")?
        .iter()
        .filter(|row| row["name"] == "notes-app")
        .map(|row| Resident {
            id: text(row, "id"),
            status: text(row, "status"),
            cause: text(row, "cause"),
        })
        .collect())
}

async fn running_resident(dir: &Path, except: &str) -> Result<String> {
    let start = Instant::now();
    loop {
        if let Some(row) = residents(dir)
            .await?
            .into_iter()
            .find(|row| row.status == "running" && row.id != except)
        {
            return Ok(row.id);
        }
        ensure!(
            start.elapsed() < Duration::from_secs(20),
            "the app did not start"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

struct Notes {
    token: String,
    uri: String,
}

async fn app_token(page: &Page, owner: &Owner, target: &str) -> Result<String> {
    let (status, body) = page.launch(owner, target).await?;
    ensure!(status == 200, "{target} launch {status} {body}");
    // An app that Home draws has its right beside it and no address.
    if let Some(token) = body["app_token"].as_str() {
        return Ok(token.to_owned());
    }
    let route = body["route"].as_str().context("app route")?;
    Ok(route
        .split(['#', '&', '?'])
        .find_map(|part| part.strip_prefix("home_token="))
        .context("app token")?
        .to_owned())
}

/// People draws its screen in Home, and the owner uses it there.
struct People<'a> {
    page: &'a Page,
    owner: &'a Owner,
}

impl<'a> People<'a> {
    async fn open(page: &'a Page, owner: &'a Owner) -> Result<Self> {
        let (status, body) = page.launch(owner, "people").await?;
        ensure!(
            status == 200 && body["capsule_id"] == "people",
            "People launch {status} {body}"
        );
        Ok(Self { page, owner })
    }

    /// The screen with all of this on it.
    async fn sees(&self, wanted: &[&str]) -> Result<Value> {
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            let path = "/api/apps/home/frame?app=people";
            let token = Some(self.owner.home.as_str());
            let (status, _, frame) = self.page.send(path, token, false, None, None).await?;
            let text = frame.to_string();
            if status == 200 && wanted.iter().all(|want| text.contains(want)) {
                return Ok(frame);
            }
            ensure!(
                Instant::now() < deadline,
                "People never showed {wanted:?}: {text}"
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    /// The Profile page. A person without a Profile starts there, and one
    /// without a contact starts at the invite.
    async fn profile(&self) -> Result<Value> {
        let mut shown = self.sees(&["\"view."]).await?;
        if shown.to_string().contains("Invite someone you know") {
            self.does("press", json!({"action": "view.contacts"}), &shown)
                .await?;
            shown = self.sees(&["\"view.profile\""]).await?;
        }
        if !shown.to_string().contains("\"view.profile\"") {
            return Ok(shown);
        }
        self.does("press", json!({"action": "view.profile"}), &shown)
            .await?;
        self.sees(&["\"name\""]).await
    }

    async fn does(&self, kind: &str, mut input: Value, shown: &Value) -> Result<()> {
        input["app"] = "people".into();
        input["revision"] = shown["revision"].clone();
        let path = format!("/api/apps/home/frame/{kind}");
        let (status, body) = self.page.post(&path, &self.owner.home, input).await?;
        ensure!(matches!(status, 200 | 204), "People {kind} {status} {body}");
        Ok(())
    }

    async fn save_name(&self, name: &str) -> Result<()> {
        let shown = self.profile().await?;
        self.does("submit", json!({"action": "name", "text": name}), &shown)
            .await?;
        self.sees(&["Profile ", "ed.", name]).await?;
        Ok(())
    }
}

async fn library(page: &Page, owner: &Owner) -> Result<Notes> {
    let token = app_token(page, owner, "library").await?;
    let (status, roots) = page
        .app_post("/api/provider/object/roots", &token, json!({}))
        .await?;
    ensure!(status == 200, "roots {status} {roots}");
    let uri = find_uri(&roots, "/Documents").with_context(|| format!("no Documents: {roots}"))?;
    Ok(Notes {
        token,
        uri: format!("{uri}/private.txt"),
    })
}

fn find_uri(value: &Value, suffix: &str) -> Option<String> {
    match value {
        Value::String(text) if text.starts_with("localhost://") && text.ends_with(suffix) => {
            Some(text.clone())
        }
        Value::Array(rows) => rows.iter().find_map(|row| find_uri(row, suffix)),
        Value::Object(rows) => rows.values().find_map(|row| find_uri(row, suffix)),
        _ => None,
    }
}

const SECRET: &str = "only the owner reads this line";

async fn write_note(page: &Page, note: &Notes) -> Result<(u16, Value)> {
    let data = base64::engine::general_purpose::STANDARD.encode(SECRET);
    page.app_post(
        "/api/provider/object/write",
        &note.token,
        json!({"uri": note.uri, "data": data, "mime": "text/plain"}),
    )
    .await
}

async fn read_note(page: &Page, note: &Notes) -> Result<Option<String>> {
    let (status, body) = page
        .app_post(
            "/api/provider/object/read",
            &note.token,
            json!({"uri": note.uri}),
        )
        .await?;
    let Some(data) = body["data"]["data"].as_str() else {
        ensure!(
            !body.to_string().contains(SECRET),
            "a refused read returned the note"
        );
        ensure!(
            status == 423 && body["code"] == "home_locked",
            "read {status} {body}"
        );
        return Ok(None);
    };
    Ok(Some(String::from_utf8(
        base64::engine::general_purpose::STANDARD.decode(data)?,
    )?))
}

async fn managed_wallet(page: &Page, owner: &Owner) -> Result<(u16, Value)> {
    page.app_post(
        "/api/apps/system/wallet/managed",
        &owner.system,
        json!({"chain_namespace": "eip155:20"}),
    )
    .await
}

fn address(body: &Value) -> Result<String> {
    body["accounts"][0]["address"]
        .as_str()
        .map(str::to_owned)
        .with_context(|| format!("no wallet address: {body}"))
}

/// The Browser app asks, the owner approves with the passkey in Wallet, and the
/// built-in wallet signs. The signature itself names the account that made it.
async fn assert_signs(page: &Page, owner: &Owner, account: &str, text: &str) -> Result<()> {
    if !elastos_server::setup::browser_available(&elastos_server::setup::detect_platform()) {
        println!("NOT PROVEN: no wallet signature, because this platform has no Browser app");
        return Ok(());
    }
    let browser = app_token(page, owner, "browser").await?;
    let (status, body) = managed_wallet(page, owner).await?;
    ensure!(status == 200, "wallet {status} {body}");
    let site = "https://signs.example/";
    let (status, asked) = page
        .app_post(
            "/api/apps/browser/wallet/request-signature",
            &browser,
            json!({
                "method": "personal_sign", "params": [text, account],
                "account_id": body["accounts"][0]["account_id"],
                "chain_namespace": "eip155:20", "address": account,
                "page_url": site, "origin": "https://signs.example"
            }),
        )
        .await?;
    ensure!(status == 200, "signature request {status} {asked}");
    let request = asked["approval_request"]["request_id"]
        .as_str()
        .with_context(|| format!("no request id: {asked}"))?;
    let reason = "Approved in Wallet";
    let wallet = app_token(page, owner, "wallet").await?;
    // The owner reads the whole text in Wallet, and approves exactly that.
    let (status, _, body) = page
        .send(
            "/api/apps/wallet/wallet/summary",
            Some(&wallet),
            true,
            None,
            None,
        )
        .await?;
    let shown = body["wallet_approvals"]["approval_requests"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["request_id"] == request))
        .with_context(|| format!("Wallet does not show the request: {status} {body}"))?;
    ensure!(
        shown["review"] == json!({"kind": "message", "text": text}),
        "Wallet shows something else: {shown}"
    );
    let review_hash = &shown["review_hash"];
    // System has no door for approvals.
    let (status, body) = page
        .app_post(
            &format!("/api/apps/system/wallet/approvals/{request}/approve"),
            &owner.system,
            json!({"reason": reason}),
        )
        .await?;
    ensure!(
        status == 400
            && body
                .to_string()
                .contains("unknown wallet connector capsule"),
        "System approves {status} {body}"
    );
    let request_body = json!({"request_id": request, "reason": reason, "review_hash": review_hash});
    let yes = passkey_yes(page, owner, &wallet, "wallet.approve", request_body).await?;
    let (status, body) = page
        .app_post(
            &format!("/api/apps/wallet/wallet/managed-approvals/{request}/approve"),
            &wallet,
            json!({"reason": reason, "step_up_token": yes, "review_hash": review_hash}),
        )
        .await?;
    ensure!(status == 200, "approve {status} {body}");
    let path = format!(
        "/api/apps/browser/wallet/approvals/{request}?page_url={}&origin={}",
        "https%3A%2F%2Fsigns.example%2F", "https%3A%2F%2Fsigns.example"
    );
    let (status, _, body) = page.send(&path, Some(&browser), true, None, None).await?;
    let signature = body["signature"]
        .as_str()
        .with_context(|| format!("no signature: {status} {body}"))?;
    let signer = signer_of(text, signature)?;
    ensure!(
        signer.eq_ignore_ascii_case(account),
        "{signer} signed for {account}"
    );
    Ok(())
}

/// The passkey's yes to one thing, asked for by the app that holds `app_token`.
async fn passkey_yes(
    page: &Page,
    owner: &Owner,
    app_token: &str,
    operation: &str,
    request: Value,
) -> Result<Value> {
    let (status, begin) = page
        .post(
            "/api/auth/passkey-step-up/begin",
            &owner.home,
            json!({
                "schema": "elastos.auth.passkey-step-up.begin.request/v1",
                "app_token": app_token, "operation": operation, "request": request
            }),
        )
        .await?;
    ensure!(status == 200, "{operation} begin {status} {begin}");
    let (status, mut done) = page
        .post(
            "/api/auth/passkey-step-up/complete",
            &owner.home,
            json!({
                "schema": "elastos.auth.passkey-step-up.complete.request/v1",
                "ceremony_id": begin["ceremony_id"],
                "response": page.passkey_answer(&begin)?
            }),
        )
        .await?;
    ensure!(status == 200, "{operation} complete {status} {done}");
    Ok(done["step_up_token"].take())
}

/// The account address recovered from a personal signature over `text`.
fn signer_of(text: &str, signature: &str) -> Result<String> {
    use k256::ecdsa::{RecoveryId, Signature, VerifyingKey};
    use sha3::Keccak256;
    let bytes = hex::decode(signature.trim_start_matches("0x"))?;
    ensure!(bytes.len() == 65, "signature length {}", bytes.len());
    let recovery = RecoveryId::from_byte(bytes[64] % 27).context("recovery id")?;
    let mut hash = Keccak256::new();
    sha3::Digest::update(
        &mut hash,
        format!("\x19Ethereum Signed Message:\n{}{text}", text.len()),
    );
    let digest = sha3::Digest::finalize(hash);
    let key = VerifyingKey::recover_from_prehash(
        digest.as_slice(),
        &Signature::from_slice(&bytes[..64])?,
        recovery,
    )?;
    let point = key.to_encoded_point(false);
    let address = <Keccak256 as sha3::Digest>::digest(&point.as_bytes()[1..]);
    Ok(format!("0x{}", hex::encode(&address[12..])))
}

async fn change(page: &Page, owner: &Owner, action: &str) -> Result<Value> {
    let body = match action {
        "lock" => json!({}),
        _ => json!({"passphrase": PHRASE}),
    };
    let (status, body) = page
        .post(&format!("/api/auth/home/{action}"), &owner.home, body)
        .await?;
    ensure!(status == 200, "{action} {status} {body}");
    Ok(body)
}

/// Every Home route that shows or changes what a person keeps in Home.
const HOME_READS: &[&str] = &[
    "/api/apps/home/summary",
    "/api/apps/home/state",
    "/api/apps/home/active-shell",
    "/api/apps/home/events",
    "/api/apps/home/events/stream",
    "/api/apps/home/appearance/background-image",
    "/api/apps/home/frame",
    "/api/apps/home/desk",
    "/api/apps/home/frame/picture?uri=Pictures/a.png",
    "/api/apps/home/frame/question",
];
const HOME_WRITES: &[&str] = &[
    "/api/apps/home/state",
    "/api/apps/home/search",
    "/api/apps/home/active-shell",
    "/api/apps/home/appearance/preferences",
    "/api/apps/home/press",
    "/api/apps/home/frame/answer",
    "/api/apps/home/frame/change",
    "/api/apps/home/frame/press",
    "/api/apps/home/frame/submit",
    "/api/apps/home/desk",
    "/api/apps/home/external-link",
    "/api/apps/home/film",
    "/api/apps/home/screen-news",
    "/api/apps/home/window-closed",
    "/api/apps/home/shared-content/check",
    "/api/apps/home/shared-content/get",
    "/api/apps/home/share-file/look",
    "/api/apps/home/share-file/send",
    "/api/apps/home/share-file/stop",
    "/api/apps/home/share-file/list",
    "/api/apps/home/runtime/ensure",
    "/api/apps/home/launch/open",
    "/api/apps/home/launch/resident",
    "/api/home/launch/content",
];

async fn assert_home_state_closed(page: &Page, owner: &Owner) -> Result<()> {
    let body = json!({"layout": {"desktopIconsVisible": false}});
    let reads = HOME_READS.iter().map(|path| (path, None));
    let writes = HOME_WRITES.iter().map(|path| (path, Some(&body)));
    for (path, body) in reads.chain(writes) {
        let (status, _, answer) = page
            .send(path, Some(&owner.home), false, None, body)
            .await?;
        ensure!(
            status == 423 && answer["code"] == "home_locked",
            "{path} while locked: {status} {answer}"
        );
    }
    Ok(())
}

async fn icons_visible(page: &Page, owner: &Owner) -> Result<Value> {
    let (status, _, body) = page
        .send("/api/apps/home/state", Some(&owner.home), false, None, None)
        .await?;
    ensure!(status == 200, "Home state {status} {body}");
    Ok(body["layout"]["desktopIconsVisible"].clone())
}

async fn assert_locked(page: &Page, owner: &Owner, note: &Notes) -> Result<()> {
    ensure!(page.lock_status().await?["locked"] == true);
    assert_home_state_closed(page, owner).await?;
    let (status, body) = managed_wallet(page, owner).await?;
    ensure!(
        status == 423 && body["code"] == "home_locked",
        "wallet use while locked: {status} {body}"
    );
    ensure!(
        read_note(page, note).await?.is_none(),
        "a locked Home read a protected file"
    );
    let (status, body) = write_note(page, note).await?;
    ensure!(
        status == 423 && body["code"] == "home_locked",
        "a locked Home took a protected file: {status} {body}"
    );
    let (status, body) = page.launch(owner, "notes-app").await?;
    ensure!(
        status == 423 && body["code"] == "home_locked",
        "app start while locked: {status} {body}"
    );
    Ok(())
}

/// The live tests sign through the Browser app. Where it does not exist, this
/// line in the results says that no signature was proven.
#[cfg(not(any(
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "linux", target_arch = "aarch64")
)))]
#[test]
fn wallet_signature_is_not_proven_on_this_platform() {
    assert!(!elastos_server::setup::browser_available(
        &elastos_server::setup::detect_platform()
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn installed_home_destroys_the_setup_key_and_keeps_its_keys_locked() -> Result<()> {
    the_life_of_a_home(false).await
}

/// The Home of one person of a household, started as its keeper starts it. It has
/// the same life, and beside it the process with its keys and the one that talks to
/// the browser. Falsifier: leave `FOR_ONE_PERSON` out of `as_that_person`, or start
/// no key keeper for it in `gateway_entry`.
#[tokio::test(flavor = "multi_thread")]
async fn a_home_in_a_household_has_its_keys_in_a_process_of_their_own() -> Result<()> {
    the_life_of_a_home(true).await
}

/// The programs that Home started from its own file, by their first word.
fn beside(home: &Gateway) -> Result<Vec<String>> {
    let listed = Command::new("ps")
        .args(["-axww", "-o", "ppid=,command="])
        .output()?;
    let own = home.child.id().to_string();
    let mut found: Vec<String> = String::from_utf8(listed.stdout)?
        .lines()
        .filter_map(|line| line.trim_start().split_once(' '))
        .filter(|(parent, _)| *parent == own)
        .filter_map(|(_, command)| {
            command
                .split_whitespace()
                .find(|word| word.starts_with("__"))
        })
        .map(str::to_owned)
        .collect();
    found.sort();
    Ok(found)
}

async fn the_life_of_a_home(in_a_household: bool) -> Result<()> {
    let (_folder, home, dir) = installed_home()?;
    let start = || {
        let mut env = vec![("ELASTOS_HOME_KEY_STORE", "off".as_ref())];
        let mut expected = Vec::new();
        if in_a_household {
            env.push(("ELASTOS_HOME_OF_ONE_PERSON", "1".as_ref()));
            expected = vec![elastos_server::api::browser_front::FRONT, KEEPER];
        }
        let home = Gateway::run_with(&home, &dir, "gateway", "Bind:", &env)?;
        // Home has its port already while the one that talks to the browser starts.
        let begun = Instant::now();
        while beside(&home)? != expected {
            let found = beside(&home)?;
            let late = begun.elapsed() > Duration::from_secs(60);
            ensure!(!late, "{found:?}\n{}", home.log());
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(home)
    };
    let gateway = start()?;
    let journey = async {
        let page = Page::new(&gateway)?;
        let owner = page.register_owner().await?;
        ensure!(
            audit_has(&dir, "auth.setup_key.destroyed")?,
            "no signed record of the destroyed setup key"
        );

        // Setup ends with a passphrase the owner chose on the same page.
        change(&page, &owner, "wrap-keys").await?;
        let status = change(&page, &owner, "unlock").await?;
        ensure!(status["locked"] == false && status["kek_backend"] == "passphrase-argon2id");
        // The public name of the account form is enough: the owner has their
        // identity at once, without a second sign-in.
        let people = People::open(&page, &owner).await?;
        let shown = people.profile().await?.to_string();
        ensure!(
            shown.contains("Your ID") && shown.contains("did:key:z"),
            "no identity after setup {shown}"
        );
        // Their apps can save at once too.
        let first = library(&page, &owner).await?;
        let (status, body) = write_note(&page, &first).await?;
        ensure!(
            status == 200 && body["status"] != "error",
            "no app saves after setup {status} {body}"
        );
        ensure!(read_note(&page, &first).await?.as_deref() == Some(SECRET));
        People::open(&page, &owner)
            .await?
            .save_name("Home owner")
            .await?;
        let (status, body) = managed_wallet(&page, &owner).await?;
        ensure!(status == 200, "wallet {status} {body}");
        let account = address(&body)?;
        assert_signs(&page, &owner, &account, "before the lock").await?;
        let note = library(&page, &owner).await?;
        let (status, body) = write_note(&page, &note).await?;
        ensure!(
            status == 200 && body["status"] != "error",
            "write {status} {body}"
        );
        ensure!(read_note(&page, &note).await?.as_deref() == Some(SECRET));
        let layout = json!({"layout": {"desktopIconsVisible": false}});
        let (status, body) = page
            .post("/api/apps/home/state", &owner.home, layout)
            .await?;
        ensure!(status == 200, "Home state write {status} {body}");
        ensure!(icons_visible(&page, &owner).await? == false);
        page.start_runtime(&owner).await?;
        let (status, body) = page.launch(&owner, "notes-app").await?;
        ensure!(
            status == 200 && body["launch_status"] == "launched",
            "app start {status} {body}"
        );
        let app = running_resident(&dir, "").await?;
        assert_keys_wrapped(&dir)?;

        ensure!(change(&page, &owner, "lock").await?["locked"] == true);
        let stopped = residents(&dir)
            .await?
            .into_iter()
            .find(|row| row.id == app)
            .context("the stopped app has no row")?;
        ensure!(
            stopped.status == "stopped" && stopped.cause == "stopped: Home locked",
            "{} {}",
            stopped.status,
            stopped.cause
        );
        let (status, body) = page
            .post(
                "/api/auth/home/unlock",
                &owner.home,
                json!({"passphrase": "not the Home phrase"}),
            )
            .await?;
        ensure!(status == 401, "wrong passphrase {status} {body}");
        // Everything is still closed after the wrong passphrase.
        assert_locked(&page, &owner, &note).await?;

        ensure!(change(&page, &owner, "unlock").await?["locked"] == false);
        let (status, body) = managed_wallet(&page, &owner).await?;
        ensure!(
            status == 200 && address(&body)? == account,
            "{status} {body}"
        );
        assert_signs(&page, &owner, &account, "after the unlock").await?;
        ensure!(read_note(&page, &note).await?.as_deref() == Some(SECRET));
        ensure!(icons_visible(&page, &owner).await? == false);
        let (status, body) = page.launch(&owner, "notes-app").await?;
        ensure!(
            status == 200 && body["launch_status"] == "launched",
            "app start after unlock {status} {body}"
        );
        running_resident(&dir, &app).await?;
        Ok::<_, anyhow::Error>((account, owner))
    }
    .await;
    let (account, first) = match journey {
        Ok(kept) => kept,
        Err(error) => bail!("{error:#}\n{}", gateway.log()),
    };
    gateway.stop()?;
    assert_keys_wrapped(&dir)?;

    let gateway = start()?;
    let journey = async {
        let page = Page::new(&gateway)?;
        ensure!(
            page.lock_status().await?["locked"] == true,
            "restart came back open"
        );
        let owner = page.sign_in().await?;
        assert_home_state_closed(&page, &owner).await?;
        let (status, body) = page.launch(&owner, "library").await?;
        ensure!(
            status == 423,
            "Library opened while locked: {status} {body}"
        );
        let (status, body) = managed_wallet(&page, &owner).await?;
        ensure!(status == 423, "wallet use after a restart: {status} {body}");
        change(&page, &owner, "unlock").await?;
        let note = library(&page, &owner).await?;
        let (status, body) = managed_wallet(&page, &owner).await?;
        ensure!(
            status == 200 && address(&body)? == account,
            "{status} {body}"
        );
        assert_signs(&page, &owner, &account, "after the restart").await?;
        ensure!(read_note(&page, &note).await?.as_deref() == Some(SECRET));
        assert_keys_wrapped(&dir)?;

        // Home closes itself when the last owner signs out, not before.
        page.sign_out(&owner).await?;
        ensure!(page.lock_status().await?["locked"] == false);
        page.sign_out(&first).await?;
        ensure!(page.lock_status().await?["locked"] == true);
        let owner = page.sign_in().await?;
        let (status, body) = managed_wallet(&page, &owner).await?;
        ensure!(status == 423, "wallet after sign-out: {status} {body}");
        ensure!(change(&page, &owner, "unlock").await?["locked"] == false);
        assert_signs(&page, &owner, &account, "after the sign-out").await
    }
    .await;
    if let Err(error) = journey {
        bail!("{error:#}\n{}", gateway.log());
    }
    gateway.stop()
}

/// The real program with a desktop's key store beside it. The store opens Home
/// after a sign-in, keeps it closed when it is locked, and never keeps the owner
/// out. The wallet, the files and the apps' own process take the key that comes
/// from it, and a new passphrase reaches all of them.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn the_key_store_of_a_desktop_opens_an_installed_home() -> Result<()> {
    const NEXT: &str = "another phrase for this Home";
    const STORE: &str = "/api/auth/home/key-store";
    let (_folder, home, dir) = installed_home()?;
    let sockets = tempfile::tempdir()?;
    let bus = sockets.path().join("bus");
    let desktop = stand_in_key_store::Desktop::listen(&bus);
    let mut place = std::ffi::OsString::from("unix:path=");
    place.push(&bus);
    let start = || {
        let env = [("DBUS_SESSION_BUS_ADDRESS", place.as_os_str())];
        Gateway::run_with(&home, &dir, "gateway", "Bind:", &env)
    };
    async fn ask(page: &Page, owner: &Owner, door: &str, body: Value) -> Result<Value> {
        let (status, body) = page.post(door, &owner.home, body).await?;
        ensure!(status == 200, "{door} {status} {body}");
        Ok(body)
    }
    let phrase = |text: &str| json!({ "passphrase": text });
    let gateway = start()?;
    let journey = async {
        let page = Page::new(&gateway)?;
        let owner = page.register_owner().await?;
        change(&page, &owner, "wrap-keys").await?;
        change(&page, &owner, "unlock").await?;
        let state = ask(&page, &owner, STORE, json!({})).await?;
        ensure!(state["on"] == false && state["offered"] == true, "{state}");
        let state = ask(&page, &owner, &format!("{STORE}/turn-on"), phrase(PHRASE)).await?;
        ensure!(state["on"] == true, "{state}");
        ensure!(desktop.keys().len() == 1);
        let (status, body) = managed_wallet(&page, &owner).await?;
        ensure!(status == 200, "wallet {status} {body}");
        let account = address(&body)?;
        let note = library(&page, &owner).await?;
        write_note(&page, &note).await?;
        // The page that locked Home does not open it again without a sign-in.
        change(&page, &owner, "lock").await?;
        let (status, body) = page
            .post(&format!("{STORE}/unlock"), &owner.home, json!({}))
            .await?;
        ensure!(status == 428, "{status} {body}");
        assert_locked(&page, &owner, &note).await?;
        Ok::<_, anyhow::Error>(account)
    }
    .await;
    let account = match journey {
        Ok(account) => account,
        Err(error) => bail!("{error:#}\n{}", gateway.log()),
    };
    gateway.stop()?;
    assert_keys_wrapped(&dir)?;
    for key in desktop.keys() {
        let found = files_holding(&dir, &[&key])?;
        ensure!(
            found.is_empty(),
            "the store's key is on the disk: {found:?}"
        );
    }

    let gateway = start()?;
    let journey = async {
        let page = Page::new(&gateway)?;
        ensure!(page.lock_status().await?["locked"] == true);
        let owner = page.sign_in().await?;
        // Signing in alone opens nothing by itself.
        ensure!(page.lock_status().await?["locked"] == true);
        desktop.lock(true);
        let (status, body) = page
            .post(&format!("{STORE}/unlock"), &owner.home, json!({}))
            .await?;
        ensure!(status == 409, "a locked store opened Home: {status} {body}");
        desktop.lock(false);
        ask(&page, &owner, &format!("{STORE}/unlock"), json!({})).await?;
        page.start_runtime(&owner).await?;
        let note = library(&page, &owner).await?;
        let same = |body: &Value| address(body).is_ok_and(|same| same == account);
        let (status, body) = managed_wallet(&page, &owner).await?;
        ensure!(status == 200 && same(&body), "{status} {body}");
        ensure!(read_note(&page, &note).await?.as_deref() == Some(SECRET));
        ensure!(audit_has(&dir, "auth.home.key_store_on")?);

        // A new passphrase, while the apps' own process has the key from before.
        // It needs a yes with the passkey for exactly this.
        let what = "home.passphrase.change";
        let yes = passkey_yes(&page, &owner, &owner.home, what, json!({})).await?;
        let body = json!({ "passphrase": PHRASE, "new_passphrase": NEXT, "step_up_token": yes });
        ask(&page, &owner, "/api/auth/home/change-passphrase", body).await?;
        ensure!(read_note(&page, &note).await?.as_deref() == Some(SECRET));
        let (status, body) = page.launch(&owner, "notes-app").await?;
        ensure!(status == 200, "app start {status} {body}");
        change(&page, &owner, "lock").await?;
        let (status, _) = page
            .post("/api/auth/home/unlock", &owner.home, phrase(PHRASE))
            .await?;
        ensure!(status == 401, "the old passphrase: {status}");
        let owner = page.sign_in().await?;
        ask(&page, &owner, &format!("{STORE}/unlock"), json!({})).await?;
        let (status, body) = managed_wallet(&page, &owner).await?;
        ensure!(status == 200 && same(&body), "{status} {body}");
        ensure!(read_note(&page, &note).await?.as_deref() == Some(SECRET));

        // Off again: the store has nothing, and the passphrase opens Home.
        ask(&page, &owner, &format!("{STORE}/turn-off"), phrase(NEXT)).await?;
        ensure!(desktop.keys().is_empty());
        change(&page, &owner, "lock").await?;
        ask(&page, &owner, "/api/auth/home/unlock", phrase(NEXT)).await?;
        ensure!(read_note(&page, &note).await?.as_deref() == Some(SECRET));
        Ok::<_, anyhow::Error>(())
    }
    .await;
    if let Err(error) = journey {
        bail!("{error:#}\n{}", gateway.log());
    }
    gateway.stop()?;
    assert_keys_wrapped(&dir)
}

fn security(home: &Path, action: &str, phrase: Option<&str>) -> Result<std::process::Output> {
    use std::io::Write;
    let mut child = Command::new(env!("CARGO_BIN_EXE_elastos"))
        .args(["security", action])
        .env("HOME", home)
        .env("XDG_DATA_HOME", home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut input = child.stdin.take().context("stdin")?;
    if let Some(phrase) = phrase {
        writeln!(input, "{phrase}")?;
    }
    drop(input);
    Ok(child.wait_with_output()?)
}

/// A Home that runs without its pages has no passkey. Its person sets the
/// passphrase in the terminal.
#[test]
fn a_home_without_pages_locks_from_the_command_line() -> Result<()> {
    let (_folder, home, dir) = installed_home()?;
    let expect = |action: &str, phrase: Option<&str>, locked: bool| -> Result<()> {
        let output = security(&home, action, phrase)?;
        let text = String::from_utf8_lossy(&output.stdout);
        ensure!(
            output.status.success(),
            "{action}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let status: Value = serde_json::from_str(&text)?;
        ensure!(status["locked"] == locked, "{action}: {text}");
        Ok(())
    };
    // `elastos run` asks this Home before it looks for the app.
    let run_says = |says: &str| -> Result<()> {
        let output = Command::new(env!("CARGO_BIN_EXE_elastos"))
            .args(["run", "--bundle"])
            .arg("bafybeicesjf2ejdmnav65ijpbr3qq2blx4ldp6c5tdtczmv5bwim3ndbsy")
            .env("HOME", &home)
            .env("XDG_DATA_HOME", &home)
            .output()?;
        let text = String::from_utf8_lossy(&output.stderr);
        ensure!(!output.status.success() && text.contains(says), "{text}");
        Ok(())
    };
    let ready = "Attach commands";
    let mut runtime = Gateway::run(&home, &dir, "serve", ready)?;
    let first = (|| {
        expect("wrap-keys", Some(PHRASE), false)?;
        assert_keys_wrapped(&dir)?;
        run_says("bundle_missing")?;
        // This Home has no pages, so the way on starts with its end.
        let output = Command::new(env!("CARGO_BIN_EXE_elastos"))
            .arg("home")
            .env("HOME", &home)
            .env("XDG_DATA_HOME", &home)
            .output()?;
        let text = String::from_utf8_lossy(&output.stderr);
        ensure!(
            !output.status.success() && text.contains("Stop `elastos serve`, then open Home"),
            "{text}"
        );
        expect("lock", None, true)?;
        expect("status", None, true)?;
        run_says("run `elastos security unlock`")?;
        let refused = security(&home, "unlock", Some("not the Home phrase"))?;
        ensure!(!refused.status.success(), "a wrong passphrase opened Home");
        expect("unlock", Some(PHRASE), false)
    })();
    if let Err(error) = first {
        bail!("{error:#}\n{}", runtime.log());
    }
    runtime.stop()?;
    run_says("Start it with `elastos home --browser`")?;
    runtime = Gateway::run(&home, &dir, "serve", ready)?;
    let second = (|| {
        expect("status", None, true)?;
        expect("unlock", Some(PHRASE), false)?;
        assert_keys_wrapped(&dir)
    })();
    if let Err(error) = second {
        bail!("{error:#}\n{}", runtime.log());
    }
    runtime.stop()
}

const ARCHIVE_KEY: &str = "ElastOS/System/Auth/recovery-archive.key";
const WALLET_KEY: &str = "ElastOS/SystemServices/Wallet/wallet-key.hex";

fn wrapped(dir: &Path, plain: &str) -> PathBuf {
    dir.join(match plain {
        ARCHIVE_KEY => "ElastOS/System/Auth/recovery-archive.key.enc",
        _ => "ElastOS/SystemServices/Wallet/wallet-key.enc",
    })
}

/// Open a wrapped file with the passphrase alone, from its documented format.
fn open_wrapped(dir: &Path, path: &Path) -> Result<Vec<u8>> {
    use aes_gcm::{
        aead::{Aead, KeyInit, Payload},
        Aes256Gcm, Nonce,
    };
    let file: Value = serde_json::from_slice(&fs::read(path)?)?;
    let salt: [u8; 16] = serde_json::from_value(file["salt"].clone())?;
    let nonce: [u8; 12] = serde_json::from_value(file["nonce"].clone())?;
    let mut kek = [0; 32];
    let params = argon2::Params::new(19456, 2, 1, Some(32)).map_err(anyhow::Error::msg)?;
    argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
        .hash_password_into(PHRASE.as_bytes(), &salt, &mut kek)
        .map_err(anyhow::Error::msg)?;
    let did = elastos_identity::load_existing_did(dir)?.1;
    let bound = serde_json::to_vec(&json!([file["schema"], file["key_purpose"], did, salt]))?;
    let sealed = URL_SAFE_NO_PAD.decode(file["ciphertext"].as_str().context("ciphertext")?)?;
    let payload = Payload {
        msg: &sealed,
        aad: &bound,
    };
    Aes256Gcm::new_from_slice(&kek)?
        .decrypt(Nonce::from_slice(&nonce), payload)
        .map_err(|_| anyhow::anyhow!("{} did not open", path.display()))
}

fn write_plain(dir: &Path, path: &str, key: &[u8]) -> Result<()> {
    let bytes = match path {
        ARCHIVE_KEY => key.to_vec(),
        _ => format!("{}\n", hex::encode(key)).into_bytes(),
    };
    let path = dir.join(path);
    fs::write(&path, bytes)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
    Ok(())
}

/// What the owner has before the update.
struct Kept {
    account: String,
    note: String,
}

async fn assert_kept(page: &Page, owner: &Owner, kept: &Kept, when: &str) -> Result<()> {
    let (status, body) = managed_wallet(page, owner).await?;
    ensure!(
        status == 200 && address(&body)? == kept.account,
        "{when}: wallet {status} {body}"
    );
    assert_signs(page, owner, &kept.account, when).await?;
    let note = library(page, owner).await?;
    ensure!(note.uri == kept.note, "{when}: the Library moved");
    ensure!(
        read_note(page, &note).await?.as_deref() == Some(SECRET),
        "{when}: the note is gone"
    );
    Ok(())
}

/// Start Home, run one visit, and stop it in order.
async fn visit<T>(
    home: &Path,
    dir: &Path,
    steps: impl AsyncFnOnce(Page) -> Result<T>,
) -> Result<T> {
    let gateway = Gateway::start(home, dir)?;
    match steps(Page::new(&gateway)?).await {
        Ok(value) => {
            gateway.stop()?;
            Ok(value)
        }
        Err(error) => bail!("{error:#}\n{}", gateway.log()),
    }
}

/// An updated Home already has two keys, a document and a signing account.
/// Setting the passphrase keeps all of it, leaves only the wrapped keys, and
/// finishes when it was cut off half way.
#[tokio::test(flavor = "multi_thread")]
async fn an_updated_home_keeps_its_data_and_wraps_its_keys() -> Result<()> {
    let (_folder, home, dir) = installed_home()?;
    // The older version left its two keys, and no passphrase was ever set here.
    let archive: [u8; 32] = rand::random();
    let wallet: [u8; 32] = rand::random();
    let keys: [&[u8]; 2] = [&archive, &wallet];
    for (path, key) in [(ARCHIVE_KEY, &archive), (WALLET_KEY, &wallet)] {
        let mut folder = fs::DirBuilder::new();
        std::os::unix::fs::DirBuilderExt::mode(&mut folder, 0o700);
        folder
            .recursive(true)
            .create(dir.join(path).parent().context("key folder")?)?;
        write_plain(&dir, path, key)?;
    }
    ensure!(files_holding(&dir, &keys)?.len() == 2, "the scan is blind");
    let kept = visit(&home, &dir, async |page| {
        let owner = page.register_owner().await?;
        People::open(&page, &owner)
            .await?
            .save_name("Home owner")
            .await?;
        let (status, body) = managed_wallet(&page, &owner).await?;
        ensure!(status == 200, "wallet {status} {body}");
        let note = library(&page, &owner).await?;
        let (status, wrote) = write_note(&page, &note).await?;
        ensure!(status == 200 && wrote["status"] != "error", "write {wrote}");
        let account = address(&body)?;
        let kept = Kept {
            account,
            note: note.uri,
        };
        assert_kept(&page, &owner, &kept, "new").await?;
        Ok(kept)
    })
    .await?;

    let sources = elastos_server::sources::load_trusted_sources(&dir)?;
    let program = &sources.default_source().context("source")?.install_path;
    let journal = Path::new(program).with_file_name(".elastos.update-journal.json");
    let untouched = || -> Result<bool> {
        Ok(files_holding(&dir, &keys)?.len() == 2
            && !wrapped(&dir, ARCHIVE_KEY).exists()
            && !wrapped(&dir, WALLET_KEY).exists())
    };

    // Until the owner chooses, the Home works as it did.
    visit(&home, &dir, async |page| {
        let owner = page.sign_in().await?;
        let status = page.lock_status().await?;
        ensure!(status["kek_backend"] == "legacy-plaintext" && status["locked"] == false);
        ensure!(status["later"] == false, "{status}");
        assert_kept(&page, &owner, &kept, "as before").await?;
        let (status, body) = page
            .post("/api/auth/home/lock", &owner.home, json!({}))
            .await?;
        ensure!(status == 422, "a Home without a passphrase locked: {body}");
        let later = page
            .post("/api/auth/home/later", &owner.home, json!({}))
            .await?;
        ensure!(later.0 == 200 && later.1["later"] == true, "{later:?}");
        assert_kept(&page, &owner, &kept, "later").await
    })
    .await?;
    ensure!(untouched()?, "a key moved before the owner chose");

    visit(&home, &dir, async |page| {
        let owner = page.sign_in().await?;
        let set = async |body: Value| {
            page.post("/api/auth/home/wrap-keys", &owner.home, body)
                .await
        };
        let alone = json!({"passphrase": PHRASE, "without_recovery_kit": true});
        let (status, body) = set(json!({"passphrase": PHRASE})).await?;
        ensure!(status == 428, "no word about the kit: {status} {body}");
        // An update can still return to the older version, so no key moves yet.
        fs::write(&journal, b"{}")?;
        let (status, body) = set(alone.clone()).await?;
        ensure!(status == 409, "during an update: {status} {body}");
        fs::remove_file(&journal)?;
        ensure!(untouched()?, "a key moved early");
        assert_kept(&page, &owner, &kept, "refused").await?;
        let (status, body) = set(alone).await?;
        ensure!(
            status == 200 && body["legacy_plaintext_keys_present"] == false,
            "{status} {body}"
        );
        // Both keys are wrapped before the first unlock.
        let found = files_holding(&dir, &keys)?;
        ensure!(found.is_empty(), "set: not wrapped in {found:?}");
        assert_keys_wrapped(&dir)?;
        for (path, key) in [(ARCHIVE_KEY, &archive), (WALLET_KEY, &wallet)] {
            let inside = open_wrapped(&dir, &wrapped(&dir, path))?;
            ensure!(inside == key, "{path} was not kept in its wrapped file");
        }
        change(&page, &owner, "unlock").await?;
        assert_kept(&page, &owner, &kept, "moved").await?;
        assert_keys_wrapped(&dir)?;
        let found = files_holding(&dir, &keys)?;
        ensure!(found.is_empty(), "open: not wrapped in {found:?}");
        change(&page, &owner, "lock").await?;
        let found = files_holding(&dir, &keys)?;
        ensure!(found.is_empty(), "locked: not wrapped in {found:?}");
        Ok(())
    })
    .await?;

    // Cut off after the wrapped files were written and before the plain ones went.
    write_plain(&dir, ARCHIVE_KEY, &archive)?;
    write_plain(&dir, WALLET_KEY, &wallet)?;
    visit(&home, &dir, async |page| {
        let owner = page.sign_in().await?;
        ensure!(page.lock_status().await?["locked"] == true);
        // The interrupted move waits for the update as well.
        fs::write(&journal, b"{}")?;
        let phrase = json!({"passphrase": PHRASE});
        let (status, body) = page
            .post("/api/auth/home/unlock", &owner.home, phrase)
            .await?;
        ensure!(status == 409, "finished during an update: {status} {body}");
        ensure!(files_holding(&dir, &keys)?.len() == 2, "a key moved early");
        fs::remove_file(&journal)?;
        change(&page, &owner, "unlock").await?;
        assert_kept(&page, &owner, &kept, "finished").await?;
        assert_keys_wrapped(&dir)?;
        let found = files_holding(&dir, &keys)?;
        ensure!(found.is_empty(), "finished: not wrapped in {found:?}");
        Ok(())
    })
    .await?;

    // A file with another key is not ours to delete, and Home names it. Another
    // Home key keeps the files closed. Another wallet key closes only Wallet.
    for path in [ARCHIVE_KEY, WALLET_KEY] {
        write_plain(&dir, path, &[0x42; 32])?;
        let sealed = fs::read(wrapped(&dir, path))?;
        let other = fs::read(dir.join(path))?;
        visit(&home, &dir, async |page| {
            let owner = page.sign_in().await?;
            let phrase = json!({"passphrase": PHRASE});
            let (status, body) = page
                .post("/api/auth/home/unlock", &owner.home, phrase)
                .await?;
            let files_open = path == WALLET_KEY;
            ensure!(
                status == if files_open { 200 } else { 409 } && body.to_string().contains(path),
                "{path}: {status} {body}"
            );
            let now = page.lock_status().await?;
            ensure!(now["locked"] == !files_open, "{path}: {now}");
            if files_open {
                let note = library(&page, &owner).await?;
                ensure!(read_note(&page, &note).await?.as_deref() == Some(SECRET));
                let (status, body) = managed_wallet(&page, &owner).await?;
                ensure!(
                    status == 409 && body.to_string().contains("Wallet is closed"),
                    "{status} {body}"
                );
            }
            Ok(())
        })
        .await?;
        ensure!(fs::read(dir.join(path))? == other, "{path} was not kept");
        ensure!(fs::read(wrapped(&dir, path))? == sealed, "{path} changed");
        fs::remove_file(dir.join(path))?;
    }
    visit(&home, &dir, async |page| {
        let owner = page.sign_in().await?;
        change(&page, &owner, "unlock").await?;
        assert_kept(&page, &owner, &kept, "last").await
    })
    .await
}
