//! VM host helpers use the installed publisher's signed release, like providers.
//! An archive checksum identifies the download; executable_checksum identifies
//! the file loaded by the kernel. Local receipts and environment digests confer
//! no authority. A source Home without signed pins receives a refusal.
use std::fs;
use std::path::{Component, Path};

use anyhow::{ensure, Context, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub use super::installed_release::open_signed_input;
use super::installed_release::{read_json_bytes, read_release, read_sources};
use super::CheckedExecutable;

fn platforms() -> Result<(String, String)> {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        "linux" => "linux",
        _ => anyhow::bail!("VM helper executable verification is unsupported on this host"),
    };
    let (arch, component_arch) = match std::env::consts::ARCH {
        "aarch64" => ("aarch64", "arm64"),
        "x86_64" => ("x86_64", "amd64"),
        _ => anyhow::bail!("VM helper executable verification is unsupported on this CPU"),
    };
    Ok((format!("{arch}-{os}"), format!("{os}-{component_arch}")))
}

fn safe_relative(value: &str) -> Result<&Path> {
    let path = Path::new(value);
    ensure!(
        !value.is_empty()
            && path
                .components()
                .all(|part| matches!(part, Component::Normal(_))),
        "VM helper signed path is not a relative file path"
    );
    Ok(path)
}

/// Pin a helper to the exact executable checksum in the installed signed release.
/// Symlink selectors resolve only to the path named by that signed component row.
/// The returned type rechecks the pin at spawn; dev_mode grants no bypass.
pub fn checked_host_executable(data: &Path, name: &str, path: &Path) -> Result<CheckedExecutable> {
    ensure!(
        path.is_absolute(),
        "VM helper executable requires an absolute path"
    );
    let sources = read_sources(&data.join("sources.json"))?;
    let rows = sources["sources"]
        .as_array()
        .context("VM helper publisher pins are missing")?;
    let selected = sources["default_source"].as_str().unwrap_or("");
    let source = if selected.is_empty() {
        rows.first()
    } else {
        rows.iter()
            .find(|row| row["name"].as_str() == Some(selected))
    }
    .context("VM helper installed publisher source is missing")?;
    let release = read_release(data, source)?;
    let (release_platform, component_platform) = platforms()?;
    let components = read_json_bytes(&data.join("components.json"))?;
    let descriptor = &release["payload"]["platforms"][&release_platform]["components"];
    ensure!(
        descriptor["sha256"].as_str() == Some(hex::encode(Sha256::digest(&components)).as_str())
            && descriptor["size"].as_u64() == Some(components.len() as u64),
        "VM helper components manifest differs from the signed release"
    );
    let manifest: Value = serde_json::from_slice(&components)?;
    let component = &manifest["external"][name];
    let info = &component["platforms"][&component_platform];
    let install = info["install_path"]
        .as_str()
        .or_else(|| component["install_path"].as_str())
        .context("VM helper signed install path is missing")?;
    let mut installed = data.join(safe_relative(install)?);
    let checksum = if info["extract_path"].is_string() {
        installed.push(safe_relative(
            info["binary_path"]
                .as_str()
                .context("VM helper signed binary path is missing")?,
        )?);
        info["executable_checksum"].as_str()
    } else {
        info["checksum"].as_str()
    }
    .context(
        "VM helper signed executable digest is missing; install a release with executable pins",
    )?;
    let actual_path = fs::canonicalize(path).context("VM helper executable is unavailable")?;
    ensure!(
        actual_path == fs::canonicalize(&installed)?,
        "VM helper path differs from its signed install path"
    );
    CheckedExecutable::pinned(&actual_path, checksum)
        .map(|checked| checked.with_home_data_dir(data).require_private_copy())
        .map_err(anyhow::Error::msg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::Signer as _;
    use elastos_common::test_process::TestCommand as _;
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt as _;

    // A sibling test can fork while verify_at_spawn is writing the private
    // copy and keep it open for writing, causing ETXTBSY on Linux. Run the
    // whole fixture alone so only the child creates and executes the copy.
    fn ran_in_isolated_child(name: &str) -> bool {
        const ISOLATED: &str = "ELASTOS_HOST_EXECUTABLE_ISOLATED_TEST";
        let test = format!("provider::host_executable::tests::{name}");
        if std::env::var(ISOLATED).as_deref() == Ok(test.as_str()) {
            return false;
        }

        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &test])
            .env(ISOLATED, &test)
            .test_output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("test result: ok. 1 passed;"),
            "isolated {test} failed ({}):\n{stdout}\n{}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
        true
    }

    struct Fixture {
        root: tempfile::TempDir,
        key: ed25519_dalek::SigningKey,
        payload: Value,
    }

    impl Fixture {
        fn new(name: &str, checksum: Option<&str>) -> Self {
            let root = tempfile::tempdir().unwrap();
            let key = ed25519_dalek::SigningKey::from_bytes(&[42; 32]);
            let did = elastos_identity::encode_signing_key_did(&key);
            fs::create_dir(root.path().join("bin")).unwrap();
            fs::create_dir(root.path().join("installation")).unwrap();
            fs::set_permissions(
                root.path().join("installation"),
                fs::Permissions::from_mode(0o700),
            )
            .unwrap();
            fs::write(root.path().join("bin").join(name), b"#!/bin/sh\nexit 0\n").unwrap();
            fs::set_permissions(
                root.path().join("bin").join(name),
                fs::Permissions::from_mode(0o700),
            )
            .unwrap();
            let (_, component_platform) = platforms().unwrap();
            let manifest = serde_json::to_vec(&json!({"external": {name: {"platforms": {
                component_platform: {"install_path": "bin", "binary_path": name,
                    "extract_path": "archive", "executable_checksum": checksum}
            }}}}))
            .unwrap();
            fs::write(root.path().join("components.json"), &manifest).unwrap();
            fs::write(
                root.path().join("sources.json"),
                serde_json::to_vec(&json!({
                    "schema": "elastos.trusted-sources/v1", "default_source": "fixture",
                    "sources": [{"name": "fixture", "publisher_dids": [did],
                        "installed_version": "1.0.0", "channel": "canary"}]
                }))
                .unwrap(),
            )
            .unwrap();
            // Fixture metadata satisfies admission under Linux umask 002 too.
            for name in ["sources.json", "components.json"] {
                fs::set_permissions(root.path().join(name), fs::Permissions::from_mode(0o600))
                    .unwrap();
            }
            let (release_platform, _) = platforms().unwrap();
            let payload = json!({"schema": "elastos.release/v1", "version": "1.0.0", "channel": "canary", "platforms": {
                release_platform: {"components": {"sha256": hex::encode(Sha256::digest(&manifest)), "size": manifest.len()}}
            }});
            let fixture = Self { root, key, payload };
            fixture.sign();
            fixture
        }

        fn sign(&self) {
            let canonical = serde_json::to_vec(&self.payload).unwrap();
            let mut hash = Sha256::new();
            hash.update(b"elastos.release.v1\0");
            hash.update(canonical);
            let signature = self.key.sign(&hash.finalize());
            fs::write(self.root.path().join("installation/release.json"), serde_json::to_vec(&json!({
                "payload": self.payload, "signer_did": elastos_identity::encode_signing_key_did(&self.key),
                "signature": hex::encode(signature.to_bytes())
            })).unwrap()).unwrap();
            let release = self.root.path().join("installation/release.json");
            fs::set_permissions(&release, fs::Permissions::from_mode(0o600)).unwrap();
            let payload = json!({"schema": "elastos.release.head/v1", "version": self.payload["version"],
                "channel": self.payload["channel"],
                "latest_release_cid": format!("f01551220{}", hex::encode(Sha256::digest(fs::read(&release).unwrap()))),
                "release_sha256": hex::encode(Sha256::digest(fs::read(release).unwrap()))});
            let mut hash = Sha256::new();
            hash.update(b"elastos.release.head.v1\0");
            hash.update(serde_json::to_vec(&payload).unwrap());
            let signature = self.key.sign(&hash.finalize());
            let head = self.root.path().join("installation/release-head.json");
            fs::write(
                &head,
                serde_json::to_vec(&json!({"payload": payload,
                "signer_did": elastos_identity::encode_signing_key_did(&self.key),
                "signature": hex::encode(signature.to_bytes())}))
                .unwrap(),
            )
            .unwrap();
            fs::set_permissions(head, fs::Permissions::from_mode(0o600)).unwrap();
        }

        fn admit(&self, name: &str) -> Result<CheckedExecutable> {
            checked_host_executable(
                self.root.path(),
                name,
                &self.root.path().join("bin").join(name),
            )
        }
    }

    #[test]
    fn installed_helpers_admit_group_writable_home_channel_changes_and_legacy_pair() {
        if ran_in_isolated_child(
            "installed_helpers_admit_group_writable_home_channel_changes_and_legacy_pair",
        ) {
            return;
        }

        let checksum = format!(
            "sha256:{}",
            hex::encode(Sha256::digest(b"#!/bin/sh\nexit 0\n"))
        );
        let mut fixture = Fixture::new("debugfs", Some(&checksum));
        // Installed bytes keep their channel across a subscription change.
        for (subscribed, signed) in [("stable", "canary"), ("canary", "stable"), ("", "stable")] {
            let source_path = fixture.root.path().join("sources.json");
            let mut sources: Value =
                serde_json::from_slice(&fs::read(&source_path).unwrap()).unwrap();
            sources["sources"][0]["channel"] = json!(subscribed);
            fs::write(&source_path, serde_json::to_vec(&sources).unwrap()).unwrap();
            fixture.payload["channel"] = json!(signed);
            fixture.sign();
            fs::set_permissions(fixture.root.path(), fs::Permissions::from_mode(0o775)).unwrap();
            let prepared = fixture.admit("debugfs").unwrap().verify_at_spawn().unwrap();
            let mut command = std::process::Command::new(prepared.exec_path());
            let _executable = prepared.bind_command(&mut command).unwrap();
            assert!(command.test_status().unwrap().success());
        }
        let publisher = elastos_common::localhost::publisher_root_path(fixture.root.path());
        fs::create_dir_all(publisher.parent().unwrap()).unwrap();
        for relative in ["ElastOS", "ElastOS/SystemServices"] {
            fs::set_permissions(
                fixture.root.path().join(relative),
                fs::Permissions::from_mode(0o700),
            )
            .unwrap();
        }
        fs::rename(fixture.root.path().join("installation"), publisher).unwrap();
        assert!(fixture.admit("debugfs").is_ok());
        // A partial new pair owns admission and cannot fall back to the old pair.
        fs::create_dir(fixture.root.path().join("installation")).unwrap();
        fs::set_permissions(
            fixture.root.path().join("installation"),
            fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        fs::write(fixture.root.path().join("installation/release.json"), b"{}").unwrap();
        assert!(fixture.admit("debugfs").is_err());
    }

    #[test]
    fn installed_helpers_share_update_scratch_and_legacy_sources_admission() {
        let checksum = format!(
            "sha256:{}",
            hex::encode(Sha256::digest(b"#!/bin/sh\nexit 0\n"))
        );
        let fixture = Fixture::new("debugfs", Some(&checksum));
        let path = fixture.root.path().join("sources.json");
        let mut sources: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        sources.as_object_mut().unwrap().remove("schema");
        fs::write(&path, serde_json::to_vec(&sources).unwrap()).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o664)).unwrap();
        for name in [".elastos.update-stage", ".elastos.update-rollback"] {
            let scratch = fixture.root.path().join("installation").join(name);
            fs::create_dir(&scratch).unwrap();
            fs::set_permissions(&scratch, fs::Permissions::from_mode(0o700)).unwrap();
            assert!(fixture.admit("debugfs").unwrap().verify_at_spawn().is_ok());
            fs::set_permissions(&scratch, fs::Permissions::from_mode(0o775)).unwrap();
            assert!(fixture.admit("debugfs").is_err());
            fs::set_permissions(&scratch, fs::Permissions::from_mode(0o700)).unwrap();
        }
        fs::set_permissions(&path, fs::Permissions::from_mode(0o666)).unwrap();
        assert!(fixture.admit("debugfs").is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        for bytes in [b"null".as_slice(), b"[]"] {
            fs::write(&path, bytes).unwrap();
            assert!(fixture.admit("debugfs").is_err());
        }
    }

    #[test]
    fn legacy_release_pair_checks_every_ancestor() {
        let checksum = format!(
            "sha256:{}",
            hex::encode(Sha256::digest(b"#!/bin/sh\nexit 0\n"))
        );
        let fixture = Fixture::new("debugfs", Some(&checksum));
        let publisher = elastos_common::localhost::publisher_root_path(fixture.root.path());
        assert_eq!(
            publisher,
            fixture.root.path().join("ElastOS/SystemServices/Publisher")
        );
        fs::create_dir_all(publisher.parent().unwrap()).unwrap();
        for relative in ["ElastOS", "ElastOS/SystemServices"] {
            fs::set_permissions(
                fixture.root.path().join(relative),
                fs::Permissions::from_mode(0o700),
            )
            .unwrap();
        }
        fs::rename(fixture.root.path().join("installation"), &publisher).unwrap();
        assert!(fixture.admit("debugfs").is_ok());
        for relative in [
            "ElastOS",
            "ElastOS/SystemServices",
            "ElastOS/SystemServices/Publisher",
        ] {
            let path = fixture.root.path().join(relative);
            let permissions = fs::metadata(&path).unwrap().permissions();
            for mode in [0o777, 0o775, 0o1700] {
                fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
                assert!(
                    fixture
                        .admit("debugfs")
                        .err()
                        .unwrap()
                        .to_string()
                        .contains("directory has unsafe ownership or permissions"),
                    "{relative}: {mode:o}"
                );
            }
            fs::set_permissions(&path, permissions).unwrap();
            let moved = path.with_extension("real");
            fs::rename(&path, &moved).unwrap();
            std::os::unix::fs::symlink(&moved, &path).unwrap();
            assert!(
                fixture
                    .admit("debugfs")
                    .err()
                    .unwrap()
                    .to_string()
                    .contains("directory has unsafe ownership or permissions"),
                "{relative}: symlink"
            );
            fs::remove_file(&path).unwrap();
            fs::rename(moved, path).unwrap();
            assert!(fixture.admit("debugfs").is_ok());
        }
    }

    /// Browser's machine checks its programs from inside its box, wherever this
    /// Home has its signed release.
    #[test]
    fn the_box_of_browsers_machine_lets_it_check_its_programs() {
        const BOXED: &str = "ELASTOS_HOST_EXECUTABLE_BOXED_HOME";
        let name = "provider::host_executable::tests::the_box_of_browsers_machine_lets_it_check_its_programs";
        if let Some(home) = std::env::var_os(BOXED) {
            let home = Path::new(&home);
            checked_host_executable(home, "debugfs", &home.join("bin/debugfs")).unwrap();
            return;
        }
        if ran_in_isolated_child("the_box_of_browsers_machine_lets_it_check_its_programs") {
            return;
        }
        let checksum = hex::encode(Sha256::digest(b"#!/bin/sh\nexit 0\n"));
        for earlier in [false, true] {
            let fixture = Fixture::new("debugfs", Some(&format!("sha256:{checksum}")));
            let home = fixture.root.path().canonicalize().unwrap();
            if earlier {
                let publisher = elastos_common::localhost::publisher_root_path(&home);
                fs::create_dir_all(publisher.parent().unwrap()).unwrap();
                for way in publisher.ancestors().skip(1).take(2) {
                    fs::set_permissions(way, fs::Permissions::from_mode(0o700)).unwrap();
                }
                fs::rename(home.join("installation"), publisher).unwrap();
            }
            let plan = crate::provider::FencePlan::vm_host(&home, vec![], vec![]).unwrap();
            let mut machine = plan.command(&std::env::current_exe().unwrap()).unwrap();
            machine.args(["--exact", name]).env(BOXED, &home);
            let checked = machine.test_output().unwrap();
            let said = String::from_utf8_lossy(&checked.stdout);
            assert!(said.contains("1 passed;"), "{earlier} {checked:?}");
        }
    }

    #[test]
    fn installed_helpers_refuse_missing_or_changed_head_and_unsafe_files() {
        let checksum = format!(
            "sha256:{}",
            hex::encode(Sha256::digest(b"#!/bin/sh\nexit 0\n"))
        );
        let fixture = Fixture::new("debugfs", Some(&checksum));
        let head = fixture.root.path().join("installation/release-head.json");
        fs::remove_file(&head).unwrap();
        assert!(fixture.admit("debugfs").is_err());
        fixture.sign();
        fs::set_permissions(&head, fs::Permissions::from_mode(0o620)).unwrap();
        assert!(fixture.admit("debugfs").is_err());
        fixture.sign();
        let link = fixture.root.path().join("head-link");
        fs::hard_link(&head, &link).unwrap();
        assert!(fixture.admit("debugfs").is_err());
        fs::remove_file(link).unwrap();
        fs::remove_file(&head).unwrap();
        let fifo = std::ffi::CString::new(head.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        assert!(
            fixture.admit("debugfs").is_err(),
            "FIFO admitted or blocked"
        );
        fs::remove_file(&head).unwrap();
        fixture.sign();
        let source = fixture.root.path().join("sources.json");
        let mut sources: Value = serde_json::from_slice(&fs::read(&source).unwrap()).unwrap();
        sources["sources"][0]["head_cid"] = json!(format!("f01551220{}", "00".repeat(32)));
        fs::write(&source, serde_json::to_vec(&sources).unwrap()).unwrap();
        assert!(fixture
            .admit("debugfs")
            .err()
            .expect("unsafe input must refuse")
            .to_string()
            .contains("CID"));
        sources["sources"][0]["head_cid"] = json!("");
        fs::write(&source, serde_json::to_vec(&sources).unwrap()).unwrap();
        let mut envelope: Value = serde_json::from_slice(&fs::read(&head).unwrap()).unwrap();
        envelope["payload"]["release_sha256"] = json!("00".repeat(32));
        let mut hash = Sha256::new();
        hash.update(b"elastos.release.head.v1\0");
        hash.update(serde_json::to_vec(&envelope["payload"]).unwrap());
        envelope["signature"] = json!(hex::encode(fixture.key.sign(&hash.finalize()).to_bytes()));
        fs::write(head, serde_json::to_vec(&envelope).unwrap()).unwrap();
        assert!(fixture
            .admit("debugfs")
            .err()
            .expect("unsafe input must refuse")
            .to_string()
            .contains("differs from the signed head"));
    }

    #[test]
    fn checked_executable_release_prepared_helpers_launch_only_with_correct_signed_pins() {
        use std::io::ErrorKind;
        use std::time::{Duration, Instant};

        // Use the real native release producer, with local disposable inputs.
        // The fixture key signs the same components descriptor as publication.
        let producer = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../scripts/release-upstream-assets.py");
        for name in ["crosvm", "debugfs", "turnserver"] {
            let mut fixture = Fixture::new(name, None);
            let (_, platform) = platforms().unwrap();
            let output = std::process::Command::new("/usr/bin/python3")
                .arg("-c")
                .arg(
                    r#"
import hashlib, importlib.util, json, pathlib, sys, tarfile
spec = importlib.util.spec_from_file_location('release_assets', sys.argv[1])
assets = importlib.util.module_from_spec(spec)
spec.loader.exec_module(assets)
root, name, platform = pathlib.Path(sys.argv[2]).resolve(), sys.argv[3], sys.argv[4]
payload = root / 'bin' / name
notice = root / 'LICENSE'
notice.write_bytes(b'Isolated executable fixture\n')
def source(path):
    return {'path': str(path), 'checksum': 'sha256:' + hashlib.sha256(path.read_bytes()).hexdigest(), 'max_bytes': 4096}
recipe = {'schema': assets.upstream.SCHEMA, 'component': name, 'platform': platform,
    'version': '1.0.0', 'source': source(payload), 'format': 'raw',
    'root': name, 'entrypoint': name, 'extract_path': name, 'install_path': 'bin',
    'binary_path': name, 'max_unpacked_bytes': 4096,
    'license': {'spdx_id': 'MIT', 'files': [{'name': 'LICENSE', 'source': source(notice)}]}}
assets.selected_recipes = lambda _: [recipe]
assets.resolved_recipe = lambda original, *_: original
manifest = assets.prepare(platform, root / 'cache', root / 'artifacts')
info = manifest['external'][name]['platforms'][platform]
with tarfile.open(root / 'artifacts' / info['release_path']) as archive:
    payload.write_bytes(archive.extractfile(info['extract_path'] + '/' + info['binary_path']).read())
print(json.dumps(manifest))
"#,
                )
                .arg(&producer)
                .arg(fixture.root.path())
                .arg(name)
                .arg(&platform)
                .test_output()
                .unwrap();
            assert!(
                output.status.success(),
                "release preparation failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            let prepared_manifest: Value = serde_json::from_slice(&output.stdout).unwrap();
            for pin in ["correct", "missing", "wrong"] {
                let mut manifest = prepared_manifest.clone();
                let info = &mut manifest["external"][name]["platforms"][&platform];
                match pin {
                    "missing" => {
                        info.as_object_mut().unwrap().remove("executable_checksum");
                    }
                    "wrong" => {
                        info["executable_checksum"] = json!(format!("sha256:{}", "00".repeat(32)))
                    }
                    _ => {}
                }
                let bytes = serde_json::to_vec(&manifest).unwrap();
                fs::write(fixture.root.path().join("components.json"), &bytes).unwrap();
                let (release_platform, _) = platforms().unwrap();
                fixture.payload["platforms"][&release_platform]["components"] = json!({
                    "sha256": hex::encode(Sha256::digest(&bytes)), "size": bytes.len()
                });
                fixture.sign();
                let admitted = fixture.admit(name);
                if pin == "missing" {
                    assert!(admitted
                        .err()
                        .unwrap()
                        .to_string()
                        .contains("digest is missing"));
                    continue;
                }
                let prepared = admitted.unwrap().verify_at_spawn();
                if pin == "wrong" {
                    assert!(prepared
                        .expect_err("unsafe input must refuse")
                        .contains("checksum"));
                    continue;
                }
                let prepared = prepared.unwrap();
                let mut command = std::process::Command::new(prepared.exec_path());
                let _executable = prepared.bind_command(&mut command).unwrap();
                // A concurrent fork can hold the private copy open for writing
                // until exec. Retry only the launch of this same verified copy.
                let deadline = Instant::now() + Duration::from_secs(5);
                let status = loop {
                    match command.spawn() {
                        Ok(mut child) => {
                            let left = deadline.saturating_duration_since(Instant::now());
                            let output =
                                elastos_common::test_process::finish_within(&mut child, None, left)
                                    .unwrap();
                            break output.status;
                        }
                        Err(err) if err.kind() == ErrorKind::ExecutableFileBusy => {
                            let remaining = deadline.saturating_duration_since(Instant::now());
                            std::thread::sleep(remaining.min(Duration::from_millis(10)));
                            assert!(
                                Instant::now() < deadline,
                                "{name} still busy after 5s: {err}"
                            );
                        }
                        Err(err) => panic!("{name} failed to launch: {err}"),
                    }
                };
                assert!(status.success(), "{name} exited with {status}");
            }
        }
    }

    #[test]
    fn checked_executable_host_helpers_refuse_wrong_missing_and_swapped_bytes() {
        for name in ["crosvm", "debugfs", "turnserver"] {
            let correct = format!(
                "sha256:{}",
                hex::encode(Sha256::digest(b"#!/bin/sh\nexit 0\n"))
            );
            let fixture = Fixture::new(name, Some(&correct));
            let checked = fixture.admit(name).unwrap();
            // Plant the replacement after a successful byte check, then ask
            // the same admitted executable to prepare the real launch.
            drop(checked.verify_at_spawn().unwrap());
            fs::write(
                fixture.root.path().join("bin").join(name),
                b"#!/bin/sh\nexit 99\n",
            )
            .unwrap();
            assert!(
                checked
                    .verify_at_spawn()
                    .expect_err("unsafe input must refuse")
                    .contains("checksum"),
                "{name} swap was accepted"
            );
            let wrong = Fixture::new(name, Some(&format!("sha256:{}", "00".repeat(32))));
            assert!(wrong
                .admit(name)
                .unwrap()
                .verify_at_spawn()
                .expect_err("unsafe input must refuse")
                .contains("checksum"));
            let missing = Fixture::new(name, None);
            assert!(missing
                .admit(name)
                .err()
                .expect("missing pin must refuse")
                .to_string()
                .contains("digest is missing"));
        }
    }

    #[test]
    fn checked_executable_host_helpers_refuse_forged_release_and_manifest() {
        let correct = format!(
            "sha256:{}",
            hex::encode(Sha256::digest(b"#!/bin/sh\nexit 0\n"))
        );
        let mut fixture = Fixture::new("debugfs", Some(&correct));
        let release_path = fixture.root.path().join("installation/release.json");
        let mut forged: Value = serde_json::from_slice(&fs::read(&release_path).unwrap()).unwrap();
        forged["payload"]["extra"] = json!(true);
        fs::write(&release_path, serde_json::to_vec(&forged).unwrap()).unwrap();
        assert!(fixture
            .admit("debugfs")
            .err()
            .expect("forged metadata must refuse")
            .to_string()
            .contains("signature refused"));
        fixture.key = ed25519_dalek::SigningKey::from_bytes(&[43; 32]);
        fixture.sign();
        assert!(fixture
            .admit("debugfs")
            .err()
            .expect("forged metadata must refuse")
            .to_string()
            .contains("publisher pins"));
        fixture.key = ed25519_dalek::SigningKey::from_bytes(&[42; 32]);
        fixture.sign();
        fs::write(fixture.root.path().join("components.json"), b"{}").unwrap();
        assert!(fixture
            .admit("debugfs")
            .err()
            .expect("forged metadata must refuse")
            .to_string()
            .contains("manifest differs"));
    }

    #[test]
    fn checked_executable_host_command_runs_held_bytes_after_source_swap() {
        if ran_in_isolated_child(
            "checked_executable_host_command_runs_held_bytes_after_source_swap",
        ) {
            return;
        }

        let correct = format!(
            "sha256:{}",
            hex::encode(Sha256::digest(b"#!/bin/sh\nexit 0\n"))
        );
        let fixture = Fixture::new("turnserver", Some(&correct));
        let prepared = fixture
            .admit("turnserver")
            .unwrap()
            .verify_at_spawn()
            .unwrap();
        let mut command = std::process::Command::new(prepared.exec_path());
        let executable = prepared.bind_command(&mut command).unwrap();
        fs::write(
            fixture.root.path().join("bin/turnserver"),
            b"#!/bin/sh\nexit 99\n",
        )
        .unwrap();
        let mut child = command.spawn().unwrap();
        drop(command);
        assert!(
            executable.exec_path().exists(),
            "verified copy lost before reap"
        );
        assert!(
            elastos_common::test_process::finish(&mut child, None)
                .unwrap()
                .status
                .success(),
            "the swapped executable ran"
        );
        let path = executable.exec_path().to_path_buf();
        drop(executable);
        assert!(!path.exists(), "verified copy retained after reap");
    }
}
