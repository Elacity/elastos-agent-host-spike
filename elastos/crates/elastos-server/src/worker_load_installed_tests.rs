use super::*;
use elastos_runtime::signature::{sign_capsule, SigningKey};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{fs, process::Command, sync::OnceLock};

const WORKER: &str = "elastos-component-worker";

// A server-only test run also needs the worker from this checkout.
pub(super) fn worker_binary() -> &'static [u8] {
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    BYTES.get_or_init(|| {
        let build = Command::new(env!("CARGO"))
            .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
            .args([
                "build",
                "--locked",
                "--offline",
                "--message-format=json",
                "-p",
                WORKER,
            ])
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "{}",
            String::from_utf8_lossy(&build.stderr)
        );
        let path = build
            .stdout
            .split(|b| *b == b'\n')
            .filter_map(|line| serde_json::from_slice::<Value>(line).ok())
            .find_map(|row| row["executable"].as_str().map(PathBuf::from))
            .unwrap();
        assert_eq!(path.file_name().unwrap(), WORKER);
        fs::read(path).unwrap()
    })
}

fn install_worker(data: &Path, bytes: &[u8], key: SigningKey) {
    let path = format!("bin/{WORKER}");
    fs::create_dir_all(data.join("bin")).unwrap();
    crate::test_support::write_from_child(&data.join(&path), bytes, 0o700);
    let platform = crate::setup::detect_platform();
    let components = serde_json::to_vec(&json!({
        "external": {(WORKER): {
            "version": "0.1.0", "install_path": path,
            "provider_runtime": {
                "role":"provider", "substrate":"native", "execution":"native-provider",
                "runtime_abi":"elastos.provider-stdio/v1", "provides":"elastos://worker/*"
            },
            "platforms": {(platform.clone()): {
                "install_path":path, "release_path": format!("{WORKER}-{platform}"),
                "checksum": format!("sha256:{:x}", Sha256::digest(bytes)),
                "cid":crate::setup::catalog_head_cid(bytes).unwrap(), "size":bytes.len()
            }}
        }}, "capsules":{}, "profiles":{}
    }))
    .unwrap();
    fs::write(data.join("components.json"), &components).unwrap();
    let records = crate::capsule_record::records_matching_components(&components, &key);
    crate::installed_release::tests::sign_fixture_release(data, Some(records), key);
    let dir = data.join("capsules").join(WORKER);
    fs::create_dir_all(&dir).unwrap();
    let manifest = json!({
        "schema":"elastos.capsule/v1", "name":WORKER, "version":"0.1.0",
        "role":"provider", "type":"native-provider", "execution":"native-provider",
        "runtime_abi":"elastos.provider-stdio/v1", "entrypoint":WORKER,
        "provides":"elastos://worker/*",
        "authority":{"reason":"Load an admitted component", "rights":[],
          "audit_events":["worker.load"], "capabilities":[{
            "resource":"elastos://worker/*", "actions":["write"], "operations":["load"]
          }]},
        "interfaces":[{"id":"worker.load", "version":"0.1.0", "description":"Load only",
           "methods":[{"id":"load","description":"Accept bytes","risk":"write",
            "approval":"runtime_policy","audit":"event","resource":"elastos://worker/*","operation":"load"}]}]
    });
    fs::write(dir.join("capsule.json"), manifest.to_string()).unwrap();
}

async fn installed() -> (Runtime, tempfile::TempDir, PathBuf, Vec<u8>) {
    let (runtime, home) = tests::test_runtime().await;
    let data = home.path().canonicalize().unwrap();
    let key = SigningKey::from_bytes(&rand::random());
    let folder = data.join("load-app");
    fs::create_dir(&folder).unwrap();
    let mut manifest: CapsuleManifest =
        serde_json::from_str(&tests::component_manifest_json("load-app")).unwrap();
    let mut bytes = tests::quiet_component();
    // A custom section with an empty name and 64 KiB of padding.
    bytes.extend_from_slice(&[0, 0x81, 0x80, 4, 0]);
    bytes.resize(bytes.len() + 65536, 0);
    sign_capsule(&key, &mut manifest, &hash_content(&bytes)).unwrap();
    fs::write(
        folder.join("capsule.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    fs::write(folder.join(manifest.entrypoint), &bytes).unwrap();
    install_worker(&data, worker_binary(), key);
    crate::setup::record_install_cid(&data, &folder, &folder);
    runtime
        .configure_capsule_admission(&data, &[], true)
        .await
        .unwrap();
    (runtime, home, folder, bytes)
}

#[tokio::test]
async fn installed_worker_loads_only_checked_bytes() {
    let (runtime, _home, folder, bytes) = installed().await;
    let mut previous = String::new();
    for _ in 0..2 {
        let receipt = runtime.load_checked_component_only(&folder).await.unwrap();
        assert_eq!(receipt.generation, 1);
        assert_eq!(receipt.total, bytes.len() as u64);
        assert_eq!(receipt.digest, <[u8; 32]>::from(Sha256::digest(&bytes)));
        assert_eq!(receipt.activation.len(), 32);
        assert_eq!(
            receipt.activation,
            hex::encode(hex::decode(&receipt.activation).unwrap())
        );
        assert_ne!(receipt.activation, previous);
        previous = receipt.activation;
        assert!(runtime.list_capsules().await.is_empty());
    }
}

#[tokio::test]
async fn replacing_the_source_after_admission_keeps_the_saved_digest() {
    let (runtime, _home, folder, bytes) = installed().await;
    let entry = folder.join("app.component.wasm");
    let result = runtime
        .select_component(
            &folder,
            vec![],
            (None, None, None),
            None,
            Selection::LoadOnly,
            (|_| {}, |_| fs::write(&entry, b"replaced").unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(fs::read(entry).unwrap(), b"replaced");
    let Selected::Loaded(receipt) = result else {
        panic!("guest started")
    };
    assert_eq!(receipt.digest, <[u8; 32]>::from(Sha256::digest(bytes)));
}

#[tokio::test]
async fn dev_mode_refuses_missing_and_invalid_release_inputs() {
    use elastos_common::localhost::{publisher_release_head_path, publisher_release_manifest_path};
    let (runtime, home, folder, _) = installed().await;
    let data = home.path();
    fs::write(data.join("config.toml"), "dev_mode = true\n").unwrap();
    for path in [
        publisher_release_head_path(data),
        publisher_release_manifest_path(data),
    ] {
        let saved = fs::read(&path).unwrap();
        fs::remove_file(&path).unwrap();
        for invalid in [false, true] {
            if invalid {
                fs::write(&path, b"{}").unwrap();
            }
            let error = runtime
                .load_checked_component_only(&folder)
                .await
                .unwrap_err();
            assert!(error.to_string().contains("installed publisher"), "{error}");
            let error = worker_load_home::load(data.to_owned(), vec![1])
                .await
                .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("release envelope verification failed"),
                "{error}"
            );
        }
        fs::write(path, saved).unwrap();
    }
    fs::remove_file(data.join("sources.json")).unwrap();
    fs::remove_file(publisher_release_head_path(data)).unwrap();
    fs::remove_file(publisher_release_manifest_path(data)).unwrap();
    let error = runtime
        .load_checked_component_only(&folder)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("installed publisher"), "{error}");
    let error = worker_load_home::load(data.to_owned(), vec![1])
        .await
        .unwrap_err();
    assert!(error.to_string().contains("signed release"), "{error}");

    runtime
        .configure_capsule_admission(data, &[], true)
        .await
        .unwrap();
    fs::write(
        folder.join("capsule.json"),
        tests::component_manifest_json("load-app"),
    )
    .unwrap();
    let error = runtime
        .load_checked_component_only(&folder)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("checked admission"), "{error}");
}

#[tokio::test]
async fn worker_requires_signed_bytes_and_zero_rights() {
    let (runtime, home, folder, _) = installed().await;
    let path = home
        .path()
        .join("capsules")
        .join(WORKER)
        .join("capsule.json");
    let manifest: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    for field in ["rights", "engine_rights"] {
        let mut denied = manifest.clone();
        denied["authority"][field] = json!([{"id":"storage","rules":["read"]}]);
        fs::write(&path, denied.to_string()).unwrap();
        let error = runtime
            .load_checked_component_only(&folder)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("zero rights"), "{error}");
    }
    fs::write(&path, manifest.to_string()).unwrap();
    let binary = home.path().join("bin").join(WORKER);
    crate::test_support::write_from_child(&binary, b"replacement", 0o700);
    let error = runtime
        .load_checked_component_only(&folder)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("checksum"), "{error}");
    fs::remove_file(binary).unwrap();
    let error = runtime
        .load_checked_component_only(&folder)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("refused by name"), "{error}");
}

#[tokio::test]
async fn worker_refuses_a_release_without_a_signed_worker_record() {
    let (_runtime, home, _, bytes) = installed().await;
    let data = home.path().canonicalize().unwrap();
    let key = SigningKey::from_bytes(&rand::random());
    let records = crate::capsule_record::record_release_fields(&key, Vec::new());
    crate::installed_release::tests::sign_fixture_release(&data, Some(records), key);
    let error = worker_load_home::load(data, bytes).await.unwrap_err();
    assert!(error.to_string().contains("record"), "{error}");
}

#[tokio::test]
async fn worker_refuses_empty_or_oversized_components_before_launch() {
    let home = tempfile::tempdir().unwrap();
    for size in [0, elastos_common::worker_load::MAX_TOTAL_BYTES as usize + 1] {
        let error = worker_load_home::load(home.path().to_owned(), vec![0; size])
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "invalid worker load size");
    }
}
