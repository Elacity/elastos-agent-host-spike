//! The built `elastos` binary rolls a failed update back by itself.
//!
//! `CARGO_BIN_EXE_elastos` is the installed Runtime, the retained update
//! controller and the Home that must come back. A publisher in this test
//! serves a signed newer release over loopback. Its Runtime passes the version
//! check and then either exits at start, or starts and never becomes healthy.
//! The binary has no hook for this test: the second case waits for the real
//! readiness deadline, so it takes over two minutes.

#![cfg(unix)]

use elastos_common::test_process::TestCommand as _;
use std::collections::{BTreeMap, HashMap};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use elastos_runtime::signature::SigningKey;
use elastos_server::update_controller::{queue_update, status, UpdateRequest, UpdateStatus};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::AsyncBufReadExt;

#[path = "fixtures/persons_port.rs"]
mod persons_port;

const HOME_ARCHIVE: &str = "home.tar.gz";
const NEXT_VERSION: &str = "99.0.0";
/// `runtime_control::RUNTIME_READY_TIMEOUT`: how long a new Home may take.
const READY_TIMEOUT: Duration = Duration::from_secs(120);

fn private(path: &Path, bytes: &[u8], mode: u32) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)
        .unwrap();
    file.write_all(bytes).unwrap();
    file.set_permissions(fs::Permissions::from_mode(mode))
        .unwrap();
}

fn sha256(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn raw_cid(bytes: &[u8]) -> String {
    let hash = cid::multihash::Multihash::<64>::wrap(0x12, &Sha256::digest(bytes)).unwrap();
    cid::Cid::new_v1(0x55, hash).to_string()
}

fn descriptor(bytes: &[u8]) -> Value {
    json!({"cid": raw_cid(bytes), "sha256": sha256(bytes), "size": bytes.len()})
}

fn signed(key: &SigningKey, domain: &str, payload: Value) -> Vec<u8> {
    let bytes = serde_json::to_vec(&payload).unwrap();
    let (signature, signer_did) =
        elastos_server::crypto::domain_separated_sign(key, domain, &bytes);
    serde_json::to_vec(
        &json!({"payload": payload, "signature": signature, "signer_did": signer_did}),
    )
    .unwrap()
}

fn home_folder() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../capsules/home")
}

/// The Home app of this repository, packed as a release packs it.
fn home_archive() -> Vec<u8> {
    let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut archive = tar::Builder::new(encoder);
    archive.mode(tar::HeaderMode::Deterministic);
    archive.append_dir_all("pkg", home_folder()).unwrap();
    archive.into_inner().unwrap().finish().unwrap()
}

struct Release {
    head: Vec<u8>,
    release: Vec<u8>,
    components: Vec<u8>,
}

fn release(
    key: &SigningKey,
    version: &str,
    binary: &[u8],
    home: &[u8],
    bundle_cid: &str,
) -> Release {
    let platform = elastos_server::setup::detect_platform();
    let archive = descriptor(home);
    let components = serde_json::to_vec(&json!({
        "schema": "elastos.components/v1", "capsules": {}, "profiles": {},
        "external": {"home": {"install_path": "capsules/home", "platforms": {(platform.clone()): {
            "release_path": HOME_ARCHIVE, "extract_path": "pkg", "install_path": "capsules/home",
            "cid": archive["cid"], "size": archive["size"], "bundle_cid": bundle_cid,
            "checksum": format!("sha256:{}", sha256(home))
        }}}}
    }))
    .unwrap();
    // Home serves only an app its signed release vouches for.
    let record = json!({
        "schema": "elastos.capsule.record/v2", "name": "home", "platform": platform,
        "capsule_version": null, "sha256": sha256(home), "size": archive["size"],
        "cid": archive["cid"], "bundle_cid": bundle_cid, "release_path": HOME_ARCHIVE,
        "signer_did": elastos_server::crypto::encode_signing_key_did(key)
    });
    let mut older = record.clone();
    older["schema"] = "elastos.capsule.record/v1".into();
    older.as_object_mut().unwrap().remove("bundle_cid");
    let row = |domain: &str, payload: Value| -> Value {
        serde_json::from_slice(&signed(key, domain, payload)).unwrap()
    };
    let release = signed(
        key,
        "elastos.release.v1",
        json!({
            "schema": "elastos.release/v1", "version": version, "channel": "stable",
            "platforms": {(elastos_server::update::detect_release_platform()): {
                "binary": descriptor(binary), "components": descriptor(&components)
            }},
            "capsule_records": [row("elastos.capsule.record.v1", older)],
            "capsule_records_v2": [row("elastos.capsule.record.v2", record)]
        }),
    );
    let head = signed(
        key,
        "elastos.release.head.v1",
        json!({
            "schema": "elastos.release.head/v1", "version": version, "channel": "stable",
            "latest_release_cid": raw_cid(&release), "release_sha256": sha256(&release)
        }),
    );
    Release {
        head,
        release,
        components,
    }
}

/// Serve `items` by CID on loopback, as a release publisher does.
async fn publisher(items: HashMap<String, Vec<u8>>) -> (iroh::Endpoint, String) {
    let server = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .clear_ip_transports()
        .portmapper_config(iroh::endpoint::PortmapperConfig::Disabled)
        .alpns(vec![b"elastos/carrier/1".to_vec()])
        .bind_addr("127.0.0.1:0".parse::<std::net::SocketAddr>().unwrap())
        .unwrap()
        .bind()
        .await
        .unwrap();
    let address = iroh::EndpointAddr::from(server.id()).with_addrs(
        server
            .bound_sockets()
            .into_iter()
            .map(iroh::TransportAddr::Ip),
    );
    let ticket = serde_json::to_vec(&json!({"topic": null, "endpoints": [address]})).unwrap();
    let endpoint = server.clone();
    tokio::spawn(async move {
        while let Some(incoming) = endpoint.accept().await {
            let Ok(connection) = incoming.await else {
                continue;
            };
            while let Ok((mut send, recv)) = connection.accept_bi().await {
                let mut line = String::new();
                tokio::io::BufReader::new(recv)
                    .read_line(&mut line)
                    .await
                    .unwrap();
                let request: Value = serde_json::from_str(&line).unwrap();
                let Some(bytes) = request["cid"].as_str().and_then(|cid| items.get(cid)) else {
                    continue;
                };
                send.write_all(&(bytes.len() as u64).to_be_bytes())
                    .await
                    .unwrap();
                send.write_all(bytes).await.unwrap();
                send.finish().unwrap();
            }
        }
    });
    let ticket = data_encoding::BASE32_NOPAD.encode(&ticket);
    (server, ticket.to_ascii_lowercase())
}

/// install.sh asks the program of the new release before it stops or replaces
/// anything. Home cannot start with parts of another release, and setup can only
/// fetch the new ones from the release source.
#[tokio::test]
async fn the_installer_keeps_a_home_whose_release_source_does_not_answer() {
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let data = root.join("share/elastos");
    let binary = root.join("bin/elastos");
    let key = SigningKey::from_bytes(&[47; 32]);
    let build = |version, program: &[u8], home: &[u8]| {
        release(&key, version, program, home, &raw_cid(home))
    };
    let installed = build("1.0.0", b"old program", b"old home");
    let next = build(NEXT_VERSION, b"new program", b"new home");
    let (server, ticket) = publisher(HashMap::from([(
        raw_cid(&next.components),
        next.components.clone(),
    )]))
    .await;
    let sources = |version: &str, head: &[u8]| {
        serde_json::to_vec(&json!({
            "schema": "elastos.trusted-sources/v1", "default_source": "default",
            "sources": [{
                "name": "default", "channel": "stable", "discovery_uri": "", "gateways": [],
                "publisher_dids": [elastos_server::crypto::encode_signing_key_did(&key)],
                "connect_ticket": ticket, "publisher_node_id": server.id().to_string(),
                "ipns_name": "", "install_path": binary, "installed_version": version,
                "head_cid": raw_cid(head),
            }],
        }))
        .unwrap()
    };
    private(&binary, b"old program", 0o755);
    let old = [
        (data.join("sources.json"), sources("1.0.0", &installed.head)),
        (data.join("components.json"), installed.components),
        (
            elastos_common::localhost::installation_release_head_path(&data),
            installed.head,
        ),
        (
            elastos_common::localhost::installation_release_manifest_path(&data),
            installed.release,
        ),
    ];
    for (path, bytes) in &old {
        private(path, bytes, 0o600);
    }
    for folder in [&data, &data.join("installation")] {
        fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let candidate = [
        ("elastos", b"new program".to_vec()),
        ("sources.json", sources(NEXT_VERSION, &next.head)),
        ("release-head.json", next.head),
        ("release.json", next.release),
    ]
    .map(|(name, bytes)| {
        let path = root.join("candidate").join(name);
        private(&path, &bytes, 0o600);
        path
    });
    let check = || {
        let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_elastos"));
        command
            .args(["install-release", "--check", "--data-dir"])
            .arg(&data)
            .arg("--binary")
            .arg(&binary)
            .arg("--candidate")
            .args(&candidate)
            .env_clear()
            .env("HOME", &root)
            .env("TMPDIR", &root)
            .env("ELASTOS_CARRIER_NETWORK", "direct")
            .env("ELASTOS_CARRIER_MDNS", "0")
            .kill_on_drop(true);
        async move {
            tokio::time::timeout(elastos_common::test_process::LIMIT, command.output())
                .await
                .unwrap_or_else(|_| panic!("install-release --check timed out"))
        }
    };

    let answered = check().await.unwrap();
    assert!(answered.status.success(), "{answered:?}");
    server.close().await;
    let refused = check().await.unwrap();
    assert!(!refused.status.success(), "{refused:?}");
    let said = String::from_utf8(refused.stderr).unwrap();
    assert!(
        said.contains("this installation was not changed") && said.contains("UDP port 4433"),
        "{said}"
    );
    for word in ["Internet", "internet", "network", "Carrier", "DID"] {
        assert!(!said.contains(word), "{word}: {said}");
    }
    assert_eq!(fs::read(&binary).unwrap(), b"old program");
    for (path, bytes) in &old {
        assert_eq!(&fs::read(path).unwrap(), bytes, "{}", path.display());
    }

    // A route to another computer than the configured one: another connection does
    // not help, and nothing says so.
    let mut other: Value = serde_json::from_slice(&fs::read(&candidate[1]).unwrap()).unwrap();
    other["sources"][0]["publisher_node_id"] = iroh::SecretKey::from_bytes(&[48; 32])
        .public()
        .to_string()
        .into();
    fs::write(&candidate[1], serde_json::to_vec(&other).unwrap()).unwrap();
    let refused = check().await.unwrap();
    assert!(!refused.status.success(), "{refused:?}");
    let said = String::from_utf8(refused.stderr).unwrap();
    assert!(
        said.contains("this installation was not changed")
            && said.contains("routes do not match its configured key"),
        "{said}"
    );
    for word in [
        "4433", "hotspot", "Internet", "internet", "network", "Carrier", "DID",
    ] {
        assert!(!said.contains(word), "{word}: {said}");
    }
    assert_eq!(fs::read(&binary).unwrap(), b"old program");

    // The parts of this release are there already: nothing to ask for.
    fs::write(data.join("components.json"), &next.components).unwrap();
    let repeated = check().await.unwrap();
    assert!(repeated.status.success(), "{repeated:?}");
}

/// The controller and its Homes. Dropping it stops them all.
struct Home {
    child: Child,
    log: PathBuf,
    data: PathBuf,
}

impl Home {
    fn status(&self) -> Option<UpdateStatus> {
        status(&self.data).ok().flatten()
    }

    fn evidence(&self) -> String {
        let runtime = fs::read_to_string(self.data.join("update-controller/runtime.log"));
        format!(
            "status: {:?}\n--- controller\n{}\n--- Home\n{}",
            self.status().map(|status| (status.phase, status.message)),
            fs::read_to_string(&self.log).unwrap_or_default(),
            runtime.unwrap_or_default()
        )
    }

    fn wait(&mut self, phase: &str, limit: Duration) -> UpdateStatus {
        let deadline = Instant::now() + limit;
        loop {
            if let Some(status) = self.status().filter(|status| status.phase == phase) {
                return status;
            }
            let exited = self.child.try_wait().unwrap();
            assert!(
                exited.is_none() && Instant::now() < deadline,
                "Home did not reach {phase} (exit {exited:?})\n{}",
                self.evidence()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn stop(mut self) {
        unsafe { libc::kill(self.child.id() as i32, libc::SIGTERM) };
        let deadline = Instant::now() + Duration::from_secs(40);
        while self.child.try_wait().unwrap().is_none() {
            assert!(
                Instant::now() < deadline,
                "Home did not stop\n{}",
                self.evidence()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        // A reaped process id can belong to somebody else by now.
        if !matches!(self.child.try_wait(), Ok(None)) {
            return;
        }
        // Each Home runs in its own group and stops when its controller does.
        unsafe { libc::kill(self.child.id() as i32, libc::SIGTERM) };
        for _ in 0..200 {
            if !matches!(self.child.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn running(pid: i32) -> bool {
    unsafe { libc::kill(pid, 0) == 0 }
}

/// The data folder of the account whose own folder is `root`.
fn data_in(root: &Path) -> PathBuf {
    root.join(if cfg!(target_os = "macos") {
        "Library/Application Support/elastos"
    } else {
        ".local/share/elastos"
    })
}

fn files_in(folder: &Path, found: &mut BTreeMap<PathBuf, Vec<u8>>) {
    for entry in fs::read_dir(folder).unwrap() {
        let entry = entry.unwrap();
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            files_in(&entry.path(), found);
        } else if kind.is_file() {
            found.insert(entry.path(), fs::read(entry.path()).unwrap());
        }
    }
}

/// Install the built Runtime, start its Home, approve a signed release whose
/// Runtime runs `start`, and return how long the previous Home took to return.
/// With `interrupt`, the owner presses Ctrl+C while that release starts, reads
/// the terminal and runs the command it names. With `copy`, the owner then takes
/// a copy of the whole data folder to another place and opens it there, first
/// while the journal of that update is still beside the program.
async fn update_to(start: &str, interrupt: bool, copy: bool) -> Duration {
    let temp = elastos_common::ProgramDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let data = data_in(&root);
    let binary = root.join(".local/bin/elastos");
    let runtime = fs::read(env!("CARGO_BIN_EXE_elastos")).unwrap();
    private(&binary, &runtime, 0o755);
    let reported = Command::new(&binary)
        .arg("--version")
        .test_output()
        .unwrap();
    let version = String::from_utf8(reported.stdout).unwrap();
    let version = version.trim().strip_prefix("elastos ").unwrap().to_owned();

    // While the update is open this is the installed program. As every release
    // does, it hands `home --browser` to the updater that was kept.
    let candidate = format!(
        "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'elastos {NEXT_VERSION}'; exit 0; fi\n\
         if [ \"$ELASTOS_UPDATE_CONTROLLER_HOST\" != 1 ]; then exec '{updater}/runtime' \
         __update-controller --receipt '{updater}/receipt.json'; fi\n\
         echo $$ >> '{}'\n{start}\n",
        root.join("candidate-pids").display(),
        updater = data.join("update-controller").display()
    );
    let key = SigningKey::from_bytes(&[47; 32]);
    let archive = home_archive();
    fs::create_dir_all(&data).unwrap();
    fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
    // Unpack the Home app with the receipts that setup leaves beside it. The
    // signed record names this installed folder.
    let home_app = data.join("capsules/home");
    tar::Archive::new(flate2::read::GzDecoder::new(archive.as_slice()))
        .unpack(data.join("capsules"))
        .unwrap();
    fs::rename(data.join("capsules/pkg"), &home_app).unwrap();
    for (name, value) in [
        (".elastos-cid", raw_cid(&archive)),
        (".elastos-artifact-sha256", sha256(&archive)),
    ] {
        private(&home_app.join(name), (value + "\n").as_bytes(), 0o600);
    }
    let bundle_cid = elastos_server::stage_cmd::bundle_cid(&home_app).unwrap();
    let installed = release(&key, &version, &runtime, &archive, &bundle_cid);
    let next = release(
        &key,
        NEXT_VERSION,
        candidate.as_bytes(),
        &archive,
        &bundle_cid,
    );
    let items = [
        &next.head,
        &next.release,
        &next.components,
        &candidate.clone().into_bytes(),
    ]
    .map(|bytes| (raw_cid(bytes), bytes.clone()));
    let (server, ticket) = {
        let mut items = HashMap::from(items);
        items.insert(raw_cid(&archive), archive.clone());
        publisher(items).await
    };

    let source = elastos_server::sources::TrustedSource {
        name: "publisher".into(),
        publisher_dids: vec![elastos_server::crypto::encode_signing_key_did(&key)],
        channel: "stable".into(),
        discovery_uri: String::new(),
        connect_ticket: ticket,
        gateways: Vec::new(),
        install_path: binary.to_str().unwrap().into(),
        installed_version: version.clone(),
        head_cid: raw_cid(&installed.head),
        publisher_node_id: server.id().to_string(),
        ipns_name: String::new(),
    };
    elastos_server::sources::save_trusted_sources(
        &data,
        &elastos_server::sources::TrustedSourcesConfig {
            schema: "elastos.trusted-sources/v1".into(),
            default_source: source.name.clone(),
            sources: vec![source.clone()],
        },
    )
    .unwrap();
    let config = b"dev_mode = false\ncarrier_bind_addr = \"127.0.0.1:0\"\n";
    private(&data.join("config.toml"), config, 0o600);
    fs::create_dir(data.join("installation")).unwrap();
    fs::set_permissions(data.join("installation"), fs::Permissions::from_mode(0o700)).unwrap();
    let head_path = elastos_common::localhost::installation_release_head_path(&data);
    let release_path = elastos_common::localhost::installation_release_manifest_path(&data);
    let user_file = data.join("state/written-by-the-owner");
    let document = data.join("capsules/home/browser/index.html");
    let files = [
        (data.join("components.json"), installed.components.clone()),
        (head_path, installed.head.clone()),
        (release_path, installed.release.clone()),
        (user_file, b"kept".to_vec()),
    ];
    for (path, bytes) in &files {
        private(path, bytes, 0o600);
    }

    let open_home = |account: &Path, terminal: &str| {
        let log = root.join(terminal);
        let output = fs::File::create(&log).unwrap();
        let child = Command::new(&binary)
            .args(["home", "--browser", "--no-open"])
            .env_clear()
            .env("HOME", account)
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .env("TMPDIR", &root)
            .env("ELASTOS_CARRIER_NETWORK", "direct")
            .env("ELASTOS_CARRIER_MDNS", "0")
            .current_dir(&root)
            .stdin(Stdio::null())
            .stdout(output.try_clone().unwrap())
            .stderr(output)
            .process_group(0)
            .spawn()
            .unwrap();
        Home {
            child,
            log,
            data: data_in(account),
        }
    };
    let _turn = persons_port::persons_port(); // until this Home has ended
    let mut home = open_home(&root, "controller.log");
    let before = home.wait("ready", Duration::from_secs(300));
    assert_eq!(before.current_version, version);
    // The failed update must leave every one of these files as it is now.
    let kept: Vec<_> = files
        .iter()
        .map(|(path, _)| path.clone())
        .chain([data.join("sources.json"), document.clone()])
        .map(|path| (fs::read(&path).unwrap(), path))
        .collect();

    let request = UpdateRequest {
        id: "0123456789abcdef0123456789abcdef".into(),
        source_name: source.name.clone(),
        channel: "stable".into(),
        publisher_did: source.publisher_dids[0].clone(),
        current_version: version.clone(),
        new_version: NEXT_VERSION.into(),
        head_cid: raw_cid(&next.head),
        release_cid: raw_cid(&next.release),
    };
    queue_update(&data, request.clone()).unwrap();
    let pids = root.join("candidate-pids");
    let deadline = Instant::now() + Duration::from_secs(300);
    while !pids.exists() {
        assert!(Instant::now() < deadline, "{}", home.evidence());
        std::thread::sleep(Duration::from_millis(20));
    }
    let started = Instant::now();
    let journal = binary.with_file_name(".elastos.update-journal.json");
    let open_update = fs::read(&journal).unwrap();
    if interrupt {
        while !fs::read_to_string(&journal).is_ok_and(|text| text.contains("candidate_running")) {
            assert!(Instant::now() < deadline, "{}", home.evidence());
            std::thread::sleep(Duration::from_millis(20));
        }
        // Ctrl+C reaches every process of the terminal's group.
        unsafe { libc::kill(-(home.child.id() as i32), libc::SIGINT) };
        while home.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline, "{}", home.evidence());
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(home.child.wait().unwrap().success(), "{}", home.evidence());
        let terminal = fs::read_to_string(&home.log).unwrap();
        assert!(
            terminal.trim_end().ends_with(
                "Home restart recovery is pending. Run `elastos home --browser` to finish it."
            ),
            "{terminal}"
        );
        home = open_home(&root, "next-controller.log");
    }
    let after = home.wait("restored", READY_TIMEOUT + Duration::from_secs(180));
    let elapsed = started.elapsed();

    assert_eq!(after.current_version, version);
    assert_eq!(after.controller_pid == before.controller_pid, !interrupt);
    assert_ne!(after.generation, before.generation);
    assert_ne!(after.host_pid, before.host_pid);
    // The new release ran exactly once and is gone.
    let started_pids = fs::read_to_string(&pids).unwrap();
    let candidate_pid: i32 = started_pids.trim().parse().expect("one candidate start");
    assert!(!running(candidate_pid), "the failed release still runs");
    assert_eq!(sha256(&fs::read(&binary).unwrap()), sha256(&runtime));
    for (bytes, path) in &kept {
        assert_eq!(&fs::read(path).unwrap(), bytes, "{}", path.display());
    }
    let receipt: Value = serde_json::from_slice(
        &fs::read(data.join("update-controller/last-rollback.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        receipt,
        json!({
            "event": "update.rollback.automatic", "request_id": request.id,
            "generation": after.generation, "from": NEXT_VERSION, "to": version
        })
    );
    for folder in [binary.parent().unwrap(), &data, &data.join("installation")] {
        for entry in fs::read_dir(folder).unwrap() {
            let name = entry.unwrap().file_name().into_string().unwrap();
            assert!(!name.starts_with(".elastos.update-"), "{name} was left");
        }
    }
    // The restored Home answers a person's browser, also while it saves its own
    // state in the folder that holds the revocations. The first answer after a
    // change to the release's inputs always needs a full check of the app.
    let port = elastos_server::update_controller::BROWSER_HOME_PORT;
    let browser = reqwest::Client::builder().no_proxy().build().unwrap();
    let expected = fs::read(document).unwrap();
    let auth = data.join("ElastOS/System/Auth");
    let saving = Arc::new(AtomicBool::new(true));
    let saver = std::thread::spawn({
        let (saving, auth) = (saving.clone(), auth.clone());
        move || {
            let mut saves = 0;
            while saving.load(Ordering::Relaxed) {
                fs::write(auth.join(".fixture.tmp"), b"{}").unwrap();
                fs::rename(auth.join(".fixture.tmp"), auth.join("fixture.json")).unwrap();
                saves += 1;
            }
            saves
        }
    });
    let mut refused = Vec::new();
    for _ in 0..20 {
        fs::write(data.join("config.toml"), config).unwrap();
        let page = browser
            .get(format!("http://localhost:{port}/home/"))
            .send()
            .await;
        match page {
            Ok(page) if page.status().is_success() => {
                assert_eq!(page.bytes().await.unwrap(), expected);
            }
            other => refused.push(other.map(|page| page.status())),
        }
    }
    saving.store(false, Ordering::Relaxed);
    let saves = saver.join().unwrap();
    eprintln!("20 Home pages during {saves} saves: refused {refused:?}");
    assert!(saves >= 20 && refused.is_empty(), "{}", home.evidence());
    home.stop();
    if copy {
        let place = root.join("another account");
        let brought = data_in(&place);
        fs::create_dir_all(brought.parent().unwrap()).unwrap();
        let mut copied = Command::new("cp");
        copied.arg("-Rp").args([&data, &brought]);
        assert!(copied.test_status().unwrap().success());
        let files = |folder: &Path| {
            let mut found = BTreeMap::new();
            files_in(folder, &mut found);
            found
        };
        let old_place = files(&data);
        let as_copied = files(&brought);
        private(&journal, &open_update, 0o600);
        let mut refused = open_home(&place, "refused.log");
        let deadline = Instant::now() + Duration::from_secs(60);
        while refused.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline, "{}", refused.evidence());
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(!refused.child.wait().unwrap().success());
        let terminal = fs::read_to_string(&refused.log).unwrap();
        let open = format!("An update is still open from {}", data.display());
        assert!(terminal.contains(&open), "{terminal}");
        assert!(files(&brought) == as_copied, "the copy was changed");
        assert_eq!(fs::read(&journal).unwrap(), open_update);
        fs::remove_file(&journal).unwrap();
        for terminal in ["brought.log", "again.log"] {
            let mut home = open_home(&place, terminal);
            let ready = home.wait("ready", Duration::from_secs(300));
            assert_eq!(ready.current_version, version);
            home.stop();
        }
        let receipt = fs::read(brought.join("update-controller/receipt.json")).unwrap();
        let receipt: Value = serde_json::from_slice(&receipt).unwrap();
        assert_eq!(receipt["data_dir"], json!(brought));
        let user_file = brought.join("state/written-by-the-owner");
        assert_eq!(fs::read(user_file).unwrap(), b"kept");
        assert!(files(&data) == old_place, "the old place was changed");
        // The Home in the old place still opens too.
        let mut home = open_home(&root, "old-place.log");
        home.wait("ready", Duration::from_secs(300));
        home.stop();
    }
    server.close().await;
    elapsed
}

/// Before anything is installed, the updater asks the new release for its version from inside a box with no rights at
/// all. This program must be able to answer there, or no Home could ever be updated to it.
#[test]
fn the_built_program_tells_its_version_inside_the_updaters_box() {
    // The updater runs in a Home, whose limit on crash files everything that it starts has inherited.
    let most = libc::rlim_t::from(cfg!(target_os = "linux"));
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: both calls only read and write the struct that this test owns.
    unsafe {
        assert_eq!(libc::getrlimit(libc::RLIMIT_CORE, &mut limit), 0);
        limit.rlim_max = limit.rlim_max.min(most);
        limit.rlim_cur = limit.rlim_max;
        assert_eq!(libc::setrlimit(libc::RLIMIT_CORE, &limit), 0);
    }
    let program = fs::canonicalize(env!("CARGO_BIN_EXE_elastos")).unwrap();
    let answer = elastos_runtime::provider::FencePlan::helper(None, Default::default())
        .and_then(|plan| plan.command(&program))
        .unwrap()
        .arg("--version")
        .test_output()
        .unwrap();
    let said = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    assert_eq!(
        (
            answer.status.code(),
            said(&answer.stdout),
            said(&answer.stderr)
        ),
        (
            Some(0),
            format!("elastos {}\n", env!("ELASTOS_VERSION")),
            String::new()
        )
    );
}

/// One test, because all cases use the Home port.
#[tokio::test(flavor = "multi_thread")]
async fn the_built_program_rolls_back_a_release_that_dies_or_never_becomes_healthy() {
    // A crash is seen at once; it does not wait for the readiness deadline.
    let died = update_to("exit 1", false, true).await;
    eprintln!("a release that dies: previous Home back after {died:?}");
    assert!(died < READY_TIMEOUT / 2, "crash rollback took {died:?}");

    // This release stays alive, ignores a polite stop and never serves Home.
    let hangs = "trap '' TERM\nwhile :; do sleep 1; done";
    let interrupted = update_to(hangs, true, false).await;
    eprintln!("Ctrl+C and a new start: previous Home back after {interrupted:?}");
    let hung = update_to(hangs, false, false).await;
    eprintln!("a release that hangs: previous Home back after {hung:?}");
    assert!(
        hung >= READY_TIMEOUT - Duration::from_secs(5),
        "a slow release was given only {hung:?}"
    );
}
