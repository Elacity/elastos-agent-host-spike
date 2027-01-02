//! CLI rows for the Component commands printed in the authoring guide.
//! Each command gets its own Home; the signed row stages before it runs.

use elastos_common::test_process::TestCommand as _;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output};

use ed25519_dalek::{Signer, SigningKey};
use sha2::{Digest, Sha256};

const MANIFEST: &str = r#"{"schema":"elastos.capsule/v1","name":"cli-component","version":"0.1.0","role":"app","type":"wasm","runtime_abi":"elastos.component/v1","bus_contract":"elastos:bus@v1","wit_world_sha256":"7a026e0a641c8c04214576dc85a677e0b52c9f02866d231119f9a3ba609d49e2","execution":"component","projections":["cli"],"entrypoint":"my-app.component.wasm"}"#;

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

fn command(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_elastos"))
        .args(args)
        .env("HOME", home)
        .env("XDG_DATA_HOME", home.join("data"))
        .test_output()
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
        wat::parse_str(COMPONENT).unwrap(),
    )
    .unwrap();
    folder
}

#[cfg(unix)]
mod app_catalog {
    use super::*;
    use elastos_common::localhost::{publisher_artifacts_path, publisher_root_path};
    use elastos_server::app_catalog::{
        publish_catalog_app, publish_catalog_revocation, verify_catalog_envelope, AppCatalogPayload,
    };
    use elastos_server::publisher_key::sign_bundle;
    use elastos_server::stage_cmd::bundle_cid;

    #[test]
    fn publish_rejects_older_or_replaced_versions() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let home = home.path();
        assert_isolated_home(home);
        let app = folder(home, MANIFEST);
        let publish = || command(home, &["catalog", "publish", app.to_str().unwrap()]);
        let out = publish();
        assert!(out.status.success(), "{}", text(&out));
        let catalog: AppCatalogPayload = serde_json::from_slice(&out.stdout)?;
        assert_eq!(catalog.sequence, 1);
        assert_eq!(catalog.entries.len(), 1);
        assert_eq!(catalog.entries[0].bundle_cid, bundle_cid(&app)?);

        fs::write(app.join("changed.txt"), "new content")?;
        for version in ["0.0.9", "0.1.0"] {
            fs::write(app.join("capsule.json"), MANIFEST.replace("0.1.0", version))?;
            let out = publish();
            assert!(!out.status.success(), "{version}: {}", text(&out));
            assert!(
                text(&out).contains("Publish a newer app version"),
                "{}",
                text(&out)
            );
        }
        Ok(())
    }

    #[test]
    fn revoke_requires_reason_and_withdraws_the_bundle() -> anyhow::Result<()> {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
        let home = tempfile::tempdir()?;
        let home = home.path();
        assert_isolated_home(home);
        let app = folder(home, MANIFEST);
        let published = command(home, &["catalog", "publish", app.to_str().unwrap()]);
        assert!(published.status.success(), "{}", text(&published));
        // Publishing signs the folder, and the record that this adds counts.
        let cid = bundle_cid(&app)?;
        let missing = command(home, &["catalog", "revoke", &cid]);
        assert_eq!(missing.status.code(), Some(2), "{}", text(&missing));
        assert!(text(&missing).contains("--reason"));
        let invalid = command(home, &["catalog", "revoke", "bad-cid", "--reason", "test"]);
        assert!(!invalid.status.success(), "{}", text(&invalid));
        let revoke = || {
            command(
                home,
                &["catalog", "revoke", &cid, "--reason", "old release"],
            )
        };
        let out = revoke();
        assert!(out.status.success(), "{}", text(&out));
        let catalog: AppCatalogPayload = serde_json::from_slice(&out.stdout)?;
        assert_eq!(catalog.sequence, 2);
        assert!(catalog.entries.is_empty());
        assert_eq!(catalog.revocations.len(), 1);
        let payload = URL_SAFE_NO_PAD.decode(&catalog.revocations[0].payload_b64)?;
        let notice: serde_json::Value = serde_json::from_slice(&payload)?;
        assert_eq!(notice["revoked_cid"], cid);
        assert_eq!(notice["reason"], "old release");
        let retry = revoke();
        assert!(retry.status.success(), "{}", text(&retry));
        assert_eq!(retry.stdout, out.stdout);
        Ok(())
    }

    #[test]
    fn refused_publish_leaves_no_archive() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let data = home.path();
        let app = folder(data, MANIFEST);
        // Publishing would add the same signed record to the folder.
        let signed = data.join("signature.json");
        let cid = sign_bundle(data, &app, Some(&signed))?.cid;
        // Withdraw before the first publish so this archive has never existed.
        publish_catalog_revocation(data, &cid, "Withdrawn")?;
        let artifacts = publisher_artifacts_path(data);
        fs::create_dir_all(&artifacts)?;
        let err = publish_catalog_app(data, &app).unwrap_err();
        assert_eq!(err.to_string(), "This app version was revoked");
        assert!(fs::read_dir(artifacts)?.next().is_none());
        let public = publisher_root_path(data).join("app-catalog.json");
        assert_eq!(verify_catalog_envelope(&fs::read(public)?)?.sequence, 1);
        Ok(())
    }

    /// An app of the present interface, as a build leaves it.
    fn present_app(home: &Path) -> anyhow::Result<(std::path::PathBuf, String)> {
        let mut manifest = serde_json::from_str(MANIFEST)?;
        elastos_common::name_app_interfaces_in(&mut manifest);
        let manifest = manifest.to_string();
        let app = folder(home, &manifest);
        let wat = include_str!("../../../tests/fixtures/components/v2-resident.wat");
        fs::write(app.join("my-app.component.wasm"), wat::parse_str(wat)?)?;
        Ok((app, manifest))
    }

    /// `--bundle` is enough: Home has one publisher key and takes no other. A
    /// refusal says what the person can do.
    #[test]
    fn publish_takes_this_homes_own_key_and_says_what_is_missing() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let home = home.path();
        assert_isolated_home(home);
        let (app, manifest) = present_app(home)?;
        let publish = |more: &[&str]| {
            let args = ["publish", app.to_str().unwrap(), "--bundle"];
            let out = command(home, &[&args[..], more].concat());
            (out.status.success(), text(&out))
        };
        let (done, told) = publish(&[]);
        assert!(!done, "{told}");
        assert!(told.contains("`elastos capsule sign` makes it"), "{told}");

        let key = publisher_key(home);
        elastos_identity::load_or_create_did(key.parent().unwrap().parent().unwrap())?;
        let other = home.join("other.key");
        fs::copy(&key, &other)?;
        let (done, told) = publish(&["--key", other.to_str().unwrap()]);
        assert!(!done, "{told}");
        assert!(told.contains(key.to_str().unwrap()), "{told}");
        for more in [&[][..], &["--key", key.to_str().unwrap()]] {
            let (done, told) = publish(more);
            assert!(done, "{told}");
        }

        let changed = manifest.replace(r#""version""#, r#""description":"Changed","version""#);
        fs::write(app.join("capsule.json"), changed)?;
        let (done, told) = publish(&[]);
        assert!(!done, "{told}");
        assert!(told.contains("raise `version` in capsule.json"), "{told}");
        Ok(())
    }

    /// Publishing signs a copy of the app, so the build of this app printed
    /// another ID. A person who mixes the two up has to learn it.
    #[test]
    fn revoke_refuses_an_id_that_is_not_offered_and_names_what_is() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let home = home.path();
        assert_isolated_home(home);
        let key = publisher_key(home);
        let data = key.parent().unwrap().parent().unwrap();
        elastos_identity::load_or_create_did(data)?;
        let (app, manifest) = present_app(home)?;
        let built = bundle_cid(&app)?;
        let publish_as = |name: &str, version: &str| -> anyhow::Result<String> {
            let manifest = manifest
                .replace("cli-component", name)
                .replace("0.1.0", version);
            fs::write(app.join("capsule.json"), manifest)?;
            let (app, key) = (app.to_str().unwrap(), key.to_str().unwrap());
            let out = command(home, &["publish", app, "--bundle", "--key", key]);
            anyhow::ensure!(out.status.success(), "{}", text(&out));
            let notice: serde_json::Value = serde_json::from_slice(&out.stdout)?;
            Ok(notice["payload"]["bundle_cid"].as_str().unwrap().into())
        };
        let publish = |version: &str| publish_as("cli-component", version);
        let revoke = |cid: &str, more: &[&str]| {
            let args = ["catalog", "revoke", cid, "--reason", "A fault"];
            let out = command(home, &[&args[..], more].concat());
            (out.status.success(), text(&out))
        };
        let first = publish("0.1.0")?;
        assert_ne!(first, built);
        let (done, told) = revoke(&built, &[]);
        assert!(!done, "{told}");
        assert!(told.contains("Nothing was withdrawn"), "{told}");
        assert!(told.contains(&format!("cli-component 0.1.0  {first}")));
        assert!(told.contains("--unlisted"), "{told}");

        // A newer version takes the place of the earlier one. After it is
        // withdrawn this Home still offers another app, and says so.
        let other = publish_as("other-component", "0.1.0")?;
        let second = publish("0.2.0")?;
        let (done, told) = revoke(&first, &[]);
        assert!(!done, "{told}");
        assert!(told.contains(&format!("cli-component 0.2.0  {second}")));
        assert!(!told.contains(&format!("0.1.0  {first}")), "{told}");
        let (done, told) = revoke(&second, &[]);
        assert!(done, "{told}");
        assert!(told.contains("Withdrawn: cli-component 0.2.0\n"), "{told}");
        assert!(told.contains("Give a repaired version a higher number"));
        assert!(told.contains(&format!("other-component 0.1.0  {other}")));
        assert!(!told.contains(&format!("0.2.0  {second}")), "{told}");
        assert!(!told.contains(&format!("0.1.0  {first}")), "{told}");
        assert!(revoke(&other, &[]).0);

        // The publisher can offer the earlier version again on purpose.
        assert_eq!(publish("0.1.0")?, first);
        let (done, told) = revoke(&first, &[]);
        assert!(done, "{told}");
        assert!(told.contains("Withdrawn: cli-component 0.1.0\n"), "{told}");
        assert!(told.contains("You offer no app now."), "{told}");

        // An ID that this Home does not list can be withdrawn on purpose, and
        // the same command again is no fault.
        for (cid, more) in [(&built, &["--unlisted"][..]), (&built, &[]), (&second, &[])] {
            let (done, told) = revoke(cid, more);
            assert!(done, "{told}");
            assert!(told.contains(&format!("Withdrawn: {cid}\n")), "{told}");
        }

        // A damaged notice does not stop a withdrawal.
        let third = publish("0.3.0")?;
        fs::write(
            data.join(format!("marketplace-published/{third}.notice")),
            "{",
        )?;
        let (done, told) = revoke(&third, &[]);
        assert!(done, "{told}");
        assert!(told.contains("Withdrawn: cli-component 0.3.0\n"), "{told}");
        Ok(())
    }

    fn catalog_of(home: &Path, app: &Path) -> anyhow::Result<AppCatalogPayload> {
        let out = command(home, &["catalog", "publish", app.to_str().unwrap()]);
        anyhow::ensure!(out.status.success(), "{}", text(&out));
        Ok(serde_json::from_slice(&out.stdout)?)
    }

    /// Where `elastos keys publisher` says that the key is.
    fn publisher_key(home: &Path) -> std::path::PathBuf {
        let shown = command(home, &["keys", "publisher"]);
        assert!(shown.status.success(), "{}", text(&shown));
        let shown = String::from_utf8(shown.stdout).unwrap();
        let path = shown.lines().next().unwrap();
        path.strip_prefix("publisher key: ").unwrap().into()
    }

    /// The person learns what to keep when Home makes the key. A copy of that
    /// folder is enough to go on on another computer, and the key alone is not.
    #[test]
    fn the_first_signature_names_the_folder_that_a_publisher_keeps() -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let home = home.path();
        assert_isolated_home(home);
        let app = folder(home, MANIFEST);
        let source = app.to_str().unwrap();
        let first = command(home, &["sign-bundle", source]);
        assert!(first.status.success(), "{}", text(&first));
        let told = String::from_utf8(first.stderr)?;
        assert!(
            told.contains("Your Recovery Kit does not contain your publisher key."),
            "{told}"
        );
        let publisher = publisher_key(home).parent().unwrap().to_path_buf();
        let named = format!(
            "Keep a private copy of the whole folder {}.",
            publisher.display()
        );
        assert!(told.contains(&named), "{told}");
        let again = command(home, &["sign-bundle", source]);
        assert!(!text(&again).contains("Recovery Kit"), "{}", text(&again));
        let shown = command(home, &["keys", "publisher"]);
        assert!(text(&shown).contains(&named), "{}", text(&shown));
        // The list of what needs its own copy has it too.
        let list = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../SECURITY.md");
        let list = fs::read_to_string(list)?;
        assert!(list.contains("\n| Publisher key and app catalog: `publisher/`"));

        let published = catalog_of(home, &app)?;
        assert_eq!(published.sequence, 1);
        fs::write(app.join("capsule.json"), MANIFEST.replace("0.1.0", "0.2.0"))?;
        for (whole, sequence) in [(false, 1), (true, 2)] {
            let next = tempfile::tempdir()?;
            assert_isolated_home(next.path());
            let own = publisher_key(next.path());
            let own = own.parent().unwrap();
            fs::remove_dir_all(own)?;
            fs::create_dir(own)?;
            for file in fs::read_dir(&publisher)? {
                let file = file?;
                if whole || file.file_name() == "signing.key" {
                    fs::copy(file.path(), own.join(file.file_name()))?;
                }
            }
            let catalog = catalog_of(next.path(), &app)?;
            assert_eq!(catalog.publisher_did, published.publisher_did);
            // Other Homes refuse a catalog that does not go on from the last one.
            assert_eq!(catalog.sequence, sequence, "{whole}");
        }
        Ok(())
    }
}

#[cfg(unix)]
#[path = "fixtures/app_worker.rs"]
mod app_worker;
#[cfg(unix)]
use app_worker::{worker_binary, WORKER};

#[cfg(unix)]
fn raw_cid(bytes: &[u8]) -> String {
    let hash = cid::multihash::Multihash::<64>::wrap(0x12, &Sha256::digest(bytes)).unwrap();
    cid::Cid::new_v1(0x55, hash).to_string()
}

/// The owner's approval of this publisher, as Home writes it. A Home that has a
/// signed release takes other apps only from a publisher its owner approved.
fn approved(key: &[u8; 32]) -> String {
    let did = [&[0xed, 0x01], &key[..]].concat();
    let key = ed25519_dalek::VerifyingKey::from_bytes(key).unwrap();
    format!(
        "\n[[trusted_publishers]]\ndid = {:?}\nfingerprint = {:?}\napproved_at = 1\n",
        format!("did:key:z{}", bs58::encode(did).into_string()),
        elastos_server::publisher_key::fingerprint(&key)
    )
}

/// Install the app worker as setup does. `signed` adds this Home's signed
/// release, which names the worker's digest. A dev_mode Home has none.
#[cfg(unix)]
fn install_worker(data: &Path, signed: bool) {
    use elastos_common::localhost::{publisher_release_head_path, publisher_release_manifest_path};
    use elastos_server::crypto::{domain_separated_sign, encode_signing_key_did};

    app_worker::install_binary(data);
    if !signed {
        return;
    }
    let template = include_str!("../../../../components.json");
    let mut row: serde_json::Value = serde_json::from_str(template).unwrap();
    let mut row = row["external"][WORKER].take();
    let platform = elastos_server::setup::detect_platform();
    let mut info = row["platforms"][&platform].take();
    info["checksum"] = serde_json::json!(format!("sha256:{:x}", Sha256::digest(worker_binary())));
    info["size"] = serde_json::json!(worker_binary().len());
    info["cid"] = serde_json::json!(raw_cid(worker_binary()));
    let worker = info.clone();
    row["platforms"] = serde_json::json!({(&platform): info});
    let components = serde_json::to_vec(&serde_json::json!({
        "external": {(WORKER): row}, "capsules": {}, "profiles": {}
    }))
    .unwrap();
    fs::write(data.join("components.json"), &components).unwrap();

    let key = SigningKey::from_bytes(&[0x71; 32]);
    let cid = raw_cid;
    let named = |bytes: &[u8]| {
        serde_json::json!({"cid": cid(bytes), "sha256": hex::encode(Sha256::digest(bytes)),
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
            "schema": format!("elastos.capsule.record/v{version}"), "name": WORKER,
            "platform": platform, "capsule_version": null,
            "signer_did": encode_signing_key_did(&key),
            "release_path": worker["release_path"], "size": worker["size"], "cid": worker["cid"],
            "sha256": hex::encode(Sha256::digest(worker_binary()))});
        if version == 2 {
            row["bundle_cid"] = worker["cid"].clone();
        }
        let domain = format!("elastos.capsule.record.v{version}");
        serde_json::from_slice::<serde_json::Value>(&sign(row, &domain)).unwrap()
    };
    let runtime = data.join("installed-runtime");
    fs::write(&runtime, b"installed runtime").unwrap();
    let release = sign(
        serde_json::json!({"schema": "elastos.release/v1", "version": "0.7.0",
            "channel": "stable", "capsule_records": [record(1)],
            "capsule_records_v2": [record(2)], "platforms": {
            (elastos_server::update::detect_release_platform()): {
                "binary": named(b"installed runtime"), "components": named(&components)}}}),
        "elastos.release.v1",
    );
    let head = sign(
        serde_json::json!({"schema": "elastos.release.head/v1", "version": "0.7.0",
            "channel": "stable", "latest_release_cid": cid(&release),
            "release_sha256": hex::encode(Sha256::digest(&release))}),
        "elastos.release.head.v1",
    );
    fs::create_dir_all(publisher_release_head_path(data).parent().unwrap()).unwrap();
    fs::write(publisher_release_head_path(data), &head).unwrap();
    fs::write(publisher_release_manifest_path(data), &release).unwrap();
    let sources = serde_json::json!({"schema": "elastos.trusted-sources/v1",
        "default_source": "fixture", "sources": [{"name": "fixture",
        "publisher_dids": [encode_signing_key_did(&key)], "channel": "stable",
        "installed_version": "0.7.0", "install_path": runtime, "head_cid": cid(&head)}]});
    fs::write(data.join("sources.json"), sources.to_string()).unwrap();
}

/// No installed worker, no run. The program has no other way to run an app.
#[cfg(unix)]
#[test]
fn a_home_without_the_app_worker_refuses_the_run() {
    let key = SigningKey::from_bytes(&[93; 32]);
    let (home, data_dir) = trusted_home(&key);
    let bundle = bundle_named(home.path(), "alone", &manifest_named("alone", None));
    let staged = stage_signed(home.path(), &bundle, &key);
    let cid = staged["cid"].as_str().unwrap();
    assert_ran(home.path(), cid, "alone");
    fs::remove_file(data_dir.join("bin").join(WORKER)).unwrap();
    let refused = command(home.path(), &["run", "--bundle", cid]);
    assert!(!refused.status.success(), "{}", text(&refused));
    let refusal = text(&refused);
    assert!(refusal.contains("app_worker_unavailable"), "{refusal}");
    assert!(refusal.contains("is not installed"), "{refusal}");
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
        .test_output()
        .unwrap();
    assert!(packaged.status.success(), "{}", text(&packaged));
    let packaged = Command::new("cp")
        .args([
            "my-app/capsule.json",
            "my-app/my-app.component.wasm",
            "my-app-bundle/",
        ])
        .current_dir(signed_home.path())
        .test_output()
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
        .write_all(
            format!(
                "trusted_keys = [\"{key_hex}\"]\n{}",
                approved(key.verifying_key().as_bytes())
            )
            .as_bytes(),
        )
        .unwrap();
    #[cfg(unix)]
    install_worker(Path::new(config_path).parent().unwrap(), true);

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
    assert_ran_or_refused(&run, "Component capsule 'cli-component' exited");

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
    #[cfg(unix)]
    install_worker(data_dir, false);
    let run = command(dev_home.path(), &dev_run);
    assert_ran_or_refused(&run, "Development Component capsule 'cli-component' exited");
}

/// An app runs only in its own process. Windows has none yet, so there every
/// run is refused with that reason.
fn assert_ran_or_refused(run: &Output, exited: &str) {
    assert_eq!(run.status.success(), cfg!(unix), "{}", text(run));
    let expected = if cfg!(unix) {
        exited
    } else {
        "app_worker_unavailable"
    };
    assert!(text(run).contains(expected), "{}", text(run));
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

/// What `home_that_answers` says: open, locked, or `None` for a failure.
#[cfg(unix)]
type Says = std::sync::Arc<std::sync::Mutex<Option<bool>>>;

/// A running Home that answers whether it is open, and where `app` is. The
/// switch changes the answer later.
#[cfg(unix)]
fn home_that_answers(data_dir: &Path, app: &Path, open: Option<bool>) -> Says {
    home_that_listens(data_dir, app, open, std::sync::mpsc::channel().0)
}

/// The same Home, which also passes on the first line of every request, and
/// after the line of a question whether it is open the session that asked. Every
/// session that is opened here has a token of its own.
#[cfg(unix)]
fn home_that_listens(
    data_dir: &Path,
    app: &Path,
    open: Option<bool>,
    heard: std::sync::mpsc::Sender<String>,
) -> Says {
    use std::io::{BufRead, BufReader, Read};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let api_url = format!("http://{}", listener.local_addr().unwrap());
    let home_is_open = Says::new(open.into());
    let switch = home_is_open.clone();
    let name = app.file_name().unwrap().to_str().unwrap();
    let locks_early = name == "late";
    let mut said = serde_json::json!({"token": "shell", "status": "ok", "path": app,
        "capsules": [name], "externals": [], "request_id": "question"});
    std::thread::spawn(move || {
        for (count, stream) in listener.incoming().flatten().enumerate() {
            said["token"] = serde_json::json!(format!("shell-{count}"));
            let mut session = String::new();
            let mut request = BufReader::new(stream);
            let (mut line, mut length, mut asked) = (String::new(), 0, false);
            let mut first = String::new();
            while request.read_line(&mut line).is_ok_and(|read| read > 2) {
                if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                asked |= line.contains("/api/security/status");
                if line.to_lowercase().starts_with("authorization:") {
                    session = line.trim().to_string();
                }
                if first.is_empty() {
                    first = line.trim().to_string();
                }
                if line.contains("/api/supervisor/ensure-capsule") && locks_early {
                    *home_is_open.lock().unwrap() = Some(false);
                }
                line.clear();
            }
            let _ = request.read_exact(&mut vec![0; length]);
            // An app's question, which nobody answers.
            let question = first.contains("/api/capability/request");
            said["status"] = serde_json::json!(if question { "pending" } else { "ok" });
            if asked {
                first = format!("{first} {session}");
            }
            let _ = heard.send(first);
            let open = *home_is_open.lock().unwrap();
            let status = match asked && open.is_none() {
                true => "500 Internal Server Error",
                false => "200 OK",
            };
            said["open"] = serde_json::json!(open);
            let answer = said.to_string();
            let _ = write!(
                request.get_mut(),
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{answer}",
                answer.len()
            );
        }
    });
    let coords = serde_json::json!({"api_url": api_url, "attach_secret": "component-run-row",
        "pid": std::process::id(), "runtime_kind": "operator"});
    fs::write(data_dir.join("runtime-coords.json"), coords.to_string()).unwrap();
    switch
}

/// A wrapped key that this process cannot open: this Home has a passphrase.
#[cfg(unix)]
fn give_it_a_passphrase(data_dir: &Path) {
    let auth = data_dir.join("ElastOS/System/Auth");
    fs::create_dir_all(&auth).unwrap();
    fs::write(auth.join("recovery-archive.key.enc"), b"{}").unwrap();
}

#[cfg(unix)]
mod with_a_passphrase {
    include!("fixtures/commands_with_a_passphrase.rs");

    /// Walks the table on a Home that is stopped, locked, silent and open. What
    /// is refused starts nothing and names the way on; an app starts only while
    /// Home is open.
    #[test]
    fn each_command_keeps_to_the_table() {
        use super::*;
        use std::os::unix::fs::PermissionsExt;
        let key = SigningKey::from_bytes(&[94; 32]);
        let (home, data_dir) = trusted_home(&key);
        let bundle = bundle_named(home.path(), "app", &manifest_named("app", None));
        let staged = stage_signed(home.path(), &bundle, &key);
        let app_cid = staged["cid"].as_str().unwrap();
        let provider = stored_provider(&data_dir);
        let data = home.path().join("pages");
        fs::create_dir_all(&data).unwrap();
        fs::write(data.join("index.html"), "<p>page</p>").unwrap();
        let manifest = serde_json::json!({"schema": "elastos.capsule/v1", "version": "0.1.0",
            "name": "pages", "role": "content", "type": "data", "entrypoint": "index.html"});
        fs::write(data.join("capsule.json"), manifest.to_string()).unwrap();
        let rows = COMMANDS.iter().filter(|(expect, _)| *expect != AsAlways);
        let rows = rows.map(|(expect, row)| {
            let word = |word: &&str| match *word {
                "APP" => bundle.to_str().unwrap().to_string(),
                "DATA" => data.to_str().unwrap().to_string(),
                word => word
                    .replace("APP-CID", app_cid)
                    .replace("PROVIDER-CID", provider),
            };
            (*expect, row.iter().map(word).collect::<Vec<_>>())
        });
        let rows: Vec<_> = rows.collect();
        let says = |row: &[String], ran: bool, says: &str| {
            let args: Vec<_> = row.iter().map(String::as_str).collect();
            let output = command(home.path(), &args);
            assert_eq!(output.status.success(), ran, "{row:?} {}", text(&output));
            assert!(text(&output).contains(says), "{row:?} {}", text(&output));
        };
        let apps = |row: &[String]| row[0] == "run";
        // A signed release runs no unsigned app, whatever Home says.
        let unsigned = |row: &[String]| row.iter().any(|word| word == "--dev-unsigned-component");
        // Without a passphrase nothing is asked, and no Home has to run.
        for (_, row) in rows
            .iter()
            .filter(|(e, r)| *e == WhileHomeIsOpen && apps(r) && !unsigned(r))
        {
            says(row, true, "");
        }

        give_it_a_passphrase(&data_dir);
        let refused = |why: &str| {
            for (_, row) in rows.iter().filter(|(e, _)| *e != WhileHomeIsOpen) {
                // Whatever Home does, only a few commands open a Home by its folder.
                let folder = row.first().is_some_and(|word| word == "--data-dir");
                let why = if folder {
                    "does not take --data-dir"
                } else {
                    why
                };
                says(row, false, why);
            }
            assert!(!data_dir.join("home-runtime-coords.json").exists());
            assert!(!data_dir.join("host-process.lock").exists());
        };
        let starts = |ran: bool, why: &str| {
            for (_, row) in rows.iter().filter(|(e, _)| *e == WhileHomeIsOpen) {
                // An installed Home runs only the apps of its release as capsules.
                if !ran || (apps(row) && !unsigned(row)) {
                    says(row, ran, why);
                }
            }
        };
        // Stopped.
        refused("Open Home with `elastos home --browser` and use its pages.");
        for (_, row) in rows.iter().filter(|(e, _)| *e == WhileHomeIsOpen) {
            let why = match apps(row) {
                true => "Start it with `elastos home --browser` and unlock it.",
                false => "This command requires a running runtime.",
            };
            says(row, false, why);
        }
        // Running without its pages, so that way on would end at a Home that is there already.
        let stop_first = "Stop `elastos serve`, then open Home with `elastos home --browser`.";
        home_that_answers(&data_dir, &bundle, Some(false));
        refused(stop_first);
        starts(false, "or run `elastos security unlock`.");
        // A failure says nothing about a lock, so nobody is sent to unlock.
        home_that_answers(&data_dir, &bundle, None);
        refused(stop_first);
        starts(
            false,
            "Home did not say whether it is open, so it starts no",
        );
        home_that_answers(&data_dir, &bundle, Some(true));
        refused(stop_first);
        starts(true, "");
        // Running with its pages: the way on is the page, not a second start.
        let served = data_dir.join("runtime-coords.json");
        for (url, page) in [
            ("http://localhost:1/home/", "http://localhost:1/home/"),
            ("", "it"),
        ] {
            home_that_answers(&data_dir, &bundle, Some(true));
            let mut coords: serde_json::Value =
                serde_json::from_slice(&fs::read(&served).unwrap()).unwrap();
            coords["runtime_kind"] = "gateway".into();
            coords["home_url"] = url.into();
            fs::remove_file(&served).unwrap();
            let with_pages = data_dir.join("gateway-runtime-coords.json");
            fs::write(&with_pages, coords.to_string()).unwrap();
            fs::set_permissions(&with_pages, fs::Permissions::from_mode(0o600)).unwrap();
            refused(&format!(
                "Home already runs. Open {page} in your browser and use its pages."
            ));
        }
    }

    /// A provider in this Home's store. Its record is read before its signature.
    fn stored_provider(data_dir: &std::path::Path) -> &'static str {
        let cid = "bafybeicesjf2ejdmnav65ijpbr3qq2blx4ldp6c5tdtczmv5bwim3ndbsy";
        let slot = data_dir.join("capsules/by-cid").join(cid);
        std::fs::create_dir_all(&slot).unwrap();
        let manifest = r#"{"schema":"elastos.capsule/v1","name":"example-provider","version":"0.1.0","role":"provider","type":"native-provider","execution":"native-provider","runtime_abi":"elastos.provider-stdio/v1","entrypoint":"probe"}"#;
        std::fs::write(slot.join("capsule.json"), manifest).unwrap();
        cid
    }
}

/// Beside a Home with pages, a second Home does not start. So a command that
/// needs the other kind says where the page is, and sends nobody in a circle.
#[cfg(unix)]
#[test]
fn a_command_beside_a_home_with_pages_names_its_page() {
    use std::os::unix::fs::PermissionsExt;
    let (home, data_dir) = development_home();
    let app = bundle_named(home.path(), "notes", &manifest_named("notes", None));
    let forms: [&[&str]; 2] = [
        &["capsule", "notes"],
        &["run", "--dev-unsigned-component", app.to_str().unwrap()],
    ];
    let refused = |form: &[&str]| {
        let output = command(home.path(), form);
        assert!(!output.status.success(), "{form:?} {}", text(&output));
        text(&output)
    };
    for form in forms {
        let alone = refused(form);
        assert!(
            alone.contains("This command requires a running runtime."),
            "{alone}"
        );
    }
    home_that_answers(&data_dir, &app, Some(true));
    let served = data_dir.join("runtime-coords.json");
    let mut coords: serde_json::Value =
        serde_json::from_slice(&fs::read(&served).unwrap()).unwrap();
    coords["runtime_kind"] = "gateway".into();
    coords["home_url"] = "http://localhost:1/home/".into();
    fs::remove_file(&served).unwrap();
    let pages = data_dir.join("gateway-runtime-coords.json");
    fs::write(&pages, coords.to_string()).unwrap();
    fs::set_permissions(&pages, fs::Permissions::from_mode(0o600)).unwrap();
    for form in forms {
        let beside = refused(form);
        assert!(
            beside.contains("Home already runs. Open http://localhost:1/home/ in your browser"),
            "{beside}"
        );
        assert!(beside.contains("stop Home and start it with"), "{beside}");
        assert!(!beside.contains("requires a running runtime"), "{beside}");
    }
}

/// `home --status` starts with the state of Home and where it is. A Home that
/// is stopped checks nothing, and the question leaves no file behind.
#[cfg(unix)]
#[test]
fn home_status_starts_with_the_state_of_home() {
    use std::os::unix::fs::PermissionsExt;
    let status = |home: &Path| {
        let output = command(home, &["home", "--status"]);
        assert!(output.status.success(), "{}", text(&output));
        String::from_utf8(output.stdout).unwrap()
    };
    let empty = tempfile::tempdir().unwrap();
    let stopped = status(empty.path());
    let made = fs::read_dir(empty.path()).unwrap().count();
    assert_eq!(
        (stopped.lines().next(), stopped.contains("checking"), made),
        (
            Some("Home is stopped. Start it with `elastos home --browser`."),
            false,
            0
        ),
        "{stopped}"
    );

    let (home, data_dir) = development_home();
    let app = home.path().join("app");
    for (open, says) in [
        (Some(false), "Home is locked."),
        (Some(true), "Home is unlocked."),
        (None, "Home runs, but it did not say whether it is locked."),
    ] {
        home_that_answers(&data_dir, &app, open);
        let shown = status(home.path());
        assert!(shown.starts_with(&format!("{says}\n")), "{shown}");
        // A Home with pages also says where they are.
        let served = data_dir.join("runtime-coords.json");
        let mut coords: serde_json::Value =
            serde_json::from_slice(&fs::read(&served).unwrap()).unwrap();
        coords["runtime_kind"] = "gateway".into();
        coords["home_url"] = "http://localhost:1/home/".into();
        fs::remove_file(&served).unwrap();
        let pages = data_dir.join("gateway-runtime-coords.json");
        fs::write(&pages, coords.to_string()).unwrap();
        fs::set_permissions(&pages, fs::Permissions::from_mode(0o600)).unwrap();
        let shown = status(home.path());
        let line = format!("{says} It is at http://localhost:1/home/\n");
        assert!(shown.starts_with(&line), "{shown}");
        assert!(!shown.contains("Home is open"), "{shown}");
        fs::remove_file(&pages).unwrap();
    }
}

/// The owner can lock Home while a command still gets its app. Then the app does
/// not start, not even for the moment until Home is asked again.
#[cfg(unix)]
#[test]
fn a_capsule_does_not_start_when_home_locks_while_it_is_fetched() {
    let (home, data_dir) = development_home();
    let bundle = bundle_named(home.path(), "late", &manifest_named("late", None));
    let form = ["capsule", "late"];
    home_that_answers(&data_dir, &bundle, Some(true));
    let run = command(home.path(), &form);
    assert!(run.status.success(), "{}", text(&run));

    give_it_a_passphrase(&data_dir);
    home_that_answers(&data_dir, &bundle, Some(true));
    let run = command(home.path(), &form);
    assert!(!run.status.success(), "{}", text(&run));
    assert!(text(&run).contains("Home is locked"), "{}", text(&run));
}

/// A command can end while its app asks the owner for a right. Home then takes
/// the question back, so nobody says yes to an app that is gone.
#[cfg(unix)]
#[test]
fn a_command_that_ends_takes_back_its_apps_open_question() {
    use std::time::{Duration, Instant};
    // A signed bundle names no rights, so only an app under development asks.
    let (home, data_dir) = development_home();
    let mut manifest: serde_json::Value =
        serde_json::from_str(&manifest_named("asking", None)).unwrap();
    manifest["capabilities"] = serde_json::json!(["localhost://Local/a.md"]);
    let bundle = bundle_named(home.path(), "asking", &manifest.to_string());
    let asking = include_str!("../../../tests/fixtures/components/v1-asks-a-right.wat");
    let program = wat::parse_str(asking).unwrap();
    fs::write(bundle.join("my-app.component.wasm"), program).unwrap();
    give_it_a_passphrase(&data_dir);
    let folder = bundle.to_str().unwrap();
    let forms: [&[&str]; 2] = [
        &["run", "--dev-unsigned-component", folder],
        &["capsule", "asking"],
    ];
    for form in forms {
        for home_locks in [true, false] {
            let (tell, heard) = std::sync::mpsc::channel();
            let open = home_that_listens(&data_dir, &bundle, Some(true), tell);
            let mut app = Command::new(env!("CARGO_BIN_EXE_elastos"))
                .args(form)
                .env("HOME", home.path())
                .env("XDG_DATA_HOME", home.path().join("data"))
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let hears = |line: &str| {
                let limit = Instant::now() + Duration::from_secs(20);
                while let Ok(said) = heard.recv_timeout(limit - Instant::now().min(limit)) {
                    if said.starts_with(line) {
                        return true;
                    }
                }
                false
            };
            let asked = hears("POST /api/capability/request ");
            if home_locks {
                *open.lock().unwrap() = Some(false);
            } else {
                let told = Command::new("kill").arg(app.id().to_string()).test_status();
                assert!(told.unwrap().success());
            }
            let taken_back = asked && hears("DELETE /api/capability/request ");
            let at = Instant::now();
            while app.try_wait().unwrap().is_none() && at.elapsed() < Duration::from_secs(10) {
                std::thread::sleep(Duration::from_millis(50));
            }
            let ended = app.try_wait().unwrap().is_some();
            let _ = app.kill();
            let run = text(&app.wait_with_output().unwrap());
            assert!(asked, "{form:?} {home_locks} did not ask {run}");
            assert!(taken_back, "{form:?} {home_locks} left its question {run}");
            assert!(ended, "{form:?} {home_locks} went on {run}");
        }
    }
}

/// An app that runs already ends too, soon after Home locks or goes away, and
/// the command says why. While Home stays open it runs on.
#[cfg(unix)]
#[test]
fn an_app_from_the_command_line_ends_when_home_locks_or_goes_away() {
    use std::time::{Duration, Instant};
    let key = SigningKey::from_bytes(&[95; 32]);
    let (home, data_dir) = trusted_home(&key);
    let bundle = bundle_named(home.path(), "busy", &manifest_named("busy", None));
    let busy = include_str!("../../../tests/fixtures/components/v1-long-running.wat");
    let program = wat::parse_str(busy).unwrap();
    fs::write(bundle.join("my-app.component.wasm"), program).unwrap();
    let staged = stage_signed(home.path(), &bundle, &key);
    let cid = staged["cid"].as_str().unwrap();
    give_it_a_passphrase(&data_dir);

    let (other, other_data) = development_home();
    give_it_a_passphrase(&other_data);
    let folder = bundle.to_str().unwrap();
    let forms: [(_, _, &[&str]); 3] = [
        (&home, &data_dir, &["run", "--bundle", cid]),
        (&home, &data_dir, &["run", folder]),
        (&other, &other_data, &["capsule", "busy"]),
    ];
    for (home, data_dir, form) in forms {
        let silent = "Home did not say whether it is open, so this app has ended.";
        for (answer, says) in [
            (Some(Some(false)), "Home is locked, so this app has ended."),
            (Some(None), silent),
            (None, "Home does not run any more, so this app has ended."),
        ] {
            let (tell, heard) = std::sync::mpsc::channel();
            let open = home_that_listens(data_dir, &bundle, Some(true), tell);
            let mut app = Command::new(env!("CARGO_BIN_EXE_elastos"))
                .args(form)
                .env("HOME", home.path())
                .env("XDG_DATA_HOME", home.path().join("data"))
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            // A start asks Home in a new session each time. While the app runs,
            // one session asks again and again. So when a session asks for the
            // second time, the app was started and Home was asked meanwhile.
            let limit = Instant::now() + Duration::from_secs(60);
            let mut sessions = std::collections::HashSet::new();
            let runs = loop {
                match heard.recv_timeout(limit.saturating_duration_since(Instant::now())) {
                    Ok(said) if !said.starts_with("POST /api/security/status ") => {}
                    Ok(said) if sessions.insert(said.clone()) => {}
                    said => break said.is_ok(),
                }
                if app.try_wait().unwrap().is_some() {
                    break false;
                }
            };
            if !runs || app.try_wait().unwrap().is_some() {
                let _ = app.kill();
                let ended = text(&app.wait_with_output().unwrap());
                panic!("{form:?} ended early {ended}");
            }
            match answer {
                Some(answer) => *open.lock().unwrap() = answer,
                None => fs::remove_file(data_dir.join("runtime-coords.json")).unwrap(),
            }
            let at = Instant::now();
            while app.try_wait().unwrap().is_none() && at.elapsed() < Duration::from_secs(15) {
                std::thread::sleep(Duration::from_millis(50));
            }
            let took = at.elapsed();
            let _ = app.kill();
            let run = app.wait_with_output().unwrap();
            assert!(!run.status.success(), "{form:?} {}", text(&run));
            assert!(
                text(&run).contains(says),
                "{form:?} {took:?} {}",
                text(&run)
            );
            assert!(took < Duration::from_secs(10), "{form:?} {took:?}");
        }
    }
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

/// A Home that is no release: it runs any folder as a capsule.
#[cfg(unix)]
fn development_home() -> (tempfile::TempDir, std::path::PathBuf) {
    let home = tempfile::tempdir().unwrap();
    assert_isolated_home(home.path());
    let made = command(home.path(), &["config", "set", "dev_mode", "true"]);
    let made = String::from_utf8(made.stdout).unwrap();
    let config = made.trim().strip_prefix("Set dev_mode in ").unwrap();
    let data_dir = Path::new(config).parent().unwrap().to_path_buf();
    install_worker(&data_dir, false);
    (home, data_dir)
}

/// A Home that trusts `key`, and the data directory that Home's CLI uses.
#[cfg(unix)]
fn trusted_home(key: &SigningKey) -> (tempfile::TempDir, std::path::PathBuf) {
    let (home, data_dir) = home_without_release(key);
    install_worker(&data_dir, true);
    (home, data_dir)
}

/// Apps cannot start here. A provider from outside a release can be stored only
/// in a Home that has none.
#[cfg(unix)]
fn home_without_release(key: &SigningKey) -> (tempfile::TempDir, std::path::PathBuf) {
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
        .write_all(format!("trusted_keys = [\"{key_hex}\"]\n{}", approved(key)).as_bytes())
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
    install_worker(&trust_key(home, &key), true);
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

/// `run --bundle` has no signed-in person and starts no resident, so it never
/// runs a paid app. The program here is no program, so a refusal that came
/// after a load would name the load.
#[cfg(unix)]
#[test]
fn paid_bundle_cli_is_refused_before_load() {
    let key = SigningKey::from_bytes(&[71; 32]);
    let (home, _) = trusted_home(&key);
    let mut app: serde_json::Value = serde_json::from_str(MANIFEST).unwrap();
    elastos_common::name_app_interfaces_in(&mut app);
    app["access"] = serde_json::json!({
        "chain":"base-mainnet", "contract":format!("0x{}", "ab".repeat(20)), "item_id":"7"
    });
    let source = folder(home.path(), &app.to_string());
    // It has all that Home looks at before it compiles an app, and no compiler
    // takes it.
    let broken = r#"(component (core module (func (result i32))) (instance $life)
        (export "elastos:core/lifecycle@0.1.0" (instance $life)))"#;
    let broken = wat::parse_str(broken).unwrap();
    fs::write(source.join("my-app.component.wasm"), broken).unwrap();
    let staged = stage_signed(home.path(), &source, &key);
    let cid = staged["cid"].as_str().unwrap();
    let result = command(home.path(), &["run", "--bundle", cid]);
    let output = text(&result);
    assert!(!result.status.success(), "{output}");
    let refusal = format!(
        "bundle_start_failed: {}",
        elastos_server::runtime::BOUNDED_V2_REFUSAL
    );
    assert!(output.contains(&refusal), "{output}");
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

/// No provider has a folder for its files, whatever the folder's name.
#[cfg(unix)]
fn no_provider_folder(data: &std::path::Path) -> bool {
    std::fs::read_dir(data).unwrap().all(|entry| {
        let name = entry.unwrap().file_name().into_string().unwrap();
        !name.starts_with("provider-") || name == "provider-copies"
    })
}

#[cfg(unix)]
#[test]
fn run_bundle_rechecks_an_older_stdio_provider_record() {
    let key = SigningKey::from_bytes(&[94; 32]);
    let (home, data) = home_without_release(&key);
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
    assert!(no_provider_folder(&data));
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
    assert!(no_provider_folder(&data));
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
