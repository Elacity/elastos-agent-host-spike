use super::*;
use elastos_common::test_process::TestCommand as _;
use std::cell::RefCell;
use std::os::unix::fs::MetadataExt as _;
use std::os::unix::fs::{symlink, PermissionsExt};

thread_local! {
    static AFTER_VERIFIED_READ: RefCell<Option<Box<dyn Fn()>>> = RefCell::new(None);
    static SYNC_PATHS: RefCell<Option<Vec<std::path::PathBuf>>> = const { RefCell::new(None) };
}

pub(crate) fn after_verified_release_read() {
    AFTER_VERIFIED_READ.with(|slot| {
        if let Some(hook) = slot.borrow().as_ref() {
            hook();
        }
    });
}

pub(crate) struct VerifiedReadInterrupt;

impl VerifiedReadInterrupt {
    pub(crate) fn arm(hook: impl Fn() + 'static) -> Self {
        AFTER_VERIFIED_READ.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
        Self
    }
}

impl Drop for VerifiedReadInterrupt {
    fn drop(&mut self) {
        AFTER_VERIFIED_READ.with(|slot| *slot.borrow_mut() = None);
    }
}

pub(crate) fn note_sync(path: &Path) {
    SYNC_PATHS.with(|slot| {
        if let Some(paths) = slot.borrow_mut().as_mut() {
            paths.push(path.to_path_buf());
        }
    });
}

pub(crate) struct SyncCapture;

impl SyncCapture {
    pub(crate) fn start() -> Self {
        SYNC_PATHS.with(|slot| *slot.borrow_mut() = Some(Vec::new()));
        Self
    }

    pub(crate) fn includes(&self, path: &Path) -> bool {
        SYNC_PATHS.with(|slot| {
            slot.borrow()
                .as_ref()
                .is_some_and(|paths| paths.iter().any(|saved| saved == path))
        })
    }
}

impl Drop for SyncCapture {
    fn drop(&mut self) {
        SYNC_PATHS.with(|slot| *slot.borrow_mut() = None);
    }
}

use serde_json::{json, Value};

/// Signs a test install: a publisher release head and manifest over this
/// Home's components.json. Generic (no product names), shared by tests that
/// need a Home with a signed installed release. The runtime file is
/// `fixture-runtime-bin` so it does not collide with a `runtime` directory.
#[cfg(unix)]
pub(crate) fn sign_test_install(data_dir: &Path) {
    sign_recorded_test_install(data_dir, None);
}

pub(crate) fn test_install_key() -> ed25519_dalek::SigningKey {
    key(0x71)
}

pub(crate) fn sign_native_test_install(data_dir: &Path) {
    let components = fs::read(data_dir.join("components.json")).unwrap();
    let key = test_install_key();
    let records = crate::capsule_record::records_matching_components(&components, &key);
    sign_recorded_test_install(data_dir, Some(records));
}

pub(crate) use super::sign_recorded_test_install;

fn start_fixture() -> (Fixture, std::path::PathBuf, std::path::PathBuf) {
    shell_release_fixture(true)
}

fn shell_release_fixture(records: bool) -> (Fixture, std::path::PathBuf, std::path::PathBuf) {
    native_executable_fixture("shell", records)
}

fn native_executable_fixture(
    name: &str,
    records: bool,
) -> (Fixture, std::path::PathBuf, std::path::PathBuf) {
    let mut fixture = Fixture::new();
    let relative = format!("bin/{name}");
    let path = fixture.data.join(&relative);
    let marker = fixture.data.join("ran");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let script = b"#!/bin/sh\nif [ $# -gt 0 ]; then printf ran > \"$1\"; else read -r _; printf '{\"status\":\"ok\"}\\n'; read -r _; printf '{\"status\":\"ok\"}\\n'; fi\n";
    crate::test_support::write_from_child(&path, script, 0o755);
    fs::write(fixture.data.join("components.json"), serde_json::to_vec(&json!({
        "schema":"elastos.components/v1", "external":{(name):{
            "install_path":relative, "platforms":{(crate::setup::detect_platform()):{
                "install_path":relative, "checksum":format!("sha256:{}", hex::encode(Sha256::digest(script))),
                "release_path":name, "size": script.len(), "cid": raw_cid(script)
            }}
        }}, "capsules":{}, "profiles":{}
    })).unwrap()).unwrap();
    fixture.bind_components_with_records(records);
    (fixture, path, marker)
}

fn start_shell(fixture: &Fixture, path: &Path, marker: &Path) -> Result<()> {
    start_in(&fixture.data, path, marker)
}

fn start_in(data: &Path, path: &Path, marker: &Path) -> Result<()> {
    start_native(data, "shell", path, marker)
}

fn start_native(data: &Path, name: &str, path: &Path, marker: &Path) -> Result<()> {
    let prepared = crate::setup::verify_installed_component_start(data, name, path)?;
    let mut command = std::process::Command::new(prepared.exec_path());
    command.arg(marker);
    prepared.attach_std(&mut command, false)?;
    anyhow::ensure!(command.test_status()?.success());
    Ok(())
}

#[test]
fn installed_component_start_accepts_signed_release() {
    let (fixture, path, marker) = start_fixture();
    start_shell(&fixture, &path, &marker).unwrap();
    assert_eq!(fs::read(marker).unwrap(), b"ran");
}

#[test]
fn installed_host_only_component_starts_with_unrelated_capsule_folders() {
    for name in ["shell", "availability-provider", "tunnel-provider"] {
        let (fixture, binary, marker) = native_executable_fixture(name, true);
        let folder = fixture.data.join("capsules").join(name);
        fs::create_dir_all(&folder).unwrap();
        let manifest = json!({
            "schema": "elastos.capsule/v1", "name": name, "version": "1.0.0",
            "role": "app", "type": "microvm", "entrypoint": "rootfs.ext4"
        });
        fs::write(
            folder.join("capsule.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();

        start_native(&fixture.data, name, &binary, &marker).unwrap();
        assert_eq!(fs::read(&marker).unwrap(), b"ran");
    }
}

#[test]
fn chain_restart_requires_a_member_even_with_a_signed_host_binary() {
    let (home, binary, marker) = native_executable_fixture("chain-provider", true);
    let pin = crate::binaries::checked_native_provider_with_data_dir(&home.data, &binary);
    let manifest: elastos_common::CapsuleManifest = serde_json::from_str(include_str!(
        "../../../../../capsules/chain-provider/capsule.json"
    ))
    .unwrap();
    let error = pin
        .recheck_chain_restart(&home.data, &manifest.authority.unwrap())
        .unwrap_err();
    assert!(
        matches!(&error, elastos_runtime::provider::RestartFailure::Final(reason)
            if reason.contains("requires a signed chain-provider capsule member")),
        "{error:?}"
    );
    assert!(!marker.exists());
}

fn shell_capsule_fixture() -> (Fixture, std::path::PathBuf, std::path::PathBuf) {
    let (mut fixture, binary, marker) = start_fixture();
    let folder = fixture.data.join("capsules/shell");
    let bytes = include_bytes!("../../../../capsules/shell/capsule.json");
    let manifest: Value = serde_json::from_slice(bytes).unwrap();
    let archive = crate::setup::tests::pack_manifest(&manifest, &[]);
    fs::create_dir_all(&folder).unwrap();
    fs::write(
        folder.join("capsule.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    let info = cache_native_capsule(&fixture.data, &folder, &archive);
    let components_path = fixture.data.join("components.json");
    let mut components: Value =
        serde_json::from_slice(&fs::read(&components_path).unwrap()).unwrap();
    components["external"]["shell"]["capsule_metadata"] =
        json!({"install_path":"capsules/shell", "platforms":{"*":info}});
    fs::write(components_path, serde_json::to_vec(&components).unwrap()).unwrap();
    fixture.bind_native_records();
    (fixture, binary, marker)
}

#[test]
fn installed_shell_starts_with_its_signed_capsule_folder() {
    let (fixture, binary, marker) = shell_capsule_fixture();
    let manifest = fixture.data.join("capsules/shell/capsule.json");
    assert_eq!(
        crate::setup::admit_installed_native_component(&fixture.data, "shell", &binary, None)
            .unwrap(),
        Some(fs::read(manifest).unwrap())
    );
    start_shell(&fixture, &binary, &marker).unwrap();
    assert_eq!(fs::read(marker).unwrap(), b"ran");
}

#[test]
fn installed_shell_refuses_signed_metadata_without_executable_record() {
    let (mut fixture, binary, marker) = shell_capsule_fixture();
    let path = fixture.data.join("components.json");
    let mut components: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    // Keep the executable checksum and the signed capsule archive.
    let executable =
        &mut components["external"]["shell"]["platforms"][crate::setup::detect_platform()];
    assert!(executable
        .as_object_mut()
        .unwrap()
        .remove("release_path")
        .is_some());
    fs::write(path, serde_json::to_vec(&components).unwrap()).unwrap();
    fixture.bind_native_records();

    let error = start_shell(&fixture, &binary, &marker).unwrap_err();
    assert!(
        format!("{error:#}").contains("no signed capsule record for shell"),
        "{error:#}"
    );
    assert!(!marker.exists());
}

#[test]
fn installed_shell_refuses_its_tampered_capsule_folder() {
    let (fixture, binary, marker) = shell_capsule_fixture();
    let manifest = fixture.data.join("capsules/shell/capsule.json");
    let mut changed: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    changed["description"] = json!("Changed manifest");
    fs::write(manifest, serde_json::to_vec(&changed).unwrap()).unwrap();
    let error = start_shell(&fixture, &binary, &marker).unwrap_err();
    assert!(
        matches!(
            error.downcast_ref::<crate::bundle_admission::BundleRefusal>(),
            Some(crate::bundle_admission::BundleRefusal::Walk {
                code: "bundle_cid_mismatch",
                ..
            })
        ),
        "{error:#}"
    );
    assert!(!marker.exists());
}

#[test]
fn installed_component_start_refuses_shell_without_signed_capsule_record() {
    let (fixture, binary, marker) = shell_release_fixture(false);
    let capsule = fixture.data.join("capsules/shell");
    fs::create_dir_all(&capsule).unwrap();
    let path = capsule.join("shell");
    fs::rename(binary, &path).unwrap();
    fs::write(
        capsule.join("capsule.json"),
        br#"{"schema":"elastos.capsule/v1","name":"shell","version":"0.1.0","role":"shell","type":"wasm"}"#,
    ).unwrap();
    let error = start_shell(&fixture, &path, &marker).unwrap_err();
    assert!(error
        .downcast_ref::<crate::capsule_record::UpdateRequired>()
        .is_some());
    assert!(!marker.exists());
}

fn native_provider_fixture(requires: Value) -> (Fixture, std::path::PathBuf, std::path::PathBuf) {
    let mut fixture = Fixture::new();
    let key = "localhost-provider";
    let binary = fixture.data.join("bin").join(key);
    let folder = fixture.data.join("capsules").join(key);
    let script = b"#!/bin/sh\nprintf ran > \"$1\"\n";
    let mut manifest: Value = serde_json::from_str(include_str!(
        "../../../../capsules/localhost-provider/capsule.json"
    ))
    .unwrap();
    manifest["requires"] = requires;
    fs::create_dir_all(binary.parent().unwrap()).unwrap();
    fs::create_dir_all(&folder).unwrap();
    crate::test_support::write_from_child(&binary, script, 0o755);
    let manifest_path = folder.join("capsule.json");
    fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    let archive = crate::setup::tests::pack_manifest(&manifest, &[]);
    let info = cache_native_capsule(&fixture.data, &folder, &archive);
    let repo: Value = serde_json::from_str(include_str!("../../../../../components.json")).unwrap();
    let components = json!({
        "external": {(key): {
            "install_path": format!("bin/{key}"),
            "provider_runtime": repo["external"][key]["provider_runtime"],
            "capsule_metadata": {"install_path": format!("capsules/{key}"), "platforms": {"*": info}},
            "platforms": {(crate::setup::detect_platform()): {
                "release_path": key,
                "install_path": format!("bin/{key}"),
                "checksum": format!("sha256:{:x}", Sha256::digest(script)),
                "cid": raw_cid(script),
                "size": script.len()
            }}
        }}, "schema":"elastos.components/v1", "capsules": {}, "profiles": {}
    });
    fs::write(
        fixture.data.join("components.json"),
        serde_json::to_vec(&components).unwrap(),
    )
    .unwrap();
    fixture.bind_native_records();
    (fixture, binary, manifest_path)
}

pub(crate) fn cache_native_capsule(data: &Path, folder: &Path, archive: &[u8]) -> Value {
    let digest = format!("{:x}", Sha256::digest(archive));
    let cid = raw_cid(archive);
    let cache = data.join("capsules/.archives");
    fs::create_dir_all(&cache).unwrap();
    fs::write(cache.join(&digest), archive).unwrap();
    fs::write(folder.join(".elastos-cid"), format!("{cid}\n")).unwrap();
    crate::setup::write_artifact_sha256_receipt(folder, &digest).unwrap();
    let bundle_cid = crate::stage_cmd::bundle_cid(folder).unwrap();
    json!({
        "release_path": format!("{}-capsule.tar.gz", folder.file_name().unwrap().to_str().unwrap()),
        "extract_path": "pkg",
        "checksum": format!("sha256:{digest}"),
        "cid": cid,
        "size": archive.len(),
        "bundle_cid": bundle_cid
    })
}

#[test]
fn installed_native_provider_refuses_changed_capsule_manifest() {
    let (fixture, binary, manifest) = native_provider_fixture(json!([]));
    let key = "localhost-provider";
    assert!(
        crate::binaries::AdmittedProvider::admit_path(&fixture.data, key, &binary)
            .unwrap()
            .is_some()
    );
    let marker = fixture.data.join("ran");
    let executable =
        crate::setup::verify_installed_component_start(&fixture.data, key, &binary).unwrap();
    let mut command = std::process::Command::new(executable.exec_path());
    command.arg(&marker);
    executable.attach_std(&mut command, false).unwrap();
    assert!(command.test_status().unwrap().success());
    assert_eq!(fs::read(&marker).unwrap(), b"ran");
    fs::remove_file(&marker).unwrap();
    let mut changed: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    changed["description"] = json!("Changed manifest");
    fs::write(manifest, serde_json::to_vec(&changed).unwrap()).unwrap();
    fs::write(fixture.data.join("config.toml"), "dev_mode = true\n").unwrap();
    let error =
        crate::setup::verify_installed_component_start(&fixture.data, key, &binary).unwrap_err();
    assert!(matches!(
        error.downcast_ref::<crate::bundle_admission::BundleRefusal>(),
        Some(crate::bundle_admission::BundleRefusal::Walk {
            code: "bundle_cid_mismatch",
            ..
        })
    ));
    let Err(error) = crate::binaries::AdmittedProvider::admit_path(&fixture.data, key, &binary)
    else {
        panic!("provider admission accepted changed manifest");
    };
    assert!(matches!(
        error.downcast_ref::<crate::bundle_admission::BundleRefusal>(),
        Some(crate::bundle_admission::BundleRefusal::Walk {
            code: "bundle_cid_mismatch",
            ..
        })
    ));
    assert!(!marker.exists());
}

const V2_PROVIDER_SCRIPT: &[u8] = b"#!/bin/sh\nprintf ran > \"$1\"\n";
const V2_USER_DOCUMENT: &[u8] = b"upgrade-document";
const V2_PROVIDER_REPAIR_TEST: &str =
    "installed_release::tests::a_controller_opened_home_repairs_a_v2_provider_and_keeps_user_data";
const V2_JOURNAL_REPAIR_TEST: &str = "installed_release::tests::a_controller_opened_home_admits_native_providers_after_the_update_journal_clears";

pub(crate) fn install_signed_localhost_provider(
    fixture: &mut Fixture,
) -> (std::path::PathBuf, Vec<u8>, String, String) {
    let key = "localhost-provider";
    let binary = fixture.data.join("bin").join(key);
    let folder = fixture.data.join("capsules").join(key);
    let mut manifest: Value = serde_json::from_str(include_str!(
        "../../../../capsules/localhost-provider/capsule.json"
    ))
    .unwrap();
    manifest["requires"] = json!([]);
    fs::create_dir_all(binary.parent().unwrap()).unwrap();
    fs::create_dir_all(&folder).unwrap();
    crate::test_support::write_from_child(&binary, V2_PROVIDER_SCRIPT, 0o755);
    fs::write(
        folder.join("capsule.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    let icons = [
        ("icons/icon-32.png", &b"png"[..]),
        ("icons/icon-64.png", &b"png"[..]),
        ("icons/icon-128.png", &b"png"[..]),
        ("icons/icon-256.png", &b"png"[..]),
    ];
    for (path, bytes) in icons {
        let path = folder.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    let archive = crate::setup::tests::pack_manifest(&manifest, &icons);
    let info = cache_native_capsule(&fixture.data, &folder, &archive);
    let archive_cid = info["cid"].as_str().unwrap().to_string();
    let binary_cid = raw_cid(V2_PROVIDER_SCRIPT);
    let repo: Value = serde_json::from_str(include_str!("../../../../../components.json")).unwrap();
    let components = json!({
        "external": {(key): {
            "install_path": format!("bin/{key}"),
            "provider_runtime": repo["external"][key]["provider_runtime"],
            "capsule_metadata": {"install_path": format!("capsules/{key}"), "platforms": {"*": info}},
            "platforms": {(crate::setup::detect_platform()): {
                "release_path": key,
                "install_path": format!("bin/{key}"),
                "checksum": format!("sha256:{:x}", Sha256::digest(V2_PROVIDER_SCRIPT)),
                "cid": binary_cid.clone(),
                "size": V2_PROVIDER_SCRIPT.len()
            }}
        }}, "schema":"elastos.components/v1", "capsules": {}, "profiles": {}
    });
    fs::write(
        fixture.data.join("components.json"),
        serde_json::to_vec(&components).unwrap(),
    )
    .unwrap();
    fixture.bind_native_records();
    (binary, archive, archive_cid, binary_cid)
}

fn user_document(data: &std::path::Path) -> std::path::PathBuf {
    data.join("Documents/upgrade.txt")
}

fn copy_tree(from: &std::path::Path, to: &std::path::Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let dest = to.join(entry.file_name());
        let meta = fs::symlink_metadata(entry.path()).unwrap();
        if meta.is_dir() {
            copy_tree(&entry.path(), &dest);
        } else if meta.file_type().is_symlink() {
            symlink(fs::read_link(entry.path()).unwrap(), dest).unwrap();
        } else {
            fs::copy(entry.path(), &dest).unwrap();
        }
    }
}

fn place_isolated_data_dir(root: &std::path::Path, data: &std::path::Path) {
    // A symlink is not an installed release directory. macOS ignores
    // XDG_DATA_HOME; Linux uses it. Both then join `elastos`.
    let dest = if cfg!(target_os = "macos") {
        root.join("Library/Application Support/elastos")
    } else {
        root.join("elastos")
    };
    copy_tree(data, &dest);
}

fn assert_user_document(data: &std::path::Path) {
    assert_eq!(fs::read(user_document(data)).unwrap(), V2_USER_DOCUMENT);
}

/// v2.0.2 installs the provider binary and its capsule folder and does not keep
/// `capsules/.archives`. The update controller then opens this Home. Admission
/// refuses the provider until that open repairs the signed release, so the
/// document stays unread. Repair must not replace the document, and a changed
/// or unnamed provider stays refused.
#[test]
fn a_controller_opened_home_repairs_a_v2_provider_and_keeps_user_data() {
    if std::env::var_os("V2_PROVIDER_REPAIR_CHILD").is_some() {
        repaired_controller_home_keeps_the_user_document();
        return;
    }
    check_controller_provider_repair(false);
}

#[cfg(target_os = "macos")]
#[test]
fn a_controller_held_copy_repairs_the_signed_archive_at_the_install_path() {
    check_controller_provider_repair(true);
}

fn check_controller_provider_repair(held_copy: bool) {
    let mut fixture = Fixture::bound_to(&std::env::current_exe().unwrap());
    let (binary, archive, archive_cid, binary_cid) =
        install_signed_localhost_provider(&mut fixture);
    fs::remove_dir_all(fixture.data.join("capsules/.archives")).unwrap();
    let document = user_document(&fixture.data);
    fs::create_dir_all(document.parent().unwrap()).unwrap();
    fs::write(&document, V2_USER_DOCUMENT).unwrap();
    let Err(error) =
        crate::binaries::AdmittedProvider::admit_path(&fixture.data, "localhost-provider", &binary)
    else {
        panic!("v2 provider was admitted without its signed archive");
    };
    let text = format!("{error:#}");
    assert!(
        text.contains("localhost-provider") && text.contains("repair"),
        "{text}"
    );
    assert_user_document(&fixture.data);

    let root = tempfile::tempdir().unwrap();
    place_isolated_data_dir(root.path(), &fixture.data);
    let archive_path = root.path().join("archive.bin");
    let binary_path = root.path().join("binary.bin");
    fs::write(&archive_path, &archive).unwrap();
    fs::write(&binary_path, V2_PROVIDER_SCRIPT).unwrap();
    let held = held_copy.then(|| {
        let checksum = format!("sha256:{}", fixture.binary_sha256());
        let image = crate::setup::verified_executable::VerifiedExecutable::prepare(
            &fixture.binary,
            &checksum,
        )
        .unwrap();
        assert_ne!(image.exec_path(), fixture.binary);
        image
    });
    let mut command = std::process::Command::new(
        held.as_ref()
            .map_or(fixture.binary.as_path(), |image| image.exec_path()),
    );
    command
        .args(["--exact", V2_PROVIDER_REPAIR_TEST, "--nocapture"])
        .env("HOME", root.path())
        .env("XDG_DATA_HOME", root.path())
        .env("ELASTOS_UPDATE_CONTROLLER_HOST", "1")
        .env("V2_PROVIDER_REPAIR_CHILD", "1")
        .env("V2_ARCHIVE_CID", &archive_cid)
        .env("V2_ARCHIVE_PATH", &archive_path)
        .env("V2_BINARY_CID", &binary_cid)
        .env("V2_BINARY_PATH", &binary_path);
    if let Some(image) = &held {
        image.attach_std(&mut command, false).unwrap();
    }
    let output = command.test_output().unwrap();
    let reported = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.status.success() && reported.contains("1 passed"),
        "{reported}"
    );
    assert_user_document(&fixture.data);
}

fn repaired_controller_home_keeps_the_user_document() {
    assert_eq!(
        std::env::var("ELASTOS_UPDATE_CONTROLLER_HOST").unwrap(),
        "1"
    );
    let data = crate::sources::default_data_dir();
    assert_user_document(&data);
    let mut served = std::collections::HashMap::new();
    served.insert(
        std::env::var("V2_ARCHIVE_CID").unwrap(),
        fs::read(std::env::var("V2_ARCHIVE_PATH").unwrap()).unwrap(),
    );
    served.insert(
        std::env::var("V2_BINARY_CID").unwrap(),
        fs::read(std::env::var("V2_BINARY_PATH").unwrap()).unwrap(),
    );
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime
        .block_on(async {
            crate::setup::release_closure_tests::transport::FILES
                .scope(served, crate::update_controller::enter_browser_home(true))
                .await
        })
        .unwrap();
    drop(runtime);
    assert_repaired_v2_provider_keeps_user_data(&data);
}

fn assert_repaired_v2_provider_keeps_user_data(data: &std::path::Path) {
    let binary = data.join("bin/localhost-provider");
    assert!(
        crate::binaries::AdmittedProvider::admit_path(data, "localhost-provider", &binary)
            .unwrap()
            .is_some(),
        "repaired Home still cannot admit the v2 provider"
    );
    assert!(
        data.join("capsules/.archives")
            .read_dir()
            .unwrap()
            .next()
            .is_some(),
        "repair did not keep the signed archive"
    );
    assert_user_document(data);

    let unsigned = data.join("bin/object-provider");
    fs::write(&unsigned, V2_PROVIDER_SCRIPT).unwrap();
    fs::set_permissions(&unsigned, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        crate::binaries::AdmittedProvider::admit_path(data, "object-provider", &unsigned)
            .unwrap()
            .is_none(),
        "a provider the signed release does not name was admitted"
    );
    assert_user_document(data);

    let original = fs::read(&binary).unwrap();
    fs::write(&binary, b"changed-provider-bytes").unwrap();
    let Err(error) =
        crate::binaries::AdmittedProvider::admit_path(data, "localhost-provider", &binary)
    else {
        panic!("changed provider bytes were admitted");
    };
    assert!(format!("{error:#}").contains("checksum"), "{error:#}");
    assert_user_document(data);
    fs::write(&binary, &original).unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        crate::binaries::AdmittedProvider::admit_path(data, "localhost-provider", &binary)
            .unwrap()
            .is_some()
    );
    assert_user_document(data);

    let manifest = data.join("capsules/localhost-provider/capsule.json");
    let mut changed: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    changed["description"] = json!("Changed manifest");
    fs::write(&manifest, serde_json::to_vec(&changed).unwrap()).unwrap();
    let Err(error) =
        crate::binaries::AdmittedProvider::admit_path(data, "localhost-provider", &binary)
    else {
        panic!("changed provider manifest was admitted");
    };
    assert!(
        matches!(
            error.downcast_ref::<crate::bundle_admission::BundleRefusal>(),
            Some(crate::bundle_admission::BundleRefusal::Walk {
                code: "bundle_cid_mismatch",
                ..
            })
        ),
        "{error:#}"
    );
    assert_user_document(data);
}

/// A v2 controller opens this Home while `.elastos.update-journal.json` and the
/// installation lock are still held. Repair stays idle until the journal is
/// gone and the lock is released, then the native provider is admitted. A
/// changed folder and an unnamed provider stay refused.
#[test]
fn a_controller_opened_home_admits_native_providers_after_the_update_journal_clears() {
    if std::env::var_os("V2_JOURNAL_REPAIR_CHILD").is_some() {
        controller_home_admits_providers_after_the_journal_clears();
        return;
    }
    let mut fixture = Fixture::bound_to(&std::env::current_exe().unwrap());
    let (binary, archive, archive_cid, binary_cid) =
        install_signed_localhost_provider(&mut fixture);
    fs::remove_dir_all(fixture.data.join("capsules/.archives")).unwrap();
    let document = user_document(&fixture.data);
    fs::create_dir_all(document.parent().unwrap()).unwrap();
    fs::write(&document, V2_USER_DOCUMENT).unwrap();
    let Err(error) =
        crate::binaries::AdmittedProvider::admit_path(&fixture.data, "localhost-provider", &binary)
    else {
        panic!("v2 provider was admitted without its signed archive");
    };
    assert!(format!("{error:#}").contains("repair"), "{error:#}");
    assert_user_document(&fixture.data);

    let root = elastos_common::ProgramDir::new().unwrap();
    fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
    // Signed inputs refuse a second link (`nlink == 1`). A copy keeps the
    // signed bytes, gives this process its own journal, and leaves the shared
    // test runtime as a single link.
    let linked = root.path().join("runtime-under-test");
    crate::test_support::copy_program(&fixture.binary, &linked, 0o755);
    let linked = fs::canonicalize(&linked).unwrap();
    place_isolated_data_dir(root.path(), &fixture.data);
    let data = isolated_data_dir(root.path());
    let mut sources: Value =
        serde_json::from_slice(&fs::read(data.join("sources.json")).unwrap()).unwrap();
    sources["sources"][0]["install_path"] = json!(linked);
    fs::write(
        data.join("sources.json"),
        serde_json::to_vec(&sources).unwrap(),
    )
    .unwrap();

    let archive_path = root.path().join("archive.bin");
    let binary_path = root.path().join("binary.bin");
    fs::write(&archive_path, &archive).unwrap();
    fs::write(&binary_path, V2_PROVIDER_SCRIPT).unwrap();
    let journal = linked
        .parent()
        .unwrap()
        .join(".elastos.update-journal.json");
    fs::write(&journal, b"{}\n").unwrap();
    fs::set_permissions(&journal, fs::Permissions::from_mode(0o600)).unwrap();
    let guard =
        crate::install_transaction::InstallationGuard::acquire(linked.parent().unwrap()).unwrap();
    let mut child = std::process::Command::new(&linked)
        .args(["--exact", V2_JOURNAL_REPAIR_TEST, "--nocapture"])
        .env("HOME", root.path())
        .env("XDG_DATA_HOME", root.path())
        .env("ELASTOS_UPDATE_CONTROLLER_HOST", "1")
        .env("V2_JOURNAL_REPAIR_CHILD", "1")
        .env("V2_CUTOVER_DIR", root.path())
        .env("V2_ARCHIVE_CID", &archive_cid)
        .env("V2_ARCHIVE_PATH", &archive_path)
        .env("V2_BINARY_CID", &binary_cid)
        .env("V2_BINARY_PATH", &binary_path)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let stdout_task = std::thread::spawn(move || {
        let mut buffer = Vec::new();
        std::io::Read::read_to_end(&mut std::io::BufReader::new(stdout), &mut buffer).unwrap();
        buffer
    });
    let stderr_task = std::thread::spawn(move || {
        let mut buffer = Vec::new();
        std::io::Read::read_to_end(&mut std::io::BufReader::new(stderr), &mut buffer).unwrap();
        buffer
    });
    let ready = root.path().join("cutover-ready");
    let journal_gone = root.path().join("journal-gone");
    let lock_held = root.path().join("lock-still-held");
    wait_for_cutover_marker(&ready, &mut child);
    fs::remove_file(&journal).unwrap();
    fs::write(&journal_gone, b"gone").unwrap();
    wait_for_cutover_marker(&lock_held, &mut child);
    drop(guard);
    let status = elastos_common::test_process::finish(&mut child, None)
        .unwrap()
        .status;
    let reported = format!(
        "{}{}",
        String::from_utf8_lossy(&stdout_task.join().unwrap()),
        String::from_utf8_lossy(&stderr_task.join().unwrap())
    );
    assert!(
        status.success()
            && reported.contains("1 passed")
            && reported.contains("native providers admitted after the journal cleared"),
        "{reported}"
    );
    assert_user_document(&fixture.data);
}

fn isolated_data_dir(root: &std::path::Path) -> std::path::PathBuf {
    if cfg!(target_os = "macos") {
        root.join("Library/Application Support/elastos")
    } else {
        root.join("elastos")
    }
}

fn wait_for_cutover_marker(path: &std::path::Path, child: &mut std::process::Child) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        if path.is_file() {
            return;
        }
        if let Some(status) = child.try_wait().unwrap() {
            panic!(
                "controller Home exited ({status}) before {}",
                path.display()
            );
        }
        if std::time::Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("timed out waiting for {}", path.display());
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

fn controller_home_admits_providers_after_the_journal_clears() {
    assert_eq!(
        std::env::var("ELASTOS_UPDATE_CONTROLLER_HOST").unwrap(),
        "1"
    );
    let data = crate::sources::default_data_dir();
    let source = crate::sources::load_trusted_sources(&data)
        .unwrap()
        .default_source()
        .unwrap()
        .clone();
    let current = fs::canonicalize(std::env::current_exe().unwrap()).unwrap();
    let installed = fs::canonicalize(&source.install_path).unwrap();
    assert_eq!(
        current, installed,
        "controller-opened Home is not the installed runtime"
    );
    assert_user_document(&data);
    let mut served = std::collections::HashMap::new();
    served.insert(
        std::env::var("V2_ARCHIVE_CID").unwrap(),
        fs::read(std::env::var("V2_ARCHIVE_PATH").unwrap()).unwrap(),
    );
    served.insert(
        std::env::var("V2_BINARY_CID").unwrap(),
        fs::read(std::env::var("V2_BINARY_PATH").unwrap()).unwrap(),
    );
    crate::setup::release_closure_tests::transport::set_process_fixture_files(served);
    let cutover = std::path::PathBuf::from(std::env::var("V2_CUTOVER_DIR").unwrap());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        crate::update_controller::enter_browser_home(true)
            .await
            .unwrap();
        let binary = data.join("bin/localhost-provider");
        assert!(
            crate::binaries::AdmittedProvider::admit_path(&data, "localhost-provider", &binary)
                .is_err(),
            "native provider was admitted while the update journal was still present"
        );
        fs::write(cutover.join("cutover-ready"), b"ready").unwrap();
        wait_for_file(cutover.join("journal-gone")).await;
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert!(
            crate::binaries::AdmittedProvider::admit_path(&data, "localhost-provider", &binary)
                .is_err(),
            "native provider was admitted while the updater still held the installation lock"
        );
        fs::write(cutover.join("lock-still-held"), b"held").unwrap();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            match crate::binaries::AdmittedProvider::admit_path(
                &data,
                "localhost-provider",
                &binary,
            ) {
                Ok(Some(_)) => break,
                Ok(None) => panic!("signed provider resolved to nothing after the journal cleared"),
                Err(error) if tokio::time::Instant::now() > deadline => {
                    panic!(
                        "native provider was not admitted after the update journal cleared: {error:#}"
                    );
                }
                Err(_) => tokio::time::sleep(std::time::Duration::from_millis(50)).await,
            }
        }
    });
    drop(runtime);
    assert_repaired_v2_provider_keeps_user_data(&data);
    crate::setup::release_closure_tests::transport::clear_process_fixture_files();
    println!("native providers admitted after the journal cleared");
}

async fn wait_for_file(path: std::path::PathBuf) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        if path.is_file() {
            return;
        }
        if tokio::time::Instant::now() > deadline {
            panic!("timed out waiting for {}", path.display());
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

#[test]
fn installed_native_provider_refuses_foreign_bundle_signature() {
    use crate::bundle_admission::{
        bundle_signature_path,
        tests::{key, signed},
        BundleRefusal,
    };
    let (fixture, binary, manifest) = native_provider_fixture(json!([]));
    let cid = crate::stage_cmd::bundle_cid(manifest.parent().unwrap()).unwrap();
    let signature = bundle_signature_path(&fixture.data, &cid.parse().unwrap());
    fs::create_dir_all(signature.parent().unwrap()).unwrap();
    fs::write(signature, signed(&cid, &key(72))).unwrap();
    let error = crate::setup::verify_installed_component_start(
        &fixture.data,
        "localhost-provider",
        &binary,
    )
    .unwrap_err();
    assert!(
        matches!(
            error.downcast_ref::<BundleRefusal>(),
            Some(BundleRefusal::SignatureNotAccepted)
        ),
        "{error:#}"
    );
}

#[test]
fn installed_host_only_shell_refuses_a_capsule_path_through_a_home_alias() {
    let (fixture, binary, _) = start_fixture();
    // Like /var and /private/var on macOS, only an ancestor is a symlink.
    let parent = fixture.data.join("parent-alias");
    symlink(fixture.data.parent().unwrap(), &parent).unwrap();
    let alias = parent.join(fixture.data.file_name().unwrap());
    let folder = fixture.data.join("capsules/shell");
    fs::create_dir_all(&folder).unwrap();
    fs::copy(binary, folder.join("shell")).unwrap();
    for (home, path) in [
        (&alias, folder.join("shell")),
        (&fixture.data, alias.join("capsules/shell/shell")),
    ] {
        let error =
            crate::setup::admit_installed_native_component(home, "shell", &path, None).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("signed release capsule destinations"),
            "{error:#}"
        );
    }
}

#[test]
fn installed_host_only_shell_refuses_a_capsule_folder_symlink() {
    let (fixture, binary, marker) = start_fixture();
    let capsules = fixture.data.join("capsules");
    fs::create_dir_all(&capsules).unwrap();
    symlink("missing-shell", capsules.join("shell")).unwrap();
    let error = start_shell(&fixture, &binary, &marker).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("signed release capsule destinations"),
        "{error:#}"
    );
    assert!(!marker.exists());
}

#[test]
fn installed_native_provider_refuses_unpinned_dependency() {
    let (fixture, binary, _) =
        native_provider_fixture(json!([{"name":"unlisted","kind":"capsule"}]));
    let error = crate::setup::verify_installed_component_start(
        &fixture.data,
        "localhost-provider",
        &binary,
    )
    .unwrap_err();
    assert!(
        matches!(error.downcast_ref::<crate::bundle_admission::BundleRefusal>(),
        Some(crate::bundle_admission::BundleRefusal::RequirementUnpinned(name)) if name == "unlisted")
    );
    assert!(!fixture.data.join("ran").exists());
}

#[test]
fn installed_release_cid_comes_from_verified_signed_head() {
    let fixture = Fixture::new();
    assert_eq!(
        release_cid(&fixture.data, &fixture.binary, &fixture.source).unwrap(),
        raw_cid(&fixture.release)
    );
    let mut head: Value = serde_json::from_slice(&fixture.head).unwrap();
    head["signature"] = json!("changed");
    fs::write(
        publisher_release_head_path(&fixture.data),
        serde_json::to_vec(&head).unwrap(),
    )
    .unwrap();
    assert!(release_cid(&fixture.data, &fixture.binary, &fixture.source).is_err());
}

#[tokio::test]
async fn signed_checked_provider_starts() {
    let heavy = crate::test_support::enter_heavy_test().await;
    let (fixture, path, _) = start_fixture();
    let fixture = std::sync::Arc::new(fixture);
    let checked = crate::binaries::checked_native_provider_with_data_dir(&fixture.data, &path);
    let bridge = crate::test_support::on_provider_runtime(
        elastos_runtime::provider::ProviderBridge::spawn_stdio(&checked, Default::default()),
    )
    .await
    .unwrap();
    let bridge = std::sync::Arc::new(bridge);
    let settling = bridge.clone();
    heavy.on_release(async move {
        let _ = settling.shutdown().await;
        drop(fixture);
    });
    bridge.shutdown().await.unwrap();
}

#[test]
fn checked_provider_uses_signed_release_pin_at_spawn() {
    let (fixture, path, _) = start_fixture();
    let checked = crate::binaries::checked_native_provider_with_data_dir(&fixture.data, &path);
    checked.verify_at_spawn().unwrap();
    fs::write(&path, b"#!/bin/sh\nprintf replaced\n").unwrap();
    assert_eq!(
        checked.verify_at_spawn().unwrap_err(),
        "provider executable differs from verified release checksum"
    );
    fs::remove_file(&path).unwrap();
    let replacement = fixture.data.join("replacement");
    fs::write(&replacement, b"#!/bin/sh\nprintf ran\n").unwrap();
    symlink(&replacement, &path).unwrap();
    assert_eq!(
        checked.verify_at_spawn().unwrap_err(),
        "provider executable symlink is refused"
    );
}

#[test]
fn checked_provider_refuses_untrusted_release_before_spawn() {
    let (fixture, path, _) = start_fixture();
    let mut head: Value = serde_json::from_slice(&fixture.head).unwrap();
    head["signature"] = json!("invalid signature");
    fs::write(
        publisher_release_head_path(&fixture.data),
        serde_json::to_vec(&head).unwrap(),
    )
    .unwrap();
    let checked = crate::binaries::checked_native_provider_with_data_dir(&fixture.data, &path);
    assert!(checked
        .verify_at_spawn()
        .unwrap_err()
        .contains("provider signed release admission refused"));
}

#[test]
fn installed_component_start_admits_claimed_update_restart_only_with_signed_bytes() {
    use crate::install_transaction::{InstallTransaction, ReleaseFile, RestartPlan};

    struct RestoreUpdateEnv(Option<std::ffi::OsString>, Option<std::ffi::OsString>);
    impl Drop for RestoreUpdateEnv {
        fn drop(&mut self) {
            for (name, value) in [
                ("ELASTOS_UPDATE_GENERATION", self.0.as_ref()),
                ("ELASTOS_UPDATE_RESTART", self.1.as_ref()),
            ] {
                match value {
                    Some(value) => std::env::set_var(name, value),
                    None => std::env::remove_var(name),
                }
            }
        }
    }
    let _generation_lock =
        crate::setup::release_closure_tests::UPDATE_GENERATION_LOCK.blocking_lock();
    let _env = RestoreUpdateEnv(
        std::env::var_os("ELASTOS_UPDATE_GENERATION"),
        std::env::var_os("ELASTOS_UPDATE_RESTART"),
    );
    std::env::remove_var("ELASTOS_UPDATE_GENERATION");
    std::env::remove_var("ELASTOS_UPDATE_RESTART");

    let (fixture, path, marker) = start_fixture();
    fixture.publish_consumed_pair();
    let candidate_binary = b"candidate signed runtime";
    let components = fs::read(fixture.data.join("components.json")).unwrap();
    let mut release: Value = serde_json::from_slice(&fixture.release).unwrap();
    release["payload"]["version"] = json!("0.7.1");
    release["payload"]["platforms"][crate::update::detect_release_platform()]["binary"] =
        descriptor(candidate_binary);
    let release = signed(release["payload"].take(), "elastos.release.v1", 71);
    let mut head: Value = serde_json::from_slice(&fixture.head).unwrap();
    head["payload"]["version"] = json!("0.7.1");
    head["payload"]["latest_release_cid"] = json!(raw_cid(&release));
    head["payload"]["release_sha256"] = json!(hex::encode(Sha256::digest(&release)));
    let head = signed(head["payload"].take(), "elastos.release.head.v1", 71);
    let mut source = fixture.source.clone();
    source.installed_version = "0.7.1".into();
    source.head_cid = raw_cid(&head);
    let sources = serde_json::to_vec(&crate::sources::TrustedSourcesConfig {
        schema: "elastos.trusted-sources/v1".into(),
        default_source: source.name.clone(),
        sources: vec![source],
    })
    .unwrap();
    let writer = InstallTransaction::acquire(&fixture.data, &fixture.binary).unwrap();
    let files = [
        (ReleaseFile::RuntimeBinary, candidate_binary.as_slice()),
        (ReleaseFile::Components, components.as_slice()),
        (ReleaseFile::Sources, sources.as_slice()),
        (ReleaseFile::ReleaseHead, head.as_slice()),
        (ReleaseFile::ReleaseManifest, release.as_slice()),
    ];
    writer.prepare(&files).unwrap();
    writer
        .prepare_restart(RestartPlan {
            request_id: "c".repeat(32),
            controller_sha256: "a".repeat(64),
            launch_plan_sha256: "b".repeat(64),
            support_sha256: "d".repeat(64),
            support_paths: Default::default(),
            previous_version: "0.7.0".into(),
            candidate_version: "0.7.1".into(),
            previous_binary_sha256: hex::encode(Sha256::digest(fs::read(&fixture.binary).unwrap())),
        })
        .unwrap();
    writer.commit_checked(|| Ok(())).unwrap();
    let generation = writer.claim_start(false).unwrap().generation;
    assert!(fixture.data.join(".elastos.update-journal.json").exists());
    assert!(fixture.data.join(".elastos.update-stage").exists());
    assert!(fixture.data.join(".elastos.update-rollback").exists());
    assert!(start_shell(&fixture, &path, &marker)
        .unwrap_err()
        .to_string()
        .contains("claimed generation"));
    assert!(!marker.exists());

    let tokio = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let launch_closure = || {
        tokio.block_on(crate::setup::verify_installed_launch_closure(
            &fixture.data,
            "home",
        ))
    };
    assert!(launch_closure()
        .unwrap_err()
        .to_string()
        .contains("claimed generation"));
    std::env::set_var("ELASTOS_UPDATE_GENERATION", "wrong-generation");
    std::env::set_var("ELASTOS_UPDATE_RESTART", "1");
    assert!(launch_closure().is_err());
    std::env::set_var("ELASTOS_UPDATE_GENERATION", &generation);
    std::env::set_var("ELASTOS_UPDATE_RESTART", "1");
    let error = launch_closure().unwrap_err();
    assert!(
        error
            .to_string()
            .contains("home is not in the signed release"),
        "{error:#}"
    );
    assert!(crate::setup::installed_release_signers(&fixture.data)
        .unwrap()
        .contains_key("shell"));
    assert_eq!(fs::read(&fixture.binary).unwrap(), candidate_binary);
    assert!(crate::setup::installed_release_pins(&fixture.data).is_err());
    start_shell(&fixture, &path, &marker).unwrap();
    assert_eq!(fs::read(&marker).unwrap(), b"ran");
    fs::remove_file(&marker).unwrap();

    let head_path = installation_release_head_path(&fixture.data);
    let mut broken: Value = serde_json::from_slice(&head).unwrap();
    broken["signature"] = json!("invalid signature");
    fs::write(&head_path, serde_json::to_vec(&broken).unwrap()).unwrap();
    assert!(launch_closure().is_err());
    assert!(start_shell(&fixture, &path, &marker)
        .unwrap_err()
        .to_string()
        .contains("Installed release envelope verification failed"));
    fs::write(&head_path, &head).unwrap();
    fs::write(fixture.data.join("components.json"), b"changed manifest").unwrap();
    assert!(launch_closure().is_err());
    assert!(start_shell(&fixture, &path, &marker)
        .unwrap_err()
        .to_string()
        .contains("Installed component manifest verification failed"));
    fs::write(fixture.data.join("components.json"), &components).unwrap();
    fs::write(&path, b"#!/bin/sh\nprintf replaced > \"$1\"\n").unwrap();
    assert!(start_shell(&fixture, &path, &marker)
        .unwrap_err()
        .to_string()
        .contains("Installed component binary verification failed"));
    assert!(!marker.exists());
}

/// A source Home: no installation/, no trusted source, a local shell script.
fn source_home(
    config: Option<&str>,
) -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let data = fs::canonicalize(root.path()).unwrap();
    let path = data.join("bin/shell");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    crate::test_support::write_from_child(&path, b"#!/bin/sh\nprintf ran > \"$1\"\n", 0o755);
    if let Some(config) = config {
        fs::write(data.join("config.toml"), config).unwrap();
    }
    (root, data, path)
}

#[test]
fn source_home_with_dev_mode_starts_its_component() {
    let (_root, data, path) = source_home(Some("dev_mode = true\n"));
    let marker = data.join("ran");
    start_in(&data, &path, &marker).unwrap();
    assert_eq!(fs::read(marker).unwrap(), b"ran");
}

#[test]
fn source_home_without_dev_mode_refuses_before_exec() {
    for config in [
        None,
        Some("dev_mode = false\n"),
        Some("trusted_keys = []\n"),
    ] {
        let (_root, data, path) = source_home(config);
        let marker = data.join("ran");
        let error = start_in(&data, &path, &marker).unwrap_err().to_string();
        assert!(
            error.contains("No trusted source configured"),
            "{config:?}: {error}"
        );
        assert!(!marker.exists(), "{config:?}");
        // Reading the opt-in never writes a default config.
        assert_eq!(data.join("config.toml").exists(), config.is_some());
    }
}

#[test]
fn source_home_dev_mode_symlink_is_no_opt_in() {
    let (root, data, path) = source_home(None);
    let elsewhere = root.path().join("elsewhere.toml");
    fs::write(&elsewhere, "dev_mode = true\n").unwrap();
    symlink(&elsewhere, data.join("config.toml")).unwrap();
    let marker = data.join("ran");
    let error = start_in(&data, &path, &marker).unwrap_err().to_string();
    assert!(error.contains("No trusted source configured"), "{error}");
    assert!(!marker.exists());
}

#[test]
fn source_home_opt_in_read_never_creates_a_config() {
    // The config can vanish between any two steps of a check; a gone file,
    // or even a gone data directory, must stay gone.
    let (root, data, path) = source_home(None);
    let missing = root.path().join("removed-data-dir");
    for data in [data, missing] {
        let error = crate::setup::verify_installed_component_start(&data, "shell", &path)
            .unwrap_err()
            .to_string();
        assert!(error.contains("No trusted source configured"), "{error}");
        assert!(!data.join("config.toml").exists(), "{}", data.display());
    }
    assert!(!root.path().join("removed-data-dir").exists());
}

#[test]
fn source_home_opt_in_must_be_a_small_regular_file_with_a_toml_bool() {
    for (case, config) in [
        ("string", "dev_mode = \"true\"\n".to_string()),
        ("integer", "dev_mode = 1\n".to_string()),
        ("parse error", "dev_mode = true\nbroken = [\n".to_string()),
        (
            "oversize",
            format!("dev_mode = true\n#{}\n", "x".repeat(70 * 1024)),
        ),
    ] {
        let (_root, data, path) = source_home(Some(&config));
        let error = start_in(&data, &path, &data.join("ran"))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("No trusted source configured"),
            "{case}: {error}"
        );
    }
    let (_root, data, path) = source_home(None);
    fs::create_dir(data.join("config.toml")).unwrap();
    let error = start_in(&data, &path, &data.join("ran"))
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("No trusted source configured"),
        "directory: {error}"
    );
}

#[test]
fn installed_home_with_dev_mode_is_still_checked() {
    let (fixture, path, marker) = start_fixture();
    fs::write(fixture.data.join("config.toml"), "dev_mode = true\n").unwrap();
    fs::write(&path, b"#!/bin/sh\nprintf replaced > \"$1\"\n").unwrap();
    let error = start_shell(&fixture, &path, &marker)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("Installed component binary verification failed"),
        "{error}"
    );
    assert!(!marker.exists());
}

#[test]
fn installed_component_start_refuses_changed_envelope_before_exec() {
    let (fixture, path, marker) = start_fixture();
    let mut head: Value = serde_json::from_slice(&fixture.head).unwrap();
    head["signature"] = json!("invalid signature");
    fs::write(
        publisher_release_head_path(&fixture.data),
        serde_json::to_vec(&head).unwrap(),
    )
    .unwrap();
    let error = start_shell(&fixture, &path, &marker)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("Installed release envelope verification failed"),
        "{error}"
    );
    assert!(!marker.exists());
}

#[test]
fn installed_component_start_refuses_changed_release_cid_before_exec() {
    let (fixture, path, marker) = start_fixture();
    let mut release: Value = serde_json::from_slice(&fixture.release).unwrap();
    release["payload"]["version"] = json!("0.7.1");
    fs::write(
        publisher_release_manifest_path(&fixture.data),
        signed(release["payload"].take(), "elastos.release.v1", 71),
    )
    .unwrap();
    let error = start_shell(&fixture, &path, &marker).unwrap_err();
    assert!(error
        .to_string()
        .contains("Installed release envelope verification failed"));
    assert!(format!("{error:#}").contains("CID"));
    assert!(!marker.exists());
}

#[test]
fn installed_component_start_refuses_changed_head_cid_before_exec() {
    let (fixture, path, marker) = start_fixture();
    let mut head: Value = serde_json::from_slice(&fixture.head).unwrap();
    head["payload"]["note"] = json!("changed after install");
    fs::write(
        publisher_release_head_path(&fixture.data),
        signed(head["payload"].take(), "elastos.release.head.v1", 71),
    )
    .unwrap();
    let error = start_shell(&fixture, &path, &marker).unwrap_err();
    assert!(error
        .to_string()
        .contains("Installed release envelope verification failed"));
    assert!(format!("{error:#}").contains("CID"));
    assert!(!marker.exists());
}

#[test]
fn installed_component_start_refuses_changed_manifest_before_exec() {
    let (fixture, path, marker) = start_fixture();
    let mut manifest = fs::read(fixture.data.join("components.json")).unwrap();
    manifest.push(b' ');
    fs::write(fixture.data.join("components.json"), manifest).unwrap();
    let error = format!("{:#}", start_shell(&fixture, &path, &marker).unwrap_err());
    assert!(
        error.contains("Installed component manifest verification failed"),
        "{error}"
    );
    assert!(error.contains(REPAIR), "{error}");
    assert!(error.contains("run `elastos setup`"), "{error}");
    assert!(!marker.exists());
}

#[test]
fn installed_component_start_refuses_changed_binary_before_exec() {
    let (fixture, path, marker) = start_fixture();
    fs::write(&path, b"#!/bin/sh\nprintf replaced > \"$1\"\n").unwrap();
    let error = start_shell(&fixture, &path, &marker)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("Installed component binary verification failed"),
        "{error}"
    );
    assert!(!marker.exists());
}

fn home_cli_start_fixture(executable: &[u8]) -> (Fixture, std::path::PathBuf) {
    let mut fixture = Fixture::new();
    let bundle = fixture.data.join("capsules/home-cli");
    let binary = bundle.join("bin/home-cli");
    let manifest: Value = serde_json::from_str(include_str!(
        "../../../../../capsules/home-cli/capsule.json"
    ))
    .unwrap();
    fs::create_dir_all(binary.parent().unwrap()).unwrap();
    crate::test_support::write_from_child(&binary, executable, 0o755);
    fs::write(
        bundle.join("capsule.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    let archive = crate::setup::tests::pack_manifest(&manifest, &[("bin/home-cli", executable)]);
    let mut info = cache_native_capsule(&fixture.data, &bundle, &archive);
    info["install_path"] = json!("capsules/home-cli");
    info["executable_checksum"] = json!(format!("sha256:{:x}", Sha256::digest(executable)));
    let components = json!({
        "schema":"elastos.components/v1", "external":{"home-cli":{
            "install_path":"capsules/home-cli", "platforms":{(crate::setup::detect_platform()): info}
        }}, "capsules":{}, "profiles":{}
    });
    fs::write(
        fixture.data.join("components.json"),
        serde_json::to_vec(&components).unwrap(),
    )
    .unwrap();
    fixture.bind_native_records();
    (fixture, binary)
}

#[test]
fn installed_home_cli_start_checks_both_signed_folder_and_executable() {
    let (fixture, binary) = home_cli_start_fixture(b"signed renderer");
    let bundle = fixture.data.join("capsules/home-cli");
    assert!(!bundle.join(".elastos-executable-sha256").exists());
    crate::setup::verify_installed_component_start(&fixture.data, "home-cli", &binary).unwrap();
    crate::setup::verify_installed_component(&fixture.data, "home-cli", &binary).unwrap();
    fs::remove_file(bundle.join(".elastos-artifact-sha256")).unwrap();
    // The legacy byte-only check still accepts without an archive receipt.
    crate::setup::verify_installed_component(&fixture.data, "home-cli", &binary).unwrap();
    let error = crate::setup::verify_installed_component_start(&fixture.data, "home-cli", &binary)
        .unwrap_err();
    assert!(
        error.is::<crate::bundle_admission::BundleRefusal>(),
        "{error:#}"
    );
    fs::write(&binary, b"changed renderer").unwrap();
    assert!(
        crate::setup::verify_installed_component_start(&fixture.data, "home-cli", &binary)
            .unwrap_err()
            .to_string()
            .contains("binary verification failed")
    );
}

#[test]
fn installed_home_cli_refuses_replaced_executable_and_receipt_before_exec() {
    let (fixture, binary) = home_cli_start_fixture(b"#!/bin/sh\nexit 0\n");
    let bundle = fixture.data.join("capsules/home-cli");
    let marker = fixture.data.join("replaced-ran");
    let replaced = format!("#!/bin/sh\nprintf ran > '{}'\n", marker.display());
    fs::write(&binary, replaced.as_bytes()).unwrap();
    fs::write(
        bundle.join(".elastos-executable-sha256"),
        hex::encode(Sha256::digest(replaced.as_bytes())),
    )
    .unwrap();
    let error = crate::setup::verify_installed_component_start(&fixture.data, "home-cli", &binary)
        .expect_err("replaced renderer and receipt must be refused");
    assert!(format!("{error:#}").contains("signed release digest"));
    assert!(!marker.exists());
}

#[test]
fn installed_shell_runs_verified_bytes_after_path_swap() {
    let (fixture, path, marker) = start_fixture();
    let prepared =
        crate::setup::verify_installed_component_start(&fixture.data, "shell", &path).unwrap();
    let replacement = path.with_extension("replacement");
    fs::write(
        &replacement,
        format!("#!/bin/sh\nprintf replaced > '{}'\n", marker.display()),
    )
    .unwrap();
    fs::set_permissions(&replacement, fs::Permissions::from_mode(0o755)).unwrap();
    fs::rename(&replacement, &path).unwrap();
    let mut command = std::process::Command::new(prepared.exec_path());
    command.arg(&marker);
    prepared.attach_std(&mut command, false).unwrap();
    assert!(command.test_status().unwrap().success());
    assert_eq!(fs::read(marker).unwrap(), b"ran");
}

#[test]
fn installed_shell_runs_verified_bytes_after_symlink_swap() {
    let (fixture, path, marker) = start_fixture();
    let prepared =
        crate::setup::verify_installed_component_start(&fixture.data, "shell", &path).unwrap();
    let replacement = path.with_extension("replacement");
    fs::write(
        &replacement,
        format!("#!/bin/sh\nprintf replaced > '{}'\n", marker.display()),
    )
    .unwrap();
    fs::set_permissions(&replacement, fs::Permissions::from_mode(0o755)).unwrap();
    fs::remove_file(&path).unwrap();
    symlink(&replacement, &path).unwrap();
    let mut command = std::process::Command::new(prepared.exec_path());
    command.arg(&marker);
    prepared.attach_std(&mut command, false).unwrap();
    assert!(command.test_status().unwrap().success());
    assert_eq!(fs::read(marker).unwrap(), b"ran");
}

#[test]
fn installed_start_refuses_resolved_override_with_its_own_manifest() {
    let (fixture, _installed, marker) = start_fixture();
    let override_root = fixture.data.join("override");
    let override_binary = override_root.join("bin/shell");
    fs::create_dir_all(override_binary.parent().unwrap()).unwrap();
    let replacement = format!("#!/bin/sh\nprintf replaced > '{}'\n", marker.display());
    fs::write(&override_binary, replacement.as_bytes()).unwrap();
    fs::set_permissions(&override_binary, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(override_root.join("components.json"), serde_json::to_vec(&json!({
        "schema":"elastos.components/v1", "external":{"shell":{
            "install_path":"bin/shell", "platforms":{(crate::setup::detect_platform()):{
                "install_path":"bin/shell", "checksum":format!("sha256:{}", hex::encode(Sha256::digest(replacement.as_bytes())))
            }}
        }}, "capsules":{}, "profiles":{}
    })).unwrap()).unwrap();
    let error =
        crate::setup::verify_installed_component_start(&fixture.data, "shell", &override_binary)
            .expect_err("override manifest cannot authorize an installed start");
    assert!(format!("{error:#}").contains("Installed component binary verification failed"));
    assert!(!marker.exists());
}

pub(crate) struct Fixture {
    _root: tempfile::TempDir,
    pub(crate) data: std::path::PathBuf,
    binary: std::path::PathBuf,
    source: TrustedSource,
    head: Vec<u8>,
    release: Vec<u8>,
}

type Snapshot = std::collections::BTreeMap<
    std::path::PathBuf,
    (u32, Option<Vec<u8>>, Option<std::path::PathBuf>),
>;

fn key(value: u8) -> ed25519_dalek::SigningKey {
    ed25519_dalek::SigningKey::from_bytes(&[value; 32])
}
fn signed(payload: Value, domain: &str, value: u8) -> Vec<u8> {
    let (signature, signer_did) = crate::crypto::domain_separated_sign(
        &key(value),
        domain,
        &serde_json::to_vec(&payload).unwrap(),
    );
    serde_json::to_vec(
        &json!({"payload": payload, "signature": signature, "signer_did": signer_did}),
    )
    .unwrap()
}
pub(crate) fn raw_cid(bytes: &[u8]) -> String {
    cid::Cid::new_v1(
        0x55,
        cid::multihash::Multihash::<64>::wrap(0x12, &Sha256::digest(bytes)).unwrap(),
    )
    .to_string()
}
fn descriptor(bytes: &[u8]) -> Value {
    json!({"cid": raw_cid(bytes), "sha256": hex::encode(Sha256::digest(bytes)), "size": bytes.len()})
}

fn file_descriptor(path: &std::path::Path) -> Value {
    let mut file = fs::File::open(path).unwrap();
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = std::io::Read::read(&mut file, &mut buf).unwrap();
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    json!({
        "cid": cid::Cid::new_v1(0x55, cid::multihash::Multihash::<64>::wrap(0x12, digest.as_slice()).unwrap()).to_string(),
        "sha256": hex::encode(digest),
        "size": fs::metadata(path).unwrap().len(),
    })
}

impl Fixture {
    pub(crate) fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let data = fs::canonicalize(root.path()).unwrap();
        let binary = data.join("runtime");
        fs::write(&binary, b"installed signed runtime").unwrap();
        fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
        Self::release(root, data, binary, descriptor(b"installed signed runtime"))
    }

    /// Sign an existing file as this Home's runtime. The file is not copied or deleted.
    pub(crate) fn bound_to(binary: &std::path::Path) -> Self {
        let root = tempfile::tempdir().unwrap();
        let data = fs::canonicalize(root.path()).unwrap();
        let binary = fs::canonicalize(binary).unwrap();
        let described = file_descriptor(&binary);
        Self::release(root, data, binary, described)
    }

    fn release(
        root: tempfile::TempDir,
        data: std::path::PathBuf,
        binary: std::path::PathBuf,
        binary_descriptor: Value,
    ) -> Self {
        let components =
            br#"{"schema":"elastos.components/v1","external":{},"capsules":{},"profiles":{}}"#;
        fs::write(data.join("components.json"), components).unwrap();
        let release = signed(
            json!({"schema":"elastos.release/v1", "version":"0.7.0", "channel":"stable",
            "platforms": {(crate::update::detect_release_platform()): {"binary": binary_descriptor, "components": descriptor(components)}}}),
            "elastos.release.v1",
            71,
        );
        let head = signed(
            json!({"schema":"elastos.release.head/v1", "version":"0.7.0", "channel":"stable",
            "latest_release_cid":raw_cid(&release), "release_sha256":hex::encode(Sha256::digest(&release))}),
            "elastos.release.head.v1",
            71,
        );
        let source: TrustedSource = serde_json::from_value(json!({"name":"fixture", "publisher_dids":[crate::crypto::encode_signing_key_did(&key(71))],
            "channel":"stable", "installed_version":"0.7.0", "install_path":binary, "head_cid":raw_cid(&head)})).unwrap();
        let fixture = Self {
            _root: root,
            data,
            binary,
            source,
            head,
            release,
        };
        fixture.publish();
        fixture
    }

    pub(crate) fn binary_sha256(&self) -> String {
        let release: Value = serde_json::from_slice(&self.release).unwrap();
        release["payload"]["platforms"][crate::update::detect_release_platform()]["binary"]
            ["sha256"]
            .as_str()
            .unwrap()
            .to_string()
    }

    fn publish(&self) {
        fs::create_dir_all(publisher_release_head_path(&self.data).parent().unwrap()).unwrap();
        fs::write(publisher_release_head_path(&self.data), &self.head).unwrap();
        fs::write(publisher_release_manifest_path(&self.data), &self.release).unwrap();
        self.save_source();
    }

    /// The signed runtime file is replaced, and `dev_mode = true` is set.
    /// A signed Home must still refuse those bytes.
    pub(crate) fn substitute_runtime(&self) {
        fs::write(&self.binary, b"substituted runtime").unwrap();
        fs::set_permissions(&self.binary, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(self.data.join("config.toml"), "dev_mode = true\n").unwrap();
    }

    pub(crate) fn bind_native_records(&mut self) {
        self.bind_components_with_records(true);
    }

    pub(crate) fn bind_components(&mut self) {
        self.bind_components_with_records(false);
    }

    pub(crate) fn bind_components_with_records(&mut self, include_records: bool) {
        let components = fs::read(self.data.join("components.json")).unwrap();
        let mut release: Value = serde_json::from_slice(&self.release).unwrap();
        release["payload"]["platforms"][crate::update::detect_release_platform()]["components"] =
            descriptor(&components);
        let mut payload = release["payload"].take();
        if include_records {
            let records = crate::capsule_record::records_matching_components(&components, &key(71));
            payload = crate::capsule_record::with_record_fields(payload, records);
        }
        self.release = signed(payload, "elastos.release.v1", 71);
        let mut head: Value = serde_json::from_slice(&self.head).unwrap();
        head["payload"]["latest_release_cid"] = json!(raw_cid(&self.release));
        head["payload"]["release_sha256"] = json!(hex::encode(Sha256::digest(&self.release)));
        self.head = signed(head["payload"].take(), "elastos.release.head.v1", 71);
        self.source.head_cid = raw_cid(&self.head);
        self.publish();
    }

    pub(crate) fn publish_consumed(&self) {
        self.publish_consumed_pair();
    }

    /// A publisher-signed pair at `version` over this install's current runtime
    /// and components. The Home's source record is left unchanged.
    pub(crate) fn release_pair_at_version(&self, version: &str) -> (Vec<u8>, Vec<u8>) {
        let runtime = fs::read(&self.binary).unwrap();
        let components = fs::read(self.data.join("components.json")).unwrap();
        let mut payload = json!({
            "schema":"elastos.release/v1", "version": version, "channel":"stable",
            "platforms": {(crate::update::detect_release_platform()): {
                "binary": descriptor(&runtime), "components": descriptor(&components)
            }}
        });
        let current: Value = serde_json::from_slice(&self.release).unwrap();
        for field in ["capsule_records", "capsule_records_v2"] {
            if let Some(records) = current["payload"].get(field) {
                payload[field] = records.clone();
            }
        }
        let release = signed(payload, "elastos.release.v1", 71);
        let head = signed(
            json!({
                "schema":"elastos.release.head/v1", "version": version, "channel":"stable",
                "latest_release_cid": raw_cid(&release),
                "release_sha256": hex::encode(Sha256::digest(&release))
            }),
            "elastos.release.head.v1",
            71,
        );
        (head, release)
    }

    /// Point this Home's source record at an already signed pair and publish it.
    pub(crate) fn publish_exact(&mut self, version: &str, head: Vec<u8>, release: Vec<u8>) {
        self.head = head;
        self.release = release;
        self.source.installed_version = version.to_string();
        self.source.head_cid = raw_cid(&self.head);
        self.publish();
    }

    pub(crate) fn trust_fixture_publisher(&mut self, did: String) {
        self.source.publisher_dids = vec![did];
        self.save_source();
    }

    fn save_source(&self) {
        fs::write(
            self.data.join("sources.json"),
            serde_json::to_vec(&crate::sources::TrustedSourcesConfig {
                schema: "elastos.trusted-sources/v1".into(),
                default_source: self.source.name.clone(),
                sources: vec![self.source.clone()],
            })
            .unwrap(),
        )
        .unwrap();
    }

    fn load(&self) -> Result<InstalledRelease> {
        let guard = InstallationGuard::acquire(self.binary.parent().unwrap())?;
        load_or_migrate(&self.data, &self.binary, &self.source, &guard)
    }

    fn publish_consumed_pair(&self) {
        fs::DirBuilder::new()
            .mode(0o700)
            .create(self.data.join("installation"))
            .unwrap();
        write_private(&installation_release_head_path(&self.data), &self.head).unwrap();
        write_private(
            &installation_release_manifest_path(&self.data),
            &self.release,
        )
        .unwrap();
    }

    fn snapshot(&self) -> Snapshot {
        let mut snapshot = Snapshot::new();
        let mut directories = vec![self.data.clone()];
        while let Some(directory) = directories.pop() {
            for entry in fs::read_dir(directory).unwrap() {
                let path = entry.unwrap().path();
                let metadata = fs::symlink_metadata(&path).unwrap();
                let bytes = metadata.is_file().then(|| fs::read(&path).unwrap());
                let target = metadata
                    .file_type()
                    .is_symlink()
                    .then(|| fs::read_link(&path).unwrap());
                if metadata.is_dir() {
                    directories.push(path.clone());
                }
                snapshot.insert(path, (metadata.mode(), bytes, target));
            }
        }
        snapshot
    }

    fn stage(&self) -> std::path::PathBuf {
        let stage = self.data.join(MIGRATION);
        fs::DirBuilder::new().mode(0o700).create(&stage).unwrap();
        stage
    }
}

#[test]
fn installer_candidate_refuses_mismatched_source_channel() {
    for signed_channel in ["stable", "canary"] {
        let mut fixture = Fixture::new();
        let mut release: Value = serde_json::from_slice(&fixture.release).unwrap();
        release["payload"]["channel"] = json!(signed_channel);
        fixture.release = signed(release["payload"].take(), "elastos.release.v1", 71);
        let mut head: Value = serde_json::from_slice(&fixture.head).unwrap();
        head["payload"]["channel"] = json!(signed_channel);
        head["payload"]["latest_release_cid"] = json!(raw_cid(&fixture.release));
        head["payload"]["release_sha256"] = json!(hex::encode(Sha256::digest(&fixture.release)));
        fixture.head = signed(head["payload"].take(), "elastos.release.head.v1", 71);
        fixture.source.head_cid = raw_cid(&fixture.head);
        for subscription in ["stable", "canary", "jetson-test"] {
            fixture.source.channel = subscription.into();
            let result = admit_candidate(
                &fixture.binary,
                &fixture.source,
                &fs::read(&fixture.binary).unwrap(),
                &fixture.head,
                &fixture.release,
            );
            let allowed = subscription == signed_channel
                || (subscription == "canary" && signed_channel == "stable");
            assert_eq!(
                result.is_ok(),
                allowed,
                "{subscription} -> {signed_channel}"
            );
            if !allowed {
                assert!(result.unwrap_err().to_string().contains("subscription"));
            }
        }
    }
}

#[test]
fn migration_preserves_publisher_and_consumed_pair_remains_authoritative() {
    let fixture = Fixture::new();
    let result = fixture.load().unwrap();
    assert_eq!(result.head, fixture.head);
    assert_eq!(result.release, fixture.release);
    assert_eq!(
        fs::read(publisher_release_head_path(&fixture.data)).unwrap(),
        fixture.head
    );
    assert_eq!(
        fs::read(publisher_release_manifest_path(&fixture.data)).unwrap(),
        fixture.release
    );
    assert_eq!(
        fs::metadata(fixture.data.join("installation"))
            .unwrap()
            .mode()
            & 0o7777,
        0o700
    );
    assert_eq!(
        fs::metadata(installation_release_head_path(&fixture.data))
            .unwrap()
            .mode()
            & 0o7777,
        0o600
    );
    assert!(!fixture.data.join(MIGRATION).exists());
    fs::write(
        publisher_release_head_path(&fixture.data),
        b"later publisher output",
    )
    .unwrap();
    fs::write(
        publisher_release_manifest_path(&fixture.data),
        b"later publisher output",
    )
    .unwrap();
    assert_eq!(fixture.load().unwrap().release, fixture.release);
}

#[test]
fn older_empty_head_pin_and_still_pinned_secondary_signer_are_admitted() {
    let mut fixture = Fixture::new();
    fixture.source.head_cid.clear();
    fixture
        .source
        .publisher_dids
        .insert(0, crate::crypto::encode_signing_key_did(&key(72)));
    fixture.save_source();
    assert_eq!(
        read_without_migration(&fixture.data, &fixture.binary, &fixture.source)
            .unwrap()
            .release,
        fixture.release
    );
    assert!(!fixture.data.join("installation").exists());
    assert_eq!(fixture.load().unwrap().head, fixture.head);
    let guard = InstallationGuard::acquire(fixture.binary.parent().unwrap()).unwrap();
    let before = fixture.snapshot();
    assert_eq!(
        read_for_setup(&fixture.data, &fixture.binary, &fixture.source, &guard)
            .unwrap()
            .head,
        fixture.head
    );
    assert_eq!(fixture.snapshot(), before);
}

#[test]
fn complete_pair_admission_refuses_every_changed_binding_before_migration() {
    for case in [
        "head signer",
        "release signer",
        "channel",
        "version",
        "head cid",
        "release cid",
        "release digest",
        "platform",
        "binary",
        "components",
        "size",
    ] {
        let mut fixture = Fixture::new();
        let mut head: Value = serde_json::from_slice(&fixture.head).unwrap();
        let mut release: Value = serde_json::from_slice(&fixture.release).unwrap();
        match case {
            "head signer" => {
                fixture.head = signed(head["payload"].take(), "elastos.release.head.v1", 72)
            }
            "release signer" => {
                fixture.release = signed(release["payload"].take(), "elastos.release.v1", 72)
            }
            "channel" => {
                head["payload"]["channel"] = json!("canary");
                fixture.head = signed(head["payload"].take(), "elastos.release.head.v1", 71);
            }
            "version" => fixture.source.installed_version = "0.7.1".into(),
            "head cid" => fixture.source.head_cid = raw_cid(b"other head"),
            "release cid" => {
                head["payload"]["latest_release_cid"] = json!(raw_cid(b"other release"));
                fixture.head = signed(head["payload"].take(), "elastos.release.head.v1", 71);
            }
            "release digest" => {
                head["payload"]["release_sha256"] = json!("0".repeat(64));
                fixture.head = signed(head["payload"].take(), "elastos.release.head.v1", 71);
            }
            "platform" => {
                release["payload"]["platforms"] = json!({});
                fixture.release = signed(release["payload"].take(), "elastos.release.v1", 71);
            }
            "binary" => fs::write(&fixture.binary, b"changed runtime").unwrap(),
            "components" => {
                fs::write(fixture.data.join("components.json"), b"changed components").unwrap()
            }
            "size" => {
                release["payload"]["platforms"][crate::update::detect_release_platform()]
                    ["binary"]["size"] = json!(1);
                fixture.release = signed(release["payload"].take(), "elastos.release.v1", 71);
            }
            _ => unreachable!(),
        }
        if matches!(case, "release signer" | "platform" | "size") {
            head["payload"]["latest_release_cid"] = json!(raw_cid(&fixture.release));
            head["payload"]["release_sha256"] =
                json!(hex::encode(Sha256::digest(&fixture.release)));
            fixture.head = signed(head["payload"].take(), "elastos.release.head.v1", 71);
        }
        if case != "head cid" {
            fixture.source.head_cid = raw_cid(&fixture.head);
        }
        fixture.publish();
        assert!(fixture.load().is_err(), "{case}");
        assert!(!fixture.data.join("installation").exists(), "{case}");
        assert!(!fixture.data.join(MIGRATION).exists(), "{case}");
        fixture.publish_consumed_pair();
        let guard = InstallationGuard::acquire(fixture.binary.parent().unwrap()).unwrap();
        let before = fixture.snapshot();
        assert_eq!(
            read_for_setup(&fixture.data, &fixture.binary, &fixture.source, &guard).is_ok(),
            case == "components",
            "setup: {case}"
        );
        assert_eq!(fixture.snapshot(), before, "setup: {case}");
    }
}

#[test]
fn canary_source_admits_its_signers_installed_stable_pair() {
    // A canary Home that updated in System to a stable release keeps its subscription.
    let mut fixture = Fixture::new();
    fixture.source.channel = "canary".into();
    fixture.publish();
    assert_eq!(fixture.load().unwrap().release, fixture.release);
}

#[test]
fn partial_or_unsafe_consumed_state_has_no_publisher_fallback() {
    for case in [
        "missing release",
        "invalid release",
        "symlink",
        "hardlink",
        "mode",
        "directory mode",
    ] {
        let fixture = Fixture::new();
        fixture.load().unwrap();
        let release = installation_release_manifest_path(&fixture.data);
        match case {
            "missing release" => fs::remove_file(&release).unwrap(),
            "invalid release" => fs::write(&release, b"invalid").unwrap(),
            "symlink" => {
                fs::remove_file(&release).unwrap();
                symlink(publisher_release_manifest_path(&fixture.data), &release).unwrap();
            }
            "hardlink" => {
                fs::remove_file(&release).unwrap();
                fs::hard_link(publisher_release_manifest_path(&fixture.data), &release).unwrap();
            }
            "mode" => fs::set_permissions(&release, fs::Permissions::from_mode(0o644)).unwrap(),
            "directory mode" => fs::set_permissions(
                fixture.data.join("installation"),
                fs::Permissions::from_mode(0o755),
            )
            .unwrap(),
            _ => unreachable!(),
        }
        assert!(fixture.load().is_err(), "{case}");
        let guard = InstallationGuard::acquire(fixture.binary.parent().unwrap()).unwrap();
        let before = fixture.snapshot();
        assert!(
            read_for_setup(&fixture.data, &fixture.binary, &fixture.source, &guard).is_err(),
            "setup: {case}"
        );
        assert_eq!(fixture.snapshot(), before, "setup: {case}");
        assert_eq!(
            fs::read(publisher_release_manifest_path(&fixture.data)).unwrap(),
            fixture.release,
            "{case}"
        );
    }
}

#[test]
fn private_interrupted_migration_resumes_and_foreign_scratch_is_preserved() {
    for case in [
        "complete",
        "partial",
        "empty destination",
        "foreign bytes",
        "foreign name",
        "symlink",
    ] {
        let fixture = Fixture::new();
        if case == "empty destination" {
            fs::DirBuilder::new()
                .mode(0o700)
                .create(fixture.data.join("installation"))
                .unwrap();
        } else {
            let stage = fixture.stage();
            match case {
                "complete" => {
                    write_private(&stage.join(HEAD), &fixture.head).unwrap();
                    write_private(&stage.join(RELEASE), &fixture.release).unwrap();
                }
                "partial" => write_private(&stage.join(HEAD), &fixture.head[..10]).unwrap(),
                "foreign bytes" => {
                    write_private(&stage.join(HEAD), b"unrelated owner bytes").unwrap()
                }
                "foreign name" => write_private(&stage.join("owner-file"), b"owner bytes").unwrap(),
                "symlink" => {
                    symlink(publisher_release_head_path(&fixture.data), stage.join(HEAD)).unwrap()
                }
                _ => unreachable!(),
            }
        }
        let result = fixture.load();
        if matches!(case, "complete" | "partial" | "empty destination") {
            assert_eq!(result.unwrap().release, fixture.release, "{case}");
            assert!(!fixture.data.join(MIGRATION).exists(), "{case}");
        } else {
            assert!(result.is_err(), "{case}");
            assert!(fixture.data.join(MIGRATION).exists(), "{case}");
            assert!(!fixture.data.join("installation").exists(), "{case}");
        }
    }
}

#[test]
fn guard_identity_and_pending_journal_precede_migration() {
    let fixture = Fixture::new();
    let guard = InstallationGuard::acquire(fixture.binary.parent().unwrap()).unwrap();
    assert!(fixture.load().is_err());
    fs::write(
        fixture
            .binary
            .parent()
            .unwrap()
            .join(".elastos.update-journal.json"),
        b"malformed pending journal",
    )
    .unwrap();
    assert!(load_or_migrate(&fixture.data, &fixture.binary, &fixture.source, &guard).is_err());
    assert!(!fixture.data.join("installation").exists());
    assert!(!fixture.data.join(MIGRATION).exists());
}

#[test]
fn signed_standalone_support_bytes_and_regular_file_are_required() {
    for case in [
        "valid",
        "changed",
        "missing",
        "directory",
        "symlink",
        "hardlink",
    ] {
        let mut fixture = Fixture::new();
        let bytes = b"installed signed kubo";
        let path = fixture.data.join("bin/kubo");
        fs::create_dir(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        let components = json!({"schema":"elastos.components/v1", "external":{"kubo":{
            "version":"fixture", "install_path":"bin/kubo", "platforms":{(crate::setup::detect_platform()):{
                "strategy":"release", "install_path":"bin/kubo", "cid":raw_cid(bytes), "checksum":format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
            }}
        }}, "capsules":{}, "profiles":{"home":{"components":["kubo"]}}});
        fs::write(
            fixture.data.join("components.json"),
            serde_json::to_vec(&components).unwrap(),
        )
        .unwrap();
        fixture.bind_components();
        match case {
            "valid" => {}
            "changed" => fs::write(&path, b"substituted kubo").unwrap(),
            "missing" => fs::remove_file(&path).unwrap(),
            "directory" => {
                fs::remove_file(&path).unwrap();
                fs::create_dir(&path).unwrap();
            }
            "symlink" => {
                fs::remove_file(&path).unwrap();
                symlink(&fixture.binary, &path).unwrap();
            }
            "hardlink" => {
                fs::remove_file(&path).unwrap();
                fs::hard_link(&fixture.binary, &path).unwrap();
            }
            _ => unreachable!(),
        }
        assert_eq!(fixture.load().is_ok(), case == "valid", "{case}");
    }
}

/// Whoever starts Home reads first which part was changed and what to do. A part
/// that belongs to every Home comes back with `elastos setup`, another one only
/// when it is named, and one that no release hands out not at all.
#[test]
fn a_start_names_the_changed_part_and_what_to_do_about_it() {
    for (strategy, required, next) in [
        (
            None,
            true,
            "Close Home, run `elastos setup`, then start Home again.",
        ),
        (
            None,
            false,
            "Close Home, run `elastos setup --with helper`, then start Home again.",
        ),
        (
            Some("source-build"),
            false,
            "Keep the installation files and ask for help at ",
        ),
    ] {
        let mut fixture = Fixture::new();
        let bytes = b"signed helper";
        let path = fixture.data.join("bin/helper");
        fs::create_dir(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        let profile = if required { vec!["helper"] } else { vec![] };
        let components = json!({"schema":"elastos.components/v1", "external":{"helper":{
            "platforms":{(crate::setup::detect_platform()):{
                "strategy":strategy, "install_path":"bin/helper", "cid":raw_cid(bytes),
                "checksum":format!("sha256:{}", hex::encode(Sha256::digest(bytes)))
            }}
        }}, "capsules":{}, "profiles":{"home":{"components":profile}}});
        fs::write(
            fixture.data.join("components.json"),
            serde_json::to_vec(&components).unwrap(),
        )
        .unwrap();
        fixture.bind_components();
        let said = |fixture: &Fixture| {
            let error =
                read_without_migration(&fixture.data, &fixture.binary, &fixture.source).err();
            error.map(|error| (error.to_string(), format!("{error:#}")))
        };
        assert_eq!(said(&fixture), None);

        fs::write(&path, b"other helper!").unwrap();
        let (first, whole) = said(&fixture).unwrap();
        assert!(
            first.starts_with("A part of Home was changed or is damaged: helper. "),
            "{first}"
        );
        assert!(first.contains(next), "{first}");
        assert!(
            whole.contains("Installed component differs from its signed checksum"),
            "{whole}"
        );

        // A file that cannot be read is not called changed.
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        let (first, _) = said(&fixture).unwrap();
        assert!(
            first.starts_with("Home could not check one of its parts: helper. "),
            "{first}"
        );
        assert!(first.contains(next), "{first}");
        fs::remove_dir(&path).unwrap();
        if required {
            let (first, _) = said(&fixture).unwrap();
            assert!(
                first.starts_with("A part of Home is missing: helper. "),
                "{first}"
            );
            assert!(first.contains(next), "{first}");
        }
    }
}

/// The program of Home and the list of its parts are parts too.
#[test]
fn a_start_names_a_changed_program_of_home_and_a_changed_list_of_parts() {
    let fixture = Fixture::new();
    let said = |fixture: &Fixture| {
        read_without_migration(&fixture.data, &fixture.binary, &fixture.source)
            .err()
            .map(|error| (error.to_string(), format!("{error:#}")))
    };
    assert_eq!(said(&fixture), None);
    let list = fixture.data.join("components.json");
    let kept = fs::read(&list).unwrap();
    fs::write(&list, [&kept[..], b" "].concat()).unwrap();
    let (first, _) = said(&fixture).unwrap();
    assert!(
        first.starts_with("A part of Home was changed or is damaged: components.json. "),
        "{first}"
    );
    fs::write(&list, &kept).unwrap();
    assert_eq!(said(&fixture), None);

    let mut program = fs::read(&fixture.binary).unwrap();
    program[0] ^= 1;
    fs::write(&fixture.binary, program).unwrap();
    let (first, whole) = said(&fixture).unwrap();
    assert!(
        first.starts_with("A part of Home was changed or is damaged: elastos. "),
        "{first}"
    );
    assert!(
        whole.contains("Installed artifact differs from its signed checksum"),
        "{whole}"
    );
}

#[test]
fn native_provider_outside_home_profile_is_verified_when_present_and_never_required() {
    for (case, admitted) in [
        ("optional absent", true),
        ("optional valid", true),
        ("optional changed", false),
        ("required absent", false),
    ] {
        let mut fixture = Fixture::new();
        let bytes = b"installed signed custody provider";
        let path = fixture.data.join("bin/custody-provider");
        let home = if case == "required absent" {
            json!(["custody-provider"])
        } else {
            json!([])
        };
        let components = json!({"schema":"elastos.components/v1", "external":{"custody-provider":{
            "install_path":"bin/custody-provider",
            "provider_runtime":{"role":"provider", "substrate":"native", "runtime_abi":"elastos.provider-stdio/v1",
                "execution":"native-provider", "provides":"custody", "runtime_only":true},
            "platforms":{(crate::setup::detect_platform()):{"release_path":"custody-provider-fixture",
                "install_path":"bin/custody-provider", "cid":raw_cid(bytes), "size":bytes.len(),
                "checksum":format!("sha256:{}", hex::encode(Sha256::digest(bytes)))}}
        }}, "capsules":{}, "profiles":{"home":{"components":home}}});
        fs::write(
            fixture.data.join("components.json"),
            serde_json::to_vec(&components).unwrap(),
        )
        .unwrap();
        fixture.bind_components();
        if case.starts_with("optional valid") || case == "optional changed" {
            fs::create_dir(path.parent().unwrap()).unwrap();
            fs::write(
                &path,
                if case == "optional changed" {
                    &b"substituted provider"[..]
                } else {
                    &bytes[..]
                },
            )
            .unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert_eq!(fixture.load().is_ok(), admitted, "{case}");
    }
}

#[test]
fn home_admission_does_not_depend_on_the_catalogue_that_local_ai_verifies() {
    for case in [
        "missing",
        "expired valid",
        "wrong signer",
        "wrong cid",
        "invalid expiry ordering",
    ] {
        let mut fixture = Fixture::new();
        let mut payload = crate::api::capsule_inventory::tests::model_catalog_fixture();
        payload["expires_at"] = json!(2);
        if case == "invalid expiry ordering" {
            payload["expires_at"] = json!(1);
        }
        let catalogue = signed(
            payload,
            "elastos.model.catalog.v1",
            if case == "wrong signer" { 72 } else { 71 },
        );
        let mut cid = raw_cid(&catalogue);
        if case == "wrong cid" {
            cid = raw_cid(b"different signed catalogue");
        }
        let components = json!({"schema":"elastos.components/v1", "external":{}, "capsules":{}, "profiles":{},
            "model_catalog":{"head_cid":cid, "publisher_dids":[crate::crypto::encode_signing_key_did(&key(71))]}});
        fs::write(
            fixture.data.join("components.json"),
            serde_json::to_vec(&components).unwrap(),
        )
        .unwrap();
        if case != "missing" {
            fs::write(fixture.data.join("model-catalog.json"), catalogue).unwrap();
        }
        fixture.bind_components();
        // Home starts offline after an older updater left the catalogue out.
        assert!(fixture.load().is_ok(), "{case}");
        // Local AI alone reports it, with the real-time expiry gate.
        assert!(
            crate::api::capsule_inventory::model_catalog_entries(&fixture.data).is_err(),
            "{case}"
        );
    }
}

#[test]
fn chunked_components_descriptor_uses_signed_checksum_and_size() {
    let mut fixture = Fixture::new();
    let padding = "x".repeat(300 * 1024);
    let components = json!({"schema":"elastos.components/v1", "external":{}, "capsules":{}, "profiles":{}, "description":padding});
    fs::write(
        fixture.data.join("components.json"),
        serde_json::to_vec(&components).unwrap(),
    )
    .unwrap();
    fixture.bind_components();
    let mut release: Value = serde_json::from_slice(&fixture.release).unwrap();
    // A signed chunked UnixFS descriptor remains authenticated by checksum/size.
    release["payload"]["platforms"][crate::update::detect_release_platform()]["components"]
        ["cid"] = json!(cid::Cid::new_v1(
        0x70,
        cid::multihash::Multihash::<64>::wrap(0x12, &Sha256::digest(b"chunked root fixture"))
            .unwrap()
    )
    .to_string());
    fixture.release = signed(release["payload"].take(), "elastos.release.v1", 71);
    let mut head: Value = serde_json::from_slice(&fixture.head).unwrap();
    head["payload"]["latest_release_cid"] = json!(raw_cid(&fixture.release));
    head["payload"]["release_sha256"] = json!(hex::encode(Sha256::digest(&fixture.release)));
    fixture.head = signed(head["payload"].take(), "elastos.release.head.v1", 71);
    fixture.source.head_cid = raw_cid(&fixture.head);
    fixture.publish();
    assert!(fixture.load().is_ok());
    fs::write(fixture.data.join("components.json"), b"foreign components").unwrap();
    assert!(fixture.load().is_err());
}

#[test]
fn setup_reader_admits_binary_only_installation_without_support_reads_or_writes() {
    for case in [
        "components missing",
        "components changed",
        "components directory",
        "components symlink",
        "support missing",
        "support changed",
        "support directory",
        "support symlink",
    ] {
        let mut fixture = Fixture::new();
        let support = b"installed signed kubo";
        fs::create_dir(fixture.data.join("bin")).unwrap();
        fs::write(fixture.data.join("bin/kubo"), support).unwrap();
        let catalogue = signed(
            crate::api::capsule_inventory::tests::model_catalog_fixture(),
            "elastos.model.catalog.v1",
            71,
        );
        fs::write(fixture.data.join("model-catalog.json"), &catalogue).unwrap();
        let components = json!({"schema":"elastos.components/v1", "external":{"kubo":{
            "version":"fixture", "install_path":"bin/kubo", "platforms":{(crate::setup::detect_platform()):{
                "strategy":"release", "install_path":"bin/kubo", "cid":raw_cid(support), "checksum":format!("sha256:{}", hex::encode(Sha256::digest(support)))
            }}
        }}, "capsules":{}, "profiles":{"home":{"components":["kubo"]}},
            "model_catalog":{"head_cid":raw_cid(&catalogue), "publisher_dids":[crate::crypto::encode_signing_key_did(&key(71))]}});
        fs::write(
            fixture.data.join("components.json"),
            serde_json::to_vec(&components).unwrap(),
        )
        .unwrap();
        fixture.bind_components();
        fixture.publish_consumed_pair();
        assert!(read_without_migration(&fixture.data, &fixture.binary, &fixture.source).is_ok());
        let (input, mutation) = case.split_once(' ').unwrap();
        let path = fixture.data.join(match input {
            "components" => "components.json",
            "support" => "bin/kubo",
            _ => unreachable!(),
        });
        fs::remove_file(&path).unwrap();
        match mutation {
            "missing" => {}
            "changed" => fs::write(&path, b"preserve foreign support input").unwrap(),
            "directory" => fs::create_dir(&path).unwrap(),
            "symlink" => symlink(&fixture.binary, &path).unwrap(),
            _ => unreachable!(),
        }
        fs::write(
            publisher_release_head_path(&fixture.data),
            b"Publisher output",
        )
        .unwrap();
        fs::write(
            publisher_release_manifest_path(&fixture.data),
            b"Publisher output",
        )
        .unwrap();
        let guard = InstallationGuard::acquire(fixture.binary.parent().unwrap()).unwrap();
        let before = fixture.snapshot();
        let admitted =
            read_for_setup(&fixture.data, &fixture.binary, &fixture.source, &guard).unwrap();
        assert_eq!(admitted.head, fixture.head, "{case}");
        assert_eq!(admitted.release, fixture.release, "{case}");
        assert_eq!(
            admitted.binary_sha256,
            hex::encode(Sha256::digest(fs::read(&fixture.binary).unwrap())),
            "{case}"
        );
        assert!(
            read_without_migration(&fixture.data, &fixture.binary, &fixture.source).is_err(),
            "{case}"
        );
        assert_eq!(fixture.snapshot(), before, "{case}");
        assert!(!fixture.data.join(MIGRATION).exists(), "{case}");
    }
}

#[test]
fn setup_reader_requires_complete_consumed_pair_and_preserves_legacy_and_migration_inputs() {
    for case in [
        "legacy only",
        "empty consumed",
        "head only",
        "release only",
        "migration only",
        "foreign consumed input",
    ] {
        let fixture = Fixture::new();
        assert!(read_without_migration(&fixture.data, &fixture.binary, &fixture.source).is_ok());
        if case == "migration only" {
            let stage = fixture.stage();
            write_private(&stage.join(HEAD), &fixture.head).unwrap();
            write_private(&stage.join(RELEASE), &fixture.release).unwrap();
        } else if case != "legacy only" {
            let root = fixture.data.join("installation");
            fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
            match case {
                "head only" => write_private(&root.join(HEAD), &fixture.head).unwrap(),
                "release only" => write_private(&root.join(RELEASE), &fixture.release).unwrap(),
                "foreign consumed input" => {
                    write_private(&root.join(HEAD), &fixture.head).unwrap();
                    write_private(&root.join(RELEASE), &fixture.release).unwrap();
                    write_private(&root.join("owner-file"), b"owner bytes").unwrap();
                }
                "empty consumed" => {}
                _ => unreachable!(),
            }
        }
        let guard = InstallationGuard::acquire(fixture.binary.parent().unwrap()).unwrap();
        let before = fixture.snapshot();
        assert!(
            read_for_setup(&fixture.data, &fixture.binary, &fixture.source, &guard).is_err(),
            "{case}"
        );
        assert_eq!(fixture.snapshot(), before, "{case}");
    }
}

#[test]
fn setup_reader_requires_exact_guard_current_source_and_pending_free_binary() {
    for case in [
        "different guard parent",
        "replaced lock",
        "pending file",
        "pending directory",
        "pending symlink",
        "changed source input",
        "missing publisher pins",
        "different source binary",
        "binary symlink",
        "binary hardlink",
        "binary directory",
        "binary unsafe mode",
    ] {
        let mut fixture = Fixture::new();
        fixture.publish_consumed_pair();
        let parent = if case == "different guard parent" {
            let parent = fixture.data.join("other-bin");
            fs::create_dir(&parent).unwrap();
            parent
        } else {
            fixture.binary.parent().unwrap().to_path_buf()
        };
        let guard = InstallationGuard::acquire(&parent).unwrap();
        let journal = fixture.data.join(".elastos.update-journal.json");
        match case {
            "different guard parent" => {}
            "replaced lock" => {
                fs::rename(
                    fixture.data.join(".elastos.install.lock"),
                    fixture.data.join("held-lock"),
                )
                .unwrap();
                write_private(&fixture.data.join(".elastos.install.lock"), b"").unwrap();
            }
            "pending file" => write_private(&journal, b"pending malformed journal").unwrap(),
            "pending directory" => fs::create_dir(&journal).unwrap(),
            "pending symlink" => symlink(&fixture.binary, &journal).unwrap(),
            "changed source input" => fixture.source.discovery_uri = "changed source".into(),
            "missing publisher pins" => {
                fixture.source.publisher_dids.clear();
                fixture.save_source();
            }
            "different source binary" => {
                let other = fixture.data.join("other-runtime");
                fs::write(&other, fs::read(&fixture.binary).unwrap()).unwrap();
                fixture.source.install_path = other.to_str().unwrap().into();
                fixture.save_source();
            }
            "binary symlink" | "binary hardlink" => {
                let original = fixture.data.join("original-runtime");
                fs::rename(&fixture.binary, &original).unwrap();
                if case == "binary symlink" {
                    symlink(&original, &fixture.binary).unwrap();
                } else {
                    fs::hard_link(&original, &fixture.binary).unwrap();
                }
            }
            "binary directory" => {
                fs::remove_file(&fixture.binary).unwrap();
                fs::create_dir(&fixture.binary).unwrap();
            }
            "binary unsafe mode" => {
                fs::set_permissions(&fixture.binary, fs::Permissions::from_mode(0o777)).unwrap()
            }
            _ => unreachable!(),
        }
        let before = fixture.snapshot();
        assert!(
            read_for_setup(&fixture.data, &fixture.binary, &fixture.source, &guard).is_err(),
            "{case}"
        );
        assert_eq!(fixture.snapshot(), before, "{case}");
    }
}

#[test]
fn data_root_accepts_owned_group_writable_mode_and_descendants_stay_strict() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let child = data.join("installation");
    fs::create_dir_all(&child).unwrap();
    let set =
        |path: &Path, mode| fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    set(&child, 0o755);
    set(&data, 0o770);
    check_data_root(&data).unwrap();
    check_parents(&data, &child, false).unwrap();
    set(&child, 0o775);
    assert!(check_parents(&data, &child, false).is_err());
    set(&child, 0o755);
    set(&data, 0o777);
    assert!(check_data_root(&data).is_err());
    assert!(check_parents(&data, &child, false).is_err());
    set(&data, 0o700);
}

#[test]
fn source_home_dev_mode_does_not_admit_a_native_provider() {
    // dev_mode starts a component unchecked; a native provider has no signed
    // digest to pin its spawn-time check to, so it stays refused.
    let (_root, data, path) = source_home(Some("dev_mode = true\n"));
    let checked = crate::binaries::checked_native_provider_with_data_dir(&data, &path);
    let error = checked.verify_at_spawn().unwrap_err();
    assert!(error.contains("no signed release digest"), "{error}");
}

#[test]
fn a_pinned_home_document_waits_for_dependency_admission() {
    let mut fixture = Fixture::new();
    let platform = crate::setup::detect_platform();
    let mut manifest: Value = serde_json::from_slice(
        &fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../capsules/home/capsule.json"),
        )
        .unwrap(),
    )
    .unwrap();
    manifest["requires"] = json!([{
        "name": "pinned-dep",
        "kind": "capsule",
        "cid": "bafybeicesjf2ejdmnav65ijpbr3qq2blx4ldp6c5tdtczmv5bwim3ndbsy"
    }]);
    let dir = fixture.data.join("capsules/home");
    fs::create_dir_all(dir.join("browser")).unwrap();
    fs::write(
        dir.join("capsule.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    fs::write(dir.join("browser/index.html"), b"<p>home</p>").unwrap();
    let digest = "ab".repeat(32);
    fs::write(
        fixture.data.join("components.json"),
        serde_json::to_vec(&json!({
            "schema": "elastos.components/v1",
            "external": {"home": {"platforms": {platform: {
                "install_path": "capsules/home",
                "extract_path": "pkg",
                "checksum": format!("sha256:{digest}")
            }}}},
            "capsules": {"home": {"cid": "cid-home", "sha256": digest, "size": 1}},
            "profiles": {}
        }))
        .unwrap(),
    )
    .unwrap();
    fixture.bind_components();
    let document = crate::api::browser_capsules::installed_home_document(&fixture.data);
    assert!(document.is_none(), "an unresolved pinned home stays hidden");
    // The ordinary-manifest control still reaches the installed document.
    manifest["requires"] = json!([{"name": "pinned-dep", "kind": "capsule"}]);
    fs::write(
        dir.join("capsule.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    assert!(crate::api::browser_capsules::installed_home_document(&fixture.data).is_some());
    fixture
        .load()
        .expect("the installed release remains admitted");
}

#[test]
fn installed_node_requires_signed_executable_bytes_and_owned_alias() {
    let mut fixture = Fixture::new();
    let binary = fixture.data.join("libexec/browser/node/fixture/bin/node");
    let alias = fixture.data.join("bin/node");
    fs::create_dir_all(binary.parent().unwrap()).unwrap();
    fs::create_dir_all(alias.parent().unwrap()).unwrap();
    fs::write(&binary, b"signed node executable").unwrap();
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o700)).unwrap();
    symlink(&binary, &alias).unwrap();
    let mut components = json!({"schema":"elastos.components/v1", "capsules":{}, "profiles":{},
    "external":{"node":{"platforms":{(crate::setup::detect_platform()):{
        "install_path":"libexec/browser/node/fixture", "binary_path":"bin/node",
        "extract_path":"node-fixture", "checksum":format!("sha256:{}", "a".repeat(64)),
        "release_path":"node-fixture.tar.gz", "cid":raw_cid(b"node archive"), "size":12,
        "executable_checksum":format!("sha256:{:x}", Sha256::digest(b"signed node executable"))
    }}}}});
    fs::write(
        fixture.data.join("components.json"),
        serde_json::to_vec(&components).unwrap(),
    )
    .unwrap();
    fixture.bind_native_records();
    crate::setup::verify_installed_component_start(&fixture.data, "node", &alias).unwrap();
    let foreign = tempfile::tempdir().unwrap();
    let foreign_node = foreign.path().join("node");
    fs::copy(&binary, &foreign_node).unwrap();
    assert_eq!(fs::read(&foreign_node).unwrap(), fs::read(&binary).unwrap());
    fs::remove_file(&alias).unwrap();
    symlink(&foreign_node, &alias).unwrap();
    let error =
        crate::setup::verify_installed_component_start(&fixture.data, "node", &alias).unwrap_err();
    assert!(
        error.to_string().contains("signed install path"),
        "{error:#}"
    );
    fs::remove_file(&alias).unwrap();
    symlink(&binary, &alias).unwrap();
    crate::setup::verify_installed_component_start(&fixture.data, "node", &alias).unwrap();
    fs::write(&binary, b"replaced node executable").unwrap();
    let error =
        crate::setup::verify_installed_component_start(&fixture.data, "node", &alias).unwrap_err();
    assert!(format!("{error:#}").contains("signed release digest"));
    fs::write(&binary, b"signed node executable").unwrap();
    components["external"]["node"]["platforms"][crate::setup::detect_platform()]
        .as_object_mut()
        .unwrap()
        .remove("executable_checksum");
    fs::write(
        fixture.data.join("components.json"),
        serde_json::to_vec(&components).unwrap(),
    )
    .unwrap();
    fixture.bind_native_records();
    let error =
        crate::setup::verify_installed_component_start(&fixture.data, "node", &alias).unwrap_err();
    assert!(error.to_string().contains("signed digest"), "{error:#}");
}

/// Home reads its installed programs through `file_digest`. That uses the faster
/// library, whose digest is the same one, for every length around its buffer.
#[test]
fn a_program_has_the_same_sha256_from_the_faster_library() {
    use crate::running_executable::{sha256_of_all, FASTER_DIGESTS};
    let bytes: Vec<u8> = (0..3 * 64 * 1024 + 1)
        .map(|index: u32| (index.wrapping_mul(2_654_435_761) >> 24) as u8)
        .collect();
    let folder = tempfile::tempdir().unwrap();
    let path = fs::canonicalize(folder.path()).unwrap().join("program");
    fs::write(&path, b"").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    let buffer = 64 * 1024;
    for length in [
        0,
        1,
        55,
        56,
        64,
        buffer - 1,
        buffer,
        buffer + 1,
        bytes.len(),
    ] {
        let program = &bytes[..length];
        let expected = hex::encode(Sha256::digest(program));
        assert_eq!(
            sha256_of_all(&mut &program[..]).unwrap(),
            expected,
            "{length} bytes"
        );
        fs::write(&path, program).unwrap();
        let faster = FASTER_DIGESTS.get();
        assert_eq!(
            file_digest(&path).unwrap(),
            (expected, length as u64),
            "a file of {length} bytes"
        );
        assert_eq!(
            FASTER_DIGESTS.get(),
            faster + 1,
            "a file of {length} bytes was not read by the faster library"
        );
    }
}
