//! Disposable publisher authority for VM helper tests. The temp Home owns all
//! trust and is removed with the test; product admission remains unchanged.
use super::*;
use ed25519_dalek::{Signer as _, SigningKey};

pub(super) fn sign_crosvm(data: &Path) {
    sign_helper(data, "crosvm");
}

pub(super) fn sign_helper(data: &Path, name: &str) {
    let key = SigningKey::from_bytes(&[42; 32]);
    let did = elastos_identity::encode_signing_key_did(&key);
    let os = if cfg!(target_os = "macos") {
        "darwin"
    } else {
        "linux"
    };
    let (arch, component_arch) = match std::env::consts::ARCH {
        "aarch64" => ("aarch64", "arm64"),
        "x86_64" => ("x86_64", "amd64"),
        other => panic!("unsupported fixture CPU: {other}"),
    };
    let manifest = serde_json::to_vec(&json!({"external": {name: {"platforms": {
        format!("{os}-{component_arch}"): {"install_path": "bin", "binary_path": name,
            "extract_path": "archive", "executable_checksum": sha256_label(&fs::read(data.join("bin").join(name)).unwrap())}
    }}}})).unwrap();
    fs::write(data.join("components.json"), &manifest).unwrap();
    fs::write(
        data.join("sources.json"),
        serde_json::to_vec(&json!({
            "schema": "elastos.trusted-sources/v1", "default_source": "fixture",
            "sources": [{"name": "fixture", "publisher_dids": [did],
                "installed_version": "1.0.0", "channel": "canary"}]
        }))
        .unwrap(),
    )
    .unwrap();
    for name in ["sources.json", "components.json"] {
        fs::set_permissions(data.join(name), fs::Permissions::from_mode(0o600)).unwrap();
    }
    let installation = data.join("installation");
    fs::create_dir_all(&installation).unwrap();
    fs::set_permissions(&installation, fs::Permissions::from_mode(0o700)).unwrap();
    let sign = |name: &str, domain: &[u8], payload: Value| {
        let mut digest = Sha256::new();
        digest.update(domain);
        digest.update(serde_json::to_vec(&payload).unwrap());
        let signature = key.sign(&digest.finalize());
        let bytes = serde_json::to_vec(&json!({"payload": payload, "signer_did": did,
            "signature": signature.to_bytes().iter().map(|b| format!("{b:02x}")).collect::<String>()})).unwrap();
        let path = installation.join(name);
        fs::write(&path, &bytes).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
        bytes
    };
    let release = sign(
        "release.json",
        b"elastos.release.v1\0",
        json!({
            "schema": "elastos.release/v1", "version": "1.0.0", "channel": "canary",
            "platforms": {format!("{arch}-{os}"): {"components": {
                "sha256": sha256_label(&manifest).trim_start_matches("sha256:"), "size": manifest.len()}}}
        }),
    );
    let digest = sha256_label(&release);
    let digest = digest.trim_start_matches("sha256:");
    sign(
        "release-head.json",
        b"elastos.release.head.v1\0",
        json!({
            "schema": "elastos.release.head/v1", "version": "1.0.0", "channel": "canary",
            "latest_release_cid": format!("f01551220{digest}"), "release_sha256": digest
        }),
    );
}

#[test]
fn signed_crosvm_fixture_launches_and_requires_a_new_signature_after_a_change() {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("bin")).unwrap();
    let path = root.path().join("bin/crosvm");
    fs::write(&path, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    sign_crosvm(root.path());
    let admit = || {
        elastos_runtime::provider::host_executable::checked_host_executable(
            root.path(),
            "crosvm",
            &path,
        )
        .unwrap()
    };
    let prepared = admit().verify_at_spawn().unwrap();
    let mut command = Command::new(prepared.exec_path());
    let _owner = prepared.bind_command(&mut command).unwrap();
    assert!(command.spawn_gated().unwrap().wait().unwrap().success());
    fs::write(&path, "#!/bin/sh\nexit 3\n").unwrap();
    assert!(admit().verify_at_spawn().is_err());
    sign_crosvm(root.path());
    let prepared = admit().verify_at_spawn().unwrap();
    let mut command = Command::new(prepared.exec_path());
    let _owner = prepared.bind_command(&mut command).unwrap();
    assert_eq!(
        command.spawn_gated().unwrap().wait().unwrap().code(),
        Some(3)
    );
}
