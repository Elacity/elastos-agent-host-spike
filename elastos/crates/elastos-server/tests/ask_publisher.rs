//! The command line asks Home when a signed app's publisher is not approved.
#![cfg(unix)]

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ed25519_dalek::{Signer, SigningKey};
use sha2::{Digest, Sha256};

#[path = "fixtures/app_worker.rs"]
mod app_worker;
#[path = "fixtures/copied_program.rs"]
mod copied_program;

const MANIFEST: &str = r#"{"schema":"elastos.capsule/v1","name":"guest-app","version":"0.1.0","role":"app","type":"wasm","runtime_abi":"elastos.component/v1","bus_contract":"elastos:bus@v1","wit_world_sha256":"7a026e0a641c8c04214576dc85a677e0b52c9f02866d231119f9a3ba609d49e2","execution":"component","projections":["cli"],"entrypoint":"app.component.wasm"}"#;

const COMPONENT: &str = r#"(component
  (import "elastos:bus/types@1.0.0" (instance $types
    (type $error (variant
      (case "denied" string) (case "not-found" string) (case "invalid" string)
      (case "unavailable" string) (case "timeout" string) (case "internal" string)))
    (export "bus-error" (type (eq $error)))))
  (alias export $types "bus-error" (type $bus-error))
  (core module $m
    (memory (export "memory") 1)
    (func (export "run") (result i32) (i32.const 0)))
  (core instance $i (instantiate $m))
  (func $run (result (result (error $bus-error)))
    (canon lift (core func $i "run") (memory $i "memory")))
  (instance $lifecycle (export "run" (func $run)))
  (export "elastos:bus/lifecycle@1.0.0" (instance $lifecycle)))"#;

const ASK: &str = "Nobody on this Home has approved this app's publisher (key ";
const START: &str = "Start Home first.";
const SECRET: &str = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefg";

fn data_dir(home: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        home.join("Library/Application Support/elastos")
    } else {
        // The commands set XDG_DATA_HOME to home/data, which Linux uses.
        home.join("data/elastos")
    }
}

fn command(home: &Path, args: &[&str]) -> std::process::Output {
    use elastos_common::test_process::TestCommand as _;
    Command::new(env!("CARGO_BIN_EXE_elastos"))
        .args(args)
        .env("HOME", home)
        .env("XDG_DATA_HOME", home.join("data"))
        .env("ELASTOS_QUIET_RUNTIME_NOTICES", "1")
        .env("NO_PROXY", "*")
        .test_output()
        .unwrap()
}

fn text(output: &std::process::Output) -> String {
    format!(
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn did_of(key: &SigningKey) -> String {
    elastos_server::crypto::encode_signing_key_did(key)
}

fn raw_cid(bytes: &[u8]) -> String {
    let hash = cid::multihash::Multihash::<64>::wrap(0x12, &Sha256::digest(bytes)).unwrap();
    cid::Cid::new_v1(0x55, hash).to_string()
}

fn install_signed_release(data: &Path) {
    use elastos_common::localhost::{publisher_release_head_path, publisher_release_manifest_path};
    use elastos_server::crypto::{domain_separated_sign, encode_signing_key_did};

    app_worker::install_binary(data);
    let template = include_str!("../../../../components.json");
    let mut row: serde_json::Value = serde_json::from_str(template).unwrap();
    let mut row = row["external"][app_worker::WORKER].take();
    let platform = elastos_server::setup::detect_platform();
    let mut info = row["platforms"][&platform].take();
    info["checksum"] = serde_json::json!(format!(
        "sha256:{:x}",
        Sha256::digest(app_worker::worker_binary())
    ));
    info["size"] = serde_json::json!(app_worker::worker_binary().len());
    info["cid"] = serde_json::json!(raw_cid(app_worker::worker_binary()));
    let worker = info.clone();
    row["platforms"] = serde_json::json!({(&platform): info});
    let components = serde_json::to_vec(&serde_json::json!({
        "external": {(app_worker::WORKER): row}, "capsules": {}, "profiles": {}
    }))
    .unwrap();
    fs::write(data.join("components.json"), &components).unwrap();

    let key = SigningKey::from_bytes(&[0x71; 32]);
    let named = |bytes: &[u8]| {
        serde_json::json!({"cid": raw_cid(bytes), "sha256": hex::encode(Sha256::digest(bytes)),
            "size": bytes.len()})
    };
    let sign = |payload: serde_json::Value, domain: &str| {
        let bytes = serde_json::to_vec(&payload).unwrap();
        let (signature, signer_did) = domain_separated_sign(&key, domain, &bytes);
        serde_json::to_vec(&serde_json::json!({
            "payload": payload, "signature": signature, "signer_did": signer_did
        }))
        .unwrap()
    };
    let record = |version: u8| {
        let mut row = serde_json::json!({
            "schema": format!("elastos.capsule.record/v{version}"), "name": app_worker::WORKER,
            "platform": platform, "capsule_version": null,
            "signer_did": encode_signing_key_did(&key),
            "release_path": worker["release_path"], "size": worker["size"], "cid": worker["cid"],
            "sha256": hex::encode(Sha256::digest(app_worker::worker_binary()))});
        if version == 2 {
            row["bundle_cid"] = worker["cid"].clone();
        }
        let domain = format!("elastos.capsule.record.v{version}");
        serde_json::from_slice::<serde_json::Value>(&sign(row, &domain)).unwrap()
    };
    let runtime = data.join("installed-runtime");
    copied_program::copy_program(env!("CARGO_BIN_EXE_elastos").as_ref(), &runtime, 0o755);
    let runtime_bytes = fs::read(&runtime).unwrap();
    let release = sign(
        serde_json::json!({"schema": "elastos.release/v1", "version": "0.7.0",
            "channel": "stable", "capsule_records": [record(1)],
            "capsule_records_v2": [record(2)], "platforms": {
            (elastos_server::update::detect_release_platform()): {
                "binary": named(&runtime_bytes), "components": named(&components)}}}),
        "elastos.release.v1",
    );
    let head = sign(
        serde_json::json!({"schema": "elastos.release.head/v1", "version": "0.7.0",
            "channel": "stable", "latest_release_cid": raw_cid(&release),
            "release_sha256": hex::encode(Sha256::digest(&release))}),
        "elastos.release.head.v1",
    );
    fs::create_dir_all(publisher_release_head_path(data).parent().unwrap()).unwrap();
    fs::write(publisher_release_head_path(data), &head).unwrap();
    fs::write(publisher_release_manifest_path(data), &release).unwrap();
    let sources = serde_json::json!({"schema": "elastos.trusted-sources/v1",
        "default_source": "fixture", "sources": [{"name": "fixture",
        "publisher_dids": [encode_signing_key_did(&key)], "channel": "stable",
        "installed_version": "0.7.0", "install_path": runtime, "head_cid": raw_cid(&head)}]});
    fs::write(data.join("sources.json"), sources.to_string()).unwrap();
}

fn installed_home(publisher: &SigningKey) -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
    let home = tempfile::tempdir().unwrap();
    let data = data_dir(home.path());
    fs::create_dir_all(&data).unwrap();
    fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
    let configured = command(home.path(), &["config", "set", "dev_mode", "false"]);
    assert!(configured.status.success(), "{}", text(&configured));
    install_signed_release(&data);
    let folder = home.path().join("guest-app");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("capsule.json"), MANIFEST).unwrap();
    fs::write(
        folder.join("app.component.wasm"),
        wat::parse_str(COMPONENT).unwrap(),
    )
    .unwrap();
    let signature = home.path().join("guest-app.sig.json");
    sign_folder(&folder, publisher, &signature);
    (home, data, folder, signature)
}

fn sign_folder(folder: &Path, key: &SigningKey, out: &Path) {
    let cid = elastos_server::stage_cmd::bundle_cid(folder).unwrap();
    let mut digest = Sha256::new();
    digest.update(b"elastos.capsule.bundle.v1\0");
    digest.update(cid.as_bytes());
    let signature = hex::encode(key.sign(&digest.finalize()).to_bytes());
    fs::write(
        out,
        serde_json::to_vec(&serde_json::json!({
            "schema": "elastos.capsule.bundle-signature/v1",
            "cid": cid,
            "signer_did": did_of(key),
            "signature": signature,
        }))
        .unwrap(),
    )
    .unwrap();
}

fn write_trusted_key(data: &Path, key: &SigningKey) {
    let path = data.join("config.toml");
    let mut text = fs::read_to_string(&path).unwrap_or_default();
    text.push_str(&format!(
        "trusted_keys = [\"{}\"]\n",
        hex::encode(key.verifying_key().to_bytes())
    ));
    fs::write(&path, text).unwrap();
}

fn source_home(
    publisher: &SigningKey,
    trust_key: bool,
) -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
    let home = tempfile::tempdir().unwrap();
    let data = data_dir(home.path());
    fs::create_dir_all(&data).unwrap();
    fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
    // A source Home starts an app only with dev_mode or a signed release.
    let configured = command(home.path(), &["config", "set", "dev_mode", "true"]);
    assert!(configured.status.success(), "{}", text(&configured));
    if trust_key {
        write_trusted_key(&data, publisher);
    }
    app_worker::install_binary(&data);
    let folder = home.path().join("guest-app");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("capsule.json"), MANIFEST).unwrap();
    fs::write(
        folder.join("app.component.wasm"),
        wat::parse_str(COMPONENT).unwrap(),
    )
    .unwrap();
    let signature = home.path().join("guest-app.sig.json");
    sign_folder(&folder, publisher, &signature);
    (home, data, folder, signature)
}

fn approve(data: &Path, key: &SigningKey) {
    let path = data.join("config.toml");
    let mut text = fs::read_to_string(&path).unwrap();
    text.push_str(&format!(
        "\n[[trusted_publishers]]\ndid = {:?}\nfingerprint = {:?}\napproved_at = 1\n",
        did_of(key),
        elastos_server::publisher_key::fingerprint(&key.verifying_key()),
    ));
    fs::write(&path, text).unwrap();
}

struct Home {
    child: Child,
    url: String,
    log: Arc<Mutex<String>>,
}

impl Drop for Home {
    fn drop(&mut self) {
        let pid = self.child.id() as i32;
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start_home(home: &Path) -> Home {
    let mut child = Command::new(env!("CARGO_BIN_EXE_elastos"))
        .args(["gateway", "--addr", "127.0.0.1:0"])
        .env("HOME", home)
        .env("XDG_DATA_HOME", home.join("data"))
        .env("ELASTOS_CARRIER_NETWORK", "direct")
        .env("ELASTOS_CARRIER_MDNS", "0")
        .env("ELASTOS_QUIET_RUNTIME_NOTICES", "1")
        .env("NO_PROXY", "*")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .unwrap();
    let log = Arc::new(Mutex::new(String::new()));
    for pipe in [
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    ]
    .into_iter()
    .flatten()
    {
        let log = Arc::clone(&log);
        std::thread::spawn(move || {
            for line in BufReader::new(pipe).lines().map_while(Result::ok) {
                let mut slot = log.lock().unwrap();
                slot.push_str(&line);
                slot.push('\n');
            }
        });
    }
    let start = Instant::now();
    loop {
        if child.try_wait().unwrap().is_some() {
            panic!("Home exited\n{}", log.lock().unwrap());
        }
        let text = log.lock().unwrap().clone();
        let coords = data_dir(home).join("gateway-runtime-coords.json");
        // Home takes a free port and says which.
        let url = text
            .lines()
            .find_map(|line| line.trim().strip_prefix("Bind:"));
        if let Some(url) = url.filter(|_| coords.is_file()) {
            let url = url.trim().to_string();
            return Home { child, url, log };
        }
        if start.elapsed() > Duration::from_secs(90) {
            panic!("Home did not bind\n{text}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn post(url: &str, path: &str, body: &str) -> (u16, String) {
    let host = url.trim_start_matches("http://");
    let mut stream = TcpStream::connect(host).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    write!(
        stream,
        "POST {path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    let status = response.split_whitespace().nth(1).unwrap().parse().unwrap();
    let body = response.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
    (status, body)
}

fn spare_asks(url: &str) -> usize {
    let mut n = 0;
    for seed in 1u8..=9 {
        let key = SigningKey::from_bytes(&[seed; 32]);
        let body = serde_json::json!({
            "requester_secret": SECRET,
            "did": did_of(&key),
            "app_name": "spare",
        })
        .to_string();
        let (status, _) = post(url, "/api/home/publisher-trust/request", &body);
        if status != 200 {
            break;
        }
        n += 1;
    }
    n
}

fn stage(home: &Path, folder: &Path, signature: &Path) -> std::process::Output {
    command(
        home,
        &[
            "stage-bundle",
            folder.to_str().unwrap(),
            "--signature",
            signature.to_str().unwrap(),
        ],
    )
}

/// The owner approved this publisher, stored the app and withdrew the approval.
fn store_then_withdraw(home: &Path, folder: &Path, signature: &Path, key: &SigningKey) {
    let data = data_dir(home);
    let before = fs::read(data.join("config.toml")).unwrap();
    approve(&data, key);
    let staged = stage(home, folder, signature);
    assert!(staged.status.success(), "{}", text(&staged));
    fs::write(data.join("config.toml"), before).unwrap();
}

fn revoke(data: &Path, folder: &Path, key: &SigningKey) {
    let notice = elastos_server::bundle_admission::RevocationPayload {
        schema: "elastos.capsule.revocation/v1".into(),
        publisher_did: did_of(key),
        revoked_cid: elastos_server::stage_cmd::bundle_cid(folder).unwrap(),
        sequence: 1,
        revoked_at: 1,
        reason: "Withdrawn".into(),
    };
    let envelope = elastos_server::bundle_admission::sign_revocation(key, &notice).unwrap();
    elastos_server::bundle_admission::record_revocations(data, &[envelope]).unwrap();
}

fn sentence(key: &SigningKey) -> String {
    format!(
        "{ASK}{}). Open Home, compare the key and approve it, then try again.",
        elastos_server::publisher_key::fingerprint(&key.verifying_key())
    )
}

#[test]
fn missing_approval_asks_once_and_says_the_sentence() {
    let publisher = SigningKey::from_bytes(&[21; 32]);
    let (home, _data, folder, signature) = installed_home(&publisher);
    let gateway = start_home(home.path());
    let first = stage(home.path(), &folder, &signature);
    assert!(!first.status.success(), "{}", text(&first));
    assert!(
        text(&first).contains(&sentence(&publisher)),
        "{}",
        text(&first)
    );
    let config = fs::read_to_string(data_dir(home.path()).join("config.toml")).unwrap();
    assert!(!config.contains("trusted_publishers"), "{config}");
    assert!(
        !config.contains(&hex::encode(publisher.verifying_key().to_bytes())),
        "{config}"
    );
    store_then_withdraw(home.path(), &folder, &signature, &publisher);
    let run = command(home.path(), &["run", folder.to_str().unwrap()]);
    assert!(!run.status.success(), "{}", text(&run));
    assert!(text(&run).contains(&sentence(&publisher)), "{}", text(&run));
    let again = stage(home.path(), &folder, &signature);
    assert!(
        text(&again).contains(&sentence(&publisher)),
        "{}",
        text(&again)
    );
    assert_eq!(
        spare_asks(&gateway.url),
        7,
        "a second ask opened another card\n{}",
        gateway.log.lock().unwrap()
    );
}

#[test]
fn after_the_approval_the_same_command_works() {
    let publisher = SigningKey::from_bytes(&[22; 32]);
    let (home, data, folder, signature) = installed_home(&publisher);
    let _gateway = start_home(home.path());
    let refused = stage(home.path(), &folder, &signature);
    assert!(
        text(&refused).contains(&sentence(&publisher)),
        "{}",
        text(&refused)
    );
    approve(&data, &publisher);
    let staged = stage(home.path(), &folder, &signature);
    assert!(staged.status.success(), "{}", text(&staged));
    assert!(!text(&staged).contains(ASK), "{}", text(&staged));
    let run = command(home.path(), &["run", folder.to_str().unwrap()]);
    let told = text(&run);
    assert!(run.status.success(), "{told}");
    assert!(
        told.contains("Component capsule 'guest-app' exited"),
        "{told}"
    );
    assert!(!told.contains(ASK), "{told}");
}

#[test]
fn other_refusals_ask_for_nothing() {
    let publisher = SigningKey::from_bytes(&[23; 32]);
    let (home, data, folder, signature) = installed_home(&publisher);
    write_trusted_key(&data, &publisher);
    let gateway = start_home(home.path());

    let kept = home.path().join("kept.sig.json");
    fs::rename(&signature, &kept).unwrap();
    let unsigned = command(
        home.path(),
        &[
            "stage-bundle",
            folder.to_str().unwrap(),
            "--signature",
            signature.to_str().unwrap(),
        ],
    );
    assert!(!unsigned.status.success(), "{}", text(&unsigned));
    assert!(!text(&unsigned).contains(ASK), "{}", text(&unsigned));
    assert!(
        text(&unsigned).contains("bundle_unsigned") || text(&unsigned).contains("no signature"),
        "{}",
        text(&unsigned)
    );
    let unsigned_run = command(home.path(), &["run", folder.to_str().unwrap()]);
    assert!(!unsigned_run.status.success(), "{}", text(&unsigned_run));
    assert!(
        !text(&unsigned_run).contains(ASK),
        "{}",
        text(&unsigned_run)
    );
    fs::rename(&kept, &signature).unwrap();

    let good = fs::read(&signature).unwrap();
    let mut bad: serde_json::Value = serde_json::from_slice(&good).unwrap();
    let mut sig = bad["signature"].as_str().unwrap().to_owned();
    sig.replace_range(0..2, "00");
    bad["signature"] = serde_json::json!(sig);
    fs::write(&signature, bad.to_string()).unwrap();
    let bad_out = stage(home.path(), &folder, &signature);
    assert!(!bad_out.status.success(), "{}", text(&bad_out));
    assert!(!text(&bad_out).contains(ASK), "{}", text(&bad_out));
    assert!(
        text(&bad_out).contains("bundle_signature_not_accepted"),
        "{}",
        text(&bad_out)
    );
    let bad_run = command(home.path(), &["run", folder.to_str().unwrap()]);
    assert!(!bad_run.status.success(), "{}", text(&bad_run));
    assert!(!text(&bad_run).contains(ASK), "{}", text(&bad_run));
    fs::write(&signature, &good).unwrap();

    fs::write(folder.join("capsule.json"), format!("{MANIFEST}\n")).unwrap();
    let changed = stage(home.path(), &folder, &signature);
    assert!(!changed.status.success(), "{}", text(&changed));
    assert!(!text(&changed).contains(ASK), "{}", text(&changed));
    assert!(
        text(&changed).contains("bundle_signature_names_another_cid"),
        "{}",
        text(&changed)
    );
    let changed_run = command(home.path(), &["run", folder.to_str().unwrap()]);
    assert!(!changed_run.status.success(), "{}", text(&changed_run));
    assert!(!text(&changed_run).contains(ASK), "{}", text(&changed_run));
    fs::write(folder.join("capsule.json"), MANIFEST).unwrap();

    let cid = elastos_server::stage_cmd::bundle_cid(&folder).unwrap();
    let notice = elastos_server::bundle_admission::RevocationPayload {
        schema: "elastos.capsule.revocation/v1".into(),
        publisher_did: did_of(&publisher),
        revoked_cid: cid,
        sequence: 1,
        revoked_at: 1,
        reason: "Withdrawn".into(),
    };
    let envelope = elastos_server::bundle_admission::sign_revocation(&publisher, &notice).unwrap();
    elastos_server::bundle_admission::record_revocations(&data, &[envelope]).unwrap();
    let revoked = stage(home.path(), &folder, &signature);
    assert!(!revoked.status.success(), "{}", text(&revoked));
    assert!(!text(&revoked).contains(ASK), "{}", text(&revoked));
    assert!(
        text(&revoked).contains("bundle_revoked"),
        "{}",
        text(&revoked)
    );
    let revoked_run = command(home.path(), &["run", folder.to_str().unwrap()]);
    assert!(!revoked_run.status.success(), "{}", text(&revoked_run));
    assert!(!text(&revoked_run).contains(ASK), "{}", text(&revoked_run));

    assert_eq!(
        spare_asks(&gateway.url),
        8,
        "a refusal asked Home\n{}",
        gateway.log.lock().unwrap()
    );
}

#[test]
fn home_not_running_says_start_home_first() {
    let publisher = SigningKey::from_bytes(&[24; 32]);
    let (home, _data, folder, signature) = installed_home(&publisher);
    let staged = stage(home.path(), &folder, &signature);
    assert!(!staged.status.success(), "{}", text(&staged));
    assert!(text(&staged).contains(START), "{}", text(&staged));
    assert!(
        !text(&staged).contains("Open Home, compare the key"),
        "{}",
        text(&staged)
    );
    store_then_withdraw(home.path(), &folder, &signature, &publisher);
    let run = command(home.path(), &["run", folder.to_str().unwrap()]);
    assert!(!run.status.success(), "{}", text(&run));
    assert!(text(&run).contains(START), "{}", text(&run));
}

#[test]
fn a_full_home_says_it_could_not_take_the_request() {
    let publisher = SigningKey::from_bytes(&[25; 32]);
    let (home, _data, folder, signature) = installed_home(&publisher);
    let gateway = start_home(home.path());
    assert_eq!(
        spare_asks(&gateway.url),
        8,
        "{}",
        gateway.log.lock().unwrap()
    );
    let staged = stage(home.path(), &folder, &signature);
    assert!(!staged.status.success(), "{}", text(&staged));
    assert!(
        text(&staged).contains("Home could not take this publisher request."),
        "{}",
        text(&staged)
    );
    assert!(!text(&staged).contains(ASK), "{}", text(&staged));
}

#[test]
fn a_trusted_key_without_a_release_asks_nothing() {
    let publisher = SigningKey::from_bytes(&[26; 32]);
    let (home, _data, folder, signature) = source_home(&publisher, true);
    let staged = stage(home.path(), &folder, &signature);
    assert!(staged.status.success(), "{}", text(&staged));
    assert!(!text(&staged).contains(ASK), "{}", text(&staged));
    assert!(!text(&staged).contains(START), "{}", text(&staged));
    let run = command(home.path(), &["run", folder.to_str().unwrap()]);
    let told = text(&run);
    assert!(run.status.success(), "{told}");
    assert!(
        told.contains("Component capsule 'guest-app' exited"),
        "{told}"
    );
    assert!(!told.contains(ASK), "{told}");
    assert!(!told.contains(START), "{told}");
}

#[test]
fn a_later_refusal_keeps_its_own_sentence() {
    let publisher = SigningKey::from_bytes(&[27; 32]);
    let (home, data, folder, signature) = installed_home(&publisher);
    write_trusted_key(&data, &publisher);
    let mut manifest: serde_json::Value = serde_json::from_str(MANIFEST).unwrap();
    let keys = manifest.as_object_mut().unwrap();
    keys.remove("bus_contract");
    keys.remove("wit_world_sha256");
    manifest["name"] = serde_json::json!("guest app");
    manifest["wit_interfaces"] = serde_json::json!({
        "elastos:core@0.1": elastos_common::wit_interface_sha256("elastos:core@0.1").unwrap()
    });
    fs::write(folder.join("capsule.json"), manifest.to_string()).unwrap();
    sign_folder(&folder, &publisher, &signature);
    let gateway = start_home(home.path());
    let staged = stage(home.path(), &folder, &signature);
    assert!(!staged.status.success(), "{}", text(&staged));
    assert!(
        text(&staged).contains("bundle_manifest_invalid"),
        "{}",
        text(&staged)
    );
    assert!(!text(&staged).contains(ASK), "{}", text(&staged));
    assert!(!text(&staged).contains(START), "{}", text(&staged));
    assert_eq!(
        spare_asks(&gateway.url),
        8,
        "a later refusal asked Home\n{}",
        gateway.log.lock().unwrap()
    );
}

#[test]
fn an_unpinned_requirement_asks_nothing() {
    let publisher = SigningKey::from_bytes(&[30; 32]);
    let (home, _data, folder, signature) = source_home(&publisher, true);
    let mut manifest: serde_json::Value = serde_json::from_str(MANIFEST).unwrap();
    manifest["requires"] = serde_json::json!([{"name": "dep", "kind": "capsule"}]);
    fs::write(folder.join("capsule.json"), manifest.to_string()).unwrap();
    sign_folder(&folder, &publisher, &signature);
    let gateway = start_home(home.path());
    let staged = stage(home.path(), &folder, &signature);
    assert!(!staged.status.success(), "{}", text(&staged));
    assert!(
        text(&staged).contains("bundle_requirement_unpinned"),
        "{}",
        text(&staged)
    );
    assert!(!text(&staged).contains(ASK), "{}", text(&staged));
    assert!(!text(&staged).contains(START), "{}", text(&staged));
    assert_eq!(
        spare_asks(&gateway.url),
        8,
        "an unpinned requirement asked Home\n{}",
        gateway.log.lock().unwrap()
    );
}

#[test]
fn a_trusted_key_on_an_installed_home_still_asks() {
    let publisher = SigningKey::from_bytes(&[28; 32]);
    let (home, data, folder, signature) = installed_home(&publisher);
    write_trusted_key(&data, &publisher);
    let gateway = start_home(home.path());
    let staged = stage(home.path(), &folder, &signature);
    assert!(!staged.status.success(), "{}", text(&staged));
    assert!(
        text(&staged).contains(&sentence(&publisher)),
        "{}",
        text(&staged)
    );
    store_then_withdraw(home.path(), &folder, &signature, &publisher);
    let run = command(home.path(), &["run", folder.to_str().unwrap()]);
    assert!(!run.status.success(), "{}", text(&run));
    assert!(text(&run).contains(&sentence(&publisher)), "{}", text(&run));
    assert_eq!(
        spare_asks(&gateway.url),
        7,
        "a second ask opened another card\n{}",
        gateway.log.lock().unwrap()
    );
}

#[test]
fn an_empty_trust_set_asks_for_approval() {
    let publisher = SigningKey::from_bytes(&[29; 32]);
    let (home, _data, folder, signature) = source_home(&publisher, false);
    let gateway = start_home(home.path());
    let staged = stage(home.path(), &folder, &signature);
    assert!(!staged.status.success(), "{}", text(&staged));
    assert!(
        text(&staged).contains(&sentence(&publisher)),
        "{}",
        text(&staged)
    );
    assert_eq!(
        spare_asks(&gateway.url),
        7,
        "{}",
        gateway.log.lock().unwrap()
    );
}

/// A person who follows the sentence and types the same command again gets
/// the app. So a start asks Home only about an app that is stored.
#[test]
fn after_the_approval_the_same_run_works() {
    let publisher = SigningKey::from_bytes(&[31; 32]);
    let (home, data, folder, signature) = installed_home(&publisher);
    let _gateway = start_home(home.path());
    let run = || command(home.path(), &["run", folder.to_str().unwrap()]);
    let not_stored = run();
    assert!(!not_stored.status.success(), "{}", text(&not_stored));
    assert!(
        text(&not_stored).contains("elastos stage-bundle <folder>"),
        "{}",
        text(&not_stored)
    );
    assert!(!text(&not_stored).contains(ASK), "{}", text(&not_stored));

    store_then_withdraw(home.path(), &folder, &signature, &publisher);
    let refused = run();
    assert!(!refused.status.success(), "{}", text(&refused));
    assert!(
        text(&refused).contains(&sentence(&publisher)),
        "{}",
        text(&refused)
    );
    approve(&data, &publisher);
    let works = run();
    assert!(works.status.success(), "{}", text(&works));
    assert!(!text(&works).contains(ASK), "{}", text(&works));
}

/// Nobody approved this publisher, and an approval would not help these apps.
#[test]
fn an_app_with_another_fault_asks_nothing() {
    let publisher = SigningKey::from_bytes(&[32; 32]);
    let (home, data, folder, signature) = installed_home(&publisher);
    store_then_withdraw(home.path(), &folder, &signature, &publisher);
    let gateway = start_home(home.path());
    let asks_nothing = |what: &str, output: std::process::Output| {
        assert!(!output.status.success(), "{what}: {}", text(&output));
        for said in [ASK, START, "Home could not take"] {
            assert!(!text(&output).contains(said), "{what}: {}", text(&output));
        }
    };

    let mut bad_name: serde_json::Value = serde_json::from_str(MANIFEST).unwrap();
    let keys = bad_name.as_object_mut().unwrap();
    keys.remove("bus_contract");
    keys.remove("wit_world_sha256");
    bad_name["name"] = serde_json::json!("guest app");
    bad_name["wit_interfaces"] = serde_json::json!({
        "elastos:core@0.1": elastos_common::wit_interface_sha256("elastos:core@0.1").unwrap()
    });
    let mut unpinned: serde_json::Value = serde_json::from_str(MANIFEST).unwrap();
    unpinned["requires"] = serde_json::json!([{"name": "dep", "kind": "capsule"}]);
    for (what, manifest) in [("name", bad_name), ("requirement", unpinned)] {
        fs::write(folder.join("capsule.json"), manifest.to_string()).unwrap();
        sign_folder(&folder, &publisher, &signature);
        asks_nothing(what, stage(home.path(), &folder, &signature));
    }
    fs::write(folder.join("capsule.json"), MANIFEST).unwrap();

    fs::create_dir(folder.join("modules")).unwrap();
    fs::write(folder.join("modules/extra.wasm"), b"changed").unwrap();
    sign_folder(&folder, &publisher, &signature);
    asks_nothing("part", stage(home.path(), &folder, &signature));
    fs::remove_dir_all(folder.join("modules")).unwrap();

    sign_folder(&folder, &publisher, &signature);
    revoke(&data, &folder, &publisher);
    asks_nothing("revoked", stage(home.path(), &folder, &signature));
    let run = command(home.path(), &["run", folder.to_str().unwrap()]);
    asks_nothing("revoked run", run);

    assert_eq!(
        spare_asks(&gateway.url),
        8,
        "another fault asked Home\n{}",
        gateway.log.lock().unwrap()
    );
}

/// The store would refuse these files also from an approved publisher.
#[test]
fn files_the_store_would_refuse_ask_nothing() {
    let (first, second) = (
        SigningKey::from_bytes(&[34; 32]),
        SigningKey::from_bytes(&[35; 32]),
    );
    let (home, data, folder, signature) = installed_home(&first);
    store_then_withdraw(home.path(), &folder, &signature, &first);
    let gateway = start_home(home.path());
    sign_folder(&folder, &second, &signature);
    // The store's answer once the second publisher is approved is `code`.
    let asks_nothing = |code: &str| {
        let before = fs::read(data.join("config.toml")).unwrap();
        approve(&data, &second);
        let approved = stage(home.path(), &folder, &signature);
        fs::write(data.join("config.toml"), before).unwrap();
        assert!(!approved.status.success(), "{}", text(&approved));
        assert!(text(&approved).contains(code), "{}", text(&approved));
        let refused = stage(home.path(), &folder, &signature);
        assert!(!refused.status.success(), "{code}: {}", text(&refused));
        for said in [ASK, START, "Home could not take"] {
            assert!(!text(&refused).contains(said), "{code}: {}", text(&refused));
        }
    };

    let cid = elastos_server::stage_cmd::bundle_cid(&folder).unwrap();
    let auth = data.join("ElastOS/System/Auth");
    fs::create_dir_all(&auth).unwrap();
    let list = auth.join("installed-apps.json");
    let app = serde_json::json!({"publisher_did": did_of(&first), "app_name": "guest-app",
        "active_cid": cid, "active_version": "0.1.0", "approved_asks": [], "previous_cid": null,
        "pending_update": null, "updated_at": 1});
    let installed = serde_json::json!({"schema": "elastos.apps.installed-ledger/v1",
        "apps": [app], "pins": {(&cid): []}});
    fs::write(&list, installed.to_string()).unwrap();
    asks_nothing("bundle_installed_from_another_publisher");
    fs::remove_file(&list).unwrap();

    let slot = data.join("capsules/by-cid").join(&cid);
    fs::write(slot.join("extra.txt"), b"changed").unwrap();
    asks_nothing("bundle_slot_differs");
    fs::remove_file(slot.join("extra.txt")).unwrap();

    assert_eq!(
        spare_asks(&gateway.url),
        8,
        "files the store would refuse asked Home\n{}",
        gateway.log.lock().unwrap()
    );
}

#[test]
fn a_locked_home_says_to_unlock_it() {
    let publisher = SigningKey::from_bytes(&[33; 32]);
    let (home, data, folder, signature) = installed_home(&publisher);
    let _gateway = start_home(home.path());
    // A wrapped key that nobody opened: this Home has a passphrase.
    let auth = data.join("ElastOS/System/Auth");
    fs::create_dir_all(&auth).unwrap();
    fs::write(auth.join("recovery-archive.key.enc"), b"{}").unwrap();
    let staged = stage(home.path(), &folder, &signature);
    assert!(!staged.status.success(), "{}", text(&staged));
    assert!(
        text(&staged).contains("Home is locked. Open Home and type your passphrase"),
        "{}",
        text(&staged)
    );
    assert!(!text(&staged).contains(ASK), "{}", text(&staged));
}

/// The bundle of a service of this maker. Its program never runs.
fn service(folder: &Path, maker_did: &str) -> PathBuf {
    use elastos_server::outside_services::{full_name, rights};
    let here = elastos_server::setup::detect_platform();
    let program: &[u8] = match here.as_str() {
        "darwin-arm64" => b"\xcf\xfa\xed\xfe\x0c\0\0\x01\0\0\0\0\x02",
        "darwin-amd64" => b"\xcf\xfa\xed\xfe\x07\0\0\x01\0\0\0\0\x02",
        "linux-arm64" => b"\x7fELF\x02\x01\0\0\0\0\0\0\0\0\0\0\x02\0\xb7\0",
        _ => b"\x7fELF\x02\x01\0\0\0\0\0\0\0\0\0\0\x02\0\x3e\0",
    };
    let entrypoint = format!("programs/{here}/weather");
    let resource = format!("localhost://{}/*", full_name(maker_did, "weather").unwrap());
    let manifest = serde_json::json!({
        "schema": "elastos.capsule/v1", "name": "weather", "version": "0.1.0",
        "role": "provider", "type": "native-provider", "execution": "native-provider",
        "runtime_abi": "elastos.provider-stdio/v1", "entrypoint": entrypoint, "provides": resource,
        "authority": {"reason": "Your apps can ask for the weather.", "capabilities": [
            {"resource": resource, "actions": ["read"], "operations": ["forecast"]}
        ], "audit_events": ["weather.asked"], "rights": rights(false)}
    });
    fs::create_dir_all(folder.join(&entrypoint).parent().unwrap()).unwrap();
    let mut program = program.to_vec();
    program.resize(64, 0);
    fs::write(folder.join(&entrypoint), program).unwrap();
    fs::write(folder.join("capsule.json"), manifest.to_string()).unwrap();
    folder.to_path_buf()
}

/// Home hears of a withdrawal where a service's maker answers. A terminal stores
/// a service only when Home knows that place, or when the maker is this Home's
/// own publisher, whose withdrawal counts here at once.
#[test]
fn a_terminal_stores_a_service_only_when_its_withdrawal_can_arrive() {
    let maker = SigningKey::from_bytes(&[41; 32]);
    let home = tempfile::tempdir().unwrap();
    let data = data_dir(home.path());
    fs::create_dir_all(&data).unwrap();
    fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(data.join("config.toml"), "").unwrap();
    approve(&data, &maker);
    let folder = service(&home.path().join("theirs"), &did_of(&maker));
    let signature = home.path().join("theirs.sig.json");
    sign_folder(&folder, &maker, &signature);
    let refused = stage(home.path(), &folder, &signature);
    let told = text(&refused);
    assert!(!refused.status.success(), "{told}");
    assert!(
        told.contains("Install this service from Marketplace."),
        "{told}"
    );
    assert!(!data.join("capsules").exists(), "{told}");

    let source = serde_json::json!({"sources": [{
        "name": "maker", "publisher_dids": [did_of(&maker)], "connect_ticket": "their-ticket"}]});
    fs::write(data.join("sources.json"), source.to_string()).unwrap();
    let asks = "Home asks you in Inbox if you want to use it.";
    let stored = stage(home.path(), &folder, &signature);
    assert!(stored.status.success(), "{}", text(&stored));
    assert!(text(&stored).contains(asks), "{}", text(&stored));
    let kept = data.join("ElastOS/System/Auth/other-services.json");
    let kept = fs::read_to_string(kept).unwrap();
    assert!(kept.contains("their-ticket"), "{kept}");

    let key = elastos_server::publisher_key::open_publisher_key(&data).unwrap();
    approve(&data, key.signing_key());
    let own = service(&home.path().join("own"), key.did());
    let signature = home.path().join("own.sig.json");
    let (folder, out) = (own.to_str().unwrap(), signature.to_str().unwrap());
    let signed = command(home.path(), &["sign-bundle", folder, "--out", out]);
    assert!(signed.status.success(), "{}", text(&signed));
    let stored = stage(home.path(), &own, &signature);
    assert!(stored.status.success(), "{}", text(&stored));
    assert!(text(&stored).contains(asks), "{}", text(&stored));
    let withdrawn = "Its publisher withdrew it, so it does not run.";
    let list = || text(&command(home.path(), &["service", "list"]));
    assert!(!list().contains(withdrawn), "{}", list());
    let cid = elastos_server::stage_cmd::bundle_cid(&own).unwrap();
    let revoke = [
        "catalog",
        "revoke",
        &cid,
        "--unlisted",
        "--reason",
        "A fault",
    ];
    let revoked = command(home.path(), &revoke);
    assert!(revoked.status.success(), "{}", text(&revoked));
    assert_eq!(list().matches(withdrawn).count(), 1, "{}", list());
}
