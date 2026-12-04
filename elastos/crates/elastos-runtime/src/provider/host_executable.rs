//! VM host helpers use the installed publisher's signed release, like providers.
//! An archive checksum identifies the download; executable_checksum identifies
//! the file loaded by the kernel. Local receipts and environment digests confer
//! no authority. A source Home without signed pins receives a refusal.
use std::fs;
use std::io::Read;
use std::path::{Component, Path};

use anyhow::{ensure, Context, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::release_admission::{verify_installed_channel, verify_release_binding};
use super::CheckedExecutable;

/// The installed-release readers share no-follow, owner and hard-link admission.
pub fn open_signed_input(path: &Path, private: bool) -> Result<fs::File> {
    use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)
        .with_context(|| format!("VM helper signed input {} is unavailable", path.display()))?;
    let metadata = file.metadata()?;
    ensure!(
        metadata.is_file()
            && metadata.nlink() == 1
            && metadata.uid() == unsafe { libc::geteuid() }
            && metadata.mode() & 0o7022 == 0
            && (!private || metadata.mode() & 0o7777 == 0o600),
        "Installed signed input has unsafe ownership or permissions"
    );
    Ok(file)
}

fn read_json_bytes(path: &Path) -> Result<Vec<u8>> {
    let file = open_signed_input(path, false)?;
    let mut bytes = Vec::new();
    file.take(4 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() <= 4 * 1024 * 1024,
        "VM helper signed input is too large"
    );
    Ok(bytes)
}

fn verify_envelope(bytes: &[u8], source: &Value, domain: &[u8]) -> Result<Value> {
    let envelope: Value = serde_json::from_slice(bytes)?;
    let signer = envelope["signer_did"]
        .as_str()
        .context("VM helper release signer is missing")?;
    ensure!(
        source["publisher_dids"]
            .as_array()
            .is_some_and(|pins| pins.iter().any(|pin| pin.as_str() == Some(signer))),
        "VM helper release signer differs from the installed publisher pins"
    );
    let key = elastos_identity::decode_did_key(signer)?;
    let signature = ed25519_dalek::Signature::from_slice(&hex::decode(
        envelope["signature"]
            .as_str()
            .context("VM helper release signature is missing")?,
    )?)?;
    let payload = &envelope["payload"];
    ensure!(!payload.is_null(), "VM helper release payload is missing");
    let mut hash = Sha256::new();
    hash.update(domain);
    hash.update(serde_json::to_vec(payload)?);
    key.verify_strict(&hash.finalize(), &signature)
        .context("VM helper release signature refused")?;
    Ok(envelope)
}

fn read_release(data: &Path, source: &Value) -> Result<Value> {
    use std::os::unix::fs::MetadataExt as _;
    let check_dir = |path: &Path, mask: u32, private: bool| -> Result<()> {
        let meta = fs::symlink_metadata(path)?;
        ensure!(
            meta.is_dir()
                && meta.uid() == unsafe { libc::geteuid() }
                && meta.mode() & mask == 0
                && (!private || meta.mode() & 0o7777 == 0o700),
            "Installed release directory has unsafe ownership or permissions"
        );
        Ok(())
    };
    check_dir(data, 0o7002, false)?;
    let installation = data.join("installation");
    let private = match fs::symlink_metadata(&installation) {
        Ok(_) => {
            check_dir(&installation, 0o7022, true)?;
            let entries = fs::read_dir(&installation)?.collect::<std::io::Result<Vec<_>>>()?;
            for entry in &entries {
                ensure!(
                    entry.file_name() == "release.json" || entry.file_name() == "release-head.json",
                    "Installed release directory contains unexpected state"
                );
            }
            !entries.is_empty()
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => return Err(error.into()),
    };
    let root = if private {
        installation
    } else {
        elastos_common::localhost::publisher_root_path(data)
    };
    let mut parent = data.to_path_buf();
    for part in root.strip_prefix(data)?.components() {
        ensure!(
            matches!(part, Component::Normal(_)),
            "Invalid installed release directory"
        );
        parent.push(part);
        check_dir(&parent, 0o7022, private)?;
    }
    let read = |name| -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        open_signed_input(&root.join(name), private)?
            .take(256 * 1024 + 1)
            .read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() <= 256 * 1024,
            "VM helper signed input is too large"
        );
        Ok(bytes)
    };
    let head_bytes = read("release-head.json")?;
    let head = verify_envelope(&head_bytes, source, b"elastos.release.head.v1\0")?;
    let bytes = read("release.json")?;
    let release = verify_envelope(&bytes, source, b"elastos.release.v1\0")?;
    verify_release_binding(&head, &bytes, &release)?;
    if let Some(cid) = source["head_cid"].as_str().filter(|cid| !cid.is_empty()) {
        elastos_namespace::verify_single_block_cid(cid, &head_bytes).map_err(anyhow::Error::msg)?;
    }
    let cid = head["payload"]["latest_release_cid"]
        .as_str()
        .context("Installed release CID is missing")?;
    elastos_namespace::verify_single_block_cid(cid, &bytes).map_err(anyhow::Error::msg)?;
    ensure!(
        release["payload"]["version"].as_str() == source["installed_version"].as_str()
            && source["installed_version"]
                .as_str()
                .is_some_and(|s| !s.is_empty()),
        "VM helper release version differs from the installed source"
    );
    verify_installed_channel(
        source["channel"].as_str().unwrap_or(""),
        release["payload"]["channel"].as_str().unwrap_or(""),
    )?;
    Ok(release)
}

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
    let sources: Value = serde_json::from_slice(&read_json_bytes(&data.join("sources.json"))?)?;
    ensure!(
        sources["schema"] == "elastos.trusted-sources/v1",
        "VM helper source schema is invalid"
    );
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
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt as _;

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
            assert!(command.status().unwrap().success());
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
                .output()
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
                        .err()
                        .expect("unsafe input must refuse")
                        .contains("checksum"));
                    continue;
                }
                let prepared = prepared.unwrap();
                let mut command = std::process::Command::new(prepared.exec_path());
                let _executable = prepared.bind_command(&mut command).unwrap();
                assert!(
                    command.status().unwrap().success(),
                    "{name} failed to launch"
                );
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
                    .err()
                    .expect("unsafe input must refuse")
                    .contains("checksum"),
                "{name} swap was accepted"
            );
            let wrong = Fixture::new(name, Some(&format!("sha256:{}", "00".repeat(32))));
            assert!(wrong
                .admit(name)
                .unwrap()
                .verify_at_spawn()
                .err()
                .expect("unsafe input must refuse")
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
            child.wait().unwrap().success(),
            "the swapped executable ran"
        );
        let path = executable.exec_path().to_path_buf();
        drop(executable);
        assert!(!path.exists(), "verified copy retained after reap");
    }
}
