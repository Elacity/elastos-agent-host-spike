//! CLI rows for the Component commands printed in the authoring guide.
//! Each command gets its own Home; the signed row stages before it runs.

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output};

use ed25519_dalek::{Signer, SigningKey};
use sha2::{Digest, Sha256};

const MANIFEST: &str = r#"{"schema":"elastos.capsule/v1","name":"cli-component","version":"0.1.0","role":"app","type":"wasm","runtime_abi":"elastos.component/v1","bus_contract":"elastos:bus@v1","wit_world_sha256":"7a026e0a641c8c04214576dc85a677e0b52c9f02866d231119f9a3ba609d49e2","execution":"component","projections":["cli"],"entrypoint":"my-app.component.wasm"}"#;

fn command(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_elastos"))
        .args(args)
        .env("HOME", home)
        .env("XDG_DATA_HOME", home.join("data"))
        .output()
        .unwrap()
}

fn text(output: &Output) -> String {
    format!(
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn assert_isolated_home(home: &Path) {
    let show = command(home, &["config", "show"]);
    assert!(show.status.success(), "{}", text(&show));
    assert!(
        text(&show).contains(home.to_str().unwrap()),
        "CLI did not select the isolated test Home: {}",
        text(&show)
    );
}

fn folder(home: &Path, manifest: &str) -> std::path::PathBuf {
    let folder = home.join("my-app");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("capsule.json"), manifest).unwrap();
    fs::write(
        folder.join("my-app.component.wasm"),
        wat::parse_str(
            r#"(component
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
              (export "elastos:bus/lifecycle@1.0.0" (instance $lifecycle)))"#,
        )
        .unwrap(),
    )
    .unwrap();
    folder
}

#[test]
fn documented_stage_then_run_and_explicit_development_commands() {
    // Read at run time: Rust sources outside lab/ must not embed notes (scripts/ci-installed-app-paths-test.py).
    let guide = fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../docs/CAPSULE_AUTHORING.md"),
    )
    .unwrap();
    assert!(guide.contains("mkdir my-app-bundle"));
    assert!(guide.contains("cp my-app/capsule.json my-app/my-app.component.wasm my-app-bundle/"));
    assert!(guide.contains("elastos config set dev_mode false"));
    assert!(guide.contains("elastos stage-bundle my-app-bundle\n"));
    assert!(guide.contains("elastos stage-bundle my-app-bundle --signature my-app-bundle.sig.json"));
    assert!(guide.contains("elastos run my-app-bundle"));
    assert!(guide.contains("elastos config set dev_mode true"));
    assert!(guide.contains("elastos run --dev-unsigned-component my-app"));

    let signed_home = tempfile::tempdir().unwrap();
    assert_isolated_home(signed_home.path());
    let signed_folder = folder(signed_home.path(), MANIFEST);
    fs::create_dir(signed_folder.join("target")).unwrap();
    fs::write(signed_folder.join("target/build-output"), b"build output").unwrap();
    let bundle_folder = signed_home.path().join("my-app-bundle");
    let packaged = Command::new("mkdir")
        .arg("my-app-bundle")
        .current_dir(signed_home.path())
        .output()
        .unwrap();
    assert!(packaged.status.success(), "{}", text(&packaged));
    let packaged = Command::new("cp")
        .args([
            "my-app/capsule.json",
            "my-app/my-app.component.wasm",
            "my-app-bundle/",
        ])
        .current_dir(signed_home.path())
        .output()
        .unwrap();
    assert!(packaged.status.success(), "{}", text(&packaged));
    let key = SigningKey::from_bytes(&[91; 32]);
    let configured = command(signed_home.path(), &["config", "set", "dev_mode", "false"]);
    assert!(configured.status.success(), "{}", text(&configured));
    let configured = String::from_utf8(configured.stdout).unwrap();
    let config_path = configured.trim().strip_prefix("Set dev_mode in ").unwrap();
    let key_hex = hex::encode(key.verifying_key().to_bytes());
    fs::OpenOptions::new()
        .append(true)
        .open(config_path)
        .unwrap()
        .write_all(format!("trusted_keys = [\"{key_hex}\"]\n").as_bytes())
        .unwrap();

    let path = bundle_folder.to_str().unwrap();
    let missing = command(signed_home.path(), &["run", path]);
    assert!(!missing.status.success(), "{}", text(&missing));
    assert!(
        text(&missing).contains("bundle_missing"),
        "{}",
        text(&missing)
    );
    assert!(
        text(&missing).contains("elastos stage-bundle <folder> --signature <file>"),
        "{}",
        text(&missing)
    );

    let cid_output = command(signed_home.path(), &["stage-bundle", path]);
    assert!(cid_output.status.success(), "{}", text(&cid_output));
    let cid: serde_json::Value = serde_json::from_slice(&cid_output.stdout).unwrap();
    let cid = cid["cid"].as_str().unwrap();
    let mut digest = Sha256::new();
    digest.update(b"elastos.capsule.bundle.v1\0");
    digest.update(cid.as_bytes());
    let signature = hex::encode(key.sign(&digest.finalize()).to_bytes());
    let did_bytes = [vec![0xed, 0x01], key.verifying_key().to_bytes().to_vec()].concat();
    let signature_file = signed_home.path().join("my-app-bundle.sig.json");
    fs::write(
        &signature_file,
        serde_json::to_vec(&serde_json::json!({
            "schema": "elastos.capsule.bundle-signature/v1",
            "cid": cid,
            "signer_did": format!("did:key:z{}", bs58::encode(did_bytes).into_string()),
            "signature": signature,
        }))
        .unwrap(),
    )
    .unwrap();
    let staged = command(
        signed_home.path(),
        &[
            "stage-bundle",
            path,
            "--signature",
            signature_file.to_str().unwrap(),
        ],
    );
    assert!(staged.status.success(), "{}", text(&staged));
    let run = command(signed_home.path(), &["run", path]);
    assert!(run.status.success(), "{}", text(&run));
    assert!(text(&run).contains("Component capsule 'cli-component' exited"));

    let dev_home = tempfile::tempdir().unwrap();
    assert_isolated_home(dev_home.path());
    let dev_folder = folder(dev_home.path(), MANIFEST);
    let configured = command(dev_home.path(), &["config", "set", "dev_mode", "true"]);
    assert!(configured.status.success(), "{}", text(&configured));
    let dev_run = [
        "run",
        "--dev-unsigned-component",
        dev_folder.to_str().unwrap(),
    ];
    // Without a live operator Runtime the run is refused before anything starts.
    let refused = command(dev_home.path(), &dev_run);
    assert!(!refused.status.success(), "{}", text(&refused));
    assert!(
        text(&refused).contains("This command requires a running runtime."),
        "{}",
        text(&refused)
    );
    assert!(
        !text(&refused).contains("Development Component capsule"),
        "{}",
        text(&refused)
    );

    // With live operator coordinates for this Home, the same run starts.
    let configured = String::from_utf8(configured.stdout).unwrap();
    let config_path = configured.trim().strip_prefix("Set dev_mode in ").unwrap();
    let data_dir = Path::new(config_path).parent().unwrap();
    live_operator_coords(data_dir);
    let run = command(dev_home.path(), &dev_run);
    assert!(run.status.success(), "{}", text(&run));
    assert!(text(&run).contains("Development Component capsule 'cli-component' exited"));
}

/// Operator coordinates the CLI accepts as live: a loopback health answer and
/// this test's own pid, as home_storage_default's Component row writes them.
/// Since v2.0.2 a blank attach secret never proves a Runtime, so the file
/// names one and the stand-in answers the attach call with 200 as well.
fn live_operator_coords(data_dir: &Path) {
    use std::io::Read;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let api_url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut request = [0u8; 4096];
            let _ = stream.read(&mut request);
            let ok = b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}";
            let _ = stream.write_all(ok);
        }
    });
    let coords = serde_json::json!({"api_url": api_url, "attach_secret": "component-run-row",
        "pid": std::process::id(), "runtime_kind": "operator"});
    fs::write(data_dir.join("runtime-coords.json"), coords.to_string()).unwrap();
}

#[test]
fn pinned_component_cli_refuses_unstaged_folder() {
    let home = tempfile::tempdir().unwrap();
    assert_isolated_home(home.path());
    let mut manifest: serde_json::Value = serde_json::from_str(MANIFEST).unwrap();
    manifest["requires"] = serde_json::json!([{
        "name": "viewer", "kind": "capsule",
        "cid": "bafybeicesjf2ejdmnav65ijpbr3qq2blx4ldp6c5tdtczmv5bwim3ndbsy"
    }]);
    let folder = folder(home.path(), &manifest.to_string());
    let result = command(home.path(), &["run", folder.to_str().unwrap()]);
    assert!(!result.status.success(), "{}", text(&result));
    assert!(
        text(&result).contains("bundle_missing"),
        "{}",
        text(&result)
    );
    assert!(text(&result).contains("stage-bundle"), "{}", text(&result));
}

/// A Home that trusts `key`, and the data directory that Home's CLI uses.
#[cfg(unix)]
fn trusted_home(key: &SigningKey) -> (tempfile::TempDir, std::path::PathBuf) {
    let home = tempfile::tempdir().unwrap();
    let data_dir = trust_key(home.path(), &key.verifying_key().to_bytes());
    (home, data_dir)
}

/// Make `home` trust `key` and return the data directory its CLI uses.
#[cfg(unix)]
fn trust_key(home: &Path, key: &[u8; 32]) -> std::path::PathBuf {
    assert_isolated_home(home);
    let configured = command(home, &["config", "set", "dev_mode", "false"]);
    assert!(configured.status.success(), "{}", text(&configured));
    let configured = String::from_utf8(configured.stdout).unwrap();
    let config_path = configured
        .trim()
        .strip_prefix("Set dev_mode in ")
        .unwrap()
        .to_owned();
    let key_hex = hex::encode(key);
    fs::OpenOptions::new()
        .append(true)
        .open(&config_path)
        .unwrap()
        .write_all(format!("trusted_keys = [\"{key_hex}\"]\n").as_bytes())
        .unwrap();
    Path::new(&config_path).parent().unwrap().to_path_buf()
}

/// WIRE-U17: `sign-bundle` gives a component bundle a signed
/// `elastos.module.v1` `record.json` before it signs the CID. The record
/// verifies for the publisher key, and a Home that trusts that key stages and
/// runs the bundle. A second `sign-bundle` keeps the record and the CID.
#[cfg(unix)]
#[test]
fn sign_bundle_writes_a_module_record_the_home_admits() {
    use ed25519_dalek::{Signature, VerifyingKey};

    let home = tempfile::tempdir().unwrap();
    let home = home.path();
    let bundle = folder(home, MANIFEST);
    let sign = |out: &Path| -> serde_json::Value {
        let (source, out) = (bundle.to_str().unwrap(), out.to_str().unwrap());
        let signed = command(home, &["sign-bundle", source, "--out", out]);
        assert!(signed.status.success(), "{}", text(&signed));
        serde_json::from_slice(&signed.stdout).unwrap()
    };
    let signature = home.join("my-app.sig.json");
    let signed = sign(&signature);
    let record = bundle.join("record.json");
    assert!(record.is_file(), "sign-bundle wrote no record.json");
    let did = signed["signer_did"].as_str().unwrap();
    let written = fs::read_to_string(&record).unwrap();
    let fields: serde_json::Value = serde_json::from_str(&written).unwrap();
    let module = fs::read(bundle.join("my-app.component.wasm")).unwrap();
    let module_sha256 = hex::encode(Sha256::digest(&module));
    assert_eq!(fields["schema"], "elastos.module.v1");
    assert_eq!(fields["name"], "cli-component");
    assert_eq!(fields["creator_did"], did);
    assert_eq!(fields["module_sha256"], module_sha256);
    assert_eq!(fields["dependencies"], serde_json::json!([]));
    // The signed payload is the record without its last field, `signature`.
    let (payload, _) = written.rsplit_once(",\"signature\":").unwrap();
    let mut digest = Sha256::new();
    digest.update(b"elastos.module.v1\0");
    digest.update(format!("{payload}}}").as_bytes());
    let multibase = did.strip_prefix("did:key:z").unwrap();
    let did_bytes = bs58::decode(multibase).into_vec().unwrap();
    let key: [u8; 32] = did_bytes[2..].try_into().unwrap();
    let signature_hex = fields["signature"].as_str().unwrap();
    let signature_bytes = hex::decode(signature_hex).unwrap();
    let record_signature = Signature::from_slice(&signature_bytes).unwrap();
    let verifying = VerifyingKey::from_bytes(&key).unwrap();
    let checked = verifying.verify_strict(&digest.finalize(), &record_signature);
    assert!(checked.is_ok(), "the record signature does not verify");
    trust_key(home, &key);
    let staged = command(
        home,
        &[
            "stage-bundle",
            bundle.to_str().unwrap(),
            "--signature",
            signature.to_str().unwrap(),
        ],
    );
    assert!(staged.status.success(), "{}", text(&staged));
    let staged: serde_json::Value = serde_json::from_slice(&staged.stdout).unwrap();
    let cid = signed["cid"].as_str().unwrap();
    assert_eq!(staged["cid"].as_str(), Some(cid));
    assert_ran(home, cid, "cli-component");
    let again = sign(&home.join("again.sig.json"));
    assert_eq!(again["cid"].as_str(), Some(cid));

    // The same app with that record inside it: no second record, and the Home
    // still stages and runs it. Home takes the inside record out before it
    // hashes the module, so what is left must be the module it was made for.
    let mut inside = module.clone();
    let name = b"elastos.module.v1";
    let uleb = |mut value: usize| {
        let mut bytes = Vec::new();
        while value >= 0x80 {
            bytes.push(value as u8 | 0x80);
            value >>= 7;
        }
        bytes.push(value as u8);
        bytes
    };
    let section = [&uleb(name.len())[..], name, written.as_bytes()].concat();
    inside.push(0);
    inside.extend(uleb(section.len()));
    inside.extend(section);
    let checked = elastos_module_record::verify_signed_wasm(&inside, &[], &[did]);
    assert!(checked.is_ok(), "{checked:?}");
    fs::write(bundle.join("my-app.component.wasm"), &inside).unwrap();
    fs::remove_file(&record).unwrap();
    let signature = home.join("inside.sig.json");
    let (source, out) = (bundle.to_str().unwrap(), signature.to_str().unwrap());
    let signed = command(home, &["sign-bundle", source, "--out", out]);
    assert!(signed.status.success(), "{}", text(&signed));
    assert!(!record.exists(), "sign-bundle wrote a second record");
    assert!(
        text(&signed).contains("already carries its signed record inside"),
        "{}",
        text(&signed)
    );
    let staged = command(home, &["stage-bundle", source, "--signature", out]);
    assert!(staged.status.success(), "{}", text(&staged));
    let staged: serde_json::Value = serde_json::from_slice(&staged.stdout).unwrap();
    assert_ran(home, staged["cid"].as_str().unwrap(), "cli-component");
}

#[cfg(unix)]
fn manifest_named(name: &str, requires: Option<serde_json::Value>) -> String {
    let mut json: serde_json::Value = serde_json::from_str(MANIFEST).unwrap();
    json["name"] = serde_json::json!(name);
    if let Some(requires) = requires {
        json["requires"] = requires;
    }
    json.to_string()
}

/// `folder` always writes `my-app`. A second bundle takes another directory.
#[cfg(unix)]
fn bundle_named(home: &Path, dir: &str, manifest: &str) -> std::path::PathBuf {
    let made = folder(home, manifest);
    let dest = home.join(dir);
    if made != dest {
        fs::rename(&made, &dest).unwrap();
    }
    dest
}

#[cfg(unix)]
fn try_stage_signed(home: &Path, folder: &Path, key: &SigningKey) -> (String, Output) {
    let named = command(home, &["stage-bundle", folder.to_str().unwrap()]);
    assert!(named.status.success(), "{}", text(&named));
    let named: serde_json::Value = serde_json::from_slice(&named.stdout).unwrap();
    let cid = named["cid"].as_str().unwrap().to_owned();
    let mut digest = Sha256::new();
    digest.update(b"elastos.capsule.bundle.v1\0");
    digest.update(cid.as_bytes());
    let signature = hex::encode(key.sign(&digest.finalize()).to_bytes());
    let did_bytes = [vec![0xed, 0x01], key.verifying_key().to_bytes().to_vec()].concat();
    let signature_file = home.join(format!("{cid}.sig.json"));
    fs::write(
        &signature_file,
        serde_json::to_vec(&serde_json::json!({
            "schema": "elastos.capsule.bundle-signature/v1",
            "cid": cid,
            "signer_did": format!("did:key:z{}", bs58::encode(&did_bytes).into_string()),
            "signature": signature,
        }))
        .unwrap(),
    )
    .unwrap();
    let staged = command(
        home,
        &[
            "stage-bundle",
            folder.to_str().unwrap(),
            "--signature",
            signature_file.to_str().unwrap(),
        ],
    );
    (cid, staged)
}

#[cfg(unix)]
fn stage_signed(home: &Path, folder: &Path, key: &SigningKey) -> serde_json::Value {
    let (cid, staged) = try_stage_signed(home, folder, key);
    assert!(staged.status.success(), "{}", text(&staged));
    let receipt: serde_json::Value = serde_json::from_slice(&staged.stdout)
        .unwrap_or_else(|error| panic!("{error}: {}", text(&staged)));
    assert_eq!(receipt["cid"].as_str(), Some(cid.as_str()));
    let stderr = String::from_utf8_lossy(&staged.stderr);
    let named = receipt["empty_folders"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if named.is_empty() {
        assert!(
            !stderr.contains("Empty folders are not part"),
            "{}",
            text(&staged)
        );
    } else {
        assert!(
            stderr.contains("Empty folders are not part of a bundle's name or its stored bytes"),
            "{}",
            text(&staged)
        );
        for name in named {
            assert!(stderr.contains(name.as_str().unwrap()), "{}", text(&staged));
        }
    }
    receipt
}

#[cfg(unix)]
fn slot_entrypoint(data_dir: &Path, cid: &str) -> std::path::PathBuf {
    data_dir
        .join("capsules")
        .join("by-cid")
        .join(cid)
        .join("my-app.component.wasm")
}

/// Staging wrote the file read-only. The write bit comes back without the
/// readonly helper clippy refuses.
#[cfg(unix)]
fn flip_last_byte(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = fs::metadata(path).unwrap().permissions();
    permissions.set_mode(permissions.mode() | 0o200);
    fs::set_permissions(path, permissions).unwrap();
    let mut bytes = fs::read(path).unwrap();
    let last = bytes.last_mut().expect("the entrypoint has a byte");
    *last ^= 0xff;
    fs::write(path, &bytes).unwrap();
}

#[cfg(unix)]
fn assert_ran(home: &Path, cid: &str, name: &str) {
    let ran = command(home, &["run", "--bundle", cid]);
    assert!(ran.status.success(), "{}", text(&ran));
    let body = String::from_utf8_lossy(&ran.stdout);
    assert!(body.contains(name), "{}", text(&ran));
    assert!(
        body.contains("\"ended\":\"ok\"") || body.contains("\"ended\": \"ok\""),
        "{}",
        text(&ran)
    );
}

/// The installed `run --bundle` is a second process. It accepts the slot it
/// staged, then refuses that same slot after one byte of the root changes.
#[cfg(unix)]
#[test]
fn installed_start_refuses_a_root_changed_between_stage_and_launch() {
    let key = SigningKey::from_bytes(&[91; 32]);
    let (home, data_dir) = trusted_home(&key);
    let source = bundle_named(
        home.path(),
        "my-app",
        &manifest_named("cli-component", None),
    );
    fs::create_dir(source.join("spare")).unwrap();
    let staged = stage_signed(home.path(), &source, &key);
    assert_eq!(staged["empty_folders"], serde_json::json!(["spare"]));
    let cid = staged["cid"].as_str().unwrap();
    assert_ran(home.path(), cid, "cli-component");
    flip_last_byte(&slot_entrypoint(&data_dir, cid));
    let refused = command(home.path(), &["run", "--bundle", cid]);
    assert!(!refused.status.success(), "{}", text(&refused));
    assert!(
        text(&refused).contains("bundle_cid_mismatch"),
        "{}",
        text(&refused)
    );
}

/// Same installed start, for a pin. The control run admits the member. The
/// next run, after that member's bytes change, refuses it by name.
#[cfg(unix)]
#[test]
fn installed_start_refuses_a_pinned_member_changed_between_stage_and_launch() {
    let key = SigningKey::from_bytes(&[92; 32]);
    let (home, data_dir) = trusted_home(&key);
    let member = bundle_named(home.path(), "member", &manifest_named("needed", None));
    let member_staged = stage_signed(home.path(), &member, &key);
    let member_cid = member_staged["cid"].as_str().unwrap().to_owned();
    let root = bundle_named(
        home.path(),
        "root",
        &manifest_named(
            "cli-root",
            Some(serde_json::json!([{
                "name": "needed",
                "kind": "capsule",
                "cid": member_cid,
            }])),
        ),
    );
    let root_staged = stage_signed(home.path(), &root, &key);
    let root_cid = root_staged["cid"].as_str().unwrap();
    assert_ran(home.path(), root_cid, "cli-root");
    flip_last_byte(&slot_entrypoint(&data_dir, &member_cid));
    let refused = command(home.path(), &["run", "--bundle", root_cid]);
    assert!(!refused.status.success(), "{}", text(&refused));
    let refusal = text(&refused);
    assert!(refusal.contains("bundle_cid_mismatch"), "{refusal}");
    assert!(refusal.contains("requirement needed"), "{refusal}");
}

#[cfg(unix)]
#[test]
fn run_bundle_rechecks_an_older_stdio_provider_record() {
    let key = SigningKey::from_bytes(&[94; 32]);
    let (home, data) = trusted_home(&key);
    let source = home.path().join("provider");
    let manifest = serde_json::json!({
        "schema":"elastos.capsule/v1", "name":"example-provider", "version":"0.1.0",
        "role":"provider", "type":"native-provider", "execution":"native-provider",
        "runtime_abi":"elastos.provider-stdio/v1", "entrypoint":"probe",
        "provides":"elastos://example/*",
        "authority":{"reason":"Serve the fixture", "audit_events":["example.read"],
            "capabilities":[{"resource":"elastos://example/*","actions":["read"],"operations":["get"]}]}
    });
    let binary = b"refuse before spawn";
    let did = [vec![0xed, 1], key.verifying_key().to_bytes().to_vec()].concat();
    let mut record = serde_json::json!({
        "schema":"elastos.module.v1", "name":"example-provider", "dependencies":[],
        "creator_did":format!("did:key:z{}", bs58::encode(did).into_string()),
        "module_sha256":hex::encode(Sha256::digest(binary))
    });
    let digest = Sha256::new()
        .chain_update(b"elastos.module.v1\0")
        .chain_update(record.to_string());
    let write_source = |record: &serde_json::Value| {
        fs::create_dir(&source).unwrap();
        fs::write(source.join("capsule.json"), manifest.to_string()).unwrap();
        fs::write(source.join("probe"), binary).unwrap();
        fs::write(source.join("record.json"), record.to_string()).unwrap();
    };
    record["signature"] = "00".into();
    write_source(&record);
    let (cid, staged) = try_stage_signed(home.path(), &source, &key);
    let reason = "bundle_record_unparsed: noncanonical hex in record.json";
    assert!(
        !staged.status.success() && text(&staged).contains(reason),
        "{}",
        text(&staged)
    );
    // Restore the exact slot and detached signature an earlier build could store.
    let store = data.join("capsules/by-cid");
    fs::create_dir_all(&store).unwrap();
    let sig = format!("{cid}.sig.json");
    assert!(!store.join(&cid).exists() && !store.join(&sig).exists());
    fs::rename(&source, store.join(&cid)).unwrap();
    fs::rename(home.path().join(&sig), store.join(sig)).unwrap();
    let ran = command(home.path(), &["run", "--bundle", &cid]);
    assert!(
        !ran.status.success() && text(&ran).contains(reason),
        "{}",
        text(&ran)
    );
    assert!(!data.join(format!("provider-{cid}")).exists());
    println!("{}", text(&ran));

    // A valid record passes both checks. The owner still has to approve the grant.
    record["signature"] = hex::encode(key.sign(&digest.finalize()).to_bytes()).into();
    write_source(&record);
    let receipt = stage_signed(home.path(), &source, &key);
    let valid = receipt["cid"].as_str().unwrap();
    let pending = command(home.path(), &["run", "--bundle", valid]);
    assert!(
        !pending.status.success() && text(&pending).contains("provider_install_grant_missing"),
        "{}",
        text(&pending)
    );
    assert!(!data.join(format!("provider-{valid}")).exists());
}

#[cfg(unix)]
#[test]
fn modular_stage_checks_each_record_before_writing() {
    use wasm_encoder::Encode;
    let key = SigningKey::from_bytes(&[93; 32]);
    let (home, data) = trusted_home(&key);
    let mut manifest: serde_json::Value = serde_json::from_str(MANIFEST).unwrap();
    let keys = manifest.as_object_mut().unwrap();
    keys.remove("bus_contract");
    keys.remove("wit_world_sha256");
    manifest["wit_interfaces"] = serde_json::json!({
        "elastos:core@0.1": elastos_common::wit_interface_sha256("elastos:core@0.1").unwrap(),
        "elastos:ui@0.2": elastos_common::wit_interface_sha256("elastos:ui@0.2").unwrap()
    });
    manifest["asks"] = serde_json::json!([{"resource":"localhost://did/*","actions":["execute"]}]);
    let folder = folder(home.path(), &manifest.to_string());
    let wasm = wat::parse_str(
        r#"(component
        (import "elastos:core/runtime@0.1.0" (instance))
        (import "elastos:ui/ui@0.2.0" (instance))
        (instance $life) (export "elastos:core/lifecycle@0.1.0" (instance $life)))"#,
    )
    .unwrap();
    let did = [vec![0xed, 1], key.verifying_key().to_bytes().to_vec()].concat();
    let mut record = serde_json::json!({
        "creator_did": format!("did:key:z{}", bs58::encode(did).into_string()),
        "dependencies": [], "module_sha256": hex::encode(Sha256::digest(&wasm)),
        "name": "cli-component", "schema": "elastos.module.v1"
    });
    let sign = |mut payload: serde_json::Value| {
        let digest = Sha256::new()
            .chain_update(b"elastos.module.v1\0")
            .chain_update(payload.to_string());
        payload["signature"] = hex::encode(key.sign(&digest.finalize()).to_bytes()).into();
        payload.to_string()
    };
    let good = sign(record.clone());
    let mut dependent = record.clone();
    dependent["dependencies"] = serde_json::json!([{"name":"other","sha256":"0".repeat(64)}]);
    record["signature"] = "00".repeat(64).into();
    let bad = record.to_string();
    let store = data.join("capsules/by-cid");
    let refused = |why: &str| {
        let (cid, result) = try_stage_signed(home.path(), &folder, &key);
        let output = text(&result);
        assert!(!result.status.success(), "{output}");
        assert!(output.contains(why), "{output}");
        assert!(!store.join(&cid).exists() && !store.join(format!("{cid}.sig.json")).exists());
    };
    let embed = |section: &str| {
        let mut bytes = wasm.clone();
        bytes.push(0);
        wasm_encoder::CustomSection {
            name: "elastos.module.v1".into(),
            data: section.as_bytes().into(),
        }
        .encode(&mut bytes);
        fs::write(folder.join("my-app.component.wasm"), bytes).unwrap();
    };
    embed(&bad);
    refused("bundle_record_unparsed: bad signature in elastos.module.v1");
    embed(&"x".repeat(8193));
    refused("bundle_record_unparsed: oversize record in elastos.module.v1");
    embed(&sign(dependent));
    refused(r#"bundle_part_missing: the app's part "other" is missing"#);
    embed(&good);
    let sidecar = folder.join("record.json");
    // The same bytes beside the record inside are refused as well.
    for beside in [bad, good] {
        fs::write(&sidecar, beside).unwrap();
        refused("bundle_record_unparsed: the app has its signed record inside; remove record.json and sign again");
    }
    fs::remove_file(sidecar).unwrap();
    let receipt = stage_signed(home.path(), &folder, &key);
    let pins = manifest["wit_interfaces"].as_object_mut().unwrap();
    pins.remove("elastos:ui@0.2");
    fs::write(folder.join("capsule.json"), manifest.to_string()).unwrap();
    refused(r#"bundle_not_a_component: component import "elastos:ui/ui@0.2.0" is not allowed"#);
    assert!(store.join(receipt["cid"].as_str().unwrap()).is_dir());
    println!("{receipt}");
}
