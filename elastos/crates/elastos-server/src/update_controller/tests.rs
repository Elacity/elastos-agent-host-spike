#![cfg(unix)]

use super::*;
use crate::host_lock::test_support::SpawnedWhileOpen;
use elastos_common::localhost::{
    installation_release_head_path, installation_release_manifest_path,
};
use serde_json::{json, Value};
use std::ffi::{OsStr, OsString};
use std::os::unix::fs::{symlink, PermissionsExt};

type SnapshotEntry = (u32, Option<Vec<u8>>, Option<PathBuf>);
type Snapshot = std::collections::BTreeMap<PathBuf, SnapshotEntry>;

pub(crate) struct PrivateFixture {
    _root: elastos_common::ProgramDir,
    pub(crate) data: PathBuf,
    directory: PathBuf,
    pub(crate) binary: PathBuf,
}

impl PrivateFixture {
    pub(crate) fn new() -> Self {
        Self::in_folder(elastos_common::ProgramDir::scratch().unwrap())
    }

    fn for_start() -> Self {
        Self::in_folder(elastos_common::ProgramDir::new().unwrap())
    }

    fn in_folder(root: elastos_common::ProgramDir) -> Self {
        let data = fs::canonicalize(root.path()).unwrap();
        let directory = controller_directory(&data).unwrap();
        let binary = data.join("installed-runtime");
        let fixture = Self {
            _root: root,
            data,
            directory,
            binary,
        };
        fixture.file(&fixture.binary, b"signed fixture Runtime", 0o755);
        // Until a fixture Home reports its listener, readiness uses port zero
        // instead of probing the operator's Home port.
        write_private(&fixture.data.join("readiness-port"), &0u16).unwrap();
        fixture
    }

    fn file(&self, path: &Path, bytes: &[u8], mode: u32) {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(path)
            .unwrap();
        file.set_permissions(fs::Permissions::from_mode(mode))
            .unwrap();
        file.write_all(bytes).unwrap();
    }

    fn controller(&self) -> PathBuf {
        self.directory.join("runtime")
    }

    fn publish_installed_release(&self) -> TrustedSource {
        self.publish_installed_release_with_components(
            br#"{"schema":"elastos.components/v1","external":{},"capsules":{},"profiles":{}}"#,
        )
    }

    fn publish_installed_release_with_components(&self, components: &[u8]) -> TrustedSource {
        let records = crate::capsule_record::records_matching_components(components, &test_key());
        let extra = if records["capsule_records_v2"].as_array().unwrap().is_empty() {
            json!({})
        } else {
            records
        };
        self.publish_installed_release_listing(components, extra)
    }

    /// `extra` adds top-level release payload fields, such as `capsule_records`.
    fn publish_installed_release_listing(&self, components: &[u8], extra: Value) -> TrustedSource {
        self.publish_installed_release_on_channel(components, extra, "stable", "0.7.0")
    }

    pub(crate) fn publish_installed_release_on_channel(
        &self,
        components: &[u8],
        extra: Value,
        channel: &str,
        version: &str,
    ) -> TrustedSource {
        let components_path = self.data.join("components.json");
        if components_path.exists() {
            assert_eq!(fs::read(&components_path).unwrap(), components);
        } else {
            self.file(&components_path, components, 0o600);
        }
        let binary = fs::read(&self.binary).unwrap();
        let descriptor = |bytes: &[u8]| {
            json!({
                "cid": raw_cid(bytes), "sha256": digest(bytes), "size": bytes.len()
            })
        };
        let mut payload = json!({
            "schema":"elastos.release/v1", "version":version, "channel":channel,
            "platforms": {(crate::update::detect_release_platform()): {
                "binary": descriptor(&binary), "components": descriptor(components)
            }}
        });
        payload
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let release = signed(payload, "elastos.release.v1");
        let head = signed(
            json!({
                "schema":"elastos.release.head/v1", "version":version, "channel":channel,
                "latest_release_cid": raw_cid(&release), "release_sha256":digest(&release)
            }),
            "elastos.release.head.v1",
        );
        let mut config = source_config(&self.binary);
        config.sources[0].head_cid = raw_cid(&head);
        config.sources[0].channel = channel.into();
        config.sources[0].installed_version = version.into();
        // Bootstrap refusal tests snapshot after the same persisted writer lock exists.
        drop(
            crate::install_transaction::InstallationGuard::acquire(self.binary.parent().unwrap())
                .unwrap(),
        );
        crate::sources::save_trusted_sources(&self.data, &config).unwrap();
        fs::DirBuilder::new()
            .mode(0o700)
            .create(self.data.join("installation"))
            .unwrap();
        self.file(&installation_release_head_path(&self.data), &head, 0o600);
        self.file(
            &installation_release_manifest_path(&self.data),
            &release,
            0o600,
        );
        config.sources.remove(0)
    }

    pub(crate) fn assert_home_start(&self, source: &TrustedSource) {
        let bootstrap = bootstrap_controller(
            &self.data,
            &self.binary,
            source,
            controller_directory,
            acquire_lease,
            crate::install_transaction::InstallationGuard::acquire,
        )
        .unwrap();
        admit_release_digest(&bootstrap.signed, source, &bootstrap.expected).unwrap();
    }

    fn snapshot(&self) -> Snapshot {
        fn collect(root: &Path, path: &Path, result: &mut Snapshot) {
            let metadata = fs::symlink_metadata(path).unwrap();
            let bytes = metadata.is_file().then(|| fs::read(path).unwrap());
            let target = metadata
                .file_type()
                .is_symlink()
                .then(|| fs::read_link(path).unwrap());
            result.insert(
                path.strip_prefix(root).unwrap().into(),
                (metadata.mode(), bytes, target),
            );
            if metadata.is_dir() {
                for entry in fs::read_dir(path).unwrap() {
                    collect(root, &entry.unwrap().path(), result);
                }
            }
        }
        let mut result = std::collections::BTreeMap::new();
        collect(&self.data, &self.data, &mut result);
        result
    }
}

fn test_key() -> ed25519_dalek::SigningKey {
    // Deterministic disposable fixture identity, separate from all publisher keys.
    ed25519_dalek::SigningKey::from_bytes(&[43; 32])
}

fn test_source() -> TrustedSource {
    serde_json::from_value(json!({
        "name": "restart-fixture",
        "publisher_dids": [crate::crypto::encode_signing_key_did(&test_key())],
        "channel": "stable",
        "installed_version": "0.7.0"
    }))
    .unwrap()
}

fn signed(payload: Value, domain: &str) -> Vec<u8> {
    let (signature, signer_did) = crate::crypto::domain_separated_sign(
        &test_key(),
        domain,
        &serde_json::to_vec(&payload).unwrap(),
    );
    serde_json::to_vec(
        &json!({"payload": payload, "signature": signature, "signer_did": signer_did}),
    )
    .unwrap()
}

fn raw_cid(bytes: &[u8]) -> String {
    let hash = Sha256::digest(bytes);
    let multihash = cid::multihash::Multihash::<64>::wrap(0x12, hash.as_slice()).unwrap();
    cid::Cid::new_v1(0x55, multihash).to_string()
}

fn signed_release(binary_hash: &str) -> Vec<u8> {
    signed_release_for_version(binary_hash, "0.7.0")
}

fn signed_release_for_version(binary_hash: &str, version: &str) -> Vec<u8> {
    let mut payload = json!({
        "schema": "elastos.release/v1", "version": version, "channel": "stable", "platforms": {}
    });
    payload["platforms"][crate::update::detect_release_platform()] =
        json!({"binary": {"sha256": binary_hash}});
    signed(payload, "elastos.release.v1")
}

fn choice_fixture() -> (TrustedSource, UpdateRequest, Vec<u8>) {
    let source = test_source();
    let release_cid = raw_cid(b"chosen signed release fixture");
    let head = signed(
        json!({
            "schema": "elastos.release.head/v1", "version": "0.7.1", "channel": "stable",
            "latest_release_cid": release_cid
        }),
        "elastos.release.head.v1",
    );
    let choice = UpdateRequest {
        id: "c".repeat(32),
        source_name: source.name.clone(),
        channel: "stable".into(),
        publisher_did: source.publisher_dids[0].clone(),
        current_version: "0.7.0".into(),
        new_version: "0.7.1".into(),
        head_cid: raw_cid(&head),
        release_cid,
    };
    (source, choice, head)
}

fn source_config(binary: &Path) -> crate::sources::TrustedSourcesConfig {
    let mut source = test_source();
    source.install_path = binary.to_str().unwrap().into();
    crate::sources::TrustedSourcesConfig {
        schema: "elastos.trusted-sources/v1".into(),
        default_source: source.name.clone(),
        sources: vec![source],
    }
}

fn publish_retained_receipt(fixture: &PrivateFixture) {
    let expected = digest(&fs::read(&fixture.binary).unwrap());
    copy_controller(&fixture.binary, &fixture.controller(), &expected).unwrap();
    let launch = LaunchPlan {
        args: vec![BASE64.encode(b"home"), BASE64.encode(b"--browser")],
        environment: Vec::new(),
        cwd: BASE64.encode(fixture.data.as_os_str().as_bytes()),
    };
    let receipt = Receipt {
        schema: "elastos.update-controller/v1".into(),
        data_dir: fixture.data.clone(),
        binary: fixture.binary.clone(),
        controller: fixture.controller(),
        controller_sha256: expected.clone(),
        signed_controller_release: BASE64.encode(signed_release(&expected)),
        trusted_source: source_config(&fixture.binary).sources.remove(0),
        launch_sha256: launch.sha256().unwrap(),
        launch,
    };
    write_private(&fixture.directory.join(RECEIPT), &receipt).unwrap();
    validate_retained_receipt(&receipt).unwrap();
}

fn prepare_host_fence_release(
    fixture: &PrivateFixture,
    source_binary: &Path,
    restarting: bool,
) -> InstallTransaction {
    use crate::install_transaction::ReleaseFile;

    let writer = InstallTransaction::acquire(&fixture.data, &fixture.binary).unwrap();
    let sources = serde_json::to_vec(&source_config(source_binary)).unwrap();
    writer
        .prepare(&[
            (ReleaseFile::RuntimeBinary, b"candidate fixture Runtime"),
            (ReleaseFile::Components, b"candidate components"),
            (ReleaseFile::Sources, &sources),
            (ReleaseFile::ReleaseHead, b"candidate release head"),
            (ReleaseFile::ReleaseManifest, b"candidate release manifest"),
        ])
        .unwrap();
    if restarting {
        writer
            .prepare_restart(RestartPlan {
                request_id: "c".repeat(32),
                controller_sha256: digest(b"signed fixture Runtime"),
                launch_plan_sha256: digest(b"fixture launch"),
                support_sha256: digest(b"fixture support"),
                support_paths: Default::default(),
                previous_version: "0.7.0".into(),
                candidate_version: "0.7.1".into(),
                previous_binary_sha256: digest(b"signed fixture Runtime"),
            })
            .unwrap();
    }
    writer
}

fn host_fence_migration_target(fixture: &PrivateFixture) -> (PathBuf, PathBuf, PathBuf) {
    let principal_id = "person:local:host-fence";
    let protection = crate::auth::store_test_principal_root_protection(&fixture.data, principal_id);
    let object_uri = format!(
        "{}/.AppData/LocalHost/GBA/ucity/save.sav",
        protection.localhost_root
    );
    let target =
        elastos_common::localhost::rooted_localhost_fs_path(&fixture.data, &object_uri).unwrap();
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fixture.file(&target, b"owner plaintext save", 0o600);
    let plan = crate::auth::PrincipalRootMigrationPlanV1 {
        schema: crate::auth::PRINCIPAL_ROOT_MIGRATION_PLAN_SCHEMA.into(),
        principal_id: principal_id.into(),
        localhost_root: protection.localhost_root,
        objects: vec![crate::auth::PrincipalRootMigrationSelectionV1 {
            object_uri,
            plaintext_sha256: format!("sha256:{}", digest(b"owner plaintext save")),
        }],
    };
    let plan_path = fixture.data.join("migration-plan.json");
    fixture.file(&plan_path, &serde_json::to_vec(&plan).unwrap(), 0o600);
    (target, plan_path, fixture.data.join("backups/host-fence"))
}

#[test]
fn alternate_binary_refuses_installed_recovery_before_start_or_offline_migration() {
    for retained in [false, true] {
        for restarting in [false, true] {
            let fixture = PrivateFixture::new();
            fixture.publish_installed_release();
            if retained {
                publish_retained_receipt(&fixture);
            }
            let alternate = fixture.data.join("alternate-bin/installed-runtime");
            fs::create_dir(alternate.parent().unwrap()).unwrap();
            fixture.file(&alternate, b"candidate fixture Runtime", 0o755);
            assert_ne!(alternate.parent(), fixture.binary.parent());
            assert_ne!(
                std::env::current_exe().unwrap().parent(),
                fixture.binary.parent()
            );
            // A retained receipt owns recovery even when source settings point elsewhere.
            let source_binary = if retained {
                &alternate
            } else {
                &fixture.binary
            };
            let writer = prepare_host_fence_release(&fixture, source_binary, restarting);
            if restarting {
                writer.commit_checked(|| Ok(())).unwrap();
            }
            let claim = restarting.then(|| writer.claim_start(false).unwrap());
            let (target, plan, backup) = host_fence_migration_target(&fixture);
            let before = fixture.snapshot();
            let expected = if restarting {
                // The start is claimed, so another command would only refuse.
                "If the terminal that runs Home is still open, let it finish."
            } else {
                "Run `elastos update` again"
            };
            for result in [
                crate::install_transaction::authorize_host_start_with_generation(
                    &fixture.data,
                    &alternate,
                    claim.as_ref().map(|claim| claim.generation.as_str()),
                    std::process::id(),
                ),
                crate::host_lock::acquire_host_process_lock(&fixture.data, "gateway", "offline")
                    .map(|_| ()),
                crate::auth::migrate_principal_root_objects_offline(&fixture.data, &plan, &backup)
                    .map(|_| ()),
                crate::api::auth_gateway::migrate_configured_principal_roots_offline(
                    &fixture.data,
                    &backup,
                )
                .map(|_| ()),
            ] {
                let message = result.unwrap_err().to_string();
                assert!(message.contains(expected), "{message}, retained={retained}");
                assert_eq!(fixture.snapshot(), before);
            }
            assert_eq!(fs::read(target).unwrap(), b"owner plaintext save");
            assert!(!backup.exists());
            if let Some(claim) = claim {
                fixture.file(
                    &alternate
                        .parent()
                        .unwrap()
                        .join(".elastos.update-journal.json"),
                    b"{uncertain invoking journal",
                    0o600,
                );
                let before = fixture.snapshot();
                assert!(
                    crate::install_transaction::authorize_host_start_with_generation(
                        &fixture.data,
                        &alternate,
                        Some(&claim.generation),
                        std::process::id(),
                    )
                    .is_err()
                );
                assert_eq!(fixture.snapshot(), before);
                crate::install_transaction::authorize_host_start_with_generation(
                    &fixture.data,
                    &fixture.binary,
                    Some(&claim.generation),
                    std::process::id(),
                )
                .unwrap();
            }
        }
    }
}

#[test]
fn ordinary_start_and_offline_migration_keep_fresh_or_installed_homes_available() {
    for installed in [false, true] {
        let fixture = PrivateFixture::new();
        if installed {
            fixture.publish_installed_release();
            publish_retained_receipt(&fixture);
        }
        let (target, plan, backup) = host_fence_migration_target(&fixture);
        let host = crate::host_lock::acquire_host_process_lock(&fixture.data, "gateway", "offline")
            .unwrap();
        drop(host);
        fs::DirBuilder::new()
            .mode(0o700)
            .create(backup.parent().unwrap())
            .unwrap();
        let receipt =
            crate::auth::migrate_principal_root_objects_offline(&fixture.data, &plan, &backup)
                .unwrap();
        assert_eq!(receipt.object_count, 1);
        assert_ne!(fs::read(target).unwrap(), b"owner plaintext save");
        assert!(backup.exists());
    }
}

#[test]
fn alternate_binary_refuses_foreign_or_uncertain_installed_journals_without_writes() {
    for retained in [false, true] {
        for state in [
            "foreign home",
            "foreign binary",
            "malformed",
            "unsafe",
            "symlink",
            "directory",
            "absent sources",
        ] {
            if state == "absent sources" && !retained {
                continue;
            }
            let fixture = PrivateFixture::new();
            fixture.publish_installed_release();
            if retained {
                publish_retained_receipt(&fixture);
            }
            let writer = prepare_host_fence_release(&fixture, &fixture.binary, false);
            let journal = fixture
                .binary
                .parent()
                .unwrap()
                .join(".elastos.update-journal.json");
            match state {
                "foreign home" | "foreign binary" => {
                    let mut value: Value =
                        serde_json::from_slice(&fs::read(&journal).unwrap()).unwrap();
                    if state == "foreign home" {
                        value["data_dir"] = json!(fixture.data.join("another-home"));
                    } else {
                        value["binary_basename"] = json!("foreign-runtime");
                    }
                    fs::write(&journal, serde_json::to_vec(&value).unwrap()).unwrap();
                }
                "malformed" => fs::write(&journal, b"{malformed").unwrap(),
                "unsafe" => {
                    fs::set_permissions(&journal, fs::Permissions::from_mode(0o666)).unwrap()
                }
                "symlink" => {
                    fs::remove_file(&journal).unwrap();
                    symlink(&fixture.binary, &journal).unwrap();
                }
                "directory" => {
                    fs::remove_file(&journal).unwrap();
                    fs::create_dir(&journal).unwrap();
                }
                "absent sources" => fs::remove_file(fixture.data.join("sources.json")).unwrap(),
                _ => unreachable!(),
            }
            let (target, plan, backup) = host_fence_migration_target(&fixture);
            let before = fixture.snapshot();
            for result in [
                crate::host_lock::acquire_host_process_lock(&fixture.data, "gateway", "offline")
                    .map(|_| ()),
                crate::auth::migrate_principal_root_objects_offline(&fixture.data, &plan, &backup)
                    .map(|_| ()),
                crate::api::auth_gateway::migrate_configured_principal_roots_offline(
                    &fixture.data,
                    &backup,
                )
                .map(|_| ()),
            ] {
                assert!(result.is_err(), "{state}, retained={retained}");
                assert_eq!(fixture.snapshot(), before, "{state}, retained={retained}");
            }
            assert_eq!(fs::read(target).unwrap(), b"owner plaintext save");
            assert!(!backup.exists());
            drop(writer);
        }
    }
}

#[test]
fn invoking_journal_refuses_when_the_trusted_installation_parent_is_clean() {
    for malformed in [false, true] {
        let fixture = PrivateFixture::new();
        fixture.publish_installed_release();
        let alternate = fixture.data.join("alternate-bin/installed-runtime");
        fs::create_dir(alternate.parent().unwrap()).unwrap();
        fixture.file(&alternate, b"signed fixture Runtime", 0o755);
        let writer = prepare_host_fence_release(&fixture, &fixture.binary, false);
        let installed_journal = fixture
            .binary
            .parent()
            .unwrap()
            .join(".elastos.update-journal.json");
        let bytes = fs::read(&installed_journal).unwrap();
        writer.recover().unwrap();
        assert!(!installed_journal.exists());
        fixture.file(
            &alternate
                .parent()
                .unwrap()
                .join(".elastos.update-journal.json"),
            if malformed {
                b"{uncertain invoking journal"
            } else {
                &bytes
            },
            0o600,
        );
        let before = fixture.snapshot();
        assert!(
            crate::install_transaction::authorize_host_start_with_generation(
                &fixture.data,
                &alternate,
                None,
                std::process::id(),
            )
            .is_err()
        );
        assert_eq!(fixture.snapshot(), before);
    }
}

#[test]
fn ordinary_admission_refuses_invalid_installation_authority_without_writes() {
    for state in [
        "source json",
        "relative source",
        "receipt json",
        "missing controller",
    ] {
        let fixture = PrivateFixture::new();
        fixture.publish_installed_release();
        if matches!(state, "receipt json" | "missing controller") {
            publish_retained_receipt(&fixture);
        }
        let (_, plan, backup) = host_fence_migration_target(&fixture);
        match state {
            "source json" => {
                fs::write(fixture.data.join("sources.json"), b"{invalid source").unwrap()
            }
            "relative source" => fs::write(
                fixture.data.join("sources.json"),
                serde_json::to_vec(&source_config(Path::new("relative/runtime"))).unwrap(),
            )
            .unwrap(),
            "receipt json" => {
                fs::write(fixture.directory.join(RECEIPT), b"{invalid receipt").unwrap()
            }
            "missing controller" => fs::remove_file(fixture.controller()).unwrap(),
            _ => unreachable!(),
        }
        let before = fixture.snapshot();
        for result in [
            crate::host_lock::acquire_host_process_lock(&fixture.data, "gateway", "offline")
                .map(|_| ()),
            crate::auth::migrate_principal_root_objects_offline(&fixture.data, &plan, &backup)
                .map(|_| ()),
        ] {
            assert!(result.is_err(), "{state}");
            assert_eq!(fixture.snapshot(), before, "{state}");
        }
    }
}

/// A disk without file rights gives every copied file the same ones. The start
/// is refused as before, says which folder it is about, and its command sets
/// the rights again without taking them from the programs.
#[test]
fn a_home_copied_without_file_rights_names_its_folder_and_one_command() {
    let fixture = PrivateFixture::new();
    fixture.publish_installed_release();
    publish_retained_receipt(&fixture);
    drop(acquire_lease(&fixture.directory).unwrap());
    let person = fixture.data.join("Users/one of 'us'");
    for (folder, name) in [
        ("identity", "device.key"),
        ("ElastOS/System/Auth", "auth-state.json"),
        ("Users/one of 'us'", "a file.txt"),
        ("bin", "a-program"),
        ("capsules/an-app/bin", "an-app"),
    ] {
        let folder = fixture.data.join(folder);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(name), b"its bytes").unwrap();
    }
    let refusal = || {
        let error = acquire_lease(&fixture.directory).err()?;
        Some(format!("{:#}", explain_lost_rights(&fixture.data, error)))
    };
    let mode = |path: &Path| fs::metadata(path).unwrap().mode() & 0o7777;
    // One file alone is another matter: the sentence is about the whole folder.
    let lease = fixture.directory.join("controller.lock");
    fs::set_permissions(
        fixture.data.join("identity/device.key"),
        fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    fs::set_permissions(&lease, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(refusal().unwrap(), "private controller file is unsafe");

    let everything = |mode: &str| {
        let done = std::process::Command::new("chmod")
            .args(["-R", mode])
            .arg(&fixture.data)
            .status();
        assert!(done.unwrap().success());
    };
    everything("0700");
    let told = refusal().unwrap();
    assert!(
        told.starts_with(&format!(
            "The files in {} have lost their access rights.",
            fixture.data.display()
        )) && told.contains("private controller file is unsafe"),
        "{told}"
    );
    let command = told.lines().nth(1).unwrap();
    let ran = std::process::Command::new("sh")
        .args(["-c", command])
        .status();
    assert!(ran.unwrap().success(), "{command}");
    assert_eq!(refusal(), None);
    for private in ["identity/device.key", "ElastOS/System/Auth/auth-state.json"] {
        assert_eq!(mode(&fixture.data.join(private)), 0o600, "{private}");
    }
    assert_eq!(mode(&person.join("a file.txt")), 0o600);
    assert_eq!(mode(&person), 0o700);
    for program in ["bin/a-program", "capsules/an-app/bin/an-app"] {
        assert_eq!(mode(&fixture.data.join(program)), 0o700, "{program}");
    }
    assert_eq!(mode(&fixture.controller()), 0o700);
    assert_eq!(fs::read(person.join("a file.txt")).unwrap(), b"its bytes");
}

/// A Home that a person starts keeps its update controller, and every app
/// launch checks it. An unchanged one is read once; a changed one is refused.
#[test]
fn a_launch_check_reads_an_unchanged_controller_once() {
    use crate::program_digest::tests::{
        full_reads, let_the_clock_move, needs_fine_times, rely_on_this_machine,
    };
    let _relied = rely_on_this_machine();
    let fixture = PrivateFixture::new();
    fixture.publish_installed_release();
    publish_retained_receipt(&fixture);
    let controller = fixture.controller();
    needs_fine_times(&controller);
    let binary = fs::canonicalize(&fixture.binary).unwrap();
    let check = || installed_host_binary(&fixture.data);
    let before = full_reads();
    assert_eq!(check().unwrap(), Some(binary.clone()));
    let reads = full_reads();
    assert_eq!(reads, before + 1, "the first check reads every byte");
    assert_eq!(check().unwrap(), Some(binary));
    assert_eq!(
        full_reads(),
        reads,
        "the unchanged controller was read again"
    );
    let_the_clock_move();
    fs::write(&controller, b"another program").unwrap();
    let refused = check().unwrap_err();
    assert!(format!("{refused:#}").contains("Controller binary differs"));
}

/// A Home whose folder was copied or moved brings the receipt of its old place.
/// It starts and leaves that place as it is. While an update is open, or a Home
/// or its controller still runs from this folder, nothing is set aside.
#[test]
fn a_home_brought_to_another_folder_starts_and_leaves_its_old_place_alone() {
    let start =
        |data: &Path| crate::host_lock::acquire_host_process_lock(data, "gateway", "offline");
    let old = PrivateFixture::new();
    old.publish_installed_release();
    publish_retained_receipt(&old);
    let writer = prepare_host_fence_release(&old, &old.binary, false);
    let place = tempfile::tempdir().unwrap();
    let data = fs::canonicalize(place.path()).unwrap().join("elastos");
    let copied = std::process::Command::new("cp")
        .arg("-Rp")
        .args([&old.data, &data])
        .status()
        .unwrap();
    assert!(copied.success());
    fs::write(data.join("letter"), b"mine").unwrap();
    let directory = data.join(DIRECTORY);
    let kept = || {
        (
            fs::read(directory.join(RECEIPT)).unwrap(),
            fs::read(directory.join("runtime")).unwrap(),
        )
    };
    let before = kept();
    let refused = |because: &str| {
        let error = format!("{:#}", start(&data).map(drop).unwrap_err());
        assert!(error.contains(because), "{error}");
        assert_eq!(kept(), before, "{because}");
    };

    // An update of the program both use, or one that was open when it was copied.
    let open = format!("An update is still open from {}", old.data.display());
    refused(&open);
    writer.recover().unwrap();
    drop(writer);
    for name in [REQUEST, ACTIVE_REQUEST] {
        write_private(&directory.join(name), &choice_fixture().1).unwrap();
        refused(&open);
        fs::remove_file(directory.join(name)).unwrap();
    }
    let host = crate::host_lock::acquire_host_process_lock(&data, "update", "offline").unwrap();
    refused("another ElastOS host already owns");
    drop(host);
    let lease = acquire_lease(&directory).unwrap();
    refused("Home is starting or updating in another window. Keep that window open.");
    drop(lease);
    let sources = fs::read(data.join("sources.json")).unwrap();
    let elsewhere = source_config(Path::new("/nowhere/alice/.local/bin/elastos"));
    let elsewhere = serde_json::to_vec(&elsewhere).unwrap();
    fs::write(data.join("sources.json"), elsewhere).unwrap();
    refused("run the ElastOS installer here once; your files stay");
    fs::write(data.join("sources.json"), sources).unwrap();

    let old_place = old.snapshot();
    for _ in 0..2 {
        drop(start(&data).unwrap());
        assert!(!directory.join(RECEIPT).exists() && !directory.join("runtime").exists());
    }
    assert_eq!(fs::read(data.join("letter")).unwrap(), b"mine");
    assert_eq!(old.snapshot(), old_place);
    drop(start(&old.data).unwrap());
    assert!(old.directory.join(RECEIPT).exists());
}

#[test]
fn restart_archives_cover_controllers_through_2_0_2() {
    let fixture = PrivateFixture::new();
    fixture.publish_installed_release();
    publish_retained_receipt(&fixture);
    let path = fixture.directory.join(RECEIPT);
    let mut receipt: Receipt = read_private_json(&path).unwrap();
    let writer = prepare_host_fence_release(&fixture, &fixture.binary, true);
    writer.commit_checked(|| Ok(())).unwrap();
    writer.claim_start(false).unwrap();

    for (version, expected) in [
        ("2.0.1", true),
        ("2.0.2-rc.4", true),
        ("2.0.2", true),
        ("2.0.3", false),
        ("3.0.0", false),
    ] {
        receipt.trusted_source.installed_version = version.into();
        receipt.signed_controller_release = BASE64.encode(signed_release_for_version(
            &receipt.controller_sha256,
            version,
        ));
        write_private(&path, &receipt).unwrap();
        assert_eq!(
            needs_restart_archives(&fixture.data).unwrap(),
            expected,
            "{version}"
        );
    }
}

/// A v2.0.2 System update cuts over onto 3.0.0 and leaves capsule folders
/// without `capsules/.archives`. The receipt already names 3.0.0, so the
/// legacy version gate alone would skip RestartArchives and browser admission
/// would refuse System until deferred repair restarts Home. The hop then sees
/// `#runtime-update` stay hidden. Keep anonymous archives when any installed
/// capsule folder still lacks its signed archive file.
///
/// Launch pin reads need the controller's claimed generation. Set those env
/// vars only in an isolated child so parallel suite threads never share
/// process-global `setenv`/`getenv`.
#[tokio::test]
async fn a_cutover_onto_3_0_0_still_needs_restart_archives_when_capsule_archives_are_missing() {
    const CHILD: &str = "ELASTOS_TEST_CUTOVER_RESTART_ARCHIVES_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                std::thread::current().name().unwrap(),
                "--nocapture",
            ])
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }

    let (home, _, served) = crate::setup::release_closure_tests::installed_without_archives().await;
    assert!(
        crate::setup::admit_browser_capsule_folder(&home.data, "root")
            .await
            .is_err(),
        "missing archives must refuse browser admission before restart copies"
    );

    let mut source = installed_source(&home.data).unwrap();
    let binary = PathBuf::from(&source.install_path);
    let directory = controller_directory(&home.data).unwrap();
    fs::create_dir_all(&directory).unwrap();
    let expected = digest(&fs::read(&binary).unwrap());
    copy_controller(&binary, &directory.join("runtime"), &expected).unwrap();
    let launch = LaunchPlan {
        args: vec![BASE64.encode(b"home"), BASE64.encode(b"--browser")],
        environment: Vec::new(),
        cwd: BASE64.encode(home.data.as_os_str().as_bytes()),
    };
    // Receipt admission uses this source's publisher DIDs against
    // signed_controller_release; keep them on the controller test key.
    source.publisher_dids = vec![crate::crypto::encode_signing_key_did(&test_key())];
    source.installed_version = "3.0.0".into();
    let receipt = Receipt {
        schema: "elastos.update-controller/v1".into(),
        data_dir: home.data.clone(),
        binary: binary.clone(),
        controller: directory.join("runtime"),
        controller_sha256: expected.clone(),
        signed_controller_release: BASE64.encode(signed_release_for_version(&expected, "3.0.0")),
        trusted_source: source,
        launch_sha256: launch.sha256().unwrap(),
        launch,
    };
    write_private(&directory.join(RECEIPT), &receipt).unwrap();
    use crate::install_transaction::ReleaseFile;
    // Keep the signed 3.0.0 closure bytes. The hop only needs a pending
    // recovery journal; swapping in unsigned candidate bytes would drop the
    // pins that cutover_misses_a_signed_capsule_archive and RestartArchives use.
    let runtime = fs::read(&binary).unwrap();
    let components = fs::read(home.data.join("components.json")).unwrap();
    let sources = fs::read(home.data.join("sources.json")).unwrap();
    let head = fs::read(installation_release_head_path(&home.data)).unwrap();
    let manifest = fs::read(installation_release_manifest_path(&home.data)).unwrap();
    let writer = InstallTransaction::acquire(&home.data, &binary).unwrap();
    writer
        .prepare(&[
            (ReleaseFile::RuntimeBinary, runtime.as_slice()),
            (ReleaseFile::Components, components.as_slice()),
            (ReleaseFile::Sources, sources.as_slice()),
            (ReleaseFile::ReleaseHead, head.as_slice()),
            (ReleaseFile::ReleaseManifest, manifest.as_slice()),
        ])
        .unwrap();
    writer
        .prepare_restart(RestartPlan {
            request_id: "c".repeat(32),
            controller_sha256: expected.clone(),
            launch_plan_sha256: digest(b"fixture launch"),
            support_sha256: digest(b"fixture support"),
            support_paths: Default::default(),
            previous_version: "2.0.2".into(),
            candidate_version: "3.0.0".into(),
            previous_binary_sha256: expected,
        })
        .unwrap();
    writer.commit_checked(|| Ok(())).unwrap();
    let generation = writer.claim_start(false).unwrap().generation;
    drop(writer);

    std::env::set_var("ELASTOS_UPDATE_GENERATION", &generation);
    std::env::set_var("ELASTOS_UPDATE_RESTART", "1");

    assert!(
        needs_restart_archives(&home.data).unwrap(),
        "a 3.0.0 cutover with missing capsule archives must still prepare restart archives"
    );

    let archives = crate::setup::release_closure_tests::transport::FILES
        .scope(
            served,
            crate::release_closure::RestartArchives::prepare(&home.data),
        )
        .await
        .unwrap();
    let admission = crate::setup::admit_browser_capsule_folder(&home.data, "root")
        .await
        .expect("System reconnect needs browser admission while archives stay private");
    let payload = admission.data_dir().join("capsules/root/payload.bin");
    assert_eq!(admission.read_asset(payload).await.unwrap(), b"root");
    drop(archives);
}

#[test]
fn restart_archives_require_the_published_controller_and_a_pending_update() {
    let fixture = PrivateFixture::new();
    fixture.publish_installed_release();
    publish_retained_receipt(&fixture);
    let path = fixture.directory.join(RECEIPT);
    let current: Receipt = read_private_json(&path).unwrap();
    let mut legacy = current.clone();
    legacy.trusted_source.installed_version = "2.0.2".into();
    legacy.signed_controller_release = BASE64.encode(signed_release_for_version(
        &legacy.controller_sha256,
        "2.0.2",
    ));
    write_private(&path, &legacy).unwrap();
    assert!(!needs_restart_archives(&fixture.data).unwrap());

    let writer = prepare_host_fence_release(&fixture, &fixture.binary, true);
    writer.commit_checked(|| Ok(())).unwrap();
    writer.claim_start(false).unwrap();
    assert!(needs_restart_archives(&fixture.data).unwrap());
    write_private(&path, &current).unwrap();
    assert!(needs_restart_archives(&fixture.data).unwrap());
    legacy.signed_controller_release = current.signed_controller_release;
    write_private(&path, &legacy).unwrap();
    assert!(needs_restart_archives(&fixture.data).is_err());
}

#[test]
fn retained_signed_receipt_keeps_writer_ownership_when_sources_are_absent() {
    let fixture = PrivateFixture::new();
    publish_retained_receipt(&fixture);
    assert!(!crate::sources::trusted_sources_path(&fixture.data).exists());
    assert_eq!(
        installed_writer_binary(&fixture.data).unwrap(),
        Some(fixture.binary.clone())
    );
    let guard =
        crate::install_transaction::InstallationGuard::acquire(fixture.binary.parent().unwrap())
            .unwrap();
    let before = fixture.snapshot();
    assert!(crate::install_transaction::acquire_installed_writer(&fixture.data).is_err());
    assert!(
        crate::sources::save_trusted_sources(&fixture.data, &source_config(&fixture.binary))
            .is_err()
    );
    assert_eq!(fixture.snapshot(), before);
    drop(guard);
    let writer = crate::install_transaction::acquire_installed_writer(&fixture.data).unwrap();
    assert!(writer.is_some());
    drop(writer);
    crate::sources::save_trusted_sources(&fixture.data, &source_config(&fixture.binary)).unwrap();
    assert_eq!(
        crate::sources::load_trusted_sources(&fixture.data)
            .unwrap()
            .default_source()
            .unwrap()
            .install_path,
        fixture.binary.to_str().unwrap()
    );
}

#[test]
fn retained_receipt_refuses_malformed_or_unsafe_pending_journal_before_source_mutation() {
    for state in ["malformed", "unsafe mode", "symlink", "directory"] {
        let fixture = PrivateFixture::new();
        publish_retained_receipt(&fixture);
        let guard = crate::install_transaction::InstallationGuard::acquire(
            fixture.binary.parent().unwrap(),
        )
        .unwrap();
        drop(guard);
        let journal = fixture
            .binary
            .parent()
            .unwrap()
            .join(".elastos.update-journal.json");
        match state {
            "malformed" => fixture.file(&journal, b"{malformed pending restart", 0o600),
            "unsafe mode" => fixture.file(&journal, b"{malformed pending restart", 0o666),
            "symlink" => symlink(&fixture.binary, &journal).unwrap(),
            "directory" => fs::create_dir(&journal).unwrap(),
            _ => unreachable!(),
        }
        let before = fixture.snapshot();
        assert!(
            crate::install_transaction::acquire_installed_writer(&fixture.data).is_err(),
            "{state}"
        );
        assert!(
            crate::sources::save_trusted_sources(&fixture.data, &source_config(&fixture.binary))
                .is_err(),
            "{state}"
        );
        assert_eq!(fixture.snapshot(), before, "{state}");
        assert!(!crate::sources::trusted_sources_path(&fixture.data).exists());
    }
}

#[test]
fn replacement_source_path_cannot_redirect_the_current_installation_lock() {
    for retained_receipt in [false, true] {
        let fixture = PrivateFixture::new();
        crate::sources::save_trusted_sources(&fixture.data, &source_config(&fixture.binary))
            .unwrap();
        if retained_receipt {
            publish_retained_receipt(&fixture);
        }
        let next_parent = fixture.data.join("replacement-bin");
        fs::create_dir(&next_parent).unwrap();
        let replacement = source_config(&next_parent.join("runtime"));
        let guard = crate::install_transaction::InstallationGuard::acquire(
            fixture.binary.parent().unwrap(),
        )
        .unwrap();
        let before = fixture.snapshot();
        assert!(crate::sources::save_trusted_sources(&fixture.data, &replacement).is_err());
        assert_eq!(fixture.snapshot(), before);
        assert!(!next_parent.join(".elastos.install.lock").exists());
        drop(guard);
        crate::sources::save_trusted_sources(&fixture.data, &replacement).unwrap();
        assert_eq!(
            crate::sources::load_trusted_sources(&fixture.data)
                .unwrap()
                .default_source()
                .unwrap()
                .install_path,
            next_parent.join("runtime").to_str().unwrap()
        );
    }
}

#[test]
fn fresh_source_persistence_keeps_an_uninstalled_binary_parent_uncreated() {
    let fixture = PrivateFixture::new();
    let data = fixture.data.join("fresh-home");
    let binary = fixture.data.join("uninstalled/bin/runtime");
    assert!(!data.exists());
    let mut config = source_config(&binary);
    crate::sources::save_trusted_sources(&data, &config).unwrap();
    assert!(!binary.parent().unwrap().exists());
    assert!(crate::install_transaction::acquire_installed_writer(&data)
        .unwrap()
        .is_none());
    config.sources[0].channel = "canary".into();
    crate::sources::save_trusted_sources(&data, &config).unwrap();
    assert_eq!(
        crate::sources::load_trusted_sources(&data)
            .unwrap()
            .default_source()
            .unwrap()
            .channel,
        "canary"
    );
    assert!(!binary.parent().unwrap().exists());
}

/// A retained controller receipt whose source pins no publisher admits no
/// signed release, whoever signed it.
#[test]
fn retained_receipt_with_empty_publisher_pins_is_refused() {
    let fixture = PrivateFixture::new();
    let expected = digest(b"signed fixture Runtime");
    let mut release: Value = serde_json::from_slice(&signed_release(&expected)).unwrap();
    let other = ed25519_dalek::SigningKey::from_bytes(&[77; 32]);
    let payload = serde_json::to_vec(&release["payload"]).unwrap();
    let (signature, signer) =
        crate::crypto::domain_separated_sign(&other, "elastos.release.v1", &payload);
    release["signature"] = json!(signature);
    release["signer_did"] = json!(signer);
    let launch = LaunchPlan {
        args: Vec::new(),
        environment: Vec::new(),
        cwd: BASE64.encode(fixture.data.as_os_str().as_bytes()),
    };
    let mut receipt = Receipt {
        schema: "elastos.update-controller/v1".into(),
        data_dir: fixture.data.clone(),
        binary: fixture.binary.clone(),
        controller: fixture.controller(),
        controller_sha256: expected,
        signed_controller_release: BASE64.encode(serde_json::to_vec(&release).unwrap()),
        trusted_source: TrustedSource {
            publisher_dids: vec![signer],
            ..test_source()
        },
        launch_sha256: launch.sha256().unwrap(),
        launch,
    };
    validate_retained_receipt_record(&receipt).unwrap();
    receipt.trusted_source.publisher_dids = Vec::new();
    let refused = validate_retained_receipt_record(&receipt)
        .expect_err("a receipt with empty publisher pins must be refused");
    assert_eq!(
        refused.to_string(),
        "Signed envelope has no trusted signer DID"
    );
}

#[test]
fn a_controller_may_be_a_copy_of_either_program_of_its_release() {
    let source = test_source();
    let (own, system) = (digest(b"signed fixture Runtime"), digest(b"system program"));
    let mut value: Value = serde_json::from_slice(&signed_release(&own)).unwrap();
    let platform = &mut value["payload"]["platforms"][crate::update::detect_release_platform()];
    platform["glibc"] = json!({"min_version": "2.35", "binary": {"sha256": system}});
    let both = signed(value["payload"].clone(), "elastos.release.v1");
    for (release, digest, admitted) in [
        (&both, &own, true),
        (&both, &system, true),
        (&both, &digest(b"foreign"), false),
        (&signed_release(&own), &system, false),
    ] {
        assert_eq!(
            admit_release_digest(release, &source, digest).is_ok(),
            admitted
        );
    }
}

#[test]
fn installed_controller_admission_binds_signature_channel_version_platform_and_binary() {
    let fixture = PrivateFixture::new();
    let source = test_source();
    let expected = digest(b"signed fixture Runtime");
    let envelope = signed_release(&expected);
    assert_eq!(
        admit_installed_release(&envelope, &source, &fixture.binary).unwrap(),
        expected
    );
    for channel in ["stable", "canary", "jetson-test"] {
        let subscription = TrustedSource {
            channel: channel.into(),
            ..source.clone()
        };
        assert_eq!(
            admit_installed_release(&envelope, &subscription, &fixture.binary).unwrap(),
            expected
        );
    }
    for refusal in [
        "binary",
        "version",
        "channel",
        "publisher",
        "signature",
        "platform",
        "checksum",
    ] {
        let mut source = source.clone();
        let mut value: Value = serde_json::from_slice(&envelope).unwrap();
        let bytes = match refusal {
            "binary" => {
                fs::write(&fixture.binary, b"foreign Runtime").unwrap();
                envelope.clone()
            }
            "version" => {
                source.installed_version = "0.7.2".into();
                envelope.clone()
            }
            "channel" => {
                value["payload"]["channel"] = json!("unknown");
                signed(value["payload"].clone(), "elastos.release.v1")
            }
            "publisher" => {
                source.publisher_dids = vec![crate::crypto::encode_signing_key_did(
                    &ed25519_dalek::SigningKey::from_bytes(&[44; 32]),
                )];
                envelope.clone()
            }
            "signature" => {
                value["signature"] = json!("0".repeat(128));
                serde_json::to_vec(&value).unwrap()
            }
            "platform" => {
                value["payload"]["platforms"] = json!({});
                signed(value["payload"].clone(), "elastos.release.v1")
            }
            "checksum" => {
                value["payload"]["platforms"][crate::update::detect_release_platform()]["binary"]
                    ["sha256"] = json!("bad");
                signed(value["payload"].clone(), "elastos.release.v1")
            }
            _ => unreachable!(),
        };
        let before = fs::read(&fixture.binary).unwrap();
        assert!(
            admit_installed_release(&bytes, &source, &fixture.binary).is_err(),
            "{refusal}"
        );
        assert_eq!(fs::read(&fixture.binary).unwrap(), before);
        fs::write(&fixture.binary, b"signed fixture Runtime").unwrap();
    }
}

#[test]
fn signed_update_choice_requires_the_exact_head_release_publisher_version_and_channel() {
    let (source, choice, head) = choice_fixture();
    verify_update_choice(&head, &choice, &source).unwrap();
    for refusal in [
        "release CID",
        "version",
        "chosen publisher",
        "trusted publisher",
        "channel",
        "payload tamper",
        "signing domain",
    ] {
        let mut source = source.clone();
        let mut choice = choice.clone();
        let mut value: Value = serde_json::from_slice(&head).unwrap();
        let bytes = match refusal {
            "release CID" => {
                choice.release_cid = raw_cid(b"another release");
                head.clone()
            }
            "version" => {
                choice.new_version = "0.7.2".into();
                head.clone()
            }
            "chosen publisher" => {
                choice.publisher_did = crate::crypto::encode_signing_key_did(
                    &ed25519_dalek::SigningKey::from_bytes(&[44; 32]),
                );
                head.clone()
            }
            "trusted publisher" => {
                source.publisher_dids = vec![crate::crypto::encode_signing_key_did(
                    &ed25519_dalek::SigningKey::from_bytes(&[44; 32]),
                )];
                head.clone()
            }
            "channel" => {
                value["payload"]["channel"] = json!("canary");
                signed(value["payload"].clone(), "elastos.release.head.v1")
            }
            "payload tamper" => {
                value["payload"]["extra"] = json!("unsigned edit");
                serde_json::to_vec(&value).unwrap()
            }
            "signing domain" => signed(value["payload"].clone(), "elastos.release.v1"),
            _ => unreachable!(),
        };
        choice.head_cid = raw_cid(&bytes);
        assert!(
            verify_update_choice(&bytes, &choice, &source).is_err(),
            "{refusal}"
        );
    }
}

#[test]
fn canary_update_choice_accepts_only_the_trusted_signers_stable_head() {
    let (mut source, choice, head) = choice_fixture();
    source.channel = "canary".into();
    // The owner approves the offered stable channel; the canary source admits it.
    assert_eq!(choice.channel, "stable");
    assert!(owner_choice_matches_source(&choice, &source));
    verify_update_choice(&head, &choice, &source).unwrap();
    let mut subscription = choice.clone();
    subscription.channel = "canary".into();
    assert!(owner_choice_matches_source(&subscription, &source));
    assert!(verify_update_choice(&head, &subscription, &source).is_err());
    let mut stable = source.clone();
    stable.channel = "stable".into();
    assert!(!owner_choice_matches_source(&subscription, &stable));
    for (field, value) in [
        ("source_name", "another source"),
        ("channel", "jetson-test"),
        ("publisher_did", "did:key:another"),
        ("current_version", "0.6.9"),
    ] {
        let mut changed = serde_json::to_value(&choice).unwrap();
        changed[field] = json!(value);
        let changed: UpdateRequest = serde_json::from_value(changed).unwrap();
        assert!(!owner_choice_matches_source(&changed, &source), "{field}");
    }
    let value: Value = serde_json::from_slice(&head).unwrap();
    let mut unsigned = value.clone();
    unsigned.as_object_mut().unwrap().remove("signature");
    let other_key = ed25519_dalek::SigningKey::from_bytes(&[44; 32]);
    let (signature, other_did) = crate::crypto::domain_separated_sign(
        &other_key,
        "elastos.release.head.v1",
        &serde_json::to_vec(&value["payload"]).unwrap(),
    );
    let wrong_signer =
        json!({"payload": value["payload"], "signature": signature, "signer_did": other_did});
    let forged = json!({"payload": value["payload"], "signature": signature, "signer_did": value["signer_did"]});
    for (case, envelope, expected) in [
        ("unsigned", unsigned, "Missing signature in envelope"),
        ("wrong signer", wrong_signer, "Signer key mismatch"),
        (
            "forged",
            forged,
            "Signed envelope signature verification failed",
        ),
    ] {
        let bytes = serde_json::to_vec(&envelope).unwrap();
        let mut choice = choice.clone();
        choice.head_cid = raw_cid(&bytes);
        let error = verify_update_choice(&bytes, &choice, &source).unwrap_err();
        assert!(error.to_string().contains(expected), "{case}: {error:#}");
    }
}

/// Bytes that do not match the chosen head CID are a retryable download
/// mismatch through the real apply path, never a recorded refusal.
#[tokio::test]
async fn apply_keeps_a_head_cid_mismatch_retryable_and_records_no_refusal() {
    let fixture = PrivateFixture::new();
    let source = fixture.publish_installed_release();
    publish_retained_receipt(&fixture);
    let release = signed(
        json!({"schema":"elastos.release/v1","version":"0.7.1","channel":"stable","platforms":{}}),
        "elastos.release.v1",
    );
    let head = signed(
        json!({
            "schema":"elastos.release.head/v1","version":"0.7.1","channel":"stable",
            "latest_release_cid":raw_cid(&release),"release_sha256":digest(&release)
        }),
        "elastos.release.head.v1",
    );
    let (_, mut request, _) = choice_fixture();
    request.head_cid = raw_cid(&head);
    request.release_cid = raw_cid(&release);
    verify_update_choice(&head, &request, &installed_source(&fixture.data).unwrap()).unwrap();
    let mut truncated = head.clone();
    truncated.truncate(head.len() / 2);
    let (_reachable, endpoint, serving) = crate::setup::tests::carrier_cid_source(
        &fixture.data,
        &source,
        std::collections::HashMap::from([
            (request.head_cid.clone(), truncated),
            (request.release_cid.clone(), release),
        ]),
    )
    .await;
    let mut command = tokio::process::Command::new("/bin/sh");
    command.args(["-c", "exec sleep 60"]);
    let mut controller = Controller {
        receipt: read_private_json(&fixture.directory.join(RECEIPT)).unwrap(),
        directory: fixture.directory.clone(),
        child: Some(child::OwnedChild::spawn(&mut command).unwrap()),
        request: Some(request.clone()),
        previous_binary_sha256: String::new(),
        previous_version: String::new(),
        generation: "a".repeat(32),
        host_ready: true,
        carrier: None,
        carrier_close: None,
        download_meter: Default::default(),
        test_readiness: None,
    };
    controller
        .publish("staging", "Checking the signed update.")
        .unwrap();
    let result = controller.apply().await;
    controller.publish_apply_result(&result).unwrap();
    endpoint.close().await;
    serving.await.unwrap();
    let error = result.unwrap_err();
    assert_eq!(
        classify_apply_failure(&error),
        ApplyFailure::DownloadMismatch,
        "{error:#}"
    );
    assert_eq!(
        status(&fixture.data).unwrap().unwrap().message,
        ApplyFailure::DownloadMismatch.message()
    );
    // The reason stays in Home's log when the terminal window is closed.
    let log = fs::read_to_string(fixture.directory.join(RUNTIME_LOG)).unwrap();
    assert_eq!(log, format!("The update did not finish: {error:#}\n"));
    assert!(!fixture.directory.join(REFUSED).exists());
    assert!(!release_refused(&fixture.data, &request.head_cid, &request.release_cid).unwrap());
}

/// A missing-v2 candidate follows the real System update refusal path.
#[tokio::test]
async fn missing_v2_records_are_refused_by_controller_with_version_unchanged() {
    let fixture = PrivateFixture::new();
    fixture.publish_installed_release();
    publish_retained_receipt(&fixture);
    let release = signed(
        json!({"schema":"elastos.release/v1","version":"0.7.1","channel":"stable","platforms":{},"capsule_records":[]}),
        "elastos.release.v1",
    );
    let envelope: Value = serde_json::from_slice(&release).unwrap();
    let source = installed_source(&fixture.data).unwrap();
    let missing = crate::capsule_record::CapsuleRecords::from_release(
        &envelope["payload"],
        &source.publisher_dids,
    )
    .unwrap_err();
    assert!(missing.is::<crate::capsule_record::UpdateRequired>());
    let head = signed(
        json!({
            "schema":"elastos.release.head/v1","version":"0.7.1","channel":"stable",
            "latest_release_cid":raw_cid(&release),"release_sha256":digest(&release)
        }),
        "elastos.release.head.v1",
    );
    let (_, mut request, _) = choice_fixture();
    request.head_cid = raw_cid(&head);
    request.release_cid = raw_cid(&release);
    verify_update_choice(&head, &request, &installed_source(&fixture.data).unwrap()).unwrap();
    let before_binary = fs::read(&fixture.binary).unwrap();
    let before_source = fs::read(fixture.data.join("sources.json")).unwrap();
    let artifacts = std::collections::HashMap::from([
        (request.head_cid.clone(), head),
        (request.release_cid.clone(), release),
    ]);
    let fetch: crate::update::FetchFn = Box::new(move |cid| {
        let bytes = artifacts
            .get(&cid)
            .expect("refusal precedes downloads")
            .clone();
        Box::pin(async move { Ok(bytes) })
    });
    let mut controller = Controller {
        receipt: read_private_json(&fixture.directory.join(RECEIPT)).unwrap(),
        directory: fixture.directory.clone(),
        child: None,
        request: Some(request.clone()),
        previous_binary_sha256: String::new(),
        previous_version: String::new(),
        generation: "a".repeat(32),
        host_ready: true,
        carrier: None,
        carrier_close: None,
        download_meter: Default::default(),
        test_readiness: None,
    };
    controller
        .publish("staging", "Checking the signed update.")
        .unwrap();
    let result = crate::update::run_restarting_update(
        &fixture.data,
        &fetch,
        request.head_cid.clone(),
        &mut controller,
    )
    .await;
    controller.publish_apply_result(&result).unwrap();
    let error = result.unwrap_err();
    assert_eq!(
        error.to_string(),
        crate::capsule_record::UpdateRequired.to_string()
    );
    assert_eq!(
        classify_apply_failure(&error),
        ApplyFailure::Refused,
        "{error:#}"
    );
    assert_eq!(
        status(&fixture.data).unwrap().unwrap().message,
        ApplyFailure::Refused.message()
    );
    assert!(fixture.directory.join(REFUSED).exists());
    assert!(release_refused(&fixture.data, &request.head_cid, &request.release_cid).unwrap());
    assert_eq!(fs::read(&fixture.binary).unwrap(), before_binary);
    assert_eq!(
        fs::read(fixture.data.join("sources.json")).unwrap(),
        before_source
    );
    assert_eq!(
        installed_source(&fixture.data).unwrap().installed_version,
        "0.7.0"
    );
}

/// A failed fetch must retire its request even if endpoint cleanup stalls.
#[tokio::test]
async fn stalled_apply_carrier_close_fails_and_accepts_retry() {
    let fixture = PrivateFixture::new();
    let source = fixture.publish_installed_release();
    publish_retained_receipt(&fixture);
    let (_, request, _) = choice_fixture();
    let (_, endpoint, serving) = crate::setup::tests::carrier_cid_source(
        &fixture.data,
        &source,
        std::collections::HashMap::new(),
    )
    .await;
    let mut command = tokio::process::Command::new("/bin/sh");
    command.args(["-c", "exec sleep 60"]);
    let mut controller = Controller {
        receipt: read_private_json(&fixture.directory.join(RECEIPT)).unwrap(),
        directory: fixture.directory.clone(),
        child: Some(child::OwnedChild::spawn(&mut command).unwrap()),
        request: None,
        previous_binary_sha256: String::new(),
        previous_version: String::new(),
        generation: "a".repeat(32),
        host_ready: true,
        carrier: None,
        carrier_close: None,
        download_meter: Default::default(),
        test_readiness: None,
    };
    controller.publish("ready", "Home is ready.").unwrap();
    queue_update(&fixture.data, request.clone()).unwrap();
    let (started, starting) = tokio::sync::oneshot::channel();
    let (dropped, mut stopped) = tokio::sync::oneshot::channel::<()>();
    let (release_close, wait_close) = tokio::sync::oneshot::channel::<()>();
    let mut applying = tokio::spawn(async move {
        let result = crate::carrier::with_test_client_close(
            async move {
                let _lifetime = dropped;
                let _ = started.send(());
                let _ = wait_close.await;
            },
            controller.process_request(),
        )
        .await;
        (controller, result)
    });
    tokio::time::timeout(Duration::from_secs(10), starting)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status(&fixture.data).unwrap().unwrap().phase, "staging");
    assert!(fixture.directory.join(ACTIVE_REQUEST).exists());
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(5)).await;
    let completed = tokio::time::timeout(Duration::from_millis(1), &mut applying).await;
    tokio::time::resume();
    if completed.is_err() {
        applying.abort();
        let _ = applying.await;
    }
    let (mut controller, result) = completed
        .expect("apply must finish within the Carrier cleanup deadline")
        .unwrap();
    assert!(result.unwrap(), "the unchanged Home must keep serving");
    assert!(controller.carrier_close.is_none());
    assert!(
        matches!(
            stopped.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        ),
        "timed-out close must stay running instead of aborting iroh endpoint shutdown"
    );
    let _ = release_close.send(());
    assert!(
        tokio::time::timeout(Duration::from_secs(1), stopped)
            .await
            .unwrap()
            .is_err(),
        "retained close task must finish and release its endpoint handle once unblocked"
    );
    let status = status(&fixture.data).unwrap().unwrap();
    assert_eq!(status.phase, "failed");
    assert_eq!(status.message, ApplyFailure::SourceUnavailable.message());
    assert!(!fixture.directory.join(ACTIVE_REQUEST).exists());
    assert!(!fixture.directory.join(REFUSED).exists());
    let mut retry = request;
    retry.id = "b".repeat(32);
    queue_update(&fixture.data, retry.clone()).unwrap();
    assert_eq!(
        read_private_json::<UpdateRequest>(&fixture.directory.join(REQUEST)).unwrap(),
        retry
    );
    controller.stop_child().await.unwrap();
    endpoint.close().await;
    serving.await.unwrap();
}

#[test]
fn receipt_round_trip_keeps_non_utf8_launch_args_environment_and_working_directory() {
    let fixture = PrivateFixture::new();
    let cwd = fixture
        .data
        .join(OsString::from_vec(b"working-\xff".to_vec()));
    // APFS rejects this non-UTF8 name; command construction does not access cwd.
    #[cfg(not(target_os = "macos"))]
    fs::create_dir(&cwd).unwrap();
    let encode = |value: &OsStr| BASE64.encode(value.as_bytes());
    let argument = OsString::from_vec(b"argument-\xfe".to_vec());
    let key = OsString::from("PATH");
    let value = OsString::from_vec(b"value-\xfe".to_vec());
    let launch = LaunchPlan {
        args: [
            OsStr::new("home"),
            OsStr::new("--browser"),
            argument.as_os_str(),
        ]
        .map(encode)
        .to_vec(),
        environment: vec![
            (encode(&key), encode(&value)),
            (encode(OsStr::new(HOST_ENV)), encode(OsStr::new("stale"))),
            (
                encode(OsStr::new("ELASTOS_UPDATE_GENERATION")),
                encode(OsStr::new("stale")),
            ),
        ],
        cwd: encode(cwd.as_os_str()),
    };
    let launch_hash = launch.sha256().unwrap();
    let receipt = Receipt {
        schema: "elastos.update-controller/v1".into(),
        data_dir: fixture.data.clone(),
        binary: fixture.binary.clone(),
        controller: fixture.controller(),
        controller_sha256: digest(b"signed fixture Runtime"),
        signed_controller_release: BASE64
            .encode(signed_release(&digest(b"signed fixture Runtime"))),
        trusted_source: test_source(),
        launch,
        launch_sha256: launch_hash.clone(),
    };
    let path = fixture.directory.join(RECEIPT);
    write_private(&path, &receipt).unwrap();
    let receipt: Receipt = read_private_json(&path).unwrap();
    assert_eq!(receipt.launch.sha256().unwrap(), launch_hash);
    assert_eq!(receipt.launch_sha256, launch_hash);
    let generation = "c".repeat(32);
    for restart in [false, true] {
        let command = receipt
            .launch
            .command(&fixture.binary, &generation, restart)
            .unwrap();
        let command = command.as_std();
        assert_eq!(command.get_program(), fixture.binary.as_os_str());
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            [
                OsStr::new("home"),
                OsStr::new("--browser"),
                argument.as_os_str()
            ]
        );
        assert_eq!(command.get_current_dir(), Some(cwd.as_path()));
        let environment = command
            .get_envs()
            .map(|(key, value)| (key.to_os_string(), value.unwrap().to_os_string()))
            .collect::<std::collections::BTreeMap<_, _>>();
        assert_eq!(environment[&key], value);
        assert_eq!(environment[&OsString::from(HOST_ENV)], "1");
        assert_eq!(
            environment[&OsString::from("ELASTOS_UPDATE_GENERATION")],
            generation.as_str()
        );
        assert_eq!(
            environment[&OsString::from("ELASTOS_UPDATE_RESTART")],
            if restart { "1" } else { "0" }
        );
    }
    let mut bad = receipt.launch.clone();
    bad.args[0] = "invalid base64!".into();
    assert!(bad.command(&fixture.binary, &generation, true).is_err());
    assert_ne!(bad.sha256().unwrap(), receipt.launch_sha256);
}

#[test]
fn home_browser_no_open_receipt_is_readable_by_the_previous_runtime() {
    // The previous Runtime reads this shape before execing the retained controller.
    // Its strict schema and serialized launch hash are part of restart recovery.
    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct PreviousLaunchPlan {
        args: Vec<String>,
        environment: Vec<(String, String)>,
        cwd: String,
    }
    for no_open in [false, true] {
        let launch = LaunchPlan::capture_environment([], PathBuf::from("/Home fixture"), no_open);
        let bytes = serde_json::to_vec(&launch).unwrap();
        let previous: PreviousLaunchPlan = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(serde_json::to_vec(&previous).unwrap(), bytes);
        assert_eq!(
            digest(&serde_json::to_vec(&previous).unwrap()),
            launch.sha256().unwrap()
        );
    }
}

#[test]
fn home_browser_no_open_launch_plan_is_explicit_and_legacy_compatible() {
    for no_open in [false, true] {
        let launch = LaunchPlan::capture_environment(
            [
                (OsString::from("ELASTOS_SERVICE"), OsString::from("1")),
                (
                    OsString::from("ELASTOS_UPDATE_RESTART"),
                    OsString::from("1"),
                ),
            ],
            PathBuf::from("/Home fixture"),
            no_open,
        );
        assert!(launch.environment.is_empty());
        let bytes = serde_json::to_vec(&launch).unwrap();
        let value: Value = serde_json::from_slice(&bytes).unwrap();
        let mut expected = vec![BASE64.encode(b"home"), BASE64.encode(b"--browser")];
        if no_open {
            expected.push(BASE64.encode(b"--no-open"));
        }
        assert_eq!(launch.args, expected);
        assert!(value.get("no_open").is_none());
        let retained: LaunchPlan = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(retained.args, expected);
        assert_eq!(retained.sha256().unwrap(), launch.sha256().unwrap());
        for restarting in [false, true] {
            let command = retained
                .command(Path::new("/legacy/elastos"), &"c".repeat(32), restarting)
                .unwrap();
            assert_eq!(
                command.as_std().get_args().collect::<Vec<_>>(),
                [OsStr::new("home"), OsStr::new("--browser")]
            );
            let marker = command
                .as_std()
                .get_envs()
                .find(|(key, _)| *key == OsStr::new("ELASTOS_UPDATE_RESTART"))
                .and_then(|(_, value)| value);
            assert_eq!(
                marker,
                Some(OsStr::new(if no_open || restarting { "1" } else { "0" }))
            );
        }
        if !no_open {
            // Old receipts omit no_open; preserving their bytes preserves the journal binding.
            let old = serde_json::to_vec(&json!({
                "args": value["args"], "environment": value["environment"], "cwd": value["cwd"]
            }))
            .unwrap();
            let old: LaunchPlan = serde_json::from_slice(&old).unwrap();
            assert!(!old.args.contains(&BASE64.encode(b"--no-open")));
            assert_eq!(old.sha256().unwrap(), launch.sha256().unwrap());
        }
    }
}

#[test]
fn launch_capture_and_restart_preserve_carrier_mdns_choice() {
    preserves_choice("ELASTOS_CARRIER_MDNS", ["0", "1"]);
}

/// docs/COMMAND_MATRIX.md tells an owner to set this one.
#[test]
fn launch_capture_and_restart_preserve_the_idle_lock_time() {
    preserves_choice("ELASTOS_HOME_LOCK_IDLE_SECS", ["1800", "43200"]);
}

/// Home offers Custody to whoever asks for it here, before any pool exists.
#[test]
fn launch_capture_and_restart_preserve_the_wish_to_see_custody() {
    preserves_choice("ELASTOS_CUSTODY_UI", ["1", "yes"]);
}

fn preserves_choice(name: &str, [first, second]: [&str; 2]) {
    for choice in [None, Some(first), Some(second)] {
        let environment = choice
            .into_iter()
            .map(|value| (OsString::from(name), OsString::from(value)));
        let launch =
            LaunchPlan::capture_environment(environment, PathBuf::from("/Home fixture"), false);
        for restarting in [false, true] {
            let command = launch
                .command(
                    Path::new("/Home fixture/bin/elastos"),
                    &"c".repeat(32),
                    restarting,
                )
                .unwrap();
            let retained = command
                .as_std()
                .get_envs()
                .find(|(key, _)| *key == OsStr::new(name))
                .and_then(|(_, value)| value);
            assert_eq!(retained, choice.map(OsStr::new));
        }
    }
}

#[test]
fn launch_capture_and_retained_commands_exclude_unrelated_credentials() {
    let cwd = PathBuf::from("/private/Home fixture");
    let allowed = [
        ("HOME", "/private/Home fixture"),
        ("XDG_DATA_HOME", "/private/Home fixture/data"),
        ("PATH", "/usr/bin:/private/native-support/bin"),
        ("CARGO_HOME", "/private/tools/cargo"),
        ("RUSTUP_HOME", "/private/tools/rustup"),
        ("COINGECKO_DEMO_API_KEY", "fake-wallet-price-key"),
        (
            "ELASTOS_CAPSULE_BIN_DIR",
            "/private/Home fixture/data/elastos/bin",
        ),
        ("ELASTOS_IPFS_KUBO_PATH", "/private/native-support/kubo"),
        (
            "ELASTOS_HOME_LAUNCH_TRUSTED_AUTH_DATA_DIR",
            "/private/Home fixture/data/elastos",
        ),
        (
            "ELASTOS_HOME_CLI_AUTH_CONTEXT_PROOF_BINDING_ID",
            "private-Home-proof",
        ),
    ];
    let excluded = [
        "AWS_SECRET_ACCESS_KEY",
        "AWS_SESSION_TOKEN",
        "GOOGLE_APPLICATION_CREDENTIALS",
        "OPENAI_API_KEY",
        "ANTHROPIC_API_KEY",
        "GITHUB_TOKEN",
        "ELASTOS_AVAILABILITY_AUTHORIZATION",
        "ELASTOS_CARRIER_PEER_ATTESTATION_EXCHANGE_AUTHORIZATION",
        "ELASTOS_BROWSER_ENGINE_ADAPTER_CONFIG",
        "ELASTOS_POLICY_FILE",
        "ELASTOS_UNKNOWN_API_KEY",
        "ELASTOS_UPDATE_GENERATION",
    ];
    let mut environment = allowed
        .iter()
        .map(|(key, value)| (OsString::from(*key), OsString::from(*value)))
        .collect::<Vec<_>>();
    environment.extend(excluded.iter().map(|key| {
        (
            OsString::from(*key),
            OsString::from("excluded-secret-fixture"),
        )
    }));
    let launch = LaunchPlan::capture_environment(environment, cwd.clone(), false);
    let receipt_bytes = serde_json::to_vec(&launch).unwrap();
    let secret = BASE64.encode(b"excluded-secret-fixture");
    assert!(!receipt_bytes
        .windows(secret.len())
        .any(|window| window == secret.as_bytes()));
    assert_eq!(launch.environment.len(), allowed.len());
    let launch_hash = launch.sha256().unwrap();
    let mut retained: LaunchPlan = serde_json::from_slice(&receipt_bytes).unwrap();
    assert_eq!(retained.sha256().unwrap(), launch_hash);
    // A pre-fix private receipt may still contain these fields. Validate its
    // recorded bytes before the command filters its launch environment.
    retained.environment.extend(excluded.iter().map(|key| {
        (
            BASE64.encode(key.as_bytes()),
            BASE64.encode(b"excluded-secret-fixture"),
        )
    }));
    let retained_hash = retained.sha256().unwrap();
    let command = retained
        .command(Path::new("/private/runtime"), &"a".repeat(32), false)
        .unwrap();
    assert_eq!(retained.sha256().unwrap(), retained_hash);
    let values = command
        .as_std()
        .get_envs()
        .map(|(key, value)| (key.to_os_string(), value.unwrap().to_os_string()))
        .collect::<std::collections::BTreeMap<_, _>>();
    for (key, value) in allowed {
        assert_eq!(values[&OsString::from(key)], value);
    }
    for key in excluded
        .into_iter()
        .filter(|key| *key != "ELASTOS_UPDATE_GENERATION")
    {
        assert!(!values.contains_key(&OsString::from(key)), "{key}");
    }
    assert_eq!(
        values[&OsString::from("ELASTOS_UPDATE_GENERATION")],
        "a".repeat(32).as_str()
    );
}

#[test]
fn approved_home_readiness_urls_keep_the_exact_listener_origin_and_path() {
    for value in [
        "http://localhost:8090/home/",
        "http://127.0.0.1:8090/home/",
        "http://[::1]:8090/home/",
    ] {
        assert_eq!(approved_home_url(value, 8090).unwrap().as_str(), value);
        assert!(approved_home_url(value, 8091).is_err(), "{value}");
    }
    for value in [
        "https://localhost:8090/home/",
        "http://localhost/home/",
        "http://localhost:8091/home/",
        "http://localhost:8090/home",
        "http://localhost:8090/home/?key=fixture",
        "http://localhost:8090/home/#fixture",
        "http://user:fixture@localhost:8090/home/",
        "http://127.0.0.2:8090/home/",
        "http://[::1]:8091/home/",
        "http://[::2]:8090/home/",
        "http://localhost:8090/other/",
        "http://localhost:8090/other/../home/",
        "http://example.test:8090/home/",
        "http://localhost:8090/home/%2e%2e/",
    ] {
        assert!(approved_home_url(value, 8090).is_err(), "{value}");
    }
}

#[test]
fn browser_home_only_suggests_another_address_for_the_gateway_command() {
    let mut output = Vec::new();
    browser_home_port_hint(&std::io::ErrorKind::PermissionDenied.into(), &mut output);
    assert!(output.is_empty());
    let data = tempfile::tempdir().unwrap();
    let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = held.local_addr().unwrap().port();
    let error = check_browser_home_port(data.path(), port, &mut output).unwrap_err();
    assert_eq!(error.to_string(), port_in_use_error(port).to_string());
    assert_eq!(
        String::from_utf8(output).unwrap(),
        "elastos home --browser uses port 8090. For another address, use elastos gateway --addr localhost:8091.\n"
    );
}

#[test]
fn browser_home_refuses_a_port_another_program_holds_on_either_loopback() {
    let data = tempfile::tempdir().unwrap();
    let expected = |port: u16| {
        format!(
            "Port {port} is in use, perhaps by another Home on this computer. Stop that one, or start this one with another address."
        )
    };

    let check = |listener: std::net::TcpListener| {
        // Keep the port owned until its refusal is checked.
        let address = listener.local_addr().unwrap();
        let port = address.port();
        let error = refuse_browser_home_port_in_use(data.path(), port).unwrap_err();
        assert_eq!(error.to_string(), expected(port), "held {address}");
        assert_eq!(
            error.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::AddrInUse
        );
        drop(listener);
        // Port 0 lets the real bind probe choose and hold a free port itself.
        // Reusing the released number would race another test's listener.
        refuse_browser_home_port_in_use(data.path(), 0)
            .expect("Home accepts a free port after the other program releases its listener");
    };
    check(std::net::TcpListener::bind("127.0.0.1:0").unwrap());
    if let Ok(listener) = std::net::TcpListener::bind("[::1]:0") {
        check(listener);
    }
}

#[test]
fn browser_home_port_check_leaves_a_runtime_that_owns_this_home_to_the_host_lock() {
    let data = tempfile::tempdir().unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let _owner =
        crate::host_lock::acquire_host_process_lock(data.path(), "gateway", "localhost:8090")
            .unwrap();
    refuse_browser_home_port_in_use(data.path(), port).unwrap();
}

/// Opening Home while it is open says where it is. While it still starts, and
/// when only an address of a Home that was cut off is left, it says so instead.
#[test]
fn opening_home_again_names_the_address_of_the_home_that_runs() {
    let fixture = PrivateFixture::new();
    let _lease = acquire_lease(&fixture.directory).unwrap();
    let said = || {
        let error = acquire_lease(&fixture.directory).unwrap_err();
        error.to_string()
    };
    let starting = "Home is starting or updating in another window. Keep that window open.";
    assert_eq!(said(), starting);
    let coords = |home_url: &str| {
        json!({"api_url": "http://127.0.0.1:1", "attach_secret": "fixture",
        "pid": std::process::id(), "runtime_kind": "gateway", "home_url": home_url})
    };
    let path = crate::runtime_control::gateway_runtime_coord_path(&fixture.data);
    write_private(&path, &coords("http://localhost:8090/home/")).unwrap();
    assert_eq!(said(), starting);
    let _home =
        crate::host_lock::acquire_host_process_lock(&fixture.data, "gateway", "localhost:8090")
            .unwrap();
    assert_eq!(
        said(),
        "Home already runs. Open http://localhost:8090/home/ in your browser."
    );
    write_private(&path, &coords("")).unwrap();
    assert_eq!(said(), starting);
}

#[tokio::test]
async fn desktop_and_wallet_bindings_reach_captured_and_retained_child_commands() {
    let fixture = PrivateFixture::new();
    let bindings = [
        ("DISPLAY", ":91"),
        ("WAYLAND_DISPLAY", "fixture-wayland"),
        ("DBUS_SESSION_BUS_ADDRESS", "unix:path=/private/fixture/bus"),
        ("XAUTHORITY", "/private/fixture/xauthority"),
        ("BROWSER", "/private/fixture/browser --new-window"),
        ("WSL_INTEROP", "/run/fixture/interop.sock"),
        ("WSL_DISTRO_NAME", "FixtureLinux"),
        ("COINGECKO_DEMO_API_KEY", "fake-wallet-price-key"),
    ];
    let mut environment = bindings
        .iter()
        .map(|(key, value)| (OsString::from(*key), OsString::from(*value)))
        .collect::<Vec<_>>();
    environment.extend(
        [
            ("AWS_SECRET_ACCESS_KEY", "unrelated-fixture-secret"),
            ("OPENAI_API_KEY", "unrelated-fixture-secret"),
        ]
        .map(|(key, value)| (OsString::from(key), OsString::from(value))),
    );
    let mut captured = LaunchPlan::capture_environment(environment, fixture.data.clone(), false);
    captured.args = ["-c", r#"
        test -z "${AWS_SECRET_ACCESS_KEY+x}" || exit 90
        test -z "${OPENAI_API_KEY+x}" || exit 91
        printf '%s\n' "$DISPLAY" "$WAYLAND_DISPLAY" "$DBUS_SESSION_BUS_ADDRESS" "$XAUTHORITY" "$BROWSER" "$WSL_INTEROP" "$WSL_DISTRO_NAME" "$COINGECKO_DEMO_API_KEY"
    "#].map(|arg| BASE64.encode(arg.as_bytes())).to_vec();
    let path = fixture.directory.join("desktop-plan.json");
    write_private(&path, &captured).unwrap();
    assert_eq!(fs::metadata(&path).unwrap().mode() & 0o7777, 0o600);
    let mut retained: LaunchPlan = read_private_json(&path).unwrap();
    retained
        .environment
        .extend(["AWS_SECRET_ACCESS_KEY", "OPENAI_API_KEY"].map(|key| {
            (
                BASE64.encode(key.as_bytes()),
                BASE64.encode(b"legacy-unrelated-fixture-secret"),
            )
        }));
    let expected = bindings
        .iter()
        .map(|(_, value)| format!("{value}\n"))
        .collect::<String>();
    for plan in [captured, retained] {
        let hash = plan.sha256().unwrap();
        let output = plan
            .command(Path::new("/bin/sh"), &"a".repeat(32), false)
            .unwrap()
            .output()
            .await
            .unwrap();
        assert!(
            output.status.success(),
            "child rejected its environment: {:?}",
            output.status
        );
        assert_eq!(output.stdout, expected.as_bytes());
        assert_eq!(plan.sha256().unwrap(), hash);
    }
}

struct ReadyHomeCleanup {
    fixture: PrivateFixture,
    backup: PathBuf,
    payload: PathBuf,
    accepted: Arc<std::sync::atomic::AtomicBool>,
    home_requests: Arc<std::sync::atomic::AtomicUsize>,
    shutdown: tokio::sync::oneshot::Sender<()>,
    server: tokio::task::JoinHandle<()>,
    host_guard: FileLock,
}

/// One migrated object, an installed release and a Home server owned by this
/// process. The server serves the installed Home only once `accepted` is set.
async fn ready_home_cleanup(backup: &str, role: &str) -> ReadyHomeCleanup {
    use axum::{
        routing::{get, post},
        Json, Router,
    };
    use std::io::{Seek, SeekFrom};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    let fixture = PrivateFixture::new();
    let capsule = fixture.data.join("capsules/home");
    fs::create_dir_all(capsule.join("browser")).unwrap();
    let document = b"accepted Home document";
    fixture.file(
        &capsule.join("capsule.json"),
        &serde_json::to_vec(&json!({
            "schema":"elastos.capsule/v1", "name":"home", "version":"0.1.0",
            "description":"Cleanup readiness fixture", "author":"fixture",
            "role":"app", "type":"data", "entrypoint":"browser/index.html"
        }))
        .unwrap(),
        0o600,
    );
    fixture.file(&capsule.join("browser/index.html"), document, 0o600);
    fixture.publish_installed_release_with_components(
        &serde_json::to_vec(&json!({
            "schema":"elastos.components/v1",
            "external":{"home":{"install_path":"capsules/home","platforms":{}}},
            "capsules":{}, "profiles":{}
        }))
        .unwrap(),
    );
    let principal = "person:local:cleanup-ready";
    let protection = crate::auth::store_test_principal_root_protection(&fixture.data, principal);
    let uri = format!(
        "{}/.AppData/LocalHost/GBA/ucity/ready.sav",
        protection.localhost_root
    );
    let object = elastos_common::localhost::rooted_localhost_fs_path(&fixture.data, &uri).unwrap();
    fs::create_dir_all(object.parent().unwrap()).unwrap();
    fixture.file(&object, b"private legacy save", 0o600);
    let plan_path = fixture.data.join("migration-plan.json");
    fixture.file(
        &plan_path,
        &serde_json::to_vec_pretty(&crate::auth::PrincipalRootMigrationPlanV1 {
            schema: crate::auth::PRINCIPAL_ROOT_MIGRATION_PLAN_SCHEMA.into(),
            principal_id: principal.into(),
            localhost_root: protection.localhost_root,
            objects: vec![crate::auth::PrincipalRootMigrationSelectionV1 {
                object_uri: uri,
                plaintext_sha256: format!("sha256:{}", digest(b"private legacy save")),
            }],
        })
        .unwrap(),
        0o600,
    );
    let backup = fixture.data.join(backup);
    if let Some(parent) = backup.parent().filter(|parent| !parent.exists()) {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)
            .unwrap();
    }
    crate::auth::migrate_principal_root_objects_offline(&fixture.data, &plan_path, &backup)
        .unwrap();
    let payload = fs::read_dir(&backup)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.to_string_lossy().ends_with(".encrypted.backup"))
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let generation = "c".repeat(32);
    write_private(&crate::runtime_control::gateway_runtime_coord_path(&fixture.data), &json!({
        "api_url":format!("http://127.0.0.1:{port}"), "home_url":format!("http://127.0.0.1:{port}/home/"),
        "attach_secret":"fixture-attach", "runtime_kind":"gateway", "pid":std::process::id(),
        "generation":generation, "binary_sha256":digest(&fs::read(&fixture.binary).unwrap())
    })).unwrap();
    let host_guard = crate::host_lock::acquire_host_process_lock(
        &fixture.data,
        role,
        &format!("127.0.0.1:{port}"),
    )
    .unwrap();
    // Migration leaves the real host lock in place. Update its held inode,
    // just as the host does, instead of replacing it as private controller JSON.
    let mut host_file: &File = &host_guard;
    host_file.set_len(0).unwrap();
    host_file.seek(SeekFrom::Start(0)).unwrap();
    serde_json::to_writer(
        &mut host_file,
        &json!({
            "pid":std::process::id(), "generation":generation, "role":role,
            "addr":format!("127.0.0.1:{port}")
        }),
    )
    .unwrap();
    host_file.sync_data().unwrap();
    let accepted = Arc::new(AtomicBool::new(false));
    let served = accepted.clone();
    let home_requests = Arc::new(AtomicUsize::new(0));
    let fetched = home_requests.clone();
    let router = Router::new()
        .route(
            "/api/health",
            get(|| async { Json(json!({"version":"0.7.0"})) }),
        )
        .route(
            "/api/auth/attach",
            post(|Json(input): Json<Value>| async move {
                assert_eq!(input["secret"], "fixture-attach");
                assert_eq!(input["scope"], "client");
                Json(json!({"token":"fixture-token"}))
            }),
        )
        .route(
            "/home/",
            get(move || {
                let served = served.clone();
                fetched.fetch_add(1, Ordering::SeqCst);
                async move {
                    if served.load(Ordering::SeqCst) {
                        document.as_slice()
                    } else {
                        b"stale Home document".as_slice()
                    }
                }
            }),
        );
    let (shutdown, stopped) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(async {
                let _ = stopped.await;
            })
            .await
            .unwrap();
    });
    ReadyHomeCleanup {
        fixture,
        backup,
        payload,
        accepted,
        home_requests,
        shutdown,
        server,
        host_guard,
    }
}

impl ReadyHomeCleanup {
    async fn stop(self) -> PrivateFixture {
        let _ = self.shutdown.send(());
        self.server.await.unwrap();
        drop(self.host_guard);
        assert!(crate::host_lock::active_host_process(&self.fixture.data)
            .unwrap()
            .is_none());
        self.fixture
    }
}

#[tokio::test]
async fn migration_cleanup_requires_a_fresh_installed_home_proof() {
    use std::sync::atomic::Ordering;
    let home = ready_home_cleanup("manual-migration-backup", "gateway").await;
    let (data, binary) = (home.fixture.data.clone(), home.fixture.binary.clone());
    let stale = finalize_principal_root_backups(&data, &binary, None).await;
    let retained_after_stale = home.payload.is_file();
    let fetched_after_stale = home.home_requests.load(Ordering::SeqCst);
    home.accepted.store(true, Ordering::SeqCst);
    let finalized = finalize_principal_root_backups(&data, &binary, None).await;
    let payload_removed = !home.payload.exists();
    let receipt_retained = home.backup.join("receipt.json").is_file();
    let home_requests = home.home_requests.clone();
    home.stop().await;
    let stale_error = stale.expect_err("stale served Home refuses migration cleanup");
    assert!(
        stale_error
            .to_string()
            .contains("Served Home differs from the installed capsule"),
        "{stale_error:#}"
    );
    assert!(
        retained_after_stale,
        "stale served Home retains the encrypted rollback"
    );
    assert_eq!(fetched_after_stale, 1);
    assert_eq!(finalized.unwrap(), 1);
    assert!(payload_removed);
    assert!(receipt_retained);
    assert_eq!(home_requests.load(Ordering::SeqCst), 2);
}

fn plaintext_backups(directory: &Path) -> usize {
    fs::read_dir(directory)
        .unwrap()
        .map(|entry| entry.unwrap())
        .map(|entry| {
            if entry.file_type().unwrap().is_dir() {
                plaintext_backups(&entry.path())
            } else {
                usize::from(
                    entry
                        .file_name()
                        .to_string_lossy()
                        .ends_with(".plaintext.backup"),
                )
            }
        })
        .sum()
}

/// Model an older release: plaintext payload, a receipt binding its hash and
/// no cleanup record. Returns the rewritten receipt.
fn model_legacy_plaintext_backup(home: &ReadyHomeCleanup) -> Value {
    let receipt_path = home.backup.join("receipt.json");
    let mut receipt: Value = serde_json::from_slice(&fs::read(&receipt_path).unwrap()).unwrap();
    let plaintext_sha256 = receipt["objects"][0]["plaintext_sha256"].clone();
    receipt["objects"][0]["backup_sha256"] = plaintext_sha256;
    fs::remove_file(&receipt_path).unwrap();
    home.fixture
        .file(&receipt_path, &serde_json::to_vec(&receipt).unwrap(), 0o600);
    let legacy = PathBuf::from(
        home.payload
            .to_string_lossy()
            .replace(".encrypted.backup", ".plaintext.backup"),
    );
    fs::remove_file(&home.payload).unwrap();
    home.fixture.file(&legacy, b"private legacy save", 0o600);
    let records = crate::auth::auth_state_path(&home.fixture.data)
        .unwrap()
        .with_file_name("principal-root-migration-cleanup");
    for record in fs::read_dir(&records).unwrap() {
        fs::remove_file(record.unwrap().path()).unwrap();
    }
    receipt
}

#[tokio::test]
async fn local_and_public_home_starts_remove_legacy_plaintext_backups() {
    use std::sync::atomic::Ordering;
    for role in ["gateway", "gateway-public"] {
        let home = ready_home_cleanup("backups/principal-root-migration-legacy", role).await;
        let data = home.fixture.data.clone();
        let receipt_path = home.backup.join("receipt.json");
        model_legacy_plaintext_backup(&home);
        home.accepted.store(true, Ordering::SeqCst);
        tokio::time::timeout(
            Duration::from_secs(30),
            finalize_principal_root_backups_after_start(data.clone()),
        )
        .await
        .unwrap();
        let plaintext_left = plaintext_backups(&data.join("backups"));
        let receipt_retained = receipt_path.is_file();
        home.stop().await;
        assert_eq!(plaintext_left, 0, "{role}");
        assert!(receipt_retained, "{role}");
    }
}

/// The 0.7.x offline upgrade wrote `upgrade-receipt.json` beside one
/// `root-NNN` migration directory per principal root, and wrote that receipt
/// only after every root committed.
#[tokio::test]
async fn home_start_removes_legacy_upgrade_plaintext_only_after_its_committed_receipt() {
    use std::sync::atomic::Ordering;
    #[derive(Clone)]
    struct LogWriter(Arc<std::sync::Mutex<Vec<u8>>>);
    impl std::io::Write for LogWriter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    for committed in [true, false] {
        let home =
            ready_home_cleanup("backups/principal-root-upgrade-legacy/root-000", "gateway").await;
        let data = home.fixture.data.clone();
        let upgrade = home.backup.parent().unwrap().to_path_buf();
        let root_receipt_path = home.backup.join("receipt.json");
        let upgrade_receipt_path = upgrade.join("upgrade-receipt.json");
        let root_receipt = model_legacy_plaintext_backup(&home);
        if committed {
            home.fixture.file(
                &upgrade_receipt_path,
                &serde_json::to_vec_pretty(&json!({
                    "schema":"elastos.principal-root.upgrade-receipt/v1", "status":"migrated",
                    "root_count":1, "object_count":1, "roots":[root_receipt]
                }))
                .unwrap(),
                0o600,
            );
        }
        let log = Arc::new(std::sync::Mutex::new(Vec::new()));
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(tracing::Level::WARN)
            .with_writer({
                let log = log.clone();
                move || LogWriter(log.clone())
            })
            .finish();
        let logging = crate::isolated_test_subscriber::with_isolated_test_subscriber(subscriber);
        if committed {
            tracing::warn!("subscriber recorded the committed backup cleanup");
        }
        home.accepted.store(true, Ordering::SeqCst);
        tokio::time::timeout(
            Duration::from_secs(30),
            finalize_principal_root_backups_after_start(data.clone()),
        )
        .await
        .unwrap();
        drop(logging);
        let plaintext_left = plaintext_backups(&data.join("backups"));
        let root_receipt_retained = root_receipt_path.is_file();
        let upgrade_receipt_retained = upgrade_receipt_path.is_file();
        let output = String::from_utf8(log.lock().unwrap().clone()).unwrap();
        home.stop().await;
        assert!(root_receipt_retained, "committed={committed}");
        assert_eq!(upgrade_receipt_retained, committed);
        if committed {
            assert_eq!(plaintext_left, 0);
            assert!(
                output.contains("subscriber recorded the committed backup cleanup"),
                "{output}"
            );
            assert!(!output.contains("Migration backup retained"), "{output}");
        } else {
            assert_eq!(plaintext_left, 1);
            assert!(output.contains("Migration backup retained"), "{output}");
            assert!(
                output.contains("legacy upgrade has no committed receipt"),
                "{output}"
            );
        }
    }
}

#[tokio::test]
async fn readiness_uses_the_reported_ipv6_home_listener_and_checks_its_served_bytes() {
    use axum::{
        routing::{get, post},
        Json, Router,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    let fixture = PrivateFixture::new();
    let listener = tokio::net::TcpListener::bind("[::1]:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let fetched = Arc::new(AtomicUsize::new(0));
    let observed = fetched.clone();
    let health_observed = fetched.clone();
    let attach_observed = fetched.clone();
    let document = b"owned IPv6 Home document";
    let router = Router::new()
        .route(
            "/api/health",
            get(move || {
                health_observed.fetch_add(1, Ordering::SeqCst);
                async { Json(json!({"version":"0.7.0"})) }
            }),
        )
        .route(
            "/api/auth/attach",
            post(move |Json(input): Json<Value>| {
                attach_observed.fetch_add(1, Ordering::SeqCst);
                async move {
                    assert_eq!(input["secret"], "fixture-attach-secret");
                    Json(json!({"token":"fixture-attach-token"}))
                }
            }),
        )
        .route(
            "/home/",
            get(move || {
                observed.fetch_add(1, Ordering::SeqCst);
                async move { document.as_slice() }
            }),
        );
    let (shutdown, stopped) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(async {
                let _ = stopped.await;
            })
            .await
            .unwrap();
    });
    let pid = std::process::id();
    let generation = "a".repeat(32);
    let binary_hash = digest(b"fixture owned gateway binary");
    let mut coords = json!({
        "api_url":format!("http://[::1]:{port}"), "home_url":format!("http://[::1]:{port}/home/"),
        "attach_secret":"fixture-attach-secret", "runtime_kind":"gateway",
        "pid":pid, "generation":generation, "binary_sha256":binary_hash,
    });
    let coords_path = crate::runtime_control::gateway_runtime_coord_path(&fixture.data);
    write_private(&coords_path, &coords).unwrap();
    write_private(
        &fixture.data.join("host-process.lock"),
        &json!({"pid":pid, "generation":generation, "role":"gateway"}),
    )
    .unwrap();
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(2))
        .build()
        .unwrap();
    let installed_hash = digest(document);
    let ready = prove_ready(
        &client,
        &fixture.data,
        port,
        pid,
        &generation,
        "0.7.0",
        &binary_hash,
        &installed_hash,
    )
    .await;
    let wrong_document = prove_ready(
        &client,
        &fixture.data,
        port,
        pid,
        &generation,
        "0.7.0",
        &binary_hash,
        &digest(b"foreign Home document"),
    )
    .await;
    coords["generation"] = json!("b".repeat(32));
    write_private(&coords_path, &coords).unwrap();
    let wrong_generation = prove_ready(
        &client,
        &fixture.data,
        port,
        pid,
        &generation,
        "0.7.0",
        &binary_hash,
        &installed_hash,
    )
    .await;
    coords["generation"] = json!(generation);
    write_private(&coords_path, &coords).unwrap();
    write_private(
        &fixture.data.join("host-process.lock"),
        &json!({"pid":pid, "generation":"b".repeat(32), "role":"gateway"}),
    )
    .unwrap();
    let wrong_host_lock = prove_ready(
        &client,
        &fixture.data,
        port,
        pid,
        &generation,
        "0.7.0",
        &binary_hash,
        &installed_hash,
    )
    .await;
    let _ = shutdown.send(());
    server.await.unwrap();
    assert!(ready.is_ok(), "{ready:?}");
    assert!(wrong_document.is_err());
    assert!(wrong_generation.is_err());
    assert!(wrong_host_lock.is_err());
    assert_eq!(fetched.load(Ordering::SeqCst), 6);
}

#[test]
fn first_start_enospc_at_each_bootstrap_step_refuses_controller_start() {
    for step in ["directory", "lease", "writer"] {
        let fixture = PrivateFixture::new();
        let source = fixture.publish_installed_release();
        fs::remove_dir(&fixture.directory).unwrap();
        let result = bootstrap_controller(
            &fixture.data,
            &fixture.binary,
            &source,
            |data| {
                if step == "directory" {
                    Err(std::io::Error::from_raw_os_error(libc::ENOSPC).into())
                } else {
                    controller_directory(data)
                }
            },
            |directory| {
                if step == "lease" {
                    Err(std::io::Error::from_raw_os_error(libc::ENOSPC).into())
                } else {
                    acquire_lease(directory)
                }
            },
            |parent| {
                if step == "writer" {
                    Err(std::io::Error::from_raw_os_error(libc::ENOSPC).into())
                } else {
                    crate::install_transaction::InstallationGuard::acquire(parent)
                }
            },
        );
        let Err(error) = result else {
            panic!("bootstrap must refuse low disk space");
        };
        assert!(controller_space_error(&error), "{step}: {error:#}");
        assert_eq!(
            fs::read(&fixture.binary).unwrap(),
            b"signed fixture Runtime"
        );
        assert!(!fixture.controller().exists());
        assert!(!fixture.directory.join(RECEIPT).exists());
        crate::install_transaction::authorize_host_start_with_generation(
            &fixture.data,
            &fixture.binary,
            None,
            std::process::id(),
        )
        .unwrap();
    }
}

#[test]
fn first_start_enospc_refuses_existing_authority_busy_or_unsafe_bootstrap_state() {
    for state in [
        "runtime",
        RECEIPT,
        REQUEST,
        ACTIVE_REQUEST,
        STATUS,
        "runtime.partial",
        "busy lease",
        "unsafe directory",
        "unsafe lease",
        "nonempty lease",
        "pending journal",
        "invalid signature",
    ] {
        let fixture = PrivateFixture::new();
        let source = fixture.publish_installed_release();
        let mut held = None;
        match state {
            "busy lease" => held = Some(acquire_lease(&fixture.directory).unwrap()),
            "unsafe directory" => {
                fs::set_permissions(&fixture.directory, fs::Permissions::from_mode(0o755)).unwrap()
            }
            "unsafe lease" => {
                symlink(&fixture.binary, fixture.directory.join("controller.lock")).unwrap()
            }
            "nonempty lease" => fixture.file(
                &fixture.directory.join("controller.lock"),
                b"unexpected lease contents",
                0o600,
            ),
            "pending journal" => fixture.file(
                &fixture
                    .binary
                    .parent()
                    .unwrap()
                    .join(".elastos.update-journal.json"),
                b"{}",
                0o600,
            ),
            "invalid signature" => fs::write(
                installation_release_manifest_path(&fixture.data),
                b"invalid signed installed release",
            )
            .unwrap(),
            _ => fixture.file(
                &fixture.directory.join(state),
                b"retained controller authority",
                0o600,
            ),
        }
        let before = fixture.snapshot();
        let result = bootstrap_controller(
            &fixture.data,
            &fixture.binary,
            &source,
            |_| Err(std::io::Error::from_raw_os_error(libc::ENOSPC).into()),
            acquire_lease,
            crate::install_transaction::InstallationGuard::acquire,
        );
        assert!(result.is_err(), "{state}");
        assert_eq!(fixture.snapshot(), before, "{state}");
        drop(held);
    }
}

#[test]
fn first_start_enospc_rechecks_a_journal_created_during_bootstrap() {
    let fixture = PrivateFixture::new();
    let source = fixture.publish_installed_release();
    let journal = fixture
        .binary
        .parent()
        .unwrap()
        .join(".elastos.update-journal.json");
    let result = bootstrap_controller(
        &fixture.data,
        &fixture.binary,
        &source,
        controller_directory,
        acquire_lease,
        |_| {
            fixture.file(&journal, b"{}", 0o600);
            Err(std::io::Error::from_raw_os_error(libc::ENOSPC).into())
        },
    );
    assert!(result.is_err());
    assert_eq!(fs::read(journal).unwrap(), b"{}");
    assert!(!fixture.controller().exists());
    assert!(!fixture.directory.join(RECEIPT).exists());
}

#[test]
fn verified_current_controller_reuses_its_inode_without_a_free_space_check() {
    let fixture = PrivateFixture::new();
    publish_retained_receipt(&fixture);
    let _lease = acquire_lease(&fixture.directory).unwrap();
    let _writer =
        crate::install_transaction::InstallationGuard::acquire(fixture.binary.parent().unwrap())
            .unwrap();
    let before = fixture.snapshot();
    let identity = fs::metadata(fixture.controller()).unwrap();
    let expected = digest(b"signed fixture Runtime");
    prepare_controller(&fixture.directory, &fixture.binary, &expected, |_, _| {
        panic!("same-hash reuse requested a free-space check")
    })
    .unwrap();
    let after = fs::metadata(fixture.controller()).unwrap();
    assert_eq!((identity.dev(), identity.ino()), (after.dev(), after.ino()));
    assert_eq!(fixture.snapshot(), before);
}

#[test]
fn first_controller_low_space_refuses_preparation_without_creating_a_controller() {
    for error in [
        anyhow::Error::from(elastos_common::NotEnoughFreeSpace { needed: 1 }),
        anyhow::Error::from(std::io::Error::from_raw_os_error(libc::ENOSPC)),
        anyhow::Error::from(std::io::Error::from_raw_os_error(libc::EDQUOT)),
    ] {
        let fixture = PrivateFixture::new();
        let _lease = acquire_lease(&fixture.directory).unwrap();
        let _writer = crate::install_transaction::InstallationGuard::acquire(
            fixture.binary.parent().unwrap(),
        )
        .unwrap();
        let before = fixture.snapshot();
        let refusal = prepare_controller(
            &fixture.directory,
            &fixture.binary,
            &digest(b"signed fixture Runtime"),
            |_, _| Err(error),
        )
        .unwrap_err();
        assert!(controller_space_error(&refusal), "{refusal:#}");
        assert_eq!(fixture.snapshot(), before);
        assert!(!fixture.controller().exists());
        assert!(!fixture.directory.join(RECEIPT).exists());
        crate::install_transaction::authorize_host_start_with_generation(
            &fixture.data,
            &fixture.binary,
            None,
            std::process::id(),
        )
        .unwrap();
    }
}

#[test]
fn low_space_cannot_hide_unsafe_controller_state_or_foreign_errors() {
    for state in [
        "symlink",
        "mode",
        "unknown bytes",
        "malformed receipt",
        "unsafe scratch",
        "pending journal",
        "controller FIFO",
        "scratch FIFO",
        "receipt FIFO",
    ] {
        let fixture = PrivateFixture::new();
        let _lease = acquire_lease(&fixture.directory).unwrap();
        let _writer = crate::install_transaction::InstallationGuard::acquire(
            fixture.binary.parent().unwrap(),
        )
        .unwrap();
        match state {
            "symlink" => symlink(&fixture.binary, fixture.controller()).unwrap(),
            "mode" => fixture.file(&fixture.controller(), b"signed fixture Runtime", 0o755),
            "unknown bytes" => {
                fixture.file(&fixture.controller(), b"foreign private controller", 0o700)
            }
            "malformed receipt" => fixture.file(&fixture.directory.join(RECEIPT), b"{}", 0o600),
            "unsafe scratch" => symlink(
                &fixture.binary,
                fixture.controller().with_extension("partial"),
            )
            .unwrap(),
            "pending journal" => fixture.file(
                &fixture
                    .binary
                    .parent()
                    .unwrap()
                    .join(".elastos.update-journal.json"),
                b"{}",
                0o600,
            ),
            "controller FIFO" | "scratch FIFO" | "receipt FIFO" => {
                let (path, mode) = match state {
                    "scratch FIFO" => (fixture.controller().with_extension("partial"), 0o700),
                    "receipt FIFO" => (fixture.directory.join(RECEIPT), 0o600),
                    _ => (fixture.controller(), 0o700),
                };
                let path = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
                assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), mode) }, 0);
            }
            _ => unreachable!(),
        }
        let before = fixture.snapshot();
        assert!(
            prepare_controller(
                &fixture.directory,
                &fixture.binary,
                &digest(b"signed fixture Runtime"),
                |_, _| Err(elastos_common::NotEnoughFreeSpace { needed: 1 }.into())
            )
            .is_err(),
            "{state}"
        );
        assert_eq!(fixture.snapshot(), before, "{state}");
    }
    let fixture = PrivateFixture::new();
    let before = fixture.snapshot();
    assert!(prepare_controller(
        &fixture.directory,
        &fixture.binary,
        &digest(b"signed fixture Runtime"),
        |_, _| Err(std::io::Error::from_raw_os_error(libc::EACCES).into())
    )
    .is_err());
    assert_eq!(fixture.snapshot(), before);
}

#[test]
fn signed_current_controller_repairs_only_an_admitted_prior_receipt() {
    for tamper in [
        "none",
        "signature",
        "launch",
        "binary path",
        "pending journal",
        "current release",
        "current components",
        "controller bytes",
    ] {
        let fixture = PrivateFixture::new();
        fixture.publish_installed_release();
        publish_retained_receipt(&fixture);
        let _lease = acquire_lease(&fixture.directory).unwrap();
        let _writer = crate::install_transaction::InstallationGuard::acquire(
            fixture.binary.parent().unwrap(),
        )
        .unwrap();
        let path = fixture.directory.join(RECEIPT);
        let mut receipt: Receipt = read_private_json(&path).unwrap();
        let mut source = receipt.trusted_source.clone();
        source.installed_version = "0.7.1".into();
        let current_bytes = b"next signed Runtime";
        let expected = digest(current_bytes);
        let components = fs::read(fixture.data.join("components.json")).unwrap();
        let descriptor = |bytes: &[u8]| json!({"cid": raw_cid(bytes), "sha256": digest(bytes), "size": bytes.len()});
        let mut payload = json!({"schema":"elastos.release/v1", "version":"0.7.1", "channel":"stable", "platforms":{}});
        payload["platforms"][crate::update::detect_release_platform()] = json!({
            "binary": descriptor(current_bytes), "components": descriptor(&components)
        });
        let release = signed(payload, "elastos.release.v1");
        let head = signed(
            json!({
                "schema":"elastos.release.head/v1", "version":"0.7.1", "channel":"stable",
                "latest_release_cid":raw_cid(&release), "release_sha256":digest(&release)
            }),
            "elastos.release.head.v1",
        );
        source.head_cid = raw_cid(&head);
        let mut config = source_config(&fixture.binary);
        config.sources[0] = source.clone();
        fs::write(
            fixture.data.join("sources.json"),
            serde_json::to_vec(&config).unwrap(),
        )
        .unwrap();
        fs::write(installation_release_head_path(&fixture.data), head).unwrap();
        fs::write(installation_release_manifest_path(&fixture.data), &release).unwrap();
        fs::write(&fixture.binary, current_bytes).unwrap();
        // Simulate a crash after the new controller rename and before the receipt rename.
        fs::write(fixture.controller(), current_bytes).unwrap();
        assert_eq!(
            admit_installed_release(&release, &source, &fixture.binary).unwrap(),
            expected
        );
        match tamper {
            "signature" => {
                receipt.signed_controller_release = BASE64.encode(b"invalid signed prior release")
            }
            "launch" => receipt.launch.cwd = BASE64.encode(b"changed prior launch"),
            "binary path" => receipt.binary = fixture.data.join("foreign-runtime"),
            "pending journal" => fixture.file(
                &fixture
                    .binary
                    .parent()
                    .unwrap()
                    .join(".elastos.update-journal.json"),
                b"{uncertain pending journal",
                0o600,
            ),
            "current release" => fs::write(
                installation_release_manifest_path(&fixture.data),
                b"changed current signed release",
            )
            .unwrap(),
            "current components" => fs::write(
                fixture.data.join("components.json"),
                b"changed current components",
            )
            .unwrap(),
            "controller bytes" => fs::write(fixture.controller(), b"foreign controller").unwrap(),
            _ => {}
        }
        write_private(&path, &receipt).unwrap();
        let before = fixture.snapshot();
        let host = crate::install_transaction::authorize_host_start_with_generation(
            &fixture.data,
            &fixture.binary,
            None,
            std::process::id(),
        );
        if matches!(
            tamper,
            "pending journal" | "current release" | "current components" | "controller bytes"
        ) {
            assert!(host.is_err(), "current repair admission: {tamper}");
            if tamper == "pending journal" {
                assert!(prepare_controller(
                    &fixture.directory,
                    &fixture.binary,
                    &expected,
                    |_, _| panic!("pending journal requested a controller copy"),
                )
                .is_err());
            }
            assert_eq!(fixture.snapshot(), before, "{tamper}");
            continue;
        }
        let result = prepare_controller(&fixture.directory, &fixture.binary, &expected, |_, _| {
            panic!("current signed bytes need no copy")
        });
        if tamper == "none" {
            host.unwrap();
            result.unwrap();
            assert_eq!(fixture.snapshot(), before);
            receipt.controller_sha256 = expected;
            receipt.signed_controller_release = BASE64.encode(release);
            receipt.trusted_source = source;
            write_private(&path, &receipt).unwrap();
            validate_retained_receipt(&read_private_json::<Receipt>(&path).unwrap()).unwrap();
        } else {
            assert!(host.is_err(), "host admission: {tamper}");
            assert!(result.is_err(), "{tamper}");
            assert_eq!(fixture.snapshot(), before, "{tamper}");
        }
    }
}

#[test]
fn private_controller_records_are_bounded_single_link_and_owner_only() {
    let fixture = PrivateFixture::new();
    let record = fixture.directory.join(REQUEST);
    write_private(&record, &json!({"request":"first"})).unwrap();
    assert_eq!(
        read_private_json::<Value>(&record).unwrap(),
        json!({"request":"first"})
    );
    write_private(&record, &json!({"request":"next"})).unwrap();
    assert_eq!(
        read_private_json::<Value>(&record).unwrap(),
        json!({"request":"next"})
    );
    assert_eq!(fs::metadata(&record).unwrap().mode() & 0o777, 0o600);
    for mode in [0o640, 0o660, 0o4600] {
        fs::set_permissions(&record, fs::Permissions::from_mode(mode)).unwrap();
        let before = fs::read(&record).unwrap();
        assert!(read_private_json::<Value>(&record).is_err());
        assert!(write_private(&record, &json!({"request":"foreign overwrite"})).is_err());
        assert_eq!(fs::read(&record).unwrap(), before);
    }
    fs::set_permissions(&record, fs::Permissions::from_mode(0o600)).unwrap();
    let link = fixture.directory.join("linked-record");
    fs::hard_link(&record, &link).unwrap();
    let before = fs::read(&record).unwrap();
    assert!(read_private_json::<Value>(&record).is_err());
    assert!(write_private(&record, &json!({"request":"foreign overwrite"})).is_err());
    assert_eq!(fs::read(&link).unwrap(), before);
    fs::remove_file(&link).unwrap();
    let symlink_path = fixture.directory.join("symlink-record");
    symlink(&record, &symlink_path).unwrap();
    assert!(read_private_json::<Value>(&symlink_path).is_err());
    assert!(write_private(&symlink_path, &json!({"request":"foreign overwrite"})).is_err());
    assert_eq!(fs::read(&record).unwrap(), before);
    let large = vec![b'x'; MAX_PRIVATE_JSON as usize + 1];
    assert!(write_new_private(&fixture.directory.join("oversized"), &large, 0o600).is_err());
    assert!(!fixture.directory.join("oversized").exists());
    fs::write(&record, large).unwrap();
    assert!(read_private_json::<Value>(&record).is_err());
}

#[test]
fn controller_lease_excludes_a_second_owner_and_keeps_the_same_lock_inode() {
    let fixture = PrivateFixture::new();
    let lease = acquire_lease(&fixture.directory).unwrap();
    let path = fixture.directory.join("controller.lock");
    let identity = fs::metadata(&path).unwrap().ino();
    assert!(acquire_lease(&fixture.directory).is_err());
    drop(lease);
    let _lease = acquire_lease(&fixture.directory).unwrap();
    assert_eq!(fs::metadata(path).unwrap().ino(), identity);
}

#[test]
fn ended_controller_lease_is_free_while_a_command_spawned_under_it_runs() {
    let fixture = PrivateFixture::new();
    let lease = acquire_lease(&fixture.directory).unwrap();
    let _command = SpawnedWhileOpen::new(&fixture.directory.join("controller.lock"));
    drop(lease);
    acquire_lease(&fixture.directory)
        .expect("the next controller must not wait for a command spawned under the last");
}

#[test]
fn consumed_request_completion_preserves_a_different_request_identity() {
    let fixture = PrivateFixture::new();
    let (_, choice, _) = choice_fixture();
    let launch = LaunchPlan {
        args: vec![BASE64.encode(b"home"), BASE64.encode(b"--browser")],
        environment: Vec::new(),
        cwd: BASE64.encode(fixture.data.as_os_str().as_bytes()),
    };
    let receipt = Receipt {
        schema: "elastos.update-controller/v1".into(),
        data_dir: fixture.data.clone(),
        binary: fixture.binary.clone(),
        controller: fixture.controller(),
        controller_sha256: digest(b"signed fixture Runtime"),
        signed_controller_release: BASE64
            .encode(signed_release(&digest(b"signed fixture Runtime"))),
        trusted_source: test_source(),
        launch_sha256: launch.sha256().unwrap(),
        launch,
    };
    let mut controller = Controller {
        receipt,
        directory: fixture.directory.clone(),
        child: None,
        carrier: None,
        carrier_close: None,
        download_meter: Default::default(),
        test_readiness: None,
        request: Some(choice.clone()),
        previous_binary_sha256: String::new(),
        previous_version: String::new(),
        generation: String::new(),
        host_ready: false,
    };
    let path = fixture.directory.join(ACTIVE_REQUEST);
    let mut different = choice.clone();
    different.id = "d".repeat(32);
    write_private(&path, &different).unwrap();
    let before = fs::read(&path).unwrap();
    assert!(controller.finish_request().is_err());
    assert_eq!(fs::read(&path).unwrap(), before);
    write_private(&path, &choice).unwrap();
    controller.finish_request().unwrap();
    assert!(!path.exists());
    controller.finish_request().unwrap();
}

#[test]
fn prepared_update_hands_off_only_with_a_consumed_request() {
    let fixture = PrivateFixture::new();
    publish_retained_receipt(&fixture);
    drop(prepare_host_fence_release(&fixture, &fixture.binary, false));
    let handoff = || restart_recovery_handoff(&fixture.data, &fixture.binary);
    assert!(handoff().unwrap().is_none());
    let hint =
        crate::install_transaction::refuse_pending_home_start(&fixture.data, &fixture.binary)
            .unwrap_err();
    assert!(hint.to_string().contains("elastos update"));
    assert!(hint.to_string().contains("elastos home --browser"));
    write_private(&fixture.directory.join(ACTIVE_REQUEST), &choice_fixture().1).unwrap();
    assert!(handoff().unwrap().is_some());
}

#[tokio::test]
async fn pre_restart_reconciliation_retires_only_consumed_request_after_both_locks_are_available() {
    use crate::install_transaction::ReleaseFile;
    let fixture = PrivateFixture::new();
    publish_retained_receipt(&fixture);
    let old_sources = serde_json::to_vec(&source_config(&fixture.binary)).unwrap();
    let metadata = [
        (
            ReleaseFile::Components,
            fixture.data.join("components.json"),
            b"old components".as_slice(),
        ),
        (
            ReleaseFile::Sources,
            crate::sources::trusted_sources_path(&fixture.data),
            old_sources.as_slice(),
        ),
        (
            ReleaseFile::ReleaseHead,
            elastos_common::localhost::installation_release_head_path(&fixture.data),
            b"old head".as_slice(),
        ),
        (
            ReleaseFile::ReleaseManifest,
            installation_release_manifest_path(&fixture.data),
            b"old release".as_slice(),
        ),
    ];
    for (_, path, bytes) in &metadata {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        if matches!(
            path.file_name().and_then(|name| name.to_str()),
            Some("release-head.json" | "release.json")
        ) {
            fs::set_permissions(path.parent().unwrap(), fs::Permissions::from_mode(0o700)).unwrap();
        }
        fixture.file(path, bytes, 0o600);
    }
    let candidate = [
        (ReleaseFile::RuntimeBinary, b"candidate Runtime".as_slice()),
        (ReleaseFile::Components, b"candidate components".as_slice()),
        (ReleaseFile::Sources, b"candidate sources".as_slice()),
        (ReleaseFile::ReleaseHead, b"candidate head".as_slice()),
        (
            ReleaseFile::ReleaseManifest,
            b"candidate release".as_slice(),
        ),
    ];
    let transaction = InstallTransaction::acquire(&fixture.data, &fixture.binary).unwrap();
    transaction.prepare(&candidate).unwrap();
    drop(transaction);
    fixture.file(
        &fixture.data.join("new-owner-data"),
        b"owner data after staging",
        0o600,
    );
    let (_, choice, _) = choice_fixture();
    let active_path = fixture.directory.join(ACTIVE_REQUEST);
    write_private(&active_path, &choice).unwrap();
    let mut next = choice.clone();
    next.id = "d".repeat(32);
    let queued_path = fixture.directory.join(REQUEST);
    write_private(&queued_path, &next).unwrap();
    let queued_bytes = fs::read(&queued_path).unwrap();
    let mut controller = Controller {
        receipt: read_private_json(&fixture.directory.join(RECEIPT)).unwrap(),
        directory: fixture.directory.clone(),
        child: None,
        carrier: None,
        carrier_close: None,
        download_meter: Default::default(),
        test_readiness: None,
        request: None,
        previous_binary_sha256: String::new(),
        previous_version: String::new(),
        generation: String::new(),
        host_ready: false,
    };
    let host =
        crate::host_lock::acquire_host_process_lock(&fixture.data, "update-recovery", "offline")
            .unwrap();
    let before = fixture.snapshot();
    assert!(controller.reconcile_pending().await.is_err());
    assert_eq!(fixture.snapshot(), before);
    assert!(active_path.is_file());
    drop(host);
    controller.reconcile_pending().await.unwrap();
    assert!(!active_path.exists());
    assert_eq!(fs::read(&queued_path).unwrap(), queued_bytes);
    assert_eq!(
        fs::read(&fixture.binary).unwrap(),
        b"signed fixture Runtime"
    );
    for (_, path, bytes) in &metadata {
        assert_eq!(fs::read(path).unwrap(), *bytes);
    }
    assert_eq!(
        fs::read(fixture.data.join("new-owner-data")).unwrap(),
        b"owner data after staging"
    );
    assert!(!InstallTransaction::has_pending_recovery(&fixture.binary));
    assert!(controller.child.is_none());
}

#[test]
fn installed_home_digest_selects_the_document_served_for_data_and_wasm_capsules() {
    for capsule_type in ["data", "wasm"] {
        let fixture = PrivateFixture::new();
        let capsule = fixture.data.join("capsules/home");
        fs::create_dir_all(capsule.join("browser")).unwrap();
        fs::create_dir_all(capsule.join("web")).unwrap();
        let entrypoint = if capsule_type == "data" {
            "web/home.html"
        } else {
            "home.wasm"
        };
        let manifest = json!({
            "schema":"elastos.capsule/v1", "name":"home", "version":"0.1.0",
            "description":"Restart document fixture", "author":"fixture",
            "role":"app", "type":capsule_type, "entrypoint":entrypoint
        });
        fixture.file(
            &capsule.join("capsule.json"),
            &serde_json::to_vec(&manifest).unwrap(),
            0o600,
        );
        fixture.file(
            &capsule.join("home.wasm"),
            b"wasm is not the Home document",
            0o600,
        );
        fixture.file(
            &capsule.join("browser/index.html"),
            b"wasm browser document",
            0o600,
        );
        fixture.file(
            &capsule.join("web/home.html"),
            b"declared data document",
            0o600,
        );
        fixture.file(
            &fixture.data.join("components.json"),
            &serde_json::to_vec(&json!({
                "external":{"home":{"install_path":"capsules/home","platforms":{}}},
                "capsules":{}, "profiles":{}
            }))
            .unwrap(),
            0o600,
        );
        let (relative, bytes) = if capsule_type == "data" {
            ("web/home.html", b"declared data document".as_slice())
        } else {
            ("browser/index.html", b"wasm browser document".as_slice())
        };
        let document = fs::canonicalize(capsule.join(relative)).unwrap();
        assert_eq!(
            crate::api::browser_capsules::installed_home_document(&fixture.data),
            Some(document.clone())
        );
        assert_eq!(home_digest(&fixture.data).unwrap(), digest(bytes));
        for foreign in [
            fixture.data.join("foreign-home.html"),
            fixture.data.join("capsules/sibling/index.html"),
        ] {
            fs::create_dir_all(foreign.parent().unwrap()).unwrap();
            fixture.file(&foreign, b"foreign Home document", 0o600);
            fs::remove_file(&document).unwrap();
            symlink(&foreign, &document).unwrap();
            let before = fixture.snapshot();
            assert!(crate::api::browser_capsules::installed_home_document(&fixture.data).is_none());
            assert!(home_digest(&fixture.data).is_err());
            assert_eq!(fixture.snapshot(), before);
        }
    }
}

#[tokio::test]
async fn cancelled_carrier_close_await_keeps_the_same_task_until_cleanup_completes() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::Notify;
    let fixture = PrivateFixture::new();
    publish_retained_receipt(&fixture);
    let executions = Arc::new(AtomicUsize::new(0));
    let completions = Arc::new(AtomicUsize::new(0));
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let task = {
        let executions = executions.clone();
        let completions = completions.clone();
        let entered = entered.clone();
        let release = release.clone();
        tokio::spawn(async move {
            executions.fetch_add(1, Ordering::SeqCst);
            entered.notify_one();
            release.notified().await;
            completions.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
    };
    let task_id = task.id();
    let mut controller = Controller {
        receipt: read_private_json(&fixture.directory.join(RECEIPT)).unwrap(),
        directory: fixture.directory.clone(),
        child: None,
        carrier: None,
        carrier_close: Some(task),
        download_meter: Default::default(),
        test_readiness: None,
        request: None,
        previous_binary_sha256: String::new(),
        previous_version: String::new(),
        generation: String::new(),
        host_ready: false,
    };
    {
        let close = controller.close_carrier();
        tokio::pin!(close);
        tokio::select! {
            biased;
            result = &mut close => panic!("cleanup completed before release: {result:?}"),
            _ = entered.notified() => {},
        }
        // Dropping this await keeps the task in the controller for final cleanup.
    }
    assert_eq!(controller.carrier_close.as_ref().unwrap().id(), task_id);
    assert_eq!(executions.load(Ordering::SeqCst), 1);
    assert_eq!(completions.load(Ordering::SeqCst), 0);
    release.notify_one();
    controller.close_carrier().await.unwrap();
    assert!(controller.carrier_close.is_none());
    controller.close_carrier().await.unwrap();
    assert_eq!(executions.load(Ordering::SeqCst), 1);
    assert_eq!(completions.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn shutdown_joins_cancelled_apply_carrier_close_within_original_deadline() {
    let fixture = PrivateFixture::new();
    let mut controller = download_progress_controller(&fixture);
    let (started, starting) = tokio::sync::oneshot::channel();
    let (dropped, mut stopped) = tokio::sync::oneshot::channel::<()>();
    let (release_close, wait_close) = tokio::sync::oneshot::channel::<()>();
    controller.carrier_close = Some(tokio::spawn(crate::carrier::update_check_close_fixture(
        async move {
            let _lifetime = dropped;
            let _ = started.send(());
            let _ = wait_close.await;
        },
    )));
    let task_id = controller.carrier_close.as_ref().unwrap().id();
    {
        let close = controller.close_carrier();
        tokio::pin!(close);
        tokio::select! {
            biased;
            result = &mut close => panic!("cleanup completed before deadline: {result:?}"),
            _ = starting => {},
        }
        tokio::time::advance(Duration::from_secs(2)).await;
        // A controller signal drops apply's waiter, while its drain keeps running.
    }
    assert_eq!(controller.carrier_close.as_ref().unwrap().id(), task_id);
    tokio::time::advance(Duration::from_secs(3)).await;
    let error = tokio::time::timeout(Duration::from_millis(1), controller.close_carrier())
        .await
        .expect("shutdown must retain the original cleanup deadline")
        .unwrap_err();
    assert_eq!(
        classify_apply_failure(&error),
        ApplyFailure::SourceUnavailable
    );
    assert!(
        matches!(
            stopped.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        ),
        "timed-out close must stay running instead of aborting iroh endpoint shutdown"
    );
    assert!(controller.carrier_close.is_none());
    controller.close_carrier().await.unwrap();
    let _ = release_close.send(());
    assert!(
        tokio::time::timeout(Duration::from_secs(1), stopped)
            .await
            .unwrap()
            .is_err(),
        "retained close task must finish and release its endpoint handle once unblocked"
    );
}

#[test]
fn interrupted_controller_copy_retries_only_private_owned_scratch() {
    for complete_scratch in [false, true] {
        let fixture = PrivateFixture::new();
        let controller = fixture.controller();
        let partial = controller.with_extension("partial");
        fixture.file(&controller, b"previous verified controller", 0o700);
        fixture.file(
            &partial,
            if complete_scratch {
                b"signed fixture Runtime"
            } else {
                b"interrupted"
            },
            0o700,
        );
        copy_controller(
            &fixture.binary,
            &controller,
            &digest(b"signed fixture Runtime"),
        )
        .unwrap();
        assert_eq!(fs::read(&controller).unwrap(), b"signed fixture Runtime");
        assert_eq!(fs::metadata(&controller).unwrap().mode() & 0o777, 0o700);
        assert!(!partial.exists());
    }
    for tamper in ["unsafe mode", "hard link", "symlink"] {
        let fixture = PrivateFixture::new();
        let controller = fixture.controller();
        let partial = controller.with_extension("partial");
        let other = fixture.directory.join("foreign-copy");
        fixture.file(&controller, b"previous verified controller", 0o700);
        fixture.file(&other, b"foreign scratch", 0o700);
        match tamper {
            "unsafe mode" => fixture.file(&partial, b"foreign scratch", 0o600),
            "hard link" => fs::hard_link(&other, &partial).unwrap(),
            "symlink" => symlink(&other, &partial).unwrap(),
            _ => unreachable!(),
        }
        assert!(
            copy_controller(
                &fixture.binary,
                &controller,
                &digest(b"signed fixture Runtime")
            )
            .is_err(),
            "{tamper}"
        );
        assert_eq!(
            fs::read(&controller).unwrap(),
            b"previous verified controller"
        );
        assert_eq!(fs::read(&partial).unwrap(), b"foreign scratch");
        assert_eq!(fs::read(&other).unwrap(), b"foreign scratch");
    }
}

#[test]
fn controller_copy_refusals_preserve_the_previous_controller_and_foreign_target() {
    let fixture = PrivateFixture::new();
    let controller = fixture.controller();
    fixture.file(&controller, b"previous verified controller", 0o700);
    assert!(copy_controller(&fixture.binary, &controller, &digest(b"different release")).is_err());
    assert_eq!(
        fs::read(&controller).unwrap(),
        b"previous verified controller"
    );
    assert!(!controller.with_extension("partial").exists());
    fs::remove_file(&controller).unwrap();
    for existing_target in [true, false] {
        let other = fixture.directory.join(if existing_target {
            "existing-target"
        } else {
            "missing-target"
        });
        if existing_target {
            fixture.file(&other, b"foreign controller target", 0o700);
        }
        symlink(&other, &controller).unwrap();
        assert!(copy_controller(
            &fixture.binary,
            &controller,
            &digest(b"signed fixture Runtime")
        )
        .is_err());
        assert_eq!(fs::read_link(&controller).unwrap(), other);
        if existing_target {
            assert_eq!(fs::read(&other).unwrap(), b"foreign controller target");
        }
        assert!(!controller.with_extension("partial").exists());
        fs::remove_file(&controller).unwrap();
    }
}

#[test]
fn start_log_checks_private_ownership_and_keeps_earlier_starts() {
    for tamper in ["unsafe mode", "hard link", "symlink"] {
        let fixture = PrivateFixture::new();
        let log = fixture.directory.join(RUNTIME_LOG);
        let other = fixture.directory.join("foreign-log");
        fixture.file(&other, b"foreign retained log", 0o600);
        match tamper {
            "unsafe mode" => fixture.file(&log, b"foreign retained log", 0o640),
            "hard link" => fs::hard_link(&other, &log).unwrap(),
            "symlink" => symlink(&other, &log).unwrap(),
            _ => unreachable!(),
        }
        assert!(
            open_start_log(&fixture.directory, "Home 0.7.0 start", "a").is_err(),
            "{tamper}"
        );
        assert_eq!(fs::read(&log).unwrap(), b"foreign retained log", "{tamper}");
        assert_eq!(
            fs::read(&other).unwrap(),
            b"foreign retained log",
            "{tamper}"
        );
    }
    let fixture = PrivateFixture::new();
    let log = fixture.directory.join(RUNTIME_LOG);
    fixture.file(&log, b"failed update start evidence\n", 0o600);
    let mut file = open_start_log(
        &fixture.directory,
        "Home 0.7.0 rollback start",
        &"b".repeat(32),
    )
    .unwrap();
    file.write_all(b"rollback output\n").unwrap();
    drop(file);
    let text = fs::read_to_string(&log).unwrap();
    assert!(
        text.starts_with(&format!(
            "failed update start evidence\n\n=== Home 0.7.0 rollback start; generation {}; unix time ",
            "b".repeat(32)
        )),
        "{text}"
    );
    assert!(text.ends_with(" ===\nrollback output\n"), "{text}");
    // Past its bound the log moves aside once, keeping the latest earlier starts.
    File::options()
        .write(true)
        .open(&log)
        .unwrap()
        .set_len(MAX_RUNTIME_LOG + 1)
        .unwrap();
    drop(open_start_log(&fixture.directory, "Home 0.7.0 start", &"c".repeat(32)).unwrap());
    let previous = fixture.directory.join(PREVIOUS_RUNTIME_LOG);
    assert_eq!(fs::metadata(&previous).unwrap().len(), MAX_RUNTIME_LOG + 1);
    assert!(fs::read(&previous)
        .unwrap()
        .starts_with(b"failed update start evidence\n"));
    assert!(fs::read_to_string(&log)
        .unwrap()
        .starts_with("\n=== Home 0.7.0 start; generation "));
}

#[tokio::test]
async fn readiness_http_response_refuses_status_and_size_before_use() {
    use axum::{body::Body, http::StatusCode, routing::get, Router};
    for (status, size, limit, accepted) in [
        (StatusCode::OK, 64, 64, true),
        (StatusCode::OK, 65, 64, false),
        (StatusCode::FORBIDDEN, 64, 64, false),
        (StatusCode::TEMPORARY_REDIRECT, 0, 64, false),
    ] {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let router = Router::new().route(
            "/",
            get(move || async move { (status, Body::from(vec![b'x'; size])) }),
        );
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            axum::serve(listener, router)
                .with_graceful_shutdown(async {
                    let _ = stopped.await;
                })
                .await
                .unwrap();
        });
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(1))
            .build()
            .unwrap();
        let response = client
            .get(format!("http://{address}/"))
            .send()
            .await
            .unwrap();
        let result = response_bytes(response, limit).await;
        let _ = shutdown.send(());
        task.await.unwrap();
        assert_eq!(result.is_ok(), accepted, "status={status} size={size}");
        if accepted {
            assert_eq!(result.unwrap(), vec![b'x'; size]);
        }
    }
}

fn owner_queue_fixture() -> (PrivateFixture, UpdateRequest) {
    let fixture = PrivateFixture::new();
    publish_retained_receipt(&fixture);
    crate::sources::save_trusted_sources(&fixture.data, &source_config(&fixture.binary)).unwrap();
    let (_, request, _) = choice_fixture();
    publish_owner_queue_status(&fixture, &request, "ready", None);
    assert!(!has_queued_update(&fixture.data).unwrap());
    reserve_owner_update(
        &fixture.data,
        &request,
        "passkey:step-up:fixture",
        &owner_effect_sha(),
        false,
    )
    .unwrap();
    (fixture, request)
}

fn publish_owner_queue_status(
    fixture: &PrivateFixture,
    request: &UpdateRequest,
    phase: &str,
    completed_version: Option<&str>,
) {
    write_private(
        &fixture.directory.join(STATUS),
        &UpdateStatus {
            id: (phase != "ready").then(|| request.id.clone()),
            phase: phase.into(),
            current_version: completed_version.unwrap_or(&request.current_version).into(),
            new_version: (phase != "ready").then(|| request.new_version.clone()),
            message: "isolated owner queue fixture".into(),
            controller_pid: std::process::id(),
            controller_start: process_start(std::process::id()).unwrap(),
            host_pid: Some(std::process::id()),
            generation: "d".repeat(32),
            completed_bytes: 0,
            total_bytes: None,
        },
    )
    .unwrap();
}

/// The pages that are open hear why Home goes: only the controller's own
/// "restarting" counts as an update, and only while that controller runs.
#[test]
fn home_names_an_update_only_while_its_controller_restarts_it() {
    let (fixture, request) = owner_queue_fixture();
    for (phase, reason) in [
        ("ready", "stop"),
        ("downloading", "stop"),
        ("restarting", "update"),
        ("failed", "stop"),
    ] {
        publish_owner_queue_status(&fixture, &request, phase, None);
        assert_eq!(why_home_leaves(&fixture.data), reason, "{phase}");
    }
    publish_owner_queue_status(&fixture, &request, "restarting", None);
    let path = fixture.directory.join(STATUS);
    let mut status: UpdateStatus = read_private_json(&path).unwrap();
    status.controller_start = "another start".into();
    write_private(&path, &status).unwrap();
    assert_eq!(why_home_leaves(&fixture.data), "stop");
    fs::remove_file(&path).unwrap();
    assert_eq!(why_home_leaves(&fixture.data), "stop");
}

/// Power goes at every step while the approved update is queued. The next look
/// finds the whole request or none, and the same approval can queue it again.
#[test]
fn a_stop_while_an_update_is_queued_leaves_a_whole_request_or_none() {
    use elastos_common::durable_file::stop_after;
    for steps in 0.. {
        assert!(steps < 20, "the request has no place to stop it");
        let (fixture, request) = owner_queue_fixture();
        let path = fixture.directory.join(REQUEST);
        let done = stop_after(steps, || queue_update(&fixture.data, request.clone()));
        if path.exists() {
            assert_eq!(take_whole_request(&path).unwrap().unwrap(), request);
        }
        queue_update(&fixture.data, request.clone()).unwrap();
        assert_eq!(take_whole_request(&path).unwrap().unwrap(), request);
        if let Some(done) = done {
            done.unwrap();
            assert!(steps >= 4);
            break;
        }
    }
}

/// What an older version could leave after a power cut. The controller drops it
/// before it starts Home, so the same approval works at once. Before, Home
/// stopped at this start and at every later one.
#[tokio::test]
async fn a_cut_request_of_an_older_version_does_not_stop_home() {
    let (fixture, request) = owner_queue_fixture();
    let whole = serde_json::to_vec(&request).unwrap();
    let path = fixture.directory.join(REQUEST);
    let zeros = vec![0; whole.len()];
    for part in [&b""[..], &whole[..1], &whole[..whole.len() - 1], &zeros] {
        write_new_private(&path, part, 0o600).unwrap();
        let mut controller = idle_controller(&fixture);
        controller.reconcile_pending().await.unwrap();
        assert!(!path.exists() && controller.request.is_none(), "{part:?}");
        queue_update(&fixture.data, request.clone()).unwrap();
        let mut controller = idle_controller(&fixture);
        controller.reconcile_pending().await.unwrap();
        assert_eq!(read_private_json::<UpdateRequest>(&path).unwrap(), request);
        fs::remove_file(&path).unwrap();
    }
    // A whole file with other content is not a cut one.
    write_new_private(&path, b"{}", 0o600).unwrap();
    let mut controller = idle_controller(&fixture);
    assert!(controller.reconcile_pending().await.is_err());
    assert!(path.exists());
}

fn owner_effect_sha() -> String {
    digest(b"isolated exact owner approval intent")
}

#[test]
fn owner_update_queue_records_one_private_effect_and_retries_exactly() {
    let (fixture, request) = owner_queue_fixture();
    queue_owner_update(
        &fixture.data,
        request.clone(),
        "passkey:step-up:fixture",
        &owner_effect_sha(),
    )
    .unwrap();
    assert!(has_queued_update(&fixture.data).unwrap());
    let queued: UpdateRequest = read_private_json(&fixture.directory.join(REQUEST)).unwrap();
    assert_eq!(queued, request);
    let receipt_path = fixture.directory.join("owner-action.json");
    let receipt: OwnerActionReceipt = read_private_json(&receipt_path).unwrap();
    assert!(receipt.queued);
    assert_eq!(receipt.request, request);
    assert_eq!(receipt.effect_id, "passkey:step-up:fixture");
    assert_eq!(receipt.request_sha256, owner_effect_sha());
    assert_eq!(fs::metadata(receipt_path).unwrap().mode() & 0o7777, 0o600);
    assert_eq!(
        fs::metadata(fixture.directory.join(REQUEST))
            .unwrap()
            .mode()
            & 0o7777,
        0o600
    );
    let queued_snapshot = fixture.snapshot();
    for recovered in [false, true] {
        reserve_owner_update(
            &fixture.data,
            &request,
            "passkey:step-up:fixture",
            &owner_effect_sha(),
            recovered,
        )
        .unwrap();
        queue_owner_update(
            &fixture.data,
            request.clone(),
            "passkey:step-up:fixture",
            &owner_effect_sha(),
        )
        .unwrap();
        assert_eq!(fixture.snapshot(), queued_snapshot);
    }
}

/// A wrapped key beside the owner's sign-in records: this Home has a passphrase.
#[cfg(unix)]
fn set_fixture_passphrase(fixture: &PrivateFixture) {
    let auth = fixture.data.join("ElastOS/System/Auth");
    fs::create_dir_all(&auth).unwrap();
    fs::write(auth.join("recovery-archive.key.enc"), b"{}").unwrap();
}

/// The updater beside this Home says that it is `version`.
#[cfg(unix)]
fn set_fixture_updater(fixture: &PrivateFixture, version: &str) {
    let path = fixture.directory.join(RECEIPT);
    let mut receipt: Receipt = read_private_json(&path).unwrap();
    receipt.trusted_source.installed_version = version.into();
    receipt.signed_controller_release = BASE64.encode(signed_release_for_version(
        &receipt.controller_sha256,
        version,
    ));
    write_private(&path, &receipt).unwrap();
}

/// A Home whose updater says that it is `version`, for the tests of the route.
#[cfg(unix)]
pub(crate) fn home_with_updater(version: &str) -> PrivateFixture {
    let fixture = PrivateFixture::new();
    publish_retained_receipt(&fixture);
    set_fixture_updater(&fixture, version);
    fixture
}

/// The owner of a Home with a passphrase reads how to go on.
#[cfg(unix)]
#[test]
fn an_updater_from_before_gets_no_update_of_a_home_with_a_passphrase() {
    #[derive(Debug, PartialEq)]
    enum Installed {
        TheSame,
        Another,
        Unreadable,
    }
    for (passphrase, started_with, installed, queued) in [
        (true, "2.0.2", Installed::Another, false),
        (true, "2.1.0-rc.4", Installed::Another, false),
        (true, "2.0.1", Installed::Unreadable, false),
        (true, "2.0.2", Installed::TheSame, true),
        (true, "3.0.0", Installed::Another, true),
        (true, "3.0.0-rc.1", Installed::Another, true),
        (false, "2.0.2", Installed::Another, true),
    ] {
        let case = format!("{passphrase} {started_with} {installed:?}");
        let (fixture, request) = owner_queue_fixture();
        set_fixture_updater(&fixture, started_with);
        if installed == Installed::Another {
            fs::write(&fixture.binary, b"the Runtime after the update").unwrap();
        }
        if installed != Installed::Unreadable {
            fixture.publish_installed_release();
        }
        if passphrase {
            set_fixture_passphrase(&fixture);
        }
        let given = queue_owner_update(
            &fixture.data,
            request,
            "passkey:step-up:fixture",
            &owner_effect_sha(),
        );
        assert_eq!(given.is_ok(), queued, "{case}: {given:?}");
        assert_eq!(has_queued_update(&fixture.data).unwrap(), queued, "{case}");
        if let Err(error) = given {
            assert!(error.is::<UpdaterFromBefore>(), "{case}: {error:#}");
            assert!(error
                .to_string()
                .ends_with("Stop Home and start it again, then select Update."));
        }
    }
}

/// An updater that does not say what it is counts as one from before.
#[cfg(unix)]
#[test]
fn an_unknown_updater_gets_no_update_of_a_home_with_a_passphrase() {
    let (fixture, _) = owner_queue_fixture();
    set_fixture_passphrase(&fixture);
    let path = fixture.directory.join(RECEIPT);
    let refused = |case: &str| {
        let error = require_updater_for_passphrase(&fixture.data).unwrap_err();
        assert!(error.is::<UpdaterFromBefore>(), "{case}: {error:#}");
    };
    set_fixture_updater(&fixture, "3.0.0");
    require_updater_for_passphrase(&fixture.data).unwrap();
    let mut receipt: Receipt = read_private_json(&path).unwrap();
    receipt.data_dir = fixture.data.join("another-home");
    write_private(&path, &receipt).unwrap();
    refused("the record of another Home");
    fs::write(&path, b"{no receipt").unwrap();
    refused("an unreadable record");
}

/// The other order: from queueing until the update has ended no key moves, and
/// while keys move no update is queued.
#[cfg(unix)]
#[test]
fn a_queued_update_keeps_the_key_files_in_place() {
    let (fixture, request) = owner_queue_fixture();
    let accepted = || accepted_installation(&fixture.data);
    let refused = || accepted().err().map(|error| error.to_string());
    let moving = accepted().unwrap().expect("a release is installed");
    let given = || {
        queue_owner_update(
            &fixture.data,
            request.clone(),
            "passkey:step-up:fixture",
            &owner_effect_sha(),
        )
    };
    assert!(given().unwrap_err().is::<UpdateInProgress>());
    drop(moving);
    given().unwrap();
    assert_eq!(refused().as_deref(), Some(UPDATE_UNFINISHED), "queued");
    fs::rename(
        fixture.directory.join(REQUEST),
        fixture.directory.join(ACTIVE_REQUEST),
    )
    .unwrap();
    assert_eq!(refused().as_deref(), Some(UPDATE_UNFINISHED), "running");
    fs::remove_file(fixture.directory.join(ACTIVE_REQUEST)).unwrap();
    assert_eq!(refused(), None, "ended");
    let (_, owner) = owner_action_guard(&fixture.data).unwrap();
    assert_eq!(refused().as_deref(), Some(UPDATE_UNFINISHED), "approving");
    drop(owner);
    fs::set_permissions(&fixture.directory, fs::Permissions::from_mode(0o770)).unwrap();
    assert_eq!(refused().as_deref(), Some(UPDATE_UNCHECKED), "unchecked");
    fs::set_permissions(&fixture.directory, fs::Permissions::from_mode(0o700)).unwrap();
}

/// Another program fills the disk during an update. Home goes on, and its page
/// gets the result as soon as there is room for it.
#[tokio::test]
async fn a_full_disk_during_an_update_leaves_home_running() {
    let fixture = PrivateFixture::new();
    fixture.publish_installed_release();
    publish_retained_receipt(&fixture);
    let (_, request, _) = choice_fixture();
    let mut command = tokio::process::Command::new("/bin/sh");
    command.args(["-c", "exec sleep 60"]);
    let mut controller = idle_controller(&fixture);
    controller.child = Some(child::OwnedChild::spawn(&mut command).unwrap());
    controller.generation = "b".repeat(32);
    controller.host_ready = true;
    let state = || status(&fixture.data).unwrap().unwrap();

    // Before the update starts: its first status, then its result.
    controller.publish("ready", "Home is ready.").unwrap();
    write_private(&fixture.directory.join(REQUEST), &request).unwrap();
    FULL_DISK.set(2);
    assert!(controller.process_request().await.unwrap());
    assert_eq!((FULL_DISK.get(), state().phase.as_str()), (0, "restored"));
    assert!(controller.home_runs());
    assert!(!has_queued_update(&fixture.data).unwrap());

    // While it downloads.
    let active = fixture.directory.join(ACTIVE_REQUEST);
    write_private(&active, &request).unwrap();
    let downloading = crate::update::DOWNLOAD_MESSAGE;
    controller.publish("downloading", downloading).unwrap();
    FULL_DISK.set(1);
    let full = Err(storage_full_error().into());
    assert!(controller.settle_apply(full).await.unwrap());
    assert_eq!((FULL_DISK.get(), state().phase.as_str()), (0, "failed"));
    assert_eq!(state().message, ApplyFailure::NotEnoughSpace.message());
    assert!(controller.home_runs());
    assert!(!has_queued_update(&fixture.data).unwrap());

    // A status file that cannot be trusted still ends the controller.
    let path = fixture.directory.join(STATUS);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    let full = Err(storage_full_error().into());
    assert!(controller.settle_apply(full).await.is_err());
    controller.stop_child().await.unwrap();
}

/// The page shows a plain sentence, so the reason must be in the log.
#[test]
fn a_failed_update_leaves_its_reason_in_the_log() {
    let failing = "missing_v2_records_are_refused_by_controller_with_version_unchanged";
    let run = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "--nocapture"])
        .arg(format!("update_controller::tests::{failing}"))
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&run.stderr);
    assert!(run.status.success(), "{log}");
    let line = format!(
        "The update did not finish: {}",
        crate::capsule_record::UpdateRequired
    );
    assert!(log.contains(&line), "{log}");
}

#[test]
fn owner_update_recovery_requires_its_retained_effect_receipt() {
    let (fixture, request) = owner_queue_fixture();
    fs::remove_file(fixture.directory.join("owner-action.json")).unwrap();
    assert!(queue_owner_update(
        &fixture.data,
        request,
        "passkey:step-up:missing",
        &owner_effect_sha()
    )
    .is_err());
    for name in [REQUEST, ACTIVE_REQUEST, "owner-action.json"] {
        assert!(
            !fixture.directory.join(name).exists(),
            "recovery wrote {name}"
        );
    }
    assert!(!has_queued_update(&fixture.data).unwrap());
}

#[test]
fn owner_update_replay_binds_effect_hash_and_every_request_field() {
    let (fixture, request) = owner_queue_fixture();
    queue_owner_update(
        &fixture.data,
        request.clone(),
        "passkey:step-up:fixture",
        &owner_effect_sha(),
    )
    .unwrap();
    let before = fixture.snapshot();
    for field in [
        "id",
        "source_name",
        "channel",
        "publisher_did",
        "current_version",
        "new_version",
        "head_cid",
        "release_cid",
    ] {
        let mut changed = serde_json::to_value(&request).unwrap();
        changed[field] = json!("different approved intent");
        let changed = serde_json::from_value(changed).unwrap();
        assert!(
            queue_owner_update(
                &fixture.data,
                changed,
                "passkey:step-up:fixture",
                &owner_effect_sha()
            )
            .is_err(),
            "{field}"
        );
        assert_eq!(fixture.snapshot(), before, "{field}");
    }
    assert!(queue_owner_update(
        &fixture.data,
        request.clone(),
        "passkey:step-up:fixture",
        &digest(b"changed intent")
    )
    .is_err());
    for recovered in [false, true] {
        assert!(reserve_owner_update(
            &fixture.data,
            &request,
            "passkey:step-up:another",
            &owner_effect_sha(),
            recovered
        )
        .is_err());
        assert!(queue_owner_update(
            &fixture.data,
            request.clone(),
            "passkey:step-up:another",
            &owner_effect_sha()
        )
        .is_err());
        assert_eq!(fixture.snapshot(), before);
    }
}

#[test]
fn owner_update_recovery_finishes_both_interrupted_queue_receipts() {
    for request_was_written in [false, true] {
        let (fixture, request) = owner_queue_fixture();
        write_private(
            &fixture.directory.join("owner-action.json"),
            &OwnerActionReceipt {
                schema: "elastos.home-update-owner/v1".into(),
                effect_id: "passkey:step-up:fixture".into(),
                request_sha256: owner_effect_sha(),
                request: request.clone(),
                queued: false,
            },
        )
        .unwrap();
        if request_was_written {
            queue_update(&fixture.data, request.clone()).unwrap();
            publish_owner_queue_status(&fixture, &request, "staging", None);
        }
        queue_owner_update(
            &fixture.data,
            request.clone(),
            "passkey:step-up:fixture",
            &owner_effect_sha(),
        )
        .unwrap();
        let queued: UpdateRequest = read_private_json(&fixture.directory.join(REQUEST)).unwrap();
        assert_eq!(queued, request);
        let receipt: OwnerActionReceipt =
            read_private_json(&fixture.directory.join("owner-action.json")).unwrap();
        assert!(receipt.queued);
        assert_eq!(receipt.request, request);
    }
}

/// Home ended after it sent the request and before it noted that. When the update has
/// ended, no removal of Home and no later try takes the approval for one that waits.
#[test]
fn an_ended_update_is_noted_as_sent_when_home_could_not() {
    #[derive(Debug, PartialEq)]
    enum Approval {
        TheSame,
        Another,
        Held,
    }
    for approval in [Approval::TheSame, Approval::Another, Approval::Held] {
        let (fixture, request) = owner_queue_fixture();
        let path = fixture.directory.join("owner-action.json");
        let receipt = || read_private_json::<OwnerActionReceipt>(&path).unwrap();
        queue_update(&fixture.data, request.clone()).unwrap();
        let active = fixture.directory.join(ACTIVE_REQUEST);
        fs::rename(fixture.directory.join(REQUEST), &active).unwrap();
        if approval == Approval::Another {
            let mut other = receipt();
            other.request.id = "d".repeat(32);
            write_private(&path, &other).unwrap();
        }
        let held = (approval == Approval::Held).then(|| owner_action_guard(&fixture.data).unwrap());
        assert!(!receipt().queued);
        let mut controller = idle_controller(&fixture);
        controller.request = Some(request.clone());
        controller.finish_request().unwrap();
        assert!(!active.exists(), "{approval:?}");
        assert_eq!(
            receipt().queued,
            approval == Approval::TheSame,
            "{approval:?}"
        );
        drop(held);
        if approval == Approval::TheSame {
            // The status of the next start names no update any more.
            publish_owner_queue_status(&fixture, &request, "ready", None);
            queue_owner_update(
                &fixture.data,
                request,
                "passkey:step-up:fixture",
                &owner_effect_sha(),
            )
            .unwrap();
            assert!(!has_queued_update(&fixture.data).unwrap());
        }
    }
}

#[test]
fn queued_and_active_update_retries_require_the_exact_request() {
    for active in [false, true] {
        let (fixture, request) = owner_queue_fixture();
        queue_owner_update(
            &fixture.data,
            request.clone(),
            "passkey:step-up:fixture",
            &owner_effect_sha(),
        )
        .unwrap();
        if active {
            fs::rename(
                fixture.directory.join(REQUEST),
                fixture.directory.join(ACTIVE_REQUEST),
            )
            .unwrap();
        }
        assert!(has_queued_update(&fixture.data).unwrap());
        publish_owner_queue_status(&fixture, &request, "restarting", None);
        let before = fixture.snapshot();
        queue_update(&fixture.data, request.clone()).unwrap();
        assert_eq!(fixture.snapshot(), before);
        let mut changed = request;
        changed.new_version = "0.7.2".into();
        assert!(queue_update(&fixture.data, changed).is_err());
        assert_eq!(fixture.snapshot(), before);
    }
}

#[test]
fn retired_update_retry_requires_terminal_status_bound_to_owner_request() {
    for phase in ["updated", "restored", "failed"] {
        let (fixture, request) = owner_queue_fixture();
        queue_owner_update(
            &fixture.data,
            request.clone(),
            "passkey:step-up:fixture",
            &owner_effect_sha(),
        )
        .unwrap();
        fs::remove_file(fixture.directory.join(REQUEST)).unwrap();
        assert!(!has_queued_update(&fixture.data).unwrap());
        let version = if phase == "updated" { "0.7.1" } else { "0.7.0" };
        publish_owner_queue_status(&fixture, &request, phase, Some(version));
        let before = fixture.snapshot();
        queue_update(&fixture.data, request.clone()).unwrap();
        assert_eq!(fixture.snapshot(), before);
        assert!(!fixture.directory.join(REQUEST).exists());
        let mut changed = request.clone();
        changed.head_cid = raw_cid(b"different retired signed choice");
        assert!(queue_update(&fixture.data, changed).is_err());
        assert_eq!(fixture.snapshot(), before);
        publish_owner_queue_status(&fixture, &request, "staging", None);
        assert!(queue_update(&fixture.data, request.clone()).is_err());
        assert!(!fixture.directory.join(REQUEST).exists());
        publish_owner_queue_status(&fixture, &request, phase, Some(version));
        fs::remove_file(fixture.directory.join("owner-action.json")).unwrap();
        assert!(queue_update(&fixture.data, request).is_err());
        assert!(!fixture.directory.join(REQUEST).exists());
    }
}

#[test]
fn owner_update_refuses_malformed_unsafe_or_substituted_effect_receipts() {
    for refusal in ["schema", "malformed", "unsafe mode", "symlink", "hard link"] {
        let (fixture, request) = owner_queue_fixture();
        let path = fixture.directory.join("owner-action.json");
        // The fixture reserves a valid action first; replace only that fixture-owned file.
        fs::remove_file(&path).unwrap();
        let valid = serde_json::to_vec(&OwnerActionReceipt {
            schema: if refusal == "schema" {
                "foreign receipt"
            } else {
                "elastos.home-update-owner/v1"
            }
            .into(),
            effect_id: "passkey:step-up:fixture".into(),
            request_sha256: owner_effect_sha(),
            request: request.clone(),
            queued: true,
        })
        .unwrap();
        match refusal {
            "schema" => fixture.file(&path, &valid, 0o600),
            "malformed" => fixture.file(&path, b"{incomplete effect", 0o600),
            "unsafe mode" => fixture.file(&path, &valid, 0o640),
            "symlink" | "hard link" => {
                let other = fixture.data.join("foreign-owner-action.json");
                fixture.file(&other, &valid, 0o600);
                if refusal == "symlink" {
                    symlink(other, &path).unwrap();
                } else {
                    fs::hard_link(other, &path).unwrap();
                }
            }
            _ => unreachable!(),
        }
        let before = fixture.snapshot();
        assert!(
            queue_owner_update(
                &fixture.data,
                request,
                "passkey:step-up:fixture",
                &owner_effect_sha()
            )
            .is_err(),
            "{refusal}"
        );
        assert_eq!(fixture.snapshot(), before, "{refusal}");
        assert!(!fixture.directory.join(REQUEST).exists());
    }
}

#[test]
fn second_owner_action_reserves_before_consumption_and_refuses_old_replay() {
    let (fixture, request) = owner_queue_fixture();
    // A completed prior action can retire its queue while keeping its last receipt.
    queue_owner_update(
        &fixture.data,
        request.clone(),
        "passkey:step-up:fixture",
        &owner_effect_sha(),
    )
    .unwrap();
    fs::remove_file(fixture.directory.join(REQUEST)).unwrap();
    reserve_owner_update(
        &fixture.data,
        &request,
        "passkey:step-up:second",
        &owner_effect_sha(),
        false,
    )
    .unwrap();
    let reserved = fixture.snapshot();
    // A crash after reservation, before or after consumption, keeps B retryable.
    for recovered in [false, true] {
        reserve_owner_update(
            &fixture.data,
            &request,
            "passkey:step-up:second",
            &owner_effect_sha(),
            recovered,
        )
        .unwrap();
        assert_eq!(fixture.snapshot(), reserved);
    }
    assert!(reserve_owner_update(
        &fixture.data,
        &request,
        "passkey:step-up:fixture",
        &owner_effect_sha(),
        true
    )
    .is_err());
    assert!(queue_owner_update(
        &fixture.data,
        request.clone(),
        "passkey:step-up:fixture",
        &owner_effect_sha()
    )
    .is_err());
    assert_eq!(fixture.snapshot(), reserved);
    queue_owner_update(
        &fixture.data,
        request,
        "passkey:step-up:second",
        &owner_effect_sha(),
    )
    .unwrap();
    assert!(has_queued_update(&fixture.data).unwrap());
}

#[test]
fn ended_owner_action_frees_its_lock_while_a_command_spawned_during_it_runs() {
    let (fixture, request) = owner_queue_fixture();
    let (directory, action) = owner_action_guard(&fixture.data).unwrap();
    let _command = SpawnedWhileOpen::new(&directory.join("owner-action.lock"));
    drop(action);
    queue_owner_update(
        &fixture.data,
        request,
        "passkey:step-up:fixture",
        &owner_effect_sha(),
    )
    .expect("the next owner action must not wait for a command spawned during the last");
    assert!(has_queued_update(&fixture.data).unwrap());
}

#[test]
fn recovered_consumed_request_reports_terminal_result_after_readiness() {
    let (_, request, _) = choice_fixture();
    assert_eq!(
        initial_ready_result(None, &request.current_version)
            .unwrap()
            .0,
        "ready"
    );
    for (version, phase) in [
        (&request.new_version, "updated"),
        (&request.current_version, "restored"),
    ] {
        assert_eq!(
            initial_ready_result(Some(&request), version).unwrap().0,
            phase
        );
    }
    assert!(initial_ready_result(Some(&request), "unapproved version").is_err());
}

#[tokio::test]
async fn recovery_with_an_owned_ready_child_publishes_its_terminal_result() {
    let fixture = PrivateFixture::new();
    publish_retained_receipt(&fixture);
    crate::sources::save_trusted_sources(&fixture.data, &source_config(&fixture.binary)).unwrap();
    let (_, request, _) = choice_fixture();
    let mut command = tokio::process::Command::new("/bin/sh");
    command.args(["-c", "exit 0"]);
    let child = child::OwnedChild::spawn(&mut command).unwrap();
    let mut controller = Controller {
        receipt: read_private_json(&fixture.directory.join(RECEIPT)).unwrap(),
        directory: fixture.directory.clone(),
        child: Some(child),
        request: Some(request.clone()),
        previous_binary_sha256: String::new(),
        previous_version: String::new(),
        generation: "a".repeat(32),
        host_ready: false,
        carrier: None,
        carrier_close: None,
        download_meter: Default::default(),
        test_readiness: None,
    };
    // A failed readiness proof retains recovery rather than publishing success.
    assert!(controller.complete_reconciliation().await.is_err());
    assert!(!fixture.directory.join(STATUS).exists());
    controller.host_ready = true;
    controller.complete_reconciliation().await.unwrap();
    let status = status(&fixture.data).unwrap().unwrap();
    assert_eq!(status.phase, "restored");
    assert_eq!(status.id.as_deref(), Some(request.id.as_str()));
    assert_eq!(status.current_version, request.current_version);
    assert!(controller.child.is_some(), "recovered child was replaced");
    controller.stop_child().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn every_home_start_has_one_finite_readiness_budget() {
    let fixture = PrivateFixture::new();
    publish_retained_receipt(&fixture);
    let capsule = fixture.data.join("capsules/home");
    fs::create_dir_all(capsule.join("browser")).unwrap();
    fixture.file(
        &capsule.join("capsule.json"),
        &serde_json::to_vec(&json!({
            "schema":"elastos.capsule/v1", "name":"home", "version":"0.1.0",
            "description":"Readiness deadline fixture", "author":"fixture",
            "role":"app", "type":"data", "entrypoint":"browser/index.html"
        }))
        .unwrap(),
        0o600,
    );
    fixture.file(
        &capsule.join("browser/index.html"),
        b"private Home document",
        0o600,
    );
    fixture.file(
        &fixture.data.join("components.json"),
        &serde_json::to_vec(&json!({
            "external":{"home":{"install_path":"capsules/home","platforms":{}}},
            "capsules":{}, "profiles":{}
        }))
        .unwrap(),
        0o600,
    );
    assert_eq!(
        home_digest(&fixture.data).unwrap(),
        digest(b"private Home document")
    );
    assert!(!crate::runtime_control::gateway_runtime_coord_path(&fixture.data).exists());
    let mut command = tokio::process::Command::new("/bin/sleep");
    command.arg("600");
    let child = child::OwnedChild::spawn(&mut command).unwrap();
    let pid = child.pid();
    let process_birth = process_start(pid).unwrap();
    let generation = "a".repeat(32);
    let mut controller = Controller {
        receipt: read_private_json(&fixture.directory.join(RECEIPT)).unwrap(),
        directory: fixture.directory.clone(),
        child: Some(child),
        request: None,
        previous_binary_sha256: String::new(),
        previous_version: String::new(),
        generation: generation.clone(),
        host_ready: false,
        carrier: None,
        carrier_close: None,
        download_meter: Default::default(),
        test_readiness: None,
    };

    let binary_hash = digest(b"signed fixture Runtime");
    let started = tokio::time::Instant::now();
    let message = {
        let proof = controller.supervise_new_generation_until_ready(
            &generation,
            "0.7.0",
            &binary_hash,
            READY_TIMEOUT,
            started,
        );
        tokio::pin!(proof);
        // A slow device's Home (45 s) is still inside the budget.
        tokio::select! {
            result = &mut proof => panic!("readiness ended before 45 seconds: {result:?}"),
            _ = tokio::time::sleep(Duration::from_secs(45)) => {},
        }
        proof.await.unwrap_err().to_string()
    };
    assert!(started.elapsed() >= Duration::from_secs(120));
    assert!(started.elapsed() <= Duration::from_secs(120) + Duration::from_millis(50));
    assert!(message.contains("within 120 seconds"), "{message}");
    assert!(!controller.host_ready);
    assert_eq!(controller.child.as_ref().unwrap().pid(), pid);
    assert!(controller
        .child
        .as_ref()
        .unwrap()
        .observed_exit()
        .unwrap()
        .is_none());
    assert!(!fixture.directory.join(STATUS).exists());
    // Restore wall time for the operating system's signal delivery and reap.
    tokio::time::resume();
    controller.stop_child().await.unwrap();
    assert!(controller.child.is_none());
    assert!(child::generation_gone(pid, &process_birth).unwrap());
}

/// The start of a Home whose audit record was changed: what the terminal says,
/// and whether a Home process ran. `binary` is the installed program. With
/// `no_wait` the time limit runs out at once.
async fn start_on_a_changed_audit_record(
    binary: &[u8],
    no_wait: bool,
) -> (String, bool, PrivateFixture) {
    let fixture = PrivateFixture::new();
    fs::write(&fixture.binary, binary).unwrap();
    publish_retained_receipt(&fixture);
    // With its page installed the controller waits for the launched Home itself.
    let capsule = fixture.data.join("capsules/home");
    fs::create_dir_all(capsule.join("browser")).unwrap();
    let card = json!({
        "schema":"elastos.capsule/v1", "name":"home", "version":"0.1.0",
        "description":"Refused start fixture", "author":"fixture",
        "role":"app", "type":"data", "entrypoint":"browser/index.html"
    });
    let card = serde_json::to_vec(&card).unwrap();
    fixture.file(&capsule.join("capsule.json"), &card, 0o600);
    fixture.file(&capsule.join("browser/index.html"), b"Home", 0o600);
    fixture.publish_installed_release_with_components(
        br#"{"schema":"elastos.components/v1","external":{"home":{"install_path":"capsules/home","platforms":{}}},"capsules":{},"profiles":{}}"#,
    );
    let receipt: Receipt = read_private_json(&fixture.directory.join(RECEIPT)).unwrap();
    let data = receipt.data_dir.clone();
    for index in 1..=2 {
        let event = elastos_runtime::auth::RuntimeAuditEventV1 {
            schema: elastos_runtime::auth::RuntimeAuditEventV1::SCHEMA.to_string(),
            event_id: format!("audit:terminal:{index}"),
            event_type: "test.audit".to_string(),
            principal_id: None,
            proof_binding_id: None,
            session_id: None,
            challenge_id: None,
            capsule_id: None,
            result: "allowed".to_string(),
            reason: format!("event {index}"),
            occurred_at: index,
            signer_did: None,
            signature: None,
        };
        crate::auth::append_audit_event(&data, event).unwrap();
    }
    let state = crate::auth::auth_state_path(&data).unwrap();
    let mut changed: Value = serde_json::from_slice(&fs::read(&state).unwrap()).unwrap();
    changed["audit"][0]["reason"] = "nothing happened".into();
    fs::write(&state, serde_json::to_vec(&changed).unwrap()).unwrap();
    let mut controller = Controller {
        receipt,
        directory: fixture.directory.clone(),
        child: None,
        request: None,
        previous_binary_sha256: String::new(),
        previous_version: String::new(),
        generation: String::new(),
        host_ready: false,
        carrier: None,
        carrier_close: None,
        download_meter: Default::default(),
        test_readiness: None,
    };
    if no_wait {
        tokio::time::pause();
    }
    let message = format!("{:#}", controller.start_initial().await.unwrap_err());
    let launched = controller.child.is_some();
    if no_wait {
        // The real clock again, for the system's own end of the process.
        tokio::time::resume();
    }
    controller.stop_child().await.unwrap();
    (message, launched, fixture)
}

/// The person sees this terminal and not Home's log, so the reason stands here
/// when a launched Home ended and its audit record is not intact.
#[tokio::test]
async fn a_start_refused_for_its_audit_record_says_so_at_the_terminal() {
    // This stand-in ends by itself. That a real Home ends because of such a record
    // is shown with the installed program, by path 12 of scripts/v3-acceptance.
    let home = b"#!/bin/sh\nif [ \"$1\" = --version ]; then printf 'elastos 0.7.0\\n'; exit 0; fi\nprintf 'the stand-in for Home ran\\n' >&2\nexit 1\n";
    let (message, launched, fixture) = start_on_a_changed_audit_record(home, false).await;
    let log = fs::read_to_string(fixture.directory.join(RUNTIME_LOG)).unwrap_or_default();
    assert!(
        launched && log.contains("the stand-in for Home ran"),
        "launched: {launched}, it says: {message}, its log: {log}"
    );
    let owner = crate::auth::reads::check_home_audit(&fixture.data)
        .err()
        .unwrap();
    assert!(
        message.contains(&crate::auth::reads::not_intact(&owner))
            && message.contains("Record 1 was changed.")
            && message.contains("elastos security verify-audit"),
        "{message}"
    );
    assert!(!message.contains("startup log"), "{message}");
}

/// A Home that could not even be launched has refused nothing, so the person is
/// sent to the log, whatever its audit record looks like.
#[tokio::test]
async fn a_home_that_was_never_launched_does_not_blame_its_audit_record() {
    // Nothing can run this program, because the one it names does not exist.
    let (message, launched, _fixture) =
        start_on_a_changed_audit_record(b"#!/no/such/program\n", false).await;
    assert!(
        !launched && message.contains("startup log"),
        "launched: {launched}, it says: {message}"
    );
    assert!(!message.contains("audit record"), "{message}");
}

#[tokio::test]
async fn a_home_that_still_runs_does_not_blame_its_audit_record() {
    // It never gets ready and does not end, so no start was refused.
    let (message, launched, _fixture) =
        start_on_a_changed_audit_record(b"#!/bin/sh\nexec /bin/sleep 600\n", true).await;
    assert!(
        launched && message.contains("startup log") && message.contains("within"),
        "launched: {launched}, it says: {message}"
    );
    assert!(!message.contains("audit record"), "{message}");
}

#[tokio::test]
async fn initial_home_loader_failure_names_the_private_log_and_keeps_the_installation() {
    let fixture = PrivateFixture::new();
    publish_retained_receipt(&fixture);
    fixture.publish_installed_release();
    let before = fixture.snapshot();
    let mut controller = Controller {
        receipt: read_private_json(&fixture.directory.join(RECEIPT)).unwrap(),
        directory: fixture.directory.clone(),
        child: None,
        request: None,
        previous_binary_sha256: String::new(),
        previous_version: String::new(),
        generation: String::new(),
        host_ready: false,
        carrier: None,
        carrier_close: None,
        download_meter: Default::default(),
        test_readiness: None,
    };
    // The signed fixture bytes have no native executable format.
    let message = controller.start_initial().await.unwrap_err().to_string();
    assert!(
        message.contains("Home could not start. Check the startup log"),
        "{message}"
    );
    assert!(
        message.contains(fixture.directory.join("runtime.log").to_str().unwrap()),
        "{message}"
    );
    assert!(message.contains("before starting Home again"), "{message}");
    let spawned = controller.child.as_ref().map(|child| {
        let pid = child.pid();
        (
            pid,
            process_start(pid).expect("owned child retains its kernel birth until reap"),
        )
    });
    controller.stop_child().await.unwrap();
    assert!(controller.child.is_none());
    if let Some((pid, birth)) = spawned {
        assert!(child::generation_gone(pid, &birth).unwrap());
    }
    assert!(!controller.host_ready);
    assert!(!fixture.directory.join(STATUS).exists());
    assert!(!InstallTransaction::has_pending_recovery(&fixture.binary));
    let after = fixture.snapshot();
    for (path, entry) in before {
        assert_eq!(after.get(&path), Some(&entry), "{}", path.display());
    }
}

// Observe claims and cleanup while every stop, spawn and readiness proof uses Controller.
struct RealRestartOwner {
    controller: Controller,
    starts: Vec<RestartPhase>,
    stops: usize,
    candidate_process: Option<(u32, Option<String>)>,
    candidate_exit: Option<std::process::ExitStatus>,
    candidate_phase: Option<RestartPhase>,
    interrupt_at: Option<RestartPhase>,
    end_candidate: EndCandidate,
    /// Once this phase is on disk, put something in the way of the last clean-up.
    obstruct_at: Option<&'static str>,
    /// Fail before the activation, so the updater goes back at once.
    abort: bool,
    /// An app of another publisher finishes installing before the old Home ends.
    app_arrives: bool,
}

const ARRIVED_APP: &str = "capsules/by-cid/fixture-app/index.html";

/// When a candidate that proved itself ready ends.
#[derive(Clone, Copy, PartialEq)]
enum EndCandidate {
    Never,
    BeforeTheRecord,
    /// The record on disk says "undecided".
    AtTheDecision,
    /// The record on disk already says "ready".
    AfterTheRecord,
}

fn end_child(controller: &Controller) -> Result<()> {
    let child = controller.child.as_ref().context("no child to end")?;
    unsafe { libc::kill(child.pid() as i32, libc::SIGKILL) };
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while child.observed_exit()?.is_none() {
        assert!(
            std::time::Instant::now() < deadline,
            "the child did not end"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

impl crate::update::RestartOwner for RealRestartOwner {
    fn started_home_runs(&self) -> Result<()> {
        if let Some(phase) = self.obstruct_at {
            let folder = self.controller.receipt.binary.parent().unwrap();
            let journal: serde_json::Value = serde_json::from_slice(
                &fs::read(folder.join(".elastos.update-journal.json")).unwrap(),
            )
            .unwrap();
            if journal["restart"]["phase"] == phase {
                fs::create_dir(cleanup_obstacle(&self.controller.receipt)).unwrap();
            }
        }
        if self.starts == [RestartPhase::CandidateStartClaimed] {
            // The controller looks only once a record is on disk.
            let journal = self.controller.receipt.binary.parent().unwrap();
            let journal = fs::read_to_string(journal.join(".elastos.update-journal.json")).unwrap();
            let moment = if journal.contains("candidate_undecided") {
                EndCandidate::AtTheDecision
            } else {
                assert!(journal.contains("candidate_ready"), "{journal}");
                EndCandidate::AfterTheRecord
            };
            if self.end_candidate == moment {
                end_child(&self.controller)?;
            }
        }
        self.controller.started_home_runs()
    }
    fn download_plan(&self, completed: u64, total: Option<u64>) -> Result<()> {
        crate::update::RestartOwner::download_plan(&self.controller, completed, total)
    }
    fn progress(&self, phase: &str, message: &str) -> Result<()> {
        anyhow::ensure!(!self.abort || phase != "restarting", "fixture went back");
        self.controller.publish(phase, message)
    }

    fn plan(&self, support: String, previous: &str, candidate: &str) -> Result<RestartPlan> {
        crate::update::RestartOwner::plan(&self.controller, support, previous, candidate)
    }

    fn stop<'a>(
        &'a mut self,
    ) -> Pin<Box<dyn std::future::Future<Output = Result<()>> + Send + 'a>> {
        self.stops += 1;
        // The write occurs after staging and before the candidate's failure.
        if self.stops == 1 {
            fs::write(
                self.controller.receipt.data_dir.join("owner-data"),
                b"new owner data",
            )
            .unwrap();
            if self.app_arrives {
                let app = self.controller.receipt.data_dir.join(ARRIVED_APP);
                fs::create_dir_all(app.parent().unwrap()).unwrap();
                fs::write(app, b"arrived app").unwrap();
            }
        }
        Box::pin(async move {
            crate::update::RestartOwner::stop(&mut self.controller).await?;
            if self.interrupt_at == Some(RestartPhase::CandidatePending) {
                panic!("fixture stopped before activation");
            }
            Ok(())
        })
    }

    fn start<'a>(
        &'a mut self,
        transaction: &'a InstallTransaction,
        record: RestartRecord,
    ) -> Pin<Box<dyn std::future::Future<Output = Result<()>> + Send + 'a>> {
        Box::pin(async move {
            let candidate = record.phase == RestartPhase::CandidateStartClaimed;
            self.starts.push(record.phase);
            let result =
                crate::update::RestartOwner::start(&mut self.controller, transaction, record).await;
            if candidate {
                let recorded = transaction.restart_record()?;
                self.candidate_phase = Some(recorded.phase);
                self.candidate_exit = self
                    .controller
                    .child
                    .as_ref()
                    .map(|child| child.observed_exit())
                    .transpose()?
                    .flatten();
                self.candidate_process = self.controller.child.as_ref().map(|child| {
                    let pid = child.pid();
                    (pid, process_start(pid).or(recorded.process_start))
                });
            }
            if candidate && result.is_ok() && self.end_candidate == EndCandidate::BeforeTheRecord {
                end_child(&self.controller)?;
            }
            let ready_phase = if candidate {
                RestartPhase::CandidateReady
            } else {
                RestartPhase::PreviousReady
            };
            if result.is_ok() && self.interrupt_at == Some(ready_phase) {
                crate::update::finish_ready_restart(transaction, || self.started_home_runs())?;
                panic!("fixture lost its controller at {ready_phase:?}");
            }
            result.with_context(|| fixture_home_diagnostics(&self.controller))
        })
    }
}

// Capture before RestartOwner::stop removes the child and its exit status.
// Controller sends both stderr and stdout to this private log.
fn fixture_home_diagnostics(controller: &Controller) -> String {
    let status = match &controller.child {
        Some(child) => {
            let exit = match child.observed_exit() {
                Ok(Some(status)) => status.to_string(),
                Ok(None) => "still running".into(),
                Err(error) => format!("cannot observe exit: {error:#}"),
            };
            format!("pid={}, exit={exit}", child.pid())
        }
        None => "child was not spawned".into(),
    };
    let log = fs::read_to_string(controller.directory.join(RUNTIME_LOG))
        .unwrap_or_else(|error| format!("cannot read fixture log: {error}"));
    let lines: Vec<_> = log.lines().rev().take(30).collect();
    let tail = lines.into_iter().rev().collect::<Vec<_>>().join("\n");
    format!(
        "fixture Home generation={}: {status}\nlast stderr/stdout lines:\n{tail}",
        controller.generation
    )
}

const FIXTURE_READY_TIMEOUT: Duration = Duration::from_secs(120);

#[tokio::test]
async fn real_controller_loader_failure_restores_previous_home_once() {
    real_controller_restart_failure("loader", 0).await;
}

// Keep the actual early OS exit: its exit status and generation custody cannot
// be proved by a simulated process. Readiness policy time still uses the seam.
#[tokio::test]
async fn real_controller_crash_before_readiness_restores_previous_home_once() {
    real_controller_restart_failure("crash", 0).await;
}

#[tokio::test]
async fn real_controller_hung_start_restores_previous_home_once() {
    real_controller_restart_failure("hung", 0).await;
}

/// A rollback start as slow as Home on a busy Jetson still restores the previous Home.
#[tokio::test]
async fn real_controller_rollback_start_taking_45_seconds_restores_previous_home() {
    real_controller_restart_failure("crash", 45).await;
}

/// Only readiness policy time is virtual. Process custody, HTTP and polling keep
/// their real timers so the OS can run; each wait has a separate real-time guard.
#[derive(Clone)]
pub(super) struct ReadinessClock {
    now: Arc<std::sync::Mutex<tokio::time::Instant>>,
    pub(super) candidate_budget: Option<Duration>,
    /// Policy time that passes between one successful proof and its use.
    after_proof: Arc<std::sync::Mutex<Option<Duration>>>,
}

impl ReadinessClock {
    fn new(candidate_budget: Option<Duration>) -> Self {
        Self {
            now: Arc::new(std::sync::Mutex::new(tokio::time::Instant::now())),
            candidate_budget,
            after_proof: Default::default(),
        }
    }

    pub(super) fn proof_ended(&self) {
        if let Some(late) = self.after_proof.lock().unwrap().take() {
            *self.now.lock().unwrap() += late;
        }
    }

    pub(super) fn now(&self) -> tokio::time::Instant {
        *self.now.lock().unwrap()
    }

    pub(super) fn poll(&self, data: &Path, generation: &str, real_started: std::time::Instant) {
        assert!(
            real_started.elapsed() < FIXTURE_READY_TIMEOUT,
            "fixture readiness made no progress within the real-time guard: {generation}"
        );
        let step = data.join(format!("readiness-step-{generation}"));
        let release = data.join(format!("readiness-release-{generation}"));
        if step.exists() && !release.exists() {
            let seconds: u64 = read_private_json(&step).unwrap();
            *self.now.lock().unwrap() += Duration::from_secs(seconds);
            write_private(&release, &true).unwrap();
        }
    }
}

#[test]
fn fixture_clock_advances_once_for_the_matching_generation() {
    let fixture = PrivateFixture::new();
    let clock = ReadinessClock::new(None);
    let started = clock.now();
    let real_started = std::time::Instant::now();
    write_private(&fixture.data.join("readiness-step-delayed"), &45_u64).unwrap();
    clock.poll(&fixture.data, "other", real_started);
    assert_eq!(clock.now(), started);
    assert!(!fixture.data.join("readiness-release-delayed").exists());
    clock.poll(&fixture.data, "delayed", real_started);
    assert_eq!(clock.now() - started, Duration::from_secs(45));
    assert!(fixture.data.join("readiness-release-delayed").exists());
    clock.poll(&fixture.data, "delayed", real_started);
    assert_eq!(clock.now() - started, Duration::from_secs(45));
}

/// A copy of this program that a test starts itself.
pub(crate) fn copy_of_this_program(to: &Path) {
    let this = std::env::current_exe().unwrap();
    let mode = fs::metadata(&this).unwrap().permissions().mode();
    crate::test_support::copy_program(&this, to, mode);
}

/// Wait for an OS/file condition without making elapsed real time the assertion.
pub(super) async fn wait_for_fixture(description: &str, mut ready: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + FIXTURE_READY_TIMEOUT;
    while !ready() {
        assert!(
            std::time::Instant::now() < deadline,
            "{description} within {} seconds",
            FIXTURE_READY_TIMEOUT.as_secs()
        );
        // These conditions are written by another OS process. Let that process
        // and the controller run even when the suite saturates the machine.
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

struct RestartScenario {
    fixture: PrivateFixture,
    owner: RealRestartOwner,
    request: UpdateRequest,
    fetch: crate::update::FetchFn,
    old: Vec<(PathBuf, Vec<u8>)>,
}

use crate::install_transaction::shell_quote;

/// Shell lines that export `settings` and exec the real fixture Home below.
fn fixture_home_exec(settings: &str) -> String {
    format!(
        "[ \"$1\" = home ] && [ \"$2\" = --browser ] && [ \"$#\" = 2 ] || exit 64\nprintf '%s %s %s\\n' \"$ELASTOS_UPDATE_RESTART\" \"${{ELASTOS_SERVICE-unset}}\" \"$*\" >> launch-observations\nexport {settings}\nexport RESTART_FIXTURE_EXECUTABLE=\"$0\"\nexec {} --exact {} --ignored --nocapture\n",
        shell_quote(std::env::current_exe().unwrap().to_str().unwrap()),
        shell_quote(&format!(
            "{}::restart_home_fixture",
            module_path!().split_once("::").unwrap().1
        )),
    )
}

/// Home runs the installed previous release (0.7.0) and the owner approved a signed
/// 0.7.1 whose Runtime is `candidate`. After a restart the previous fixture Home
/// answers only after the controller advances its test clock by `previous_delay`
/// seconds. The previous wrapper runs under the `previous-interpreter` link, so
/// a test can make its spawn fail.
async fn restart_scenario(
    _heavy: &crate::test_support::HeavyTestPermit,
    candidate: impl FnOnce(&PrivateFixture) -> String,
    previous_delay: u64,
    candidate_budget: Option<Duration>,
) -> RestartScenario {
    restart_scenario_with_no_open(_heavy, candidate, previous_delay, candidate_budget, false).await
}

async fn restart_scenario_with_no_open(
    _heavy: &crate::test_support::HeavyTestPermit,
    candidate: impl FnOnce(&PrivateFixture) -> String,
    previous_delay: u64,
    candidate_budget: Option<Duration>,
    no_open: bool,
) -> RestartScenario {
    versioned_restart_scenario(
        _heavy,
        candidate,
        previous_delay,
        candidate_budget,
        no_open,
        ("0.7.0", "0.7.1"),
        true,
    )
    .await
}

async fn versioned_restart_scenario(
    _heavy: &crate::test_support::HeavyTestPermit,
    candidate: impl FnOnce(&PrivateFixture) -> String,
    previous_delay: u64,
    candidate_budget: Option<Duration>,
    no_open: bool,
    (current, next): (&str, &str),
    start_initial: bool,
) -> RestartScenario {
    let fixture = PrivateFixture::for_start();
    let interpreter = fixture.data.join("previous-interpreter");
    symlink("/bin/sh", &interpreter).unwrap();
    let previous = format!(
        "#!{}\n{}",
        interpreter.display(),
        fixture_home_exec(&format!(
            "RESTART_FIXTURE_ROLE=previous RESTART_FIXTURE_VERSION={current} RESTART_FIXTURE_READY_DELAY={previous_delay}"
        ))
    );
    crate::test_support::write_from_child(&fixture.binary, &previous, 0o755);
    let home = fixture.data.join("capsules/home");
    fs::create_dir_all(home.join("browser")).unwrap();
    fixture.file(
        &home.join("capsule.json"),
        &serde_json::to_vec(&json!({
            "schema":"elastos.capsule/v1", "name":"home", "version":"0.1.0",
            "description":"Restart fixture", "author":"fixture",
            "role":"app", "type":"data", "entrypoint":"browser/index.html"
        }))
        .unwrap(),
        0o600,
    );
    fixture.file(
        &home.join("browser/index.html"),
        b"previous Home document",
        0o600,
    );
    fs::create_dir(fixture.data.join("bin")).unwrap();
    let helper = if current == "3.0.0" {
        "elastos-component-worker"
    } else {
        "fixture-provider"
    };
    let target = format!("bin/{helper}");
    fixture.file(&fixture.data.join(&target), b"old support", 0o755);
    let components = |support: &[u8]| {
        serde_json::to_vec(&json!({
        "schema":"elastos.components/v1", "capsules":{}, "profiles":{},
        "external":{
            "home":{"install_path":"capsules/home", "platforms":{}},
            (helper):{"install_path":target, "platforms":{
                (crate::setup::detect_platform()):{
                    "release_path":helper, "cid":raw_cid(support), "checksum":format!("sha256:{}", digest(support)), "size":support.len()
                }
            }}
        }
    })).unwrap()
    };
    let installed = components(b"old support");
    let source = fixture.publish_installed_release_on_channel(
        &installed,
        crate::capsule_record::records_matching_components(&installed, &test_key()),
        "stable",
        current,
    );
    publish_retained_receipt(&fixture);
    let path = fixture.directory.join(RECEIPT);
    let mut receipt: Receipt = read_private_json(&path).unwrap();
    receipt.trusted_source = source;
    receipt.signed_controller_release =
        BASE64.encode(fs::read(installation_release_manifest_path(&fixture.data)).unwrap());
    receipt.launch = LaunchPlan::capture_environment([], fixture.data.clone(), no_open);
    receipt.launch_sha256 = receipt.launch.sha256().unwrap();
    write_private(&path, &receipt).unwrap();

    let candidate = candidate(&fixture);
    let candidate_components = components(b"new support");
    let descriptor =
        |bytes: &[u8]| json!({"cid":raw_cid(bytes),"sha256":digest(bytes),"size":bytes.len()});
    let release = signed(
        crate::capsule_record::with_record_fields(
            json!({
                "schema":"elastos.release/v1", "version":next, "channel":"stable",
                "platforms":{(crate::update::detect_release_platform()):{
                    "binary":descriptor(candidate.as_bytes()), "components":descriptor(&candidate_components)
                }}
            }),
            crate::capsule_record::records_matching_components(&candidate_components, &test_key()),
        ),
        "elastos.release.v1",
    );
    let head = signed(
        json!({
            "schema":"elastos.release.head/v1", "version":next, "channel":"stable",
            "latest_release_cid":raw_cid(&release), "release_sha256":digest(&release)
        }),
        "elastos.release.head.v1",
    );
    let (_, mut request, _) = choice_fixture();
    request.current_version = current.into();
    request.new_version = next.into();
    request.head_cid = raw_cid(&head);
    request.release_cid = raw_cid(&release);
    let items = std::collections::BTreeMap::from([
        (raw_cid(&head), head),
        (raw_cid(&release), release),
        (raw_cid(candidate.as_bytes()), candidate.into_bytes()),
        (raw_cid(&candidate_components), candidate_components),
        (raw_cid(b"new support"), b"new support".to_vec()),
    ]);
    let fetch: crate::update::FetchFn = Box::new(move |cid| {
        let bytes = items
            .get(&cid)
            .unwrap_or_else(|| panic!("unexpected fetch: {cid}"))
            .clone();
        Box::pin(async move { Ok(bytes) })
    });
    let mut owner = RealRestartOwner {
        controller: Controller {
            receipt: read_private_json(&fixture.directory.join(RECEIPT)).unwrap(),
            directory: fixture.directory.clone(),
            child: None,
            request: None,
            previous_binary_sha256: digest(previous.as_bytes()),
            previous_version: current.into(),
            generation: String::new(),
            host_ready: false,
            carrier: None,
            carrier_close: None,
            download_meter: Default::default(),
            test_readiness: Some(ReadinessClock::new(candidate_budget)),
        },
        starts: Vec::new(),
        stops: 0,
        candidate_process: None,
        candidate_exit: None,
        candidate_phase: None,
        interrupt_at: None,
        end_candidate: EndCandidate::Never,
        obstruct_at: None,
        abort: false,
        app_arrives: false,
    };
    if start_initial {
        if let Err(error) = owner.controller.start_initial().await {
            let details = fixture_home_diagnostics(&owner.controller);
            panic!("initial fixture Home failed: {error:#}\n{details}");
        }
    }
    owner.controller.request = Some(request.clone());
    write_private(&fixture.directory.join(ACTIVE_REQUEST), &request).unwrap();
    let old = [
        fixture.binary.clone(),
        fixture.data.join("components.json"),
        fixture.data.join("sources.json"),
        installation_release_head_path(&fixture.data),
        installation_release_manifest_path(&fixture.data),
        fixture.data.join(&target),
        home.join("capsule.json"),
        home.join("browser/index.html"),
    ]
    .map(|path| {
        let bytes = fs::read(&path).unwrap();
        (path, bytes)
    })
    .to_vec();
    RestartScenario {
        fixture,
        owner,
        request,
        fetch,
        old,
    }
}

async fn late_v3_scenario(
    heavy: &crate::test_support::HeavyTestPermit,
    start_initial: bool,
) -> RestartScenario {
    let candidate = r#"#!/bin/sh
if [ "$1" = --version ]; then echo 'elastos 3.0.1'; exit 0; fi
umask 077
echo 121 > step && /bin/mv step "readiness-step-$ELASTOS_UPDATE_GENERATION"
exec /bin/sleep 2
"#;
    let versions = ("3.0.0", "3.0.1");
    let mut scenario = versioned_restart_scenario(
        heavy,
        |_| candidate.into(),
        0,
        None,
        false,
        versions,
        start_initial,
    )
    .await;
    let fixture = &scenario.fixture;
    #[cfg(feature = "passphrase-unlock")]
    {
        elastos_identity::load_or_create_did(&fixture.data).unwrap();
        crate::HomeKeyVault::unlock_for_test(&fixture.data).unwrap();
        crate::HomeKeyVault::lock(&fixture.data);
        let key = fixture
            .data
            .join("ElastOS/System/Auth/recovery-archive.key.enc");
        scenario.old.push((key.clone(), fs::read(key).unwrap()));
    }
    for (name, bytes) in [
        (
            "ElastOS/SystemServices/Wallet/wallet-key.hex",
            "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n",
        ),
        (
            "ElastOS/System/Auth/agent-records.json",
            r#"{"schema":"elastos.agent.records/v1","sequence":1,"enabled":null,"agents":[]}"#,
        ),
        (
            "ElastOS/System/Auth/bundle-revocations.json",
            r#"{"schema":"elastos.capsule.revocation-store/v1","revocations":[]}"#,
        ),
        ("capsules/by-cid/example/data", "bundle fixture"),
    ] {
        let path = fixture.data.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fixture.file(&path, bytes.as_bytes(), 0o600);
        scenario.old.push((path, bytes.as_bytes().to_vec()));
    }
    scenario
}

#[tokio::test]
async fn signed_update_reaps_late_candidate_and_keeps_failed_recovery() {
    let heavy = crate::test_support::enter_heavy_test().await;
    let mut scenario = late_v3_scenario(&heavy, false).await;
    let fixture = &scenario.fixture;
    fixture.file(&fixture.data.join("previous-fail"), b"", 0o600);
    let error = crate::update::run_restarting_update(
        &fixture.data,
        &scenario.fetch,
        scenario.request.head_cid,
        &mut scenario.owner,
    )
    .await
    .unwrap_err();
    assert_eq!(
        error.to_string(),
        "previous Home did not become ready; retain recovery journal"
    );
    assert_eq!(
        scenario.owner.candidate_phase,
        Some(RestartPhase::CandidateRunning)
    );
    assert!(
        scenario.owner.candidate_exit.is_none(),
        "candidate ran beyond 120 seconds"
    );
    assert!(scenario.owner.controller.child.is_none());
    assert!(InstallTransaction::has_pending_recovery(&fixture.binary));
    assert!(!fixture.directory.join("last-rollback.json").exists());
    for (path, bytes) in scenario.old {
        assert_eq!(fs::read(&path).unwrap(), bytes, "{}", path.display());
    }
}

#[tokio::test]
async fn signed_update_misses_startup_deadline_and_restores_v3() {
    let heavy = crate::test_support::enter_heavy_test().await;
    let mut scenario = late_v3_scenario(&heavy, true).await;
    let fixture = &scenario.fixture;
    let result = crate::update::run_restarting_update(
        &fixture.data,
        &scenario.fetch,
        scenario.request.head_cid,
        &mut scenario.owner,
    )
    .await;
    let controller = &mut scenario.owner.controller;
    controller.publish_apply_result(&result).unwrap();
    let restored = status(&fixture.data).unwrap().unwrap();
    controller.stop_child().await.unwrap();
    assert_eq!(restored.phase, "restored");
    assert_eq!(restored.current_version, "3.0.0");
    assert_eq!(
        result.unwrap_err().root_cause().to_string(),
        "Home did not become ready within 120 seconds."
    );
    assert_eq!(
        fs::read(fixture.data.join("previous-ready")).unwrap(),
        b"ready\n"
    );
    for (path, bytes) in scenario.old {
        assert_eq!(fs::read(&path).unwrap(), bytes, "{}", path.display());
    }
    assert_no_recovery_files(fixture);
    let event: Value = read_private_json(&fixture.directory.join("last-rollback.json")).unwrap();
    assert_eq!(event["event"], "update.rollback.automatic");
    assert_eq!(event["request_id"], scenario.request.id);
    assert_eq!(event["generation"], restored.generation);
}

async fn upgrade_scenario(heavy: &crate::test_support::HeavyTestPermit) -> RestartScenario {
    versioned_restart_scenario(
        heavy,
        |_| format!(
            "#!/bin/sh\nif [ \"$1\" = --version ]; then printf 'elastos 3.0.0\\n'; exit 0; fi\n{}",
            fixture_home_exec("RESTART_FIXTURE_ROLE=candidate RESTART_FIXTURE_VERSION=3.0.0 RESTART_FIXTURE_READY_DELAY=5")
        ),
        0, Some(Duration::from_secs(3)), false, ("2.0.2", "3.0.0"), true,
    ).await
}

async fn check_restored_home(
    fixture: &PrivateFixture,
    controller: &mut Controller,
    old: &[(PathBuf, Vec<u8>)],
) {
    let restored = status(&fixture.data).unwrap().unwrap();
    assert_eq!(restored.phase, "restored");
    assert_eq!(restored.current_version, "2.0.2");
    assert!(controller.host_ready);
    assert_eq!(
        restored.host_pid,
        Some(controller.child.as_ref().unwrap().pid())
    );
    controller.stop_child().await.unwrap();
    for (path, bytes) in old {
        let actual = fs::read(path).unwrap();
        assert_eq!(digest(&actual), digest(bytes), "{}", path.display());
    }
    assert_no_recovery_files(fixture);
    assert!(!fixture.directory.join(ACTIVE_REQUEST).exists());
    assert!(!update_can_roll_back(&fixture.data));
}

#[tokio::test]
async fn pre_cutover_apply_restores_202_when_300_misses_readiness() {
    let heavy = crate::test_support::enter_heavy_test().await;
    let mut scenario = upgrade_scenario(&heavy).await;
    let fixture = &scenario.fixture;
    fs::create_dir(fixture.data.join("Users")).unwrap();
    let user_files = [
        ("owner-data", b"owner data before update\n".as_slice()),
        ("Users/note.bin", b"\x00\xffsaved note\x00".as_slice()),
    ];
    for (name, bytes) in user_files {
        fixture.file(&fixture.data.join(name), bytes, 0o600);
    }
    let (endpoint, serving) =
        serve_restart_update(fixture, &scenario.request, &scenario.fetch).await;
    // The local source fixture installs its loopback ticket before the update.
    let sources = crate::sources::trusted_sources_path(&fixture.data);
    let old = &mut scenario.old;
    old.iter_mut().find(|(path, _)| path == &sources).unwrap().1 = fs::read(&sources).unwrap();
    let mut controller = scenario.owner.controller;
    let result = crate::update::on_heap(|| controller.apply()).await;
    endpoint.close().await;
    serving.await.unwrap();
    controller.publish_apply_result(&result).unwrap();
    let error = format!("{:#}", result.unwrap_err());
    assert!(
        error.contains("Home did not become ready within 3 seconds"),
        "{error}"
    );
    assert_eq!(
        fs::read(fixture.data.join("candidate-starts")).unwrap(),
        b"start\n"
    );
    assert!(!fixture.data.join("candidate-ready").exists());
    controller.finish_request().unwrap();
    check_restored_home(fixture, &mut controller, old).await;
    for (name, bytes) in user_files {
        assert_eq!(fs::read(fixture.data.join(name)).unwrap(), bytes, "{name}");
    }
}

#[tokio::test]
async fn pre_cutover_apply_restores_202_when_300_finds_an_older_linux() {
    let heavy = crate::test_support::enter_heavy_test().await;
    let mut scenario = versioned_restart_scenario(
        &heavy,
        |_| format!(
            "#!/bin/sh\nif [ \"$1\" = --version ]; then printf 'elastos 3.0.0\\n'; exit 0; fi\n{}",
            fixture_home_exec("RESTART_FIXTURE_ROLE=candidate RESTART_FIXTURE_VERSION=3.0.0 RESTART_FIXTURE_LANDLOCK=2")
        ),
        0, None, false, ("2.0.2", "3.0.0"), true,
    ).await;
    let fixture = &scenario.fixture;
    fs::create_dir(fixture.data.join("Users")).unwrap();
    let note = fixture.data.join("Users/note.bin");
    fixture.file(&note, b"\x00\xffsaved note\x00", 0o600);
    let (endpoint, serving) =
        serve_restart_update(fixture, &scenario.request, &scenario.fetch).await;
    // The local source fixture installs its loopback ticket before the update.
    let sources = crate::sources::trusted_sources_path(&fixture.data);
    let old = &mut scenario.old;
    old.iter_mut().find(|(path, _)| path == &sources).unwrap().1 = fs::read(&sources).unwrap();
    let mut controller = scenario.owner.controller;
    let result = crate::update::on_heap(|| controller.apply()).await;
    endpoint.close().await;
    serving.await.unwrap();
    controller.publish_apply_result(&result).unwrap();
    let error = format!("{:#}", result.unwrap_err());
    // The new release ended by itself. It was neither ready nor waited for.
    assert!(
        error.contains("Home exited before it became ready."),
        "{error}"
    );
    let log = fs::read_to_string(fixture.directory.join(RUNTIME_LOG)).unwrap();
    assert!(log.contains("needs Linux 6.2 or newer"), "{log}");
    for name in ["candidate-starts", "candidate-ready"] {
        assert!(!fixture.data.join(name).exists(), "{name}");
    }
    controller.finish_request().unwrap();
    check_restored_home(fixture, &mut controller, old).await;
    assert_eq!(fs::read(&note).unwrap(), b"\x00\xffsaved note\x00");
}

#[tokio::test]
async fn pre_cutover_controller_loss_recovers_202_or_retains_an_unreceipted_claim() {
    use crate::update::RestartOwner;
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Crash {
        Staging,
        Prepared,
        Committing,
        Pending,
        Claimed,
        Running,
        Restoring,
    }
    use Crash::*;
    let heavy = crate::test_support::enter_heavy_test().await;
    for crash in [
        Staging, Prepared, Committing, Pending, Claimed, Running, Restoring,
    ] {
        let scenario = upgrade_scenario(&heavy).await;
        let fixture = &scenario.fixture;
        let data = &fixture.data;
        let mut owner = scenario.owner;
        owner.interrupt_at = Some(RestartPhase::CandidatePending);
        let head = scenario.request.head_cid;
        // The updater dies at this point. An error there would let it go back itself.
        let run = crate::update::run_restarting_update(data, &scenario.fetch, head, &mut owner);
        let stopped = futures_util::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(run))
            .await
            .unwrap_err();
        assert_eq!(panic_text(stopped), "fixture stopped before activation");
        let tx = InstallTransaction::acquire(data, &fixture.binary).unwrap();
        assert_eq!(
            tx.restart_record().unwrap().phase,
            RestartPhase::CandidatePending
        );
        assert!(update_can_roll_back(data));
        match crash {
            Staging | Prepared => tx.interrupt_before_restart_plan(crash == Staging),
            Committing => {
                tx.interrupt_activation();
                assert_ne!(
                    fs::read(&fixture.binary).unwrap(),
                    fs::read(fixture.controller()).unwrap()
                );
            }
            Pending | Claimed | Running | Restoring => {
                tx.commit_checked(|| Ok(())).unwrap();
                crate::update::verify_restart_support(&tx).unwrap();
                assert_eq!(
                    fs::read(data.join("bin/fixture-provider")).unwrap(),
                    b"new support"
                );
                if crash == Restoring {
                    tx.interrupt_restoration();
                } else if matches!(crash, Claimed | Running) {
                    let claim = tx.claim_start(false).unwrap();
                    assert!(update_can_roll_back(data));
                    if crash == Running {
                        // Hold the real child at its readiness barrier until the controller dies.
                        owner.controller.test_readiness = None;
                        tokio::select! {
                            result = owner.controller.start(&tx, claim) => panic!("unexpected readiness result: {result:?}"),
                            _ = wait_for_fixture("candidate start", || data.join("candidate-starts").exists()) => {}
                        }
                        let running = tx.restart_record().unwrap();
                        assert_eq!(running.phase, RestartPhase::CandidateRunning);
                        let child = owner.controller.child.take().unwrap();
                        let pid = child.pid();
                        assert_eq!(running.pid, Some(pid));
                        assert!(!data.join("candidate-ready").exists());
                        assert!(update_can_roll_back(data));
                        // OwnedChild kills its group and reaps the child on controller loss.
                        drop(child);
                        let birth = running.process_start.unwrap();
                        assert!(child::generation_gone(pid, &birth).unwrap());
                    }
                }
            }
        }
        drop(tx);
        drop(owner);
        assert!(update_can_roll_back(data), "{crash:?}");
        let mut controller = retained_controller(fixture);
        if crash == Claimed {
            let before = fixture.snapshot();
            let error = controller.reconcile_pending().await.unwrap_err();
            assert!(error
                .to_string()
                .contains("claimed without a process receipt"));
            assert_eq!(fixture.snapshot(), before);
            assert!(controller.child.is_none());
            continue;
        }
        controller.reconcile_pending().await.unwrap();
        controller.complete_reconciliation().await.unwrap();
        check_restored_home(fixture, &mut controller, &scenario.old).await;
        assert_eq!(
            fs::read(data.join("owner-data")).unwrap(),
            b"new owner data"
        );
    }
}

fn crash_candidate(_: &PrivateFixture) -> String {
    "#!/bin/sh\nif [ \"$1\" = --version ]; then printf 'elastos 0.7.1\\n'; exit 0; fi\nprintf 'candidate\\n' >> candidate-starts\nprintf 'candidate start evidence\\n' >&2\nexit 7\n".into()
}

async fn real_controller_restart_failure(failure: &str, previous_delay: u64) {
    let _heavy = crate::test_support::enter_heavy_test().await;
    let RestartScenario {
        fixture,
        mut owner,
        request,
        fetch,
        old,
    } = restart_scenario(&_heavy,
        |fixture| match failure {
            // A real interpreter admits --version, then disappears before the Home exec.
            // Signed candidate bytes remain unchanged throughout activation and rollback.
            "loader" => {
                let interpreter = fixture.data.join("candidate-interpreter");
                symlink("/bin/sh", &interpreter).unwrap();
                format!(
                    "#!{}\n/bin/rm {}\nprintf 'elastos 0.7.1\\n'\n",
                    interpreter.display(),
                    shell_quote(interpreter.to_str().unwrap())
                )
            }
            "crash" => crash_candidate(fixture),
            _ => "#!/bin/sh\nif [ \"$1\" = --version ]; then printf 'elastos 0.7.1\\n'; exit 0; fi\nprintf 'candidate\\n' >> candidate-starts\nprintf 'candidate start evidence\\n' >&2\numask 077\nprintf '3' > readiness-step-pending\n/bin/mv readiness-step-pending \"readiness-step-$ELASTOS_UPDATE_GENERATION\"\nexec /bin/sleep 60\n".into(),
        },
        previous_delay,
        Some(Duration::from_secs(3)),
    )
    .await;
    let interpreter = fixture.data.join("candidate-interpreter");
    let clock = owner.controller.test_readiness.as_ref().unwrap().clone();
    let started = clock.now();
    let result =
        crate::update::run_restarting_update(&fixture.data, &fetch, request.head_cid, &mut owner)
            .await;
    assert!(clock.now() - started >= Duration::from_secs(previous_delay));
    owner.controller.publish_apply_result(&result).unwrap();
    let error = format!("{:#}", result.unwrap_err());
    assert!(
        error.contains("previous release restored and Home restarted; user data preserved"),
        "{error}"
    );
    match failure {
        "loader" => {
            assert!(error.contains("spawn owned update child"), "{error}");
            assert!(owner.candidate_process.is_none());
            assert_eq!(
                owner.candidate_phase,
                Some(RestartPhase::CandidateStartClaimed)
            );
            assert!(!interpreter.exists());
        }
        "crash" => {
            assert!(error.contains("Home exited"), "{error}");
            assert_eq!(owner.candidate_exit.unwrap().code(), Some(7));
            assert!(matches!(
                owner.candidate_phase,
                Some(RestartPhase::CandidateStartClaimed | RestartPhase::CandidateRunning)
            ));
        }
        "hung" => {
            assert!(
                error.contains("Home did not become ready within 3 seconds"),
                "{error}"
            );
            assert!(owner.candidate_exit.is_none());
            assert_eq!(owner.candidate_phase, Some(RestartPhase::CandidateRunning));
        }
        _ => unreachable!(),
    }
    assert_eq!(
        owner.starts,
        [
            RestartPhase::CandidateStartClaimed,
            RestartPhase::PreviousStartClaimed
        ]
    );
    assert_eq!(owner.stops, 2);
    assert!(owner.controller.host_ready);
    let restored_pid = owner.controller.child.as_ref().unwrap().pid();
    let restored_birth = process_start(restored_pid).unwrap();
    assert!(owner
        .controller
        .child
        .as_ref()
        .unwrap()
        .observed_exit()
        .unwrap()
        .is_none());
    let projected = status(&fixture.data).unwrap().unwrap();
    assert_eq!(projected.phase, "restored");
    assert_eq!(projected.current_version, "0.7.0");
    assert_eq!(projected.host_pid, Some(restored_pid));
    assert_eq!(
        projected.message,
        "The updated Home could not start. Your previous release is ready. Check the update again."
    );
    assert_eq!(
        fs::read(fixture.data.join("previous-starts")).unwrap(),
        b"start\n"
    );
    assert_eq!(
        fs::read(fixture.data.join("previous-ready")).unwrap(),
        b"ready\n"
    );
    if failure != "loader" {
        assert_eq!(
            fs::read(fixture.data.join("candidate-starts")).unwrap(),
            b"candidate\n"
        );
    }
    // The failed update start's log survives the rollback start that followed it.
    let log = fs::read_to_string(fixture.directory.join(RUNTIME_LOG)).unwrap();
    let first = log.find("=== Home 0.7.0 start; generation ").unwrap();
    let update = log
        .find("=== Home 0.7.1 update start; generation ")
        .unwrap();
    let rollback = log
        .find("=== Home 0.7.0 rollback start; generation ")
        .unwrap();
    assert!(first < update && update < rollback, "{log}");
    if failure != "loader" {
        let evidence = log.find("candidate start evidence").unwrap();
        assert!(update < evidence && evidence < rollback, "{log}");
    }
    if let Some((pid, birth)) = &owner.candidate_process {
        if let Some(birth) = birth {
            assert!(child::generation_gone(*pid, birth).unwrap());
        }
        assert_eq!(
            child::observe_exit(*pid).unwrap_err().raw_os_error(),
            Some(libc::ECHILD)
        );
        assert!(child::group_descendants(*pid).unwrap().is_empty());
    }
    for (path, bytes) in old {
        assert_eq!(fs::read(&path).unwrap(), bytes, "{}", path.display());
    }
    assert_eq!(
        fs::read(fixture.data.join("owner-data")).unwrap(),
        b"new owner data"
    );
    assert_no_recovery_files(&fixture);
    // Repeated controller reconciliation retains the ready Home and consumes no new start.
    for _ in 0..2 {
        owner.controller.reconcile_pending().await.unwrap();
        owner.controller.complete_reconciliation().await.unwrap();
        assert_eq!(owner.controller.child.as_ref().unwrap().pid(), restored_pid);
        assert_eq!(status(&fixture.data).unwrap().unwrap().phase, "restored");
        assert!(!fixture.directory.join(ACTIVE_REQUEST).exists());
        assert_eq!(
            fs::read(fixture.data.join("previous-starts")).unwrap(),
            b"start\n"
        );
    }
    owner.controller.stop_child().await.unwrap();
    assert!(child::generation_gone(restored_pid, &restored_birth).unwrap());
    assert!(crate::host_lock::active_host_process(&fixture.data)
        .unwrap()
        .is_none());
}

fn assert_no_recovery_files(fixture: &PrivateFixture) {
    for parent in [&fixture.data, &fixture.data.join("installation")] {
        for name in [
            ".elastos.update-journal.json",
            ".elastos.update-journal.tmp",
            ".elastos.update-stage",
            ".elastos.update-rollback",
            ".elastos.update-support",
        ] {
            assert!(
                !parent.join(name).exists(),
                "{}",
                parent.join(name).display()
            );
        }
    }
    assert!(!InstallTransaction::has_pending_recovery(&fixture.binary));
}

/// Home answers its last check in time, but the deadline passes before the
/// controller uses that answer. The release is late: roll it back.
#[tokio::test]
async fn a_home_proved_ready_just_after_the_deadline_is_rolled_back() {
    let heavy = crate::test_support::enter_heavy_test().await;
    let mut scenario = restart_scenario(
        &heavy,
        |_| {
            format!(
                "#!/bin/sh\nif [ \"$1\" = --version ]; then printf 'elastos 0.7.1\\n'; exit 0; fi\n{}",
                fixture_home_exec("RESTART_FIXTURE_ROLE=candidate RESTART_FIXTURE_VERSION=0.7.1")
            )
        },
        0,
        None,
    )
    .await;
    let clock = scenario.owner.controller.test_readiness.clone().unwrap();
    *clock.after_proof.lock().unwrap() = Some(READY_TIMEOUT);
    let fixture = &scenario.fixture;
    let result = crate::update::run_restarting_update(
        &fixture.data,
        &scenario.fetch,
        scenario.request.head_cid,
        &mut scenario.owner,
    )
    .await;
    let controller = &mut scenario.owner.controller;
    controller.publish_apply_result(&result).unwrap();
    let restored = status(&fixture.data).unwrap().unwrap();
    controller.stop_child().await.unwrap();
    assert!(
        fixture.data.join("candidate-ready").exists(),
        "the new Home never became ready, so this proves nothing"
    );
    assert_eq!(
        result.unwrap_err().root_cause().to_string(),
        "Home did not become ready within 120 seconds."
    );
    assert_eq!(restored.phase, "restored");
    assert_eq!(restored.current_version, "0.7.0");
    for (path, bytes) in scenario.old {
        assert_eq!(fs::read(&path).unwrap(), bytes, "{}", path.display());
    }
}

async fn ready_candidate_scenario(
    heavy: &crate::test_support::HeavyTestPermit,
    end: EndCandidate,
) -> RestartScenario {
    let mut scenario = restart_scenario(
        heavy,
        |_| {
            format!(
                "#!/bin/sh\nif [ \"$1\" = --version ]; then printf 'elastos 0.7.1\\n'; exit 0; fi\n{}",
                fixture_home_exec("RESTART_FIXTURE_ROLE=candidate RESTART_FIXTURE_VERSION=0.7.1")
            )
        },
        0,
        None,
    )
    .await;
    scenario.owner.end_candidate = end;
    scenario
}

type Stored = std::result::Result<crate::stage_cmd::Staged, crate::bundle_admission::BundleRefusal>;

/// An app that Home checked before the update is stored while the update stops
/// that Home. Another try comes before the new one is recorded as good.
struct AppArrives<'a> {
    owner: &'a mut RealRestartOwner,
    store: Box<dyn Fn() -> tokio::task::JoinHandle<Stored> + Send + Sync>,
    /// The first one waits for this lock with its files checked.
    checked: Option<(
        crate::provider_install::ProviderLifecycle,
        tokio::task::JoinHandle<Stored>,
    )>,
    stored: Vec<Stored>,
}

impl crate::update::RestartOwner for AppArrives<'_> {
    fn progress(&self, phase: &str, message: &str) -> Result<()> {
        self.owner.progress(phase, message)
    }
    fn download_plan(&self, completed: u64, total: Option<u64>) -> Result<()> {
        self.owner.download_plan(completed, total)
    }
    fn plan(&self, support: String, previous: &str, candidate: &str) -> Result<RestartPlan> {
        self.owner.plan(support, previous, candidate)
    }
    fn started_home_runs(&self) -> Result<()> {
        self.owner.started_home_runs()
    }
    fn stop<'a>(
        &'a mut self,
    ) -> Pin<Box<dyn std::future::Future<Output = Result<()>> + Send + 'a>> {
        Box::pin(async move {
            if let Some((held, first)) = self.checked.take() {
                drop(held);
                self.stored.push(first.await?);
            }
            self.owner.stop().await
        })
    }
    fn start<'a>(
        &'a mut self,
        transaction: &'a InstallTransaction,
        record: RestartRecord,
    ) -> Pin<Box<dyn std::future::Future<Output = Result<()>> + Send + 'a>> {
        Box::pin(async move {
            self.owner.start(transaction, record).await?;
            self.stored.push((self.store)().await?);
            Ok(())
        })
    }
}

/// An app that arrives while Home is updated does not keep Home closed: it is
/// refused until the new Home is recorded as good, and stored afterwards.
#[tokio::test]
async fn an_app_that_arrives_during_an_update_waits_and_home_opens() {
    use crate::bundle_admission::{tests::signed, BundleRefusal};
    let heavy = crate::test_support::enter_heavy_test().await;
    let mut scenario = ready_candidate_scenario(&heavy, EndCandidate::Never).await;
    let data = scenario.fixture.data.clone();
    let publisher = ed25519_dalek::SigningKey::from_bytes(&[0x5a; 32]);
    let work = tempfile::tempdir().unwrap();
    let app = |name: &str| {
        let folder = work.path().join(name);
        fs::create_dir(&folder).unwrap();
        let manifest = crate::runtime::tests::component_manifest_json(name);
        let mut manifest: Value = serde_json::from_str(&manifest).unwrap();
        elastos_common::name_app_interfaces_in(&mut manifest);
        fs::write(folder.join("capsule.json"), manifest.to_string()).unwrap();
        let wat = include_str!("../../../../tests/fixtures/components/v2-resident.wat");
        let program = wat::parse_str(wat).unwrap();
        fs::write(folder.join("app.component.wasm"), program).unwrap();
        let cid = crate::stage_cmd::bundle_cid(&folder).unwrap();
        let signature = work.path().join(format!("{name}.sig.json"));
        fs::write(&signature, signed(&cid, &publisher)).unwrap();
        (folder, signature)
    };
    crate::bundle_start_tests::write_approved_publishers_config(&data, &[&publisher]);
    let (runtime, _dir) = crate::runtime::tests::test_runtime().await;
    let admission = runtime.configure_capsule_admission(&data, &[], false);
    admission.await.unwrap();
    // Before the update this Home stores an app.
    let (folder, signature) = app("before");
    crate::stage_cmd::stage_bundle(&runtime, &data, &folder, &signature)
        .await
        .unwrap();
    let held = crate::provider_install::lock_lifecycle(&data)
        .await
        .unwrap();
    let users = crate::provider_install::lifecycle_users(&data);
    let (runtime, meanwhile, home) = (Arc::new(runtime), app("meanwhile"), data.clone());
    let store = move || {
        let (runtime, (folder, signature)) = (runtime.clone(), meanwhile.clone());
        let home = home.clone();
        tokio::spawn(async move {
            crate::stage_cmd::stage_bundle(&runtime, &home, &folder, &signature).await
        })
    };
    let first = store();
    wait_for_fixture("the app is checked", || {
        crate::provider_install::lifecycle_users(&data) > users
    })
    .await;
    let mut owner = AppArrives {
        owner: &mut scenario.owner,
        store: Box::new(store),
        checked: Some((held, first)),
        stored: Vec::new(),
    };
    let head = scenario.request.head_cid;
    let result =
        crate::update::run_restarting_update(&data, &scenario.fetch, head, &mut owner).await;
    let AppArrives { store, stored, .. } = owner;
    let controller = &mut scenario.owner.controller;
    controller.publish_apply_result(&result).unwrap();
    let now = status(&data).unwrap().unwrap();
    let (runs, open) = (controller.host_ready, controller.child.is_some());
    controller.stop_child().await.unwrap();
    result.unwrap();
    assert!(runs && open, "no Home runs after the update");
    assert_eq!(
        (now.phase.as_str(), now.current_version.as_str()),
        ("updated", "0.7.1")
    );
    let waits = || Stored::Err(BundleRefusal::HomeIsUpdating);
    assert_eq!(stored, [waits(), waits()]);
    assert_no_recovery_files(&scenario.fixture);
    assert!(store().await.unwrap().unwrap().files_written);
}

/// A new Home answers, but is not proven good: it ends before the first record,
/// at the decision or while the second record is saved, or a record may not
/// last. The previous release comes back by itself each time, also when the file
/// already says ready and the first try to take that back is not saved.
#[tokio::test]
async fn a_home_not_proven_good_after_its_record_is_rolled_back() {
    use crate::install_transaction::{JournalFault::*, JOURNAL_FAULTS};
    use EndCandidate::*;
    let (undecided, ready) = ("candidate_undecided", "candidate_ready");
    const ENDED: &str = "Home ended before it was recorded as ready.";
    const LOST: &str = "fixture lost the journal folder's sync";
    const UNSAVED: &str = "fixture could not save the journal";
    let heavy = crate::test_support::enter_heavy_test().await;
    for (end, faults, reason) in [
        (BeforeTheRecord, vec![], ENDED),
        (AtTheDecision, vec![], ENDED),
        (AfterTheRecord, vec![], ENDED),
        (Never, vec![(undecided, 0, NotSaved)], UNSAVED),
        (Never, vec![(undecided, 0, SyncLost)], LOST),
        (Never, vec![(ready, 0, NotSaved)], UNSAVED),
        (Never, vec![(ready, 0, SyncLost)], LOST),
        (AfterTheRecord, vec![(undecided, 1, NotSaved)], ENDED),
    ] {
        let case = format!("{faults:?} {reason}");
        let mut scenario = ready_candidate_scenario(&heavy, end).await;
        JOURNAL_FAULTS.with(|slot| *slot.borrow_mut() = faults);
        let fixture = &scenario.fixture;
        let result = crate::update::run_restarting_update(
            &fixture.data,
            &scenario.fetch,
            scenario.request.head_cid,
            &mut scenario.owner,
        )
        .await;
        let left = JOURNAL_FAULTS.with(|slot| slot.take());
        assert!(left.is_empty(), "{case}: {left:?} never happened");
        let owner = &mut scenario.owner;
        owner.controller.publish_apply_result(&result).unwrap();
        let restored = status(&fixture.data).unwrap().unwrap();
        owner.controller.stop_child().await.unwrap();
        assert!(
            fixture.data.join("candidate-ready").exists(),
            "{case}: the new Home never became ready, so this proves nothing"
        );
        assert_eq!(
            result.unwrap_err().root_cause().to_string(),
            reason,
            "{case}"
        );
        assert_eq!(
            owner.starts,
            [
                RestartPhase::CandidateStartClaimed,
                RestartPhase::PreviousStartClaimed
            ],
            "{case}"
        );
        assert_eq!(restored.phase, "restored", "{case}");
        assert_eq!(restored.current_version, "0.7.0", "{case}");
        assert_no_recovery_files(fixture);
        for (path, bytes) in scenario.old {
            assert_eq!(fs::read(&path).unwrap(), bytes, "{case} {}", path.display());
        }
    }
}

/// Nothing of the installed release has changed when the updater cannot stop Home
/// for good, or when another program of this Home takes its place in that moment.
/// Then nothing is left to recover, and the version that worked starts again. Also a
/// start of the new release that cannot be recorded goes back in the same run.
#[tokio::test]
async fn an_update_that_cannot_go_on_leaves_the_version_that_worked() {
    use crate::install_transaction::{JournalFault::NotSaved, JOURNAL_FAULTS};
    struct Taken<'a> {
        owner: &'a mut RealRestartOwner,
        refuse: bool,
        held: Option<crate::host_lock::FileLock>,
    }
    impl crate::update::RestartOwner for Taken<'_> {
        fn progress(&self, phase: &str, message: &str) -> Result<()> {
            self.owner.progress(phase, message)
        }
        fn download_plan(&self, completed: u64, total: Option<u64>) -> Result<()> {
            self.owner.download_plan(completed, total)
        }
        fn plan(&self, support: String, previous: &str, candidate: &str) -> Result<RestartPlan> {
            self.owner.plan(support, previous, candidate)
        }
        fn started_home_runs(&self) -> Result<()> {
            self.owner.started_home_runs()
        }
        fn stop<'a>(
            &'a mut self,
        ) -> Pin<Box<dyn std::future::Future<Output = Result<()>> + Send + 'a>> {
            Box::pin(async move {
                self.owner.stop().await?;
                anyhow::ensure!(!self.refuse, "fixture could not stop Home");
                let data = &self.owner.controller.receipt.data_dir;
                self.held = Some(crate::host_lock::acquire_host_process_lock(
                    data, "update", "another",
                )?);
                Ok(())
            })
        }
        fn start<'a>(
            &'a mut self,
            _transaction: &'a InstallTransaction,
            _record: RestartRecord,
        ) -> Pin<Box<dyn std::future::Future<Output = Result<()>> + Send + 'a>> {
            unreachable!("nothing was activated")
        }
    }
    let heavy = crate::test_support::enter_heavy_test().await;
    for refuse in [true, false] {
        let mut scenario = ready_candidate_scenario(&heavy, EndCandidate::Never).await;
        let fixture = &scenario.fixture;
        let mut taken = Taken {
            owner: &mut scenario.owner,
            refuse,
            held: None,
        };
        let error = crate::update::run_restarting_update(
            &fixture.data,
            &scenario.fetch,
            scenario.request.head_cid,
            &mut taken,
        )
        .await
        .unwrap_err();
        let reason = if refuse {
            "could not stop"
        } else {
            "already owns"
        };
        assert!(format!("{error:#}").contains(reason), "{error:#}");
        drop(taken);
        assert_no_recovery_files(fixture);
        for (path, bytes) in &scenario.old {
            assert_eq!(&fs::read(path).unwrap(), bytes, "{}", path.display());
        }
        let mut next = idle_controller(fixture);
        next.reconcile_pending().await.unwrap();
        next.complete_reconciliation().await.unwrap();
        assert!(
            next.host_ready,
            "{reason}: the version that worked is closed"
        );
        next.stop_child().await.unwrap();
    }

    let mut scenario = ready_candidate_scenario(&heavy, EndCandidate::Never).await;
    let claimed = "candidate_start_claimed";
    JOURNAL_FAULTS.with(|slot| *slot.borrow_mut() = vec![(claimed, 0, NotSaved)]);
    let fixture = &scenario.fixture;
    let result = crate::update::run_restarting_update(
        &fixture.data,
        &scenario.fetch,
        scenario.request.head_cid,
        &mut scenario.owner,
    )
    .await;
    assert!(JOURNAL_FAULTS.with(|slot| slot.take()).is_empty());
    assert!(result.is_err());
    assert_eq!(scenario.owner.starts, [RestartPhase::PreviousStartClaimed]);
    assert!(scenario.owner.controller.host_ready);
    assert_no_recovery_files(fixture);
    for (path, bytes) in &scenario.old {
        assert_eq!(&fs::read(path).unwrap(), bytes, "{}", path.display());
    }
    scenario.owner.controller.stop_child().await.unwrap();
}

/// System has the update, in its queue or under way. A terminal update or Undo that
/// begins beside it, or that has downloaded meanwhile, changes nothing and says so.
/// Without an updater the request holds nothing back.
#[tokio::test]
async fn a_terminal_update_waits_for_the_update_that_system_started() {
    async fn command(
        data: &Path,
        head: &str,
        fetch: &crate::update::FetchFn,
        undo: bool,
        check: bool,
    ) -> Result<()> {
        crate::update::run_update_for_data_dir(
            data,
            fetch,
            None,
            check,
            Some(head.into()),
            "0.7.0",
            true,
            undo,
            false,
        )
        .await
    }
    const WAITS: &str = "Home is installing an update that was started in This Home. Let it finish, then run this command again. Nothing was changed.";
    let heavy = crate::test_support::enter_heavy_test().await;
    let scenario = ready_candidate_scenario(&heavy, EndCandidate::Never).await;
    let (fixture, mut owner) = (scenario.fixture, scenario.owner);
    owner.controller.stop_child().await.unwrap();
    let queue = fixture.directory.join(REQUEST);
    let active = fixture.directory.join(ACTIVE_REQUEST);
    let head = scenario.request.head_cid.clone();
    let untouched = |case: &str| {
        for (path, bytes) in &scenario.old {
            assert_eq!(&fs::read(path).unwrap(), bytes, "{case} {}", path.display());
        }
        assert!(!InstallTransaction::has_pending_recovery(&fixture.binary));
    };
    let never: crate::update::FetchFn = Box::new(|_| panic!("the command downloads"));
    {
        let _updater = acquire_lease(&fixture.directory).unwrap();
        for (request, waiting) in [("active", &active), ("queued", &queue)] {
            if request == "queued" {
                fs::rename(&active, &queue).unwrap();
            }
            for undo in [false, true] {
                let error = command(&fixture.data, &head, &never, undo, false)
                    .await
                    .unwrap_err();
                assert_eq!(format!("{error:#}"), WAITS, "{request} undo={undo}");
            }
            assert!(waiting.exists());
            untouched(request);
        }
        // A look for updates changes nothing, so it is not refused.
        command(&fixture.data, &head, &scenario.fetch, false, true)
            .await
            .unwrap();
        fs::remove_file(&queue).unwrap();
    }

    // The command began first. The owner approves in System while it downloads.
    let updater = std::sync::Arc::new(std::sync::Mutex::new(None));
    let (started, directory, request) = (
        updater.clone(),
        fixture.directory.clone(),
        scenario.request.clone(),
    );
    let inner = std::sync::Arc::new(scenario.fetch);
    let beside = inner.clone();
    let fetch: crate::update::FetchFn = Box::new(move |cid| {
        let mut started = started.lock().unwrap();
        if started.is_none() {
            write_private(&directory.join(ACTIVE_REQUEST), &request).unwrap();
            *started = Some(acquire_lease(&directory).unwrap());
        }
        beside(cid)
    });
    let error = command(&fixture.data, &head, &fetch, false, false)
        .await
        .unwrap_err();
    assert_eq!(format!("{error:#}"), WAITS);
    untouched("approved meanwhile");

    // The updater is gone. Its request stays for the next start of Home.
    updater.lock().unwrap().take();
    command(&fixture.data, &head, &inner, false, false)
        .await
        .unwrap();
    assert_ne!(fs::read(&fixture.binary).unwrap(), scenario.old[0].1);
    assert!(active.exists());
    drop(heavy);
}

/// Home ends while the updater downloads. The answer to a failed update then does
/// not say that Home goes on, and the updater lets go of this Home.
#[tokio::test]
async fn a_home_that_ended_during_the_download_is_not_called_unchanged() {
    let heavy = crate::test_support::enter_heavy_test().await;
    let mut scenario = ready_candidate_scenario(&heavy, EndCandidate::Never).await;
    let controller = &mut scenario.owner.controller;
    controller.publish("downloading", "fixture").unwrap();
    end_child(controller).unwrap();
    let failed = Err(anyhow::anyhow!(crate::update::UpdateSourceUnavailable));
    assert!(controller.settle_apply(failed).await.is_err());
    let told = status(&scenario.fixture.data).unwrap().unwrap();
    assert_eq!(told.phase, "failed");
    assert!(!told.message.contains("unchanged"), "{}", told.message);
    assert!(
        told.message.contains("Run `elastos home --browser`"),
        "{}",
        told.message
    );
    controller.stop_child().await.unwrap();
}

/// An app of another publisher finishes installing while Home restarts for an
/// update. Home comes back with the new release, or with the previous one when
/// the new one fails, and the app is there.
#[tokio::test]
async fn an_app_that_arrives_during_the_restart_does_not_keep_home_closed() {
    let heavy = crate::test_support::enter_heavy_test().await;
    for (end, phase, version) in [
        (EndCandidate::Never, "updated", "0.7.1"),
        (EndCandidate::BeforeTheRecord, "restored", "0.7.0"),
    ] {
        let mut scenario = ready_candidate_scenario(&heavy, end).await;
        scenario.owner.app_arrives = true;
        let fixture = &scenario.fixture;
        let result = crate::update::run_restarting_update(
            &fixture.data,
            &scenario.fetch,
            scenario.request.head_cid,
            &mut scenario.owner,
        )
        .await;
        let controller = &mut scenario.owner.controller;
        controller.publish_apply_result(&result).unwrap();
        let after = status(&fixture.data).unwrap().unwrap();
        assert_eq!(after.phase, phase, "{result:?}");
        assert_eq!(after.current_version, version);
        assert!(controller.child.is_some(), "{phase}: Home is closed");
        controller.stop_child().await.unwrap();
        assert_no_recovery_files(fixture);
        assert_eq!(
            fs::read(fixture.data.join(ARRIVED_APP)).unwrap(),
            b"arrived app"
        );
    }
}

/// The controller itself dies at each write of the two records. The next start
/// keeps the new release only when "ready" is on disk; it was decided then.
#[tokio::test]
async fn a_controller_that_dies_at_either_record_leaves_no_undecided_release() {
    use crate::install_transaction::{JournalFault::*, JOURNAL_FAULTS};
    use RestartPhase::{CandidateReady, CandidateRunning, CandidateUndecided};
    let heavy = crate::test_support::enter_heavy_test().await;
    for (phase, fault, recorded) in [
        ("candidate_undecided", StopBefore, CandidateRunning),
        ("candidate_undecided", StopAfter, CandidateUndecided),
        ("candidate_ready", StopBefore, CandidateUndecided),
        ("candidate_ready", StopAfter, CandidateReady),
    ] {
        let case = format!("{fault:?} {phase:?}");
        let RestartScenario {
            fixture,
            mut owner,
            request,
            fetch,
            old,
            ..
        } = ready_candidate_scenario(&heavy, EndCandidate::Never).await;
        let data = fixture.data.clone();
        let stopped = tokio::spawn(async move {
            JOURNAL_FAULTS.with(|slot| *slot.borrow_mut() = vec![(phase, 0, fault)]);
            let _ =
                crate::update::run_restarting_update(&data, &fetch, request.head_cid, &mut owner)
                    .await;
        })
        .await
        .expect_err("the fixture controller did not stop at its record");
        assert!(stopped.is_panic(), "{case}");
        let transaction = InstallTransaction::acquire(&fixture.data, &fixture.binary).unwrap();
        assert_eq!(
            transaction.restart_record().unwrap().phase,
            recorded,
            "{case}"
        );
        drop(transaction);
        assert!(update_can_roll_back(&fixture.data), "{case}");
        let mut next = retained_controller(&fixture);
        next.reconcile_pending().await.unwrap();
        let kept = recorded == CandidateReady;
        assert_eq!(next.child.is_none(), kept, "{case}");
        if next.child.is_some() {
            next.stop_child().await.unwrap();
        }
        assert_no_recovery_files(&fixture);
        assert_eq!(
            installed_source(&fixture.data).unwrap().installed_version,
            if kept { "0.7.1" } else { "0.7.0" },
            "{case}"
        );
        for (path, bytes) in old {
            // Some files are the same in both releases; the program never is.
            if path == fixture.binary || !kept {
                assert_eq!(
                    fs::read(&path).unwrap() == bytes,
                    !kept,
                    "{case} {}",
                    path.display()
                );
            }
        }
    }
}

/// The previous Home is back, but its record is not saved. That start failed
/// too: the controller stops it and ends, so the advised next start works. In a
/// recovery the same failure is tried again.
#[tokio::test]
async fn a_previous_home_without_its_record_is_stopped_and_started_again() {
    use crate::install_transaction::{JournalFault, JOURNAL_FAULTS};
    let heavy = crate::test_support::enter_heavy_test().await;
    let unsaved = || {
        JOURNAL_FAULTS
            .with(|slot| *slot.borrow_mut() = vec![("previous_ready", 0, JournalFault::SyncLost)])
    };
    for in_recovery in [false, true] {
        let RestartScenario {
            fixture,
            mut owner,
            request,
            fetch,
            old,
            ..
        } = ready_candidate_scenario(&heavy, EndCandidate::AtTheDecision).await;
        if in_recovery {
            let data = fixture.data.clone();
            let stopped = tokio::spawn(async move {
                JOURNAL_FAULTS.with(|slot| {
                    *slot.borrow_mut() = vec![("candidate_undecided", 0, JournalFault::StopAfter)]
                });
                let _ = crate::update::run_restarting_update(
                    &data,
                    &fetch,
                    request.head_cid,
                    &mut owner,
                )
                .await;
            })
            .await
            .expect_err("the fixture controller did not stop at its record");
            assert!(stopped.is_panic());
            unsaved();
        } else {
            // The first try to take the record back is not saved either; the
            // second one, after the Home is stopped, is.
            JOURNAL_FAULTS.with(|slot| {
                *slot.borrow_mut() = vec![
                    ("previous_ready", 0, JournalFault::SyncLost),
                    ("previous_running", 1, JournalFault::NotSaved),
                ]
            });
            let result = crate::update::run_restarting_update(
                &fixture.data,
                &fetch,
                request.head_cid,
                &mut owner,
            )
            .await;
            assert!(JOURNAL_FAULTS.with(|slot| slot.take()).is_empty());
            assert_eq!(
                result.as_ref().unwrap_err().root_cause().to_string(),
                "fixture lost the journal folder's sync"
            );
            owner.controller.publish_apply_result(&result).unwrap();
            assert!(!owner.controller.host_ready && owner.controller.child.is_none());
            assert_eq!(status(&fixture.data).unwrap().unwrap().phase, "failed");
            drop(owner);
            let transaction = InstallTransaction::acquire(&fixture.data, &fixture.binary).unwrap();
            assert_eq!(
                transaction.restart_record().unwrap().phase,
                RestartPhase::PreviousRunning
            );
        }
        assert!(InstallTransaction::has_pending_recovery(&fixture.binary));
        let mut next = retained_controller(&fixture);
        next.reconcile_pending().await.unwrap();
        assert!(JOURNAL_FAULTS.with(|slot| slot.take()).is_empty());
        assert!(next.host_ready && next.child.is_some());
        next.stop_child().await.unwrap();
        assert_no_recovery_files(&fixture);
        for (path, bytes) in old {
            assert_eq!(fs::read(&path).unwrap(), bytes, "{}", path.display());
        }
    }
}

/// Where the last clean-up of this update puts its support copies.
fn cleanup_obstacle(receipt: &Receipt) -> PathBuf {
    let journal = receipt.binary.parent().unwrap();
    let journal: serde_json::Value =
        serde_json::from_slice(&fs::read(journal.join(".elastos.update-journal.json")).unwrap())
            .unwrap();
    receipt.data_dir.join(format!(
        ".elastos.update-support.{}",
        journal["transaction_id"].as_str().unwrap()
    ))
}

/// Home is good, new or restored, and only the last clean-up fails. The owner is
/// told to run `elastos home --browser`. That works: this controller has stopped
/// Home and ended, and the next one finishes with the same release.
#[tokio::test]
async fn a_failed_last_cleanup_ends_the_controller_and_the_next_start_finishes() {
    let heavy = crate::test_support::enter_heavy_test().await;
    for (end, phase, version) in [
        (EndCandidate::Never, "candidate_ready", "0.7.1"),
        (EndCandidate::AtTheDecision, "previous_ready", "0.7.0"),
    ] {
        let RestartScenario {
            fixture,
            mut owner,
            request,
            fetch,
            ..
        } = ready_candidate_scenario(&heavy, end).await;
        owner.obstruct_at = Some(phase);
        let lease = acquire_lease(&fixture.directory).unwrap();
        let result = crate::update::run_restarting_update(
            &fixture.data,
            &fetch,
            request.head_cid,
            &mut owner,
        )
        .await;
        let cause = result.as_ref().unwrap_err().root_cause().to_string();
        assert!(cause.contains("cleanup path occupied"), "{phase}: {cause}");
        assert!(owner.controller.host_ready, "{phase}: Home was not good");
        // What the serving loop does with the outcome; an error ends the controller.
        let outcome = owner.controller.settle_apply(result).await;
        assert!(!owner.controller.host_ready && owner.controller.child.is_none());
        let sentence = recovery_instruction(&fixture.binary).unwrap();
        let state = status(&fixture.data).unwrap().unwrap();
        assert_eq!(state.phase, "failed", "{phase}");
        assert_eq!(state.message, format!("Home could not restart. {sentence}"));
        // Home is gone, so the terminal says it, and says it first.
        let ended = owner.controller.end(outcome.map(|_| ())).await;
        let terminal = format!("{:?}", ended.unwrap_err());
        assert!(terminal.starts_with(&sentence), "{phase}: {terminal}");
        let obstacle = cleanup_obstacle(&owner.controller.receipt);
        drop(owner);
        drop(lease);

        // The person runs that command while the folder is still in the way: it
        // names the folder. After it is moved, the same command works.
        let mut next = retained_controller(&fixture);
        let result = next.reconcile_pending().await;
        let error = next.end(result).await.unwrap_err().to_string();
        assert!(
            error.starts_with(&format!("First move \"{}\"", obstacle.display())),
            "{phase}: {error}"
        );
        drop(next);
        fs::remove_dir(&obstacle).unwrap();
        let mut next = retained_controller(&fixture);
        next.reconcile_pending().await.unwrap();
        next.complete_reconciliation().await.unwrap();
        assert!(next.host_ready && next.child.is_some(), "{phase}");
        next.stop_child().await.unwrap();
        assert_no_recovery_files(&fixture);
        assert_eq!(
            installed_source(&fixture.data).unwrap().installed_version,
            version
        );
    }
}

use crate::install_transaction::recovery_instruction;

/// A terminal update replaces the program, and Home ends. Its window calls that
/// update interrupted only when nobody is at it any more.
#[tokio::test]
async fn the_window_of_an_ended_home_waits_for_the_update_in_another_window() {
    let fixture = PrivateFixture::new();
    fixture.publish_installed_release();
    publish_retained_receipt(&fixture);
    let other_window = prepare_host_fence_release(&fixture, &fixture.binary, false);
    let recovery = recovery_instruction(&fixture.binary).unwrap();
    assert!(recovery.contains("Run `elastos update` again"));
    let end = || async {
        let result = Err(anyhow::anyhow!("Home stopped. Start Home again."));
        idle_controller(&fixture).end(result).await.unwrap_err()
    };
    assert_eq!(
        end().await.to_string(),
        "An update is being installed in another window. Wait for it to end, then run `elastos home --browser`."
    );
    idle_controller(&fixture).end(Ok(())).await.unwrap();
    drop(other_window);
    assert_eq!(end().await.to_string(), recovery);
}

/// Do what the sentence says, as the person would.
async fn follow_instruction(
    fixture: &PrivateFixture,
    fetch: &crate::update::FetchFn,
    head: &str,
    sentence: &str,
) -> Result<()> {
    if sentence.contains("Run `elastos update` again.") {
        crate::update::recover_pending_installation(&fixture.data)?;
        return crate::update::run_update_for_data_dir(
            &fixture.data,
            fetch,
            None,
            false,
            Some(head.into()),
            "0.7.0",
            true,
            false,
            false,
        )
        .await;
    }
    assert!(
        sentence.contains("un `elastos home --browser`"),
        "{sentence}"
    );
    let mut next = retained_controller(fixture);
    let result = async {
        next.reconcile_pending().await?;
        next.complete_reconciliation().await?;
        assert!(next.host_ready && next.child.is_some());
        Ok(())
    }
    .await;
    next.end(result).await
}

/// Every state that an interrupted update can leave, made by stopping the real
/// updater right after it wrote that state. The one sentence for it names a
/// command, and that command finishes the update; also when a folder is in the
/// way of the last clean-up and the owner moves it as told. A Home start that was
/// never recorded may still run, so its sentence asks for a restart of the
/// computer, and then the same command works. Only when the record does not say
/// in which start of the computer that was, no command can finish it.
#[tokio::test]
async fn the_named_command_finishes_every_interrupted_update() {
    use crate::install_transaction::{JournalFault::StopAfter, JOURNAL_FAULTS};
    const HOME: &str = "Run `elastos home --browser` to finish it.";
    const CLI: &str = "Run `elastos update` again.";
    const HAND: &str = "no command can finish this update";
    const RESTART: &str = "restart this computer, then run `elastos home --browser`";
    const RESTARTED: &str = " after a restart";
    const UNKNOWN: &str = " in an unknown start";
    let heavy = crate::test_support::enter_heavy_test().await;
    for (state, by_home, named) in [
        ("staging", true, HOME),
        ("prepared", true, HOME),
        // Home's updater went back before it activated anything.
        ("recovering", true, HOME),
        ("candidate_pending", true, HOME),
        ("candidate_start_claimed", true, RESTART),
        ("candidate_start_claimed in an unknown start", true, HAND),
        ("candidate_start_claimed after a restart", true, HOME),
        ("candidate_running", true, HOME),
        ("candidate_undecided", true, HOME),
        ("candidate_ready", true, HOME),
        ("restoring", true, HOME),
        ("restored", true, HOME),
        ("previous_start_claimed", true, RESTART),
        ("previous_start_claimed in an unknown start", true, HAND),
        ("previous_start_claimed after a restart", true, HOME),
        ("previous_running", true, HOME),
        ("previous_ready", true, HOME),
        ("staging", false, CLI),
        ("prepared", false, CLI),
        ("committing", false, CLI),
        ("committed", false, CLI),
        ("recovering", false, CLI),
    ] {
        for obstructed in [false, true] {
            let case = format!("{state}, by_home={by_home}, obstructed={obstructed}");
            let restarted = state.ends_with(RESTARTED);
            let unknown = state.ends_with(UNKNOWN);
            let state = state.trim_end_matches(RESTARTED).trim_end_matches(UNKNOWN);
            let goes_back = state.starts_with("restor") || state.starts_with("previous");
            let end = if goes_back {
                EndCandidate::AtTheDecision
            } else {
                EndCandidate::Never
            };
            let RestartScenario {
                fixture,
                mut owner,
                request,
                fetch,
                ..
            } = ready_candidate_scenario(&heavy, end).await;
            let head = request.head_cid.clone();
            let receipt: Receipt = read_private_json(&fixture.directory.join(RECEIPT)).unwrap();
            owner.abort = by_home && state == "recovering";
            if !by_home {
                owner.controller.stop_child().await.unwrap();
                // This owner updates by command and never opened Home.
                fs::remove_file(fixture.directory.join(ACTIVE_REQUEST)).unwrap();
                fs::remove_file(fixture.directory.join(RECEIPT)).unwrap();
            }
            let (data, stop_head) = (fixture.data.clone(), head.clone());
            let first = if state == "recovering" && !by_home {
                "committing"
            } else {
                state
            };
            let (stopped, fetch) = {
                let task = tokio::spawn(async move {
                    JOURNAL_FAULTS.with(|slot| *slot.borrow_mut() = vec![(first, 0, StopAfter)]);
                    let run = async {
                        if by_home {
                            crate::update::run_restarting_update(
                                &data, &fetch, stop_head, &mut owner,
                            )
                            .await
                        } else {
                            crate::update::run_update_for_data_dir(
                                &data,
                                &fetch,
                                None,
                                false,
                                Some(stop_head),
                                "0.7.0",
                                true,
                                false,
                                false,
                            )
                            .await
                        }
                    };
                    let caught =
                        futures_util::FutureExt::catch_unwind(std::panic::AssertUnwindSafe(run))
                            .await;
                    drop(owner);
                    (caught.is_err(), fetch)
                });
                task.await.unwrap()
            };
            assert!(stopped, "{case}: the updater never wrote this state");
            if state != first {
                // The command itself is stopped while it goes back.
                let data = fixture.data.clone();
                let stopped = tokio::spawn(async move {
                    JOURNAL_FAULTS.with(|slot| *slot.borrow_mut() = vec![(state, 0, StopAfter)]);
                    crate::update::recover_pending_installation(&data)
                })
                .await;
                assert!(stopped.is_err_and(|error| error.is_panic()), "{case}");
            }

            if restarted || unknown {
                // The journal is as the power loss left it; the computer is not.
                let journal = fixture
                    .binary
                    .with_file_name(".elastos.update-journal.json");
                let mut left: Value = serde_json::from_slice(&fs::read(&journal).unwrap()).unwrap();
                let restart = left["restart"].as_object_mut().unwrap();
                let boot = restart.remove("boot").unwrap();
                assert_eq!(boot, json!(child::boot_identity().unwrap()));
                if restarted {
                    restart.insert("boot".into(), json!("the start before this one"));
                }
                fs::write(&journal, serde_json::to_vec(&left).unwrap()).unwrap();
            }
            let plain = recovery_instruction(&fixture.binary).unwrap();
            assert!(plain.contains(named), "{case}: {plain}");
            // A new start of Home says the same.
            let refused = crate::install_transaction::refuse_pending_home_start(
                &fixture.data,
                &fixture.binary,
            );
            assert_eq!(refused.unwrap_err().to_string(), plain, "{case}");
            if named == HAND || named == RESTART {
                fs::create_dir(cleanup_obstacle(&receipt)).unwrap();
                assert_eq!(recovery_instruction(&fixture.binary).unwrap(), plain);
                let journal = fixture
                    .binary
                    .with_file_name(".elastos.update-journal.json");
                let before = fs::read(&journal).unwrap();
                let mut next = retained_controller(&fixture);
                let result = next.reconcile_pending().await;
                let error = next.end(result).await.unwrap_err();
                assert!(
                    format!("{error:?}").starts_with(&plain),
                    "{case}: {error:?}"
                );
                assert!(crate::update::recover_pending_installation(&fixture.data).is_err());
                assert_eq!(fs::read(&journal).unwrap(), before, "{case}");
                continue;
            }
            if obstructed {
                let copies = fixture.data.join(".elastos.update-support").exists();
                // Before these two are written no copy is made, so none can stay.
                assert!(copies || matches!(state, "staging" | "prepared"), "{case}");
                if !copies {
                    continue;
                }
                let obstacle = cleanup_obstacle(&receipt);
                fs::create_dir(&obstacle).unwrap();
                let sentence = recovery_instruction(&fixture.binary).unwrap();
                assert_eq!(
                    sentence,
                    format!(
                        "First move \"{}\" to another place. {plain}",
                        obstacle.display()
                    ),
                    "{case}"
                );
                let error = follow_instruction(&fixture, &fetch, &head, &plain)
                    .await
                    .expect_err(&case);
                let terminal = format!("{error:?}");
                assert!(terminal.starts_with("First move \""), "{case}: {terminal}");
                assert!(terminal.contains(&obstacle.display().to_string()), "{case}");
                fs::rename(&obstacle, fixture.data.join("moved-aside")).unwrap();
            }
            let sentence = recovery_instruction(&fixture.binary).unwrap();
            assert!(sentence.contains(named), "{case}: {sentence}");
            follow_instruction(&fixture, &fetch, &head, &sentence)
                .await
                .unwrap_or_else(|error| panic!("{case}: {error:?}"));
            assert_eq!(recovery_instruction(&fixture.binary), None, "{case}");
            assert_no_recovery_files(&fixture);
            crate::install_transaction::refuse_pending_home_start(&fixture.data, &fixture.binary)
                .unwrap();
        }
    }
}

/// The command's own failure says how to go on, also before Home was ever opened:
/// then no controller has left a receipt that names the program. A receipt can
/// also name the place where Home was before its owner moved the installation.
#[tokio::test]
async fn a_failed_update_command_says_how_to_go_on_without_a_fitting_receipt() {
    use crate::install_transaction::{JournalFault::NotSaved, JOURNAL_FAULTS};
    let heavy = crate::test_support::enter_heavy_test().await;
    for moved in [false, true] {
        let RestartScenario {
            fixture,
            mut owner,
            request,
            fetch,
            ..
        } = ready_candidate_scenario(&heavy, EndCandidate::Never).await;
        owner.controller.stop_child().await.unwrap();
        fs::remove_file(fixture.directory.join(ACTIVE_REQUEST)).unwrap();
        let binary = if moved {
            let binary = fixture.data.join("moved-bin/installed-runtime");
            fs::create_dir(binary.parent().unwrap()).unwrap();
            fs::set_permissions(binary.parent().unwrap(), fs::Permissions::from_mode(0o700))
                .unwrap();
            fs::copy(&fixture.binary, &binary).unwrap();
            let mut sources = load_trusted_sources(&fixture.data).unwrap();
            sources.sources[0].install_path = binary.to_str().unwrap().into();
            crate::sources::save_trusted_sources(&fixture.data, &sources).unwrap();
            binary
        } else {
            fs::remove_file(fixture.directory.join(RECEIPT)).unwrap();
            fixture.binary.clone()
        };
        let retained = moved.then(|| fixture.binary.clone());
        assert_eq!(installed_writer_binary(&fixture.data).unwrap(), retained);
        JOURNAL_FAULTS.with(|slot| {
            *slot.borrow_mut() = vec![("committed", 0, NotSaved), ("recovering", 0, NotSaved)]
        });
        let error = crate::update::run_update_for_data_dir(
            &fixture.data,
            &fetch,
            None,
            false,
            Some(request.head_cid.clone()),
            "0.7.0",
            true,
            false,
            false,
        )
        .await
        .unwrap_err();
        JOURNAL_FAULTS.with(|slot| slot.borrow_mut().clear());
        let sentence = recovery_instruction(&binary).unwrap();
        assert!(
            sentence.contains("Run `elastos update` again."),
            "{sentence}"
        );
        let terminal = format!("{error:?}");
        assert!(terminal.starts_with(&sentence), "{terminal}");
        follow_instruction(&fixture, &fetch, &request.head_cid, &sentence)
            .await
            .unwrap();
        assert_eq!(recovery_instruction(&binary), None);
        assert_no_recovery_files(&fixture);
    }
}

/// The folder that the trusted source names now leads to another copy of the
/// program. Only the updater's receipt still names the place of the open update.
/// The sentence for it names a command, and that command finishes it, also when
/// another Home has an update of its own open beside the other copy.
#[tokio::test]
async fn the_named_command_finishes_an_update_that_only_the_receipt_can_find() {
    use crate::install_transaction::{JournalFault::NotSaved, JOURNAL_FAULTS};
    let heavy = crate::test_support::enter_heavy_test().await;
    for foreign in [false, true] {
        let RestartScenario {
            fixture,
            mut owner,
            request,
            fetch,
            ..
        } = ready_candidate_scenario(&heavy, EndCandidate::Never).await;
        owner.controller.stop_child().await.unwrap();
        fs::remove_file(fixture.directory.join(ACTIVE_REQUEST)).unwrap();
        let other = fixture.data.join("other-bin/installed-runtime");
        fs::create_dir(other.parent().unwrap()).unwrap();
        fs::set_permissions(other.parent().unwrap(), fs::Permissions::from_mode(0o700)).unwrap();
        fs::copy(&fixture.binary, &other).unwrap();
        let link = fixture.data.join("bin-link");
        symlink(fixture.binary.parent().unwrap(), &link).unwrap();
        let mut sources = load_trusted_sources(&fixture.data).unwrap();
        sources.sources[0].install_path = link.join("installed-runtime").to_str().unwrap().into();
        crate::sources::save_trusted_sources(&fixture.data, &sources).unwrap();
        let update = || {
            crate::update::run_update_for_data_dir(
                &fixture.data,
                &fetch,
                None,
                false,
                Some(request.head_cid.clone()),
                "0.7.0",
                true,
                false,
                false,
            )
        };
        JOURNAL_FAULTS.with(|slot| {
            *slot.borrow_mut() = vec![("committing", 0, NotSaved), ("recovering", 0, NotSaved)]
        });
        update().await.unwrap_err();
        JOURNAL_FAULTS.with(|slot| slot.borrow_mut().clear());
        let sentence = recovery_instruction(&fixture.binary).unwrap();
        // It stopped before it wrote a source of its own.
        let kept = load_trusted_sources(&fixture.data).unwrap();
        assert_eq!(
            kept.sources[0].install_path,
            sources.sources[0].install_path
        );

        fs::remove_file(&link).unwrap();
        symlink(other.parent().unwrap(), &link).unwrap();
        let journal = other.with_file_name(".elastos.update-journal.json");
        if foreign {
            let own = fixture
                .binary
                .with_file_name(".elastos.update-journal.json");
            let mut record: Value = serde_json::from_slice(&fs::read(own).unwrap()).unwrap();
            record["data_dir"] = json!(fixture.data.join("another-home"));
            record["restart"] = Value::Null;
            fixture.file(&journal, &serde_json::to_vec(&record).unwrap(), 0o600);
        }
        assert_eq!(recovery_instruction(&other).is_some(), foreign);
        let theirs = fs::read(&journal).ok();
        assert_eq!(
            installed_writer_binary(&fixture.data).unwrap(),
            Some(fixture.binary.clone())
        );
        // A failure of the next command still finds the update and says the same.
        JOURNAL_FAULTS.with(|slot| *slot.borrow_mut() = vec![("recovering", 0, NotSaved)]);
        let terminal = format!("{:?}", update().await.unwrap_err());
        JOURNAL_FAULTS.with(|slot| slot.borrow_mut().clear());
        assert!(terminal.starts_with(&sentence), "{terminal}");

        if foreign {
            crate::update::recover_pending_installation(&fixture.data).unwrap();
            // Ours is finished. The other Home's update stays, so nothing is
            // installed beside it, and its instruction is not ours to give.
            let refused = format!("{:?}", update().await.unwrap_err());
            assert!(!refused.contains("Run `elastos"), "{refused}");
        } else {
            follow_instruction(&fixture, &fetch, &request.head_cid, &sentence)
                .await
                .unwrap();
        }
        assert_eq!(recovery_instruction(&fixture.binary), None);
        assert_eq!(fs::read(&journal).ok(), theirs);
        assert_no_recovery_files(&fixture);
    }
}

/// The new Home ended after its release was decided, and no write is saved any
/// more. The update reports failure and keeps its record and rollback copy.
#[tokio::test]
async fn a_withdrawal_that_cannot_be_saved_keeps_the_recovery_files() {
    use crate::install_transaction::{JournalFault::NotSaved, JOURNAL_FAULTS};
    let heavy = crate::test_support::enter_heavy_test().await;
    let mut scenario = ready_candidate_scenario(&heavy, EndCandidate::AfterTheRecord).await;
    let undecided = "candidate_undecided";
    JOURNAL_FAULTS
        .with(|slot| *slot.borrow_mut() = vec![(undecided, 1, NotSaved), (undecided, 2, NotSaved)]);
    let fixture = &scenario.fixture;
    let result = crate::update::run_restarting_update(
        &fixture.data,
        &scenario.fetch,
        scenario.request.head_cid,
        &mut scenario.owner,
    )
    .await;
    assert!(JOURNAL_FAULTS.with(|slot| slot.take()).is_empty());
    assert_eq!(
        result.as_ref().unwrap_err().root_cause().to_string(),
        "fixture could not save the journal"
    );
    let owner = &mut scenario.owner;
    owner.controller.publish_apply_result(&result).unwrap();
    assert!(!owner.controller.host_ready && owner.controller.child.is_none());
    let state = status(&fixture.data).unwrap().unwrap();
    assert_eq!(state.phase, "failed");
    assert!(state.message.contains("elastos home --browser"));
    let transaction = InstallTransaction::acquire(&fixture.data, &fixture.binary).unwrap();
    assert_eq!(
        transaction.restart_record().unwrap().phase,
        RestartPhase::CandidateReady
    );
    let copy = fixture.binary.parent().unwrap();
    assert!(copy
        .join(".elastos.update-rollback/runtime_binary")
        .is_file());
}

#[tokio::test]
async fn real_controller_accepts_a_new_home_ready_after_14_seconds() {
    accepts_delayed_candidate(14).await;
}

/// A busy Jetson can need 49-79 s even for a healthy update.
#[tokio::test]
async fn real_controller_accepts_a_new_home_ready_after_45_seconds() {
    accepts_delayed_candidate(45).await;
}

async fn accepts_delayed_candidate(delay: u64) {
    let _heavy = crate::test_support::enter_heavy_test().await;
    let RestartScenario {
        fixture,
        mut owner,
        request,
        fetch,
        ..
    } = restart_scenario(&_heavy,
        |_| {
            format!(
                "#!/bin/sh\nif [ \"$1\" = --version ]; then printf 'elastos 0.7.1\\n'; exit 0; fi\n{}",
                fixture_home_exec(&format!(
                    "RESTART_FIXTURE_ROLE=candidate RESTART_FIXTURE_VERSION=0.7.1 RESTART_FIXTURE_READY_DELAY={delay}"
                ))
            )
        },
        0,
        None,
    )
    .await;
    let clock = owner.controller.test_readiness.as_ref().unwrap().clone();
    let started = clock.now();
    let result =
        crate::update::run_restarting_update(&fixture.data, &fetch, request.head_cid, &mut owner)
            .await;
    owner.controller.publish_apply_result(&result).unwrap();
    if let Err(error) = &result {
        // Each fixture Home writes its own output to the controller's start log.
        panic!(
            "{error:#}\n--- start log ---\n{}",
            fs::read_to_string(fixture.directory.join(RUNTIME_LOG)).unwrap_or_default()
        );
    }
    assert_eq!(clock.now() - started, Duration::from_secs(delay));
    assert!(!fixture.directory.join("last-rollback.json").exists());
    assert_eq!(owner.starts, [RestartPhase::CandidateStartClaimed]);
    assert!(owner.controller.host_ready);
    let projected = status(&fixture.data).unwrap().unwrap();
    assert_eq!(projected.phase, "updated");
    assert_eq!(projected.current_version, "0.7.1");
    assert_eq!(
        projected.host_pid,
        Some(owner.controller.child.as_ref().unwrap().pid())
    );
    assert_eq!(
        fs::read(fixture.data.join("candidate-starts")).unwrap(),
        b"start\n"
    );
    assert!(fixture.data.join("candidate-ready").exists());
    assert!(!fixture.data.join("previous-starts").exists());
    assert_eq!(
        fs::read(fixture.data.join("bin/fixture-provider")).unwrap(),
        b"new support"
    );
    assert_no_recovery_files(&fixture);
    owner.controller.stop_child().await.unwrap();
}

async fn serve_restart_update(
    fixture: &PrivateFixture,
    request: &UpdateRequest,
    fetch: &crate::update::FetchFn,
) -> (iroh::Endpoint, tokio::task::JoinHandle<Vec<String>>) {
    let mut items = std::collections::HashMap::new();
    for cid in [&request.head_cid, &request.release_cid] {
        items.insert(cid.clone(), fetch(cid.clone()).await.unwrap());
    }
    let release: Value = serde_json::from_slice(&items[&request.release_cid]).unwrap();
    let platform = &release["payload"]["platforms"][crate::update::detect_release_platform()];
    for cid in [
        platform["binary"]["cid"].as_str().unwrap().to_owned(),
        platform["components"]["cid"].as_str().unwrap().to_owned(),
        raw_cid(b"new support"),
    ] {
        items.insert(cid.clone(), fetch(cid).await.unwrap());
    }
    let source = installed_source(&fixture.data).unwrap();
    let (_, endpoint, serving) =
        crate::setup::tests::carrier_cid_source(&fixture.data, &source, items).await;
    (endpoint, serving)
}

#[tokio::test]
async fn stalled_apply_carrier_close_keeps_completed_update_successful() {
    let _heavy = crate::test_support::enter_heavy_test().await;
    let RestartScenario {
        fixture,
        owner,
        request,
        fetch,
        ..
    } = restart_scenario(&_heavy,
        |_| format!("#!/bin/sh\nif [ \"$1\" = --version ]; then printf 'elastos 0.7.1\\n'; exit 0; fi\n{}",
            fixture_home_exec("RESTART_FIXTURE_ROLE=candidate RESTART_FIXTURE_VERSION=0.7.1")),
        0, None,
    ).await;
    let (endpoint, serving) = serve_restart_update(&fixture, &request, &fetch).await;
    let mut controller = owner.controller;
    controller.finish_request().unwrap();
    controller.request = None;
    queue_update(&fixture.data, request).unwrap();
    let (started, starting) = tokio::sync::oneshot::channel();
    let mut applying = tokio::spawn(async move {
        let result = crate::carrier::with_test_client_close(
            async move {
                let _ = started.send(());
                std::future::pending::<()>().await;
            },
            controller.process_request(),
        )
        .await;
        (controller, result)
    });
    tokio::time::timeout(Duration::from_secs(30), starting)
        .await
        .unwrap()
        .unwrap();
    // The new Home is already ready and its transaction has finished.
    assert!(fixture.data.join("candidate-ready").exists());
    assert!(!InstallTransaction::has_pending_recovery(&fixture.binary));
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(5)).await;
    let completed = tokio::time::timeout(Duration::from_millis(1), &mut applying).await;
    tokio::time::resume();
    let (mut controller, result) = completed
        .expect("completed update must finish bounded cleanup")
        .unwrap();
    let status = status(&fixture.data).unwrap().unwrap();
    controller.stop_child().await.unwrap();
    endpoint.close().await;
    serving.await.unwrap();
    assert!(result.unwrap());
    assert_eq!(status.current_version, "0.7.1");
    assert_eq!(status.phase, "updated");
    assert!(!fixture.directory.join(ACTIVE_REQUEST).exists());
}

#[test]
fn failed_carrier_cleanup_keeps_a_completed_update_successful() {
    let fixture = PrivateFixture::new();
    publish_retained_receipt(&fixture);
    fixture.publish_installed_release_on_channel(
        br#"{"schema":"elastos.components/v1","external":{},"capsules":{},"profiles":{}}"#,
        json!({}),
        "stable",
        "0.7.1",
    );
    let (_, request, _) = choice_fixture();
    let controller = Controller {
        receipt: read_private_json(&fixture.directory.join(RECEIPT)).unwrap(),
        directory: fixture.directory.clone(),
        child: None,
        request: Some(request.clone()),
        previous_binary_sha256: String::new(),
        previous_version: request.current_version.clone(),
        generation: "a".repeat(32),
        host_ready: true,
        carrier: None,
        carrier_close: None,
        download_meter: Default::default(),
        test_readiness: None,
    };
    controller
        .publish("restarting", "Installing the update and restarting Home.")
        .unwrap();
    let result = settled_apply_result(
        Ok(()),
        Err(anyhow::anyhow!("fixture Carrier cleanup task failed")),
    );
    assert!(result.is_ok());
    controller.publish_apply_result(&result).unwrap();
    let status = status(&fixture.data).unwrap().unwrap();
    assert_eq!(status.phase, "updated");
    assert_eq!(status.current_version, request.new_version);
    assert_eq!(status.message, "Home is up to date.");
}

#[tokio::test]
async fn home_browser_no_open_survives_installed_update() {
    let _heavy = crate::test_support::enter_heavy_test().await;
    for no_open in [false, true] {
        let RestartScenario { fixture, mut owner, request, fetch, .. } = restart_scenario_with_no_open(&_heavy,
            |_| format!("#!/bin/sh\nif [ \"$1\" = --version ]; then printf 'elastos 0.7.1\\n'; exit 0; fi\n{}",
                fixture_home_exec("RESTART_FIXTURE_ROLE=candidate RESTART_FIXTURE_VERSION=0.7.1")),
            0, None, no_open,
        ).await;
        let result = crate::update::run_restarting_update(
            &fixture.data,
            &fetch,
            request.head_cid,
            &mut owner,
        )
        .await;
        owner.controller.publish_apply_result(&result).unwrap();
        result.unwrap();
        assert_eq!(status(&fixture.data).unwrap().unwrap().phase, "updated");
        assert_launch_observations(&fixture, no_open, 2);
        owner.controller.stop_child().await.unwrap();
        assert_no_recovery_files(&fixture);
    }
}

#[tokio::test]
async fn home_browser_no_open_survives_previous_release_and_cold_recovery() {
    let _heavy = crate::test_support::enter_heavy_test().await;
    for no_open in [false, true] {
        let RestartScenario {
            fixture,
            mut owner,
            request,
            fetch,
            ..
        } = restart_scenario_with_no_open(
            &_heavy,
            crash_candidate,
            0,
            Some(Duration::from_secs(3)),
            no_open,
        )
        .await;
        fixture.file(&fixture.data.join("previous-fail"), b"", 0o600);
        let result = crate::update::run_restarting_update(
            &fixture.data,
            &fetch,
            request.head_cid,
            &mut owner,
        )
        .await;
        owner.controller.publish_apply_result(&result).unwrap();
        assert!(result.is_err());
        assert_eq!(
            InstallTransaction::acquire(&fixture.data, &fixture.binary)
                .unwrap()
                .restart_record()
                .unwrap()
                .phase,
            RestartPhase::PreviousRunning
        );
        assert!(owner.controller.child.is_none());
        fs::remove_file(fixture.data.join("previous-fail")).unwrap();
        let mut recovered = retained_controller(&fixture);
        recovered.reconcile_pending().await.unwrap();
        recovered.complete_reconciliation().await.unwrap();
        assert_eq!(status(&fixture.data).unwrap().unwrap().phase, "restored");
        assert_launch_observations(&fixture, no_open, 3);
        recovered.stop_child().await.unwrap();
        assert_no_recovery_files(&fixture);
    }
}

async fn quiet_ready_recovery_fixture(
    _heavy: &crate::test_support::HeavyTestPermit,
    previous: bool,
) -> PrivateFixture {
    let RestartScenario {
        fixture,
        mut owner,
        request,
        fetch,
        ..
    } = restart_scenario_with_no_open(_heavy,
        |fixture| {
            if previous {
                crash_candidate(fixture)
            } else {
                format!(
                    "#!/bin/sh\nif [ \"$1\" = --version ]; then printf 'elastos 0.7.1\\n'; exit 0; fi\n{}",
                    fixture_home_exec("RESTART_FIXTURE_ROLE=candidate RESTART_FIXTURE_VERSION=0.7.1")
                )
            }
        },
        0,
        Some(Duration::from_secs(3)),
        true,
    )
    .await;
    let ready_phase = if previous {
        RestartPhase::PreviousReady
    } else {
        RestartPhase::CandidateReady
    };
    owner.interrupt_at = Some(ready_phase);
    let data = fixture.data.clone();
    let stopped = tokio::spawn(async move {
        let _ =
            crate::update::run_restarting_update(&data, &fetch, request.head_cid, &mut owner).await;
    })
    .await
    .expect_err("fixture controller must stop before retiring its Ready journal");
    assert!(stopped.is_panic());
    let transaction = InstallTransaction::acquire(&fixture.data, &fixture.binary).unwrap();
    let record = transaction.restart_record().unwrap();
    assert_eq!(record.phase, ready_phase);
    assert!(child::generation_gone(
        record.pid.unwrap(),
        record.process_start.as_deref().unwrap()
    )
    .unwrap());
    assert_launch_observations(&fixture, true, 2);
    fixture
}

#[tokio::test]
async fn home_browser_no_open_ready_recovery_handoff_keeps_quiet_receipt() {
    let _heavy = crate::test_support::enter_heavy_test().await;
    for previous in [false, true] {
        let fixture = quiet_ready_recovery_fixture(&_heavy, previous).await;
        let path = fixture.directory.join(RECEIPT);
        let before = fs::read(&path).unwrap();
        // This is the handoff resume_restart_recovery uses, including its lease.
        let handoff = restart_recovery_handoff(&fixture.data, &fixture.binary)
            .unwrap()
            .unwrap();
        assert_eq!(handoff.controller, fixture.controller());
        assert_eq!(handoff.receipt, path);
        assert!(acquire_lease(&fixture.directory).is_err());
        let receipt: Receipt = read_private_json(&handoff.receipt).unwrap();
        assert!(receipt.launch.args.contains(&BASE64.encode(b"--no-open")));
        assert_eq!(receipt.launch.sha256().unwrap(), receipt.launch_sha256);
        assert_eq!(fs::read(&path).unwrap(), before);
        drop(handoff);
        let mut recovered = retained_controller(&fixture);
        recovered.reconcile_pending().await.unwrap();
        assert!(recovered.child.is_none());
        assert_no_recovery_files(&fixture);
    }
}

#[tokio::test]
async fn home_browser_no_open_ready_recovery_initial_start_keeps_choice() {
    let _heavy = crate::test_support::enter_heavy_test().await;
    for previous in [false, true] {
        let fixture = quiet_ready_recovery_fixture(&_heavy, previous).await;
        let mut recovered = retained_controller(&fixture);
        assert!(update_can_roll_back(&fixture.data));
        recovered.reconcile_pending().await.unwrap();
        assert!(!update_can_roll_back(&fixture.data));
        assert!(recovered.child.is_none());
        assert_no_recovery_files(&fixture);
        // Ready-phase reconciliation retires the journal, then takes start_initial.
        recovered.complete_reconciliation().await.unwrap();
        assert!(recovered.host_ready);
        assert_eq!(
            status(&fixture.data).unwrap().unwrap().phase,
            if previous { "restored" } else { "updated" }
        );
        assert_launch_observations(&fixture, true, 3);
        recovered.stop_child().await.unwrap();
    }
}

#[test]
fn installed_home_low_space_faults_exit_nonzero() {
    let _heavy = crate::test_support::enter_heavy_test_blocking();
    let scratch = tempfile::tempdir().unwrap();
    for step in ["bootstrap", "prepare", "receipt"] {
        for no_open in [false, true] {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "update_controller::tests::installed_home_low_space_retry_fixture",
                    "--ignored",
                    "--nocapture",
                ])
                .env("TMPDIR", scratch.path())
                .env("QUIET_START_SPACE_STEP", step)
                .env("QUIET_START_SPACE_NO_OPEN", if no_open { "1" } else { "0" })
                .env("QUIET_START_SPACE_EXIT", "1")
                .output()
                .unwrap();
            assert_eq!(
                output.status.code(),
                Some(1),
                "{step}, no_open={no_open}: {output:?}"
            );
            assert!(
                !String::from_utf8_lossy(&output.stdout)
                    .lines()
                    .any(|line| line == "controller started with receipt"),
                "{step}, no_open={no_open}: low space must stop before the controller: {output:?}"
            );
            let stderr = String::from_utf8(output.stderr).unwrap();
            let quiet_flag = if no_open { " --no-open" } else { "" };
            assert!(
                stderr.contains(&format!(
                    "Free some disk space and run `elastos home --browser{quiet_flag}` again."
                )),
                "{step}, no_open={no_open}: {stderr}"
            );
        }
    }
}

#[test]
fn installed_home_refuses_low_space_then_retries_through_controller() {
    let _heavy = crate::test_support::enter_heavy_test_blocking();
    let scratch = tempfile::tempdir().unwrap();
    for step in ["bootstrap", "prepare", "receipt"] {
        for no_open in [false, true] {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "update_controller::tests::installed_home_low_space_retry_fixture",
                    "--ignored",
                    "--nocapture",
                ])
                .env("TMPDIR", scratch.path())
                .env("QUIET_START_SPACE_STEP", step)
                .env("QUIET_START_SPACE_NO_OPEN", if no_open { "1" } else { "0" })
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{step}, no_open={no_open}: {output:?}"
            );
            assert!(String::from_utf8_lossy(&output.stdout)
                .lines()
                .any(|line| line == "controller started with receipt"));
            let stderr = String::from_utf8(output.stderr).unwrap();
            let quiet_flag = if no_open { " --no-open" } else { "" };
            assert!(
                stderr.contains(&format!(
                    "Free some disk space and run `elastos home --browser{quiet_flag}` again."
                )),
                "{step}, no_open={no_open}: {stderr}"
            );
        }
    }
}

#[test]
#[ignore = "isolated process for the real installed-start low-space branches"]
fn installed_home_low_space_retry_fixture() {
    let step = std::env::var("QUIET_START_SPACE_STEP").unwrap();
    let no_open = std::env::var("QUIET_START_SPACE_NO_OPEN").unwrap() == "1";
    let fixture = PrivateFixture::new();
    let key = elastos_identity::load_or_create_device_key(&fixture.data).unwrap();
    let key_path = elastos_identity::device_key_path(&fixture.data);
    let key_bytes = fs::read(&key_path).unwrap();
    let did = elastos_identity::derive_did(&key).1;
    fixture.file(&fixture.data.join("legacy-key-before"), &key_bytes, 0o600);
    require_legacy_home_launch(&fixture.data).unwrap();
    fs::write(
        &fixture.binary,
        br#"#!/bin/sh
set -eu
test "$#" -eq 3
test "$1" = __update-controller
test "$2" = --receipt
test "${3##*/}" = receipt.json
test -s "$3"
test -n "$ELASTOS_UPDATE_CONTROLLER_LEASE"
root="${3%/*/*}"
cmp "$root/legacy-key-before" "$root/identity/device.key"
printf '\ncontroller started with receipt\n'
"#,
    )
    .unwrap();
    let source = fixture.publish_installed_release();
    let launch = |low_space| {
        enter_browser_home_controller(
            no_open,
            &fixture.data,
            &fixture.binary,
            &source,
            || {
                bootstrap_controller(
                    &fixture.data,
                    &fixture.binary,
                    &source,
                    |data| {
                        if low_space && step == "bootstrap" {
                            return Err(storage_full_error().into());
                        }
                        controller_directory(data)
                    },
                    acquire_lease,
                    crate::install_transaction::InstallationGuard::acquire,
                )
            },
            |directory, binary, expected| {
                prepare_controller(directory, binary, expected, |path, needed| {
                    if low_space && step == "prepare" {
                        return Err(storage_full_error().into());
                    }
                    crate::install_transaction::require_controller_update_space(path, needed)
                })
            },
            |path, receipt| {
                assert_eq!(
                    receipt.launch.args.contains(&BASE64.encode(b"--no-open")),
                    no_open
                );
                if low_space {
                    assert_eq!(step, "receipt");
                    return Err(storage_full_error().into());
                }
                write_private(path, receipt)
            },
        )
    };
    let error = launch(true).expect_err("low space must stop the installed launch");
    assert!(controller_space_error(&error), "{error:#}");
    eprintln!("{error:#}");
    assert!(!fixture.directory.join(RECEIPT).exists());
    assert!(acquire_lease(&fixture.directory).is_ok());
    assert_eq!(fs::read(key_path).unwrap(), key_bytes);
    let current = elastos_identity::load_or_create_device_key(&fixture.data).unwrap();
    assert_eq!(elastos_identity::derive_did(&current).1, did);
    // The failed launch ends here. A later start, after the fault is gone,
    // is the recovery below.
    if std::env::var("QUIET_START_SPACE_EXIT").as_deref() == Ok("1") {
        std::process::exit(1);
    }
    // Clear the injected fault and retry the same installation. A successful
    // controller exec replaces this fixture process.
    panic!("retry did not execute the controller: {:?}", launch(false));
}

fn assert_launch_observations(fixture: &PrivateFixture, no_open: bool, starts: usize) {
    let observed = fs::read_to_string(fixture.data.join("launch-observations")).unwrap();
    let mut expected = vec![format!(
        "{} unset home --browser",
        if no_open { "1" } else { "0" }
    )];
    expected.extend((1..starts).map(|_| "1 unset home --browser".to_string()));
    assert_eq!(observed.lines().collect::<Vec<_>>(), expected);
    let receipt: Receipt = read_private_json(&fixture.directory.join(RECEIPT)).unwrap();
    assert_eq!(
        receipt.launch.args.contains(&BASE64.encode(b"--no-open")),
        no_open
    );
    validate_retained_receipt(&receipt).unwrap();
}

/// The candidate crashes and the in-process rollback start exits while `previous-fail`
/// exists: the journal is left at previous_running with a dead pid, as on the Jetson.
async fn dead_previous_start(
    _heavy: &crate::test_support::HeavyTestPermit,
) -> (PrivateFixture, Vec<(PathBuf, Vec<u8>)>) {
    let RestartScenario {
        fixture,
        mut owner,
        request,
        fetch,
        old,
    } = restart_scenario(_heavy, crash_candidate, 0, Some(Duration::from_secs(3))).await;
    fixture.file(&fixture.data.join("previous-fail"), b"", 0o600);
    let result =
        crate::update::run_restarting_update(&fixture.data, &fetch, request.head_cid, &mut owner)
            .await;
    owner.controller.publish_apply_result(&result).unwrap();
    let error = format!("{:#}", result.unwrap_err());
    assert!(
        error.contains("previous Home did not become ready; retain recovery journal"),
        "{error}"
    );
    let projected = status(&fixture.data).unwrap().unwrap();
    assert_eq!(projected.phase, "failed");
    assert!(
        projected.message.contains("`elastos home --browser`"),
        "{}",
        projected.message
    );
    let record = InstallTransaction::acquire(&fixture.data, &fixture.binary)
        .unwrap()
        .restart_record()
        .unwrap();
    assert_eq!(record.phase, RestartPhase::PreviousRunning);
    assert!(child::generation_gone(
        record.pid.unwrap(),
        record.process_start.as_deref().unwrap()
    )
    .unwrap());
    assert!(owner.controller.child.is_none());
    (fixture, old)
}

/// What `elastos home --browser` execs for a pending restart: the retained controller
/// with its receipt and the held lease.
fn retained_controller(fixture: &PrivateFixture) -> Controller {
    let handoff = restart_recovery_handoff(&fixture.data, &fixture.binary)
        .unwrap()
        .unwrap();
    assert_eq!(handoff.receipt, fixture.directory.join(RECEIPT));
    assert_eq!(handoff.controller, fixture.controller());
    assert!(acquire_lease(&fixture.directory).is_err());
    drop(handoff);
    idle_controller(fixture)
}

fn idle_controller(fixture: &PrivateFixture) -> Controller {
    Controller {
        receipt: read_private_json(&fixture.directory.join(RECEIPT)).unwrap(),
        directory: fixture.directory.clone(),
        child: None,
        request: None,
        previous_binary_sha256: String::new(),
        previous_version: String::new(),
        generation: String::new(),
        host_ready: false,
        carrier: None,
        carrier_close: None,
        download_meter: Default::default(),
        test_readiness: Some(ReadinessClock::new(None)),
    }
}

async fn assert_recovered(
    _heavy: &crate::test_support::HeavyTestPermit,
    fixture: &PrivateFixture,
    mut controller: Controller,
    old: &[(PathBuf, Vec<u8>)],
    previous_starts: usize,
) {
    controller.reconcile_pending().await.unwrap();
    controller.complete_reconciliation().await.unwrap();
    assert!(controller.host_ready);
    let projected = status(&fixture.data).unwrap().unwrap();
    assert_eq!(projected.phase, "restored");
    assert_eq!(projected.current_version, "0.7.0");
    assert_no_recovery_files(fixture);
    assert!(restart_recovery_handoff(&fixture.data, &fixture.binary)
        .unwrap()
        .is_none());
    assert!(!fixture.directory.join(ACTIVE_REQUEST).exists());
    assert!(!fixture.directory.join(RECOVERY_ATTEMPTS).exists());
    assert_eq!(
        fs::read_to_string(fixture.data.join("previous-starts"))
            .unwrap()
            .lines()
            .count(),
        previous_starts
    );
    assert!(fixture.data.join("previous-ready").exists());
    for (path, bytes) in old {
        assert_eq!(&fs::read(path).unwrap(), bytes, "{}", path.display());
    }
    // The failed new release was never started again.
    assert_eq!(
        fs::read(fixture.data.join("candidate-starts")).unwrap(),
        b"candidate\n"
    );
    controller.stop_child().await.unwrap();
}

/// The rollback start cannot even spawn: the stopped claim has no process receipt,
/// so it returns to `restored` and the next run starts the previous release.
#[tokio::test]
async fn unspawnable_rollback_start_is_started_by_the_next_run() {
    let _heavy = crate::test_support::enter_heavy_test().await;
    let RestartScenario {
        fixture,
        mut owner,
        request,
        fetch,
        old,
    } = restart_scenario(&_heavy,
        |_| "#!/bin/sh\nif [ \"$1\" = --version ]; then printf 'elastos 0.7.1\\n'; exit 0; fi\nprintf 'candidate\\n' >> candidate-starts\n/bin/rm previous-interpreter\nexit 7\n".into(),
        0,
        Some(Duration::from_secs(3)),
    )
    .await;
    let result =
        crate::update::run_restarting_update(&fixture.data, &fetch, request.head_cid, &mut owner)
            .await;
    let error = format!("{:#}", result.unwrap_err());
    assert!(
        error.contains("previous Home did not become ready; retain recovery journal")
            && error.contains("spawn owned update child"),
        "{error}"
    );
    assert_eq!(
        InstallTransaction::acquire(&fixture.data, &fixture.binary)
            .unwrap()
            .restart_record()
            .unwrap()
            .phase,
        RestartPhase::Restored
    );
    assert!(!fixture.data.join("previous-starts").exists());
    symlink("/bin/sh", fixture.data.join("previous-interpreter")).unwrap();
    let controller = retained_controller(&fixture);
    assert_recovered(&_heavy, &fixture, controller, &old, 1).await;
}

/// A previous start claimed without a process receipt may still have a child, so
/// recovery keeps every file for operator repair.
#[tokio::test]
async fn unreceipted_previous_claim_keeps_recovery_files() {
    let _heavy = crate::test_support::enter_heavy_test().await;
    let (fixture, _) = dead_previous_start(&_heavy).await;
    {
        let transaction = InstallTransaction::acquire(&fixture.data, &fixture.binary).unwrap();
        transaction.retire_previous_start().unwrap();
        assert_eq!(
            transaction.claim_start(true).unwrap().phase,
            RestartPhase::PreviousStartClaimed
        );
    }
    let mut controller = retained_controller(&fixture);
    let before = fixture.snapshot();
    let error = format!("{:#}", controller.reconcile_pending().await.unwrap_err());
    assert!(
        error.contains("claimed without a process receipt"),
        "{error}"
    );
    assert_eq!(fixture.snapshot(), before);
    assert!(controller.child.is_none());
}

#[tokio::test]
async fn home_recovers_the_previous_release_after_its_start_died() {
    let _heavy = crate::test_support::enter_heavy_test().await;
    let (fixture, old) = dead_previous_start(&_heavy).await;
    fs::remove_file(fixture.data.join("previous-fail")).unwrap();
    let controller = retained_controller(&fixture);
    assert_recovered(&_heavy, &fixture, controller, &old, 2).await;
}

/// The computer was restarted, and another program has the number of the Home
/// that died. Its start time differs, so the recovery goes on without it.
#[tokio::test]
async fn home_recovers_while_another_program_has_the_number_of_the_dead_start() {
    let _heavy = crate::test_support::enter_heavy_test().await;
    let (fixture, old) = dead_previous_start(&_heavy).await;
    fs::remove_file(fixture.data.join("previous-fail")).unwrap();
    let mut other = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .unwrap();
    let path = fixture.binary.parent().unwrap();
    let path = path.join(".elastos.update-journal.json");
    let mut journal: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    journal["restart"]["pid"] = other.id().into();
    fs::write(&path, serde_json::to_vec(&journal).unwrap()).unwrap();
    let controller = retained_controller(&fixture);
    assert_recovered(&_heavy, &fixture, controller, &old, 2).await;
    assert!(other.try_wait().unwrap().is_none());
    other.kill().unwrap();
    other.wait().unwrap();
}

#[test]
fn home_starts_when_record_started_replaces_its_open_journal() {
    use crate::install_transaction::{authorize_host_start_with_generation, JOURNAL_OPEN_HOOK};
    use std::os::unix::fs::MetadataExt;

    let fixture = PrivateFixture::new();
    fixture.publish_installed_release();
    let transaction = prepare_host_fence_release(&fixture, &fixture.binary, true);
    transaction.commit_checked(|| Ok(())).unwrap();
    let record = transaction.claim_start(false).unwrap();
    let generation = record.generation.clone();
    // Admit the StartClaimed state as a real Home does before record_started.
    // The next read forces an unlinked descriptor and exercises the retry.
    authorize_host_start_with_generation(
        &fixture.data,
        &fixture.binary,
        Some(&generation),
        std::process::id(),
    )
    .unwrap();
    let replaced = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let observed = replaced.clone();
    JOURNAL_OPEN_HOOK.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(move |path, file| {
            assert_eq!(path.file_name().unwrap(), ".elastos.update-journal.json");
            assert_eq!(file.metadata().unwrap().nlink(), 1);
            transaction
                .record_started(
                    &record.generation,
                    std::process::id(),
                    process_start(std::process::id()).unwrap(),
                )
                .unwrap();
            assert_eq!(file.metadata().unwrap().nlink(), 0);
            observed.store(true, std::sync::atomic::Ordering::SeqCst);
        }));
    });
    let result = authorize_host_start_with_generation(
        &fixture.data,
        &fixture.binary,
        Some(&generation),
        std::process::id(),
    );
    JOURNAL_OPEN_HOOK.with(|slot| slot.borrow_mut().take());
    assert!(replaced.load(std::sync::atomic::Ordering::SeqCst));
    result.unwrap();
}

fn recovery_reset_path(error: &str) -> &Path {
    let (_, instruction) = error
        .split_once("After you fix the failure, remove only the file at \"")
        .expect("the limit message must name the file to remove");
    let (path, _) = instruction
        .split_once("\". Then run `elastos home --browser`.")
        .expect("the limit message must say how to reopen Home");
    Path::new(path)
}

#[test]
fn recovery_attempt_budget_persists_and_is_scoped_to_a_request() {
    let fixture = PrivateFixture::new();
    let controller = download_progress_controller(&fixture);
    let id = "a".repeat(32);
    for _ in 0..PREVIOUS_START_ATTEMPTS {
        controller.reserve_previous_start(&id).unwrap();
    }
    drop(controller);
    let mut controller = fixture_controller_from_receipt(&fixture);
    let error = controller.reserve_previous_start(&id).unwrap_err();
    let message = error.to_string();
    assert!(message.contains("PreviousStartLimitExceeded"));
    let path = recovery_reset_path(&message);
    assert_eq!(path, fixture.directory.join(RECOVERY_ATTEMPTS));
    assert_eq!(controller.previous_start_count(&"b".repeat(32)).unwrap(), 0);
    fs::remove_file(path).unwrap();
    controller.reserve_previous_start(&id).unwrap();
    assert_eq!(controller.previous_start_count(&id).unwrap(), 1);
    controller.finish_request().unwrap();
    assert!(!fixture.directory.join(RECOVERY_ATTEMPTS).exists());
}

fn previous_starts(fixture: &PrivateFixture) -> usize {
    let starts = fs::read_to_string(fixture.data.join("previous-starts")).unwrap();
    starts.lines().count()
}

/// However often Home is opened while another program has its port, that counts as
/// no start, and Home opens as soon as the port is free.
#[tokio::test]
async fn a_taken_port_uses_up_no_start_of_the_previous_home() {
    let _heavy = crate::test_support::enter_heavy_test().await;
    let (fixture, old) = dead_previous_start(&_heavy).await;
    fs::remove_file(fixture.data.join("previous-fail")).unwrap();
    let other = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let taken = other.local_addr().unwrap().port().to_string();
    let named = fixture.data.join("home-port");
    fs::write(&named, &taken).unwrap();
    let counted = fs::read(fixture.directory.join(RECOVERY_ATTEMPTS)).unwrap();
    for _ in 0..=PREVIOUS_START_ATTEMPTS {
        let mut controller = retained_controller(&fixture);
        let error = format!("{:#}", controller.reconcile_pending().await.unwrap_err());
        assert!(
            error.contains(&format!("Port {taken} is in use")),
            "{error}"
        );
        assert!(controller.child.is_none());
        assert_eq!(
            fs::read(fixture.directory.join(RECOVERY_ATTEMPTS)).unwrap(),
            counted
        );
    }
    assert_eq!(previous_starts(&fixture), 1);
    fs::remove_file(&named).unwrap();
    let controller = retained_controller(&fixture);
    assert_recovered(&_heavy, &fixture, controller, &old, 2).await;

    // An ordinary start looks at the port too.
    fs::write(&named, &taken).unwrap();
    let mut controller = idle_controller(&fixture);
    let error = format!("{:#}", controller.start_initial().await.unwrap_err());
    assert!(
        error.contains(&format!("Port {taken} is in use")),
        "{error}"
    );
    assert!(controller.child.is_none());
    assert_eq!(previous_starts(&fixture), 2);
    drop(other);
}

/// On a full disk the previous Home starts without its line in the log and without a
/// saved count. A start that could not be counted is not repeated in the same run.
#[tokio::test]
async fn the_previous_home_starts_on_a_disk_that_is_full() {
    let _heavy = crate::test_support::enter_heavy_test().await;
    let (fixture, old) = dead_previous_start(&_heavy).await;
    let attempts = fixture.directory.join(RECOVERY_ATTEMPTS);
    let log = fixture.directory.join(RUNTIME_LOG);
    let counted = fs::read(&attempts).unwrap();
    let full = {
        let attempts = attempts.clone();
        let counts = std::cell::Cell::new(0);
        crate::install_transaction::FullDisk::when(move |path| {
            counts.set(counts.get() + i32::from(path == attempts));
            assert!(counts.get() < 9, "the start is repeated without a count");
            path == attempts || path == log
        })
    };
    let mut controller = retained_controller(&fixture);
    let error = format!("{:#}", controller.reconcile_pending().await.unwrap_err());
    assert!(!error.contains("PreviousStartLimitExceeded"), "{error}");
    assert_eq!(fs::read(&attempts).unwrap(), counted);
    assert_eq!(previous_starts(&fixture), 2, "{error}");
    drop(controller);
    fs::remove_file(fixture.data.join("previous-fail")).unwrap();
    let controller = retained_controller(&fixture);
    assert_recovered(&_heavy, &fixture, controller, &old, 3).await;
    drop(full);
}

/// The updater died with its request, and a command in a terminal installed another
/// version since. That request is over, and Home starts.
#[tokio::test]
async fn a_request_from_before_a_terminal_update_does_not_keep_home_closed() {
    let fixture = PrivateFixture::new();
    let mut controller = download_progress_controller(&fixture);
    let (_, mut request, _) = choice_fixture();
    for (from, to, kept) in [
        ("0.7.0", "0.7.1", true),
        ("0.6.0", "0.7.0", true),
        ("0.5.0", "0.6.0", false),
    ] {
        request.current_version = from.into();
        request.new_version = to.into();
        let active = fixture.directory.join(ACTIVE_REQUEST);
        write_private(&active, &request).unwrap();
        controller.reconcile_pending().await.unwrap();
        assert!(!active.exists());
        assert_eq!(controller.request.is_some(), kept, "{from} to {to}");
    }
}

#[tokio::test]
async fn repeated_previous_start_failure_requires_the_owner_to_reset_attempts() {
    let _heavy = crate::test_support::enter_heavy_test().await;
    let (fixture, old) = dead_previous_start(&_heavy).await;
    let mut controller = retained_controller(&fixture);
    let error = format!("{:#}", controller.reconcile_pending().await.unwrap_err());
    assert!(error.contains("PreviousStartLimitExceeded"), "{error}");
    assert!(controller.child.is_none());
    assert!(InstallTransaction::has_pending_recovery(&fixture.binary));
    assert!(fixture.directory.join(ACTIVE_REQUEST).exists());

    // A fresh controller cannot spend the same request's budget again.
    fs::remove_file(fixture.data.join("previous-fail")).unwrap();
    let mut controller = retained_controller(&fixture);
    let error = format!("{:#}", controller.reconcile_pending().await.unwrap_err());
    assert!(error.contains("PreviousStartLimitExceeded"), "{error}");
    assert!(controller.child.is_none());
    assert!(InstallTransaction::has_pending_recovery(&fixture.binary));
    assert!(fixture.directory.join(ACTIVE_REQUEST).exists());
    let log = fs::read_to_string(fixture.directory.join(RUNTIME_LOG)).unwrap();
    // Each start has a generation of its own. The reason of the failure, which
    // is in the log too, quotes the lines before it and starts nothing.
    let starts: std::collections::BTreeSet<_> = log
        .lines()
        .filter(|line| line.starts_with("=== Home 0.7.0 rollback start; generation "))
        .collect();
    assert_eq!(starts.len(), PREVIOUS_START_ATTEMPTS, "{log}");
    assert_eq!(
        fs::read_to_string(fixture.data.join("previous-starts"))
            .unwrap()
            .lines()
            .count(),
        PREVIOUS_START_ATTEMPTS,
        "{log}"
    );
    for (path, bytes) in &old {
        assert_eq!(&fs::read(path).unwrap(), bytes, "{}", path.display());
    }

    let sentence = recovery_instruction(&fixture.binary).unwrap();
    assert!(error.contains(&sentence), "{error}");
    let path = recovery_reset_path(&sentence);
    assert_eq!(path, fixture.directory.join(RECOVERY_ATTEMPTS));
    fs::remove_file(path).unwrap();
    let controller = retained_controller(&fixture);
    assert_recovered(
        &_heavy,
        &fixture,
        controller,
        &old,
        PREVIOUS_START_ATTEMPTS + 1,
    )
    .await;
}

/// Image `restart_home_fixture` admits. The shell wrapper exports `$0` after the
/// controller execs the checked bytes. The SIGTERM parent spawns the harness
/// directly, so it passes that path itself. macOS admits the private exec copy.
/// Other platforms admit the installed runtime.
struct RestartFixtureImage {
    path: PathBuf,
    #[cfg(target_os = "macos")]
    _checked: crate::setup::verified_executable::VerifiedExecutable,
}

fn restart_fixture_image(binary: &Path) -> RestartFixtureImage {
    #[cfg(target_os = "macos")]
    {
        let checksum = format!("sha256:{}", digest(&fs::read(binary).unwrap()));
        let checked =
            crate::setup::verified_executable::VerifiedExecutable::prepare(binary, &checksum)
                .unwrap();
        let path = checked.exec_path().to_path_buf();
        RestartFixtureImage {
            path,
            _checked: checked,
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        RestartFixtureImage {
            path: binary.to_path_buf(),
        }
    }
}

fn restart_home_fixture_command(data: &Path, generation: &str) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            &format!(
                "{}::restart_home_fixture",
                module_path!().split_once("::").unwrap().1
            ),
            "--ignored",
            "--nocapture",
        ])
        .current_dir(data)
        .env("ELASTOS_UPDATE_GENERATION", generation)
        .env("ELASTOS_UPDATE_RESTART", "1");
    command
}

#[tokio::test]
async fn restart_home_fixture_refuses_missing_role() {
    let fixture = PrivateFixture::new();
    let output = restart_home_fixture_command(&fixture.data, "11223344556677889900aabbccddeeff")
        .env_remove("RESTART_FIXTURE_ROLE")
        .env_remove("ELASTOS_UPDATE_GENERATION")
        .output()
        .await
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stdout}\n{stderr}");
    assert!(
        stderr.contains("RESTART_FIXTURE_ROLE is required"),
        "{stdout}\n{stderr}"
    );
}

// Reach the fixture's real readiness wait, then stop before releasing it.
// This exercises SIGTERM with no listener and no controller grace-period wait.
#[tokio::test]
async fn restart_home_fixture_exits_on_sigterm_before_readiness_release() {
    let _heavy = crate::test_support::enter_heavy_test().await;
    let fixture = PrivateFixture::new();
    fixture.publish_installed_release_listing(
        br#"{"schema":"elastos.components/v1","external":{},"capsules":{},"profiles":{}}"#,
        json!({"capsule_records": [], "capsule_records_v2": []}),
    );
    let generation = "11223344556677889900aabbccddeeff";
    let log_path = fixture.directory.join(RUNTIME_LOG);
    let log = fs::File::create(&log_path).unwrap();
    // Hold the checked image until the child has admitted it. Dropping the
    // macOS private copy removes the directory the fixture stats.
    let image = restart_fixture_image(&fixture.binary);
    let mut command = restart_home_fixture_command(&fixture.data, generation);
    command
        .env("RESTART_FIXTURE_ROLE", "candidate")
        .env("RESTART_FIXTURE_EXECUTABLE", &image.path)
        .stdout(log.try_clone().unwrap())
        .stderr(log);
    let mut child = child::OwnedChild::spawn(&mut command).unwrap();
    wait_for_fixture("fixture did not reach its readiness wait", || {
        assert!(
            child.observed_exit().unwrap().is_none(),
            "fixture exited before readiness wait: {}",
            fs::read_to_string(&log_path).unwrap_or_default()
        );
        fixture
            .data
            .join(format!("readiness-step-{generation}"))
            .exists()
    })
    .await;
    assert!(!fixture
        .data
        .join(format!("readiness-release-{generation}"))
        .exists());
    assert_eq!(
        unsafe { libc::kill(child.pid() as libc::pid_t, libc::SIGTERM) },
        0
    );
    let exited = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(status) = child.observed_exit().unwrap() {
                return status;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
    child.stop().await.unwrap();
    assert!(
        exited
            .expect("fixture ignored SIGTERM at readiness wait")
            .success(),
        "fixture did not return cleanly on SIGTERM: {}",
        fs::read_to_string(&log_path).unwrap_or_default()
    );
}

#[cfg(target_os = "macos")]
fn restart_fixture_uses_installed_image(data: &Path, running: &Path) -> bool {
    let installed = data.join("installed-runtime");
    running.file_name() == installed.file_name()
        && fs::canonicalize(running.parent().unwrap()).unwrap()
            == fs::canonicalize(installed.parent().unwrap()).unwrap()
        && fs::metadata(running).unwrap().permissions().mode() & 0o7777 == 0o755
}

#[cfg(target_os = "macos")]
#[test]
fn linked_previous_restart_requires_installed_path_and_mode() {
    let fixture = PrivateFixture::new();
    let alias = fixture.data.join("linked-bin");
    symlink(&fixture.data, &alias).unwrap();
    let linked = alias.join("installed-runtime");
    assert!(restart_fixture_uses_installed_image(&fixture.data, &linked));
    let copy = restart_fixture_image(&fixture.binary);
    assert!(!restart_fixture_uses_installed_image(
        &fixture.data,
        &copy.path
    ));
    fs::set_permissions(&fixture.binary, fs::Permissions::from_mode(0o500)).unwrap();
    assert!(!restart_fixture_uses_installed_image(
        &fixture.data,
        &linked
    ));
}

#[tokio::test]
#[ignore = "real child Home for controller restart failure tests"]
async fn restart_home_fixture() {
    use axum::{
        routing::{get, post},
        Json, Router,
    };
    let role = std::env::var("RESTART_FIXTURE_ROLE").expect("RESTART_FIXTURE_ROLE is required");
    assert!(
        matches!(role.as_str(), "candidate" | "previous"),
        "RESTART_FIXTURE_ROLE must be candidate or previous"
    );
    let data = std::env::current_dir().unwrap();
    let generation = std::env::var("ELASTOS_UPDATE_GENERATION").unwrap();
    let restarting = std::env::var("ELASTOS_UPDATE_RESTART").unwrap() == "1";
    let setting =
        |name: &str, default: &str| std::env::var(name).unwrap_or_else(|_| default.into());
    let version = setting("RESTART_FIXTURE_VERSION", "0.7.0");
    let delay: u64 = setting("RESTART_FIXTURE_READY_DELAY", "0").parse().unwrap();
    let mut term =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).unwrap();
    child::watch_parent().unwrap();
    let journal = data.join(".elastos.update-journal.json");
    if restarting && journal.exists() {
        // spawn returns before record_started replaces the claim with the child's
        // PID. Observe that replacement before startup admission reads the journal;
        // otherwise its open descriptor can be unlinked by the controller.
        tokio::select! {
            _ = wait_for_fixture(
                "controller did not record fixture Home's running PID and generation",
                || {
                    fs::read(&journal)
                        .ok()
                        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                        .is_some_and(|record| {
                            let restart = &record["restart"];
                            restart["generation"].as_str() == Some(generation.as_str())
                                && restart["pid"].as_u64()
                                    == Some(u64::from(std::process::id()))
                                && matches!(
                                    restart["phase"].as_str(),
                                    Some("previous_running" | "candidate_running")
                                )
                        })
                },
            ) => {},
            _ = term.recv() => return,
        }
    }
    #[cfg(target_os = "macos")]
    let running = PathBuf::from(std::env::var_os("RESTART_FIXTURE_EXECUTABLE").unwrap());
    #[cfg(not(target_os = "macos"))]
    let running = data.join("installed-runtime");
    #[cfg(target_os = "macos")]
    if restarting && journal.exists() && role == "previous" {
        assert!(
            restart_fixture_uses_installed_image(&data, &running),
            "Home start differs from the installation retained for recovery."
        );
    } else {
        assert!(crate::setup::verified_executable::private_exec_dir(&running).is_some());
    }
    if let Ok(version) = std::env::var("RESTART_FIXTURE_LANDLOCK") {
        crate::install_transaction::LANDLOCK_FOR_TEST.set(Some(version.parse().unwrap()));
    }
    crate::install_transaction::authorize_host_start(&data, &running).unwrap();
    // DID admission reads release signers while the update journal still owns
    // this Home. This restart fixture has no DID row, so it starts no helper.
    if restarting {
        assert!(
            crate::binaries::AdmittedProvider::admit(&data, "did-provider")
                .unwrap()
                .is_none()
        );
    }
    // The signed shell wrapper execs this test harness. Hold the real host lock using
    // the wrapper's admitted identity and this child's PID, rather than current_exe.
    let mut host_lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(data.join("host-process.lock"))
        .unwrap();
    assert_eq!(
        unsafe { libc::flock(host_lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
    host_lock.set_len(0).unwrap();
    serde_json::to_writer(
        &mut host_lock,
        &json!({
            "pid":std::process::id(), "generation":generation, "role":"gateway"
        }),
    )
    .unwrap();
    host_lock.sync_all().unwrap();
    if restarting && journal.exists() {
        OpenOptions::new()
            .append(true)
            .create(true)
            .open(data.join(format!("{role}-starts")))
            .unwrap()
            .write_all(b"start\n")
            .unwrap();
    }
    if restarting && role == "previous" && data.join("previous-fail").exists() {
        eprintln!("fixture previous start refused");
        std::process::exit(9);
    }
    // Delay readiness after startup admission observes the controller's running receipt.
    write_private(
        &data.join(format!("readiness-step-{generation}")),
        &if restarting { delay } else { 0 },
    )
    .unwrap();
    let release = data.join(format!("readiness-release-{generation}"));
    let description = format!(
        "controller did not release fixture Home: {}",
        release.display()
    );
    tokio::select! {
        _ = wait_for_fixture(&description, || release.exists()) => {},
        _ = term.recv() => return,
    }
    // A private ephemeral port, away from the operator's Home, reported to the controller.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    assert_ne!(port, BROWSER_HOME_PORT);
    write_private(&data.join("readiness-port"), &port).unwrap();
    let coords_path = crate::runtime_control::gateway_runtime_coord_path(&data);
    write_private(&coords_path, &json!({
        "api_url":format!("http://127.0.0.1:{port}"), "home_url":format!("http://127.0.0.1:{port}/home/"),
        "attach_secret":"restart-fixture-secret", "runtime_kind":"gateway",
        "pid":std::process::id(), "generation":generation,
        "binary_sha256":digest(&fs::read(data.join("installed-runtime")).unwrap())
    })).unwrap();
    let document = fs::read(data.join("capsules/home/browser/index.html")).unwrap();
    let ready = restarting.then(|| data.join(format!("{role}-ready")));
    let router = Router::new()
        .route(
            "/api/health",
            get(move || {
                let version = version.clone();
                async move { Json(json!({ "version": version })) }
            }),
        )
        .route(
            "/api/auth/attach",
            post(|Json(input): Json<Value>| async move {
                assert_eq!(input["secret"], "restart-fixture-secret");
                Json(json!({"token":"restart-fixture-token"}))
            }),
        )
        .route(
            "/home/",
            get(move || {
                let document = document.clone();
                let ready = ready.clone();
                async move {
                    if let Some(ready) = ready {
                        OpenOptions::new()
                            .append(true)
                            .create(true)
                            .open(ready)
                            .unwrap()
                            .write_all(b"ready\n")
                            .unwrap();
                    }
                    document
                }
            }),
        );
    axum::serve(listener, router)
        .with_graceful_shutdown(async move {
            term.recv().await;
        })
        .await
        .unwrap();
    // Runtime retires its coordinates before releasing the host process lock.
    fs::remove_file(coords_path).unwrap();
}

#[test]
fn migration_space_refusal_reuses_only_the_exact_current_signed_controller() {
    for case in [
        "current",
        "missing controller",
        "changed controller",
        "unsafe controller",
        "pending journal",
        "partial consumed",
    ] {
        let fixture = PrivateFixture::new();
        let source = fixture.publish_installed_release();
        publish_retained_receipt(&fixture);
        let publisher = elastos_common::localhost::publisher_release_head_path(&fixture.data)
            .parent()
            .unwrap()
            .to_path_buf();
        fs::create_dir_all(publisher.parent().unwrap()).unwrap();
        fs::rename(fixture.data.join("installation"), &publisher).unwrap();
        match case {
            "current" => {}
            "missing controller" => fs::remove_file(fixture.controller()).unwrap(),
            "changed controller" => {
                fs::write(fixture.controller(), b"foreign controller bytes").unwrap()
            }
            "unsafe controller" => {
                fs::set_permissions(fixture.controller(), fs::Permissions::from_mode(0o755))
                    .unwrap()
            }
            "pending journal" => fixture.file(
                &fixture.data.join(".elastos.update-journal.json"),
                b"{}",
                0o600,
            ),
            "partial consumed" => {
                fs::DirBuilder::new()
                    .mode(0o700)
                    .create(fixture.data.join("installation"))
                    .unwrap();
                fixture.file(
                    &installation_release_head_path(&fixture.data),
                    b"partial consumed state",
                    0o600,
                );
            }
            _ => unreachable!(),
        }
        let _lease = acquire_lease(&fixture.directory).unwrap();
        let _writer = crate::install_transaction::InstallationGuard::acquire(
            fixture.binary.parent().unwrap(),
        )
        .unwrap();
        let before = fixture.snapshot();
        let result = reuse_home_inputs_after_space_refusal(
            &fixture.data,
            &fixture.binary,
            &source,
            &fixture.directory,
            Err(elastos_common::NotEnoughFreeSpace { needed: 1 }.into()),
        );
        assert_eq!(result.is_ok(), case == "current", "{case}");
        assert_eq!(fixture.snapshot(), before, "{case}");
        if case == "current" {
            assert_eq!(
                result.unwrap().binary_sha256,
                digest(b"signed fixture Runtime")
            );
            assert!(!fixture.data.join("installation").exists());
            assert!(!fixture.data.join(".elastos.installation-migrate").exists());
        }
    }
}

#[tokio::test]
async fn stopped_home_with_unreconciled_child_record_reports_failure_and_retains_custody() {
    let _heavy = crate::test_support::enter_heavy_test().await;
    let fixture = PrivateFixture::new();
    publish_retained_receipt(&fixture);
    crate::sources::save_trusted_sources(&fixture.data, &source_config(&fixture.binary)).unwrap();
    let (_, request, _) = choice_fixture();
    let active = fixture.directory.join(ACTIVE_REQUEST);
    write_private(&active, &request).unwrap();
    let active_bytes = fs::read(&active).unwrap();
    let mut command = tokio::process::Command::new("/bin/sleep");
    command.arg("60");
    let owned = child::OwnedChild::spawn(&mut command).unwrap();
    let pid = owned.pid();
    let birth = process_start(pid).expect("live owned child has a kernel identity");
    // A record naming the stopped Home is swept once Home is reaped, so the
    // unreconciled record names a live runtime in its own process group.
    let mut command = tokio::process::Command::new("/bin/sleep");
    command.arg("60");
    let mut runtime = child::OwnedChild::spawn(&mut command).unwrap();
    let runtime_pid = runtime.pid();
    let runtime_birth = process_start(runtime_pid).expect("live runtime has a kernel identity");
    let generation = "e".repeat(32);
    let records_root = fixture.data.join("gateway-owned-runtimes");
    let records = records_root.join("a".repeat(64));
    fs::create_dir_all(&records).unwrap();
    fs::set_permissions(&records_root, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(&records, fs::Permissions::from_mode(0o700)).unwrap();
    let record = records.join(format!("{runtime_pid}.json"));
    write_private(
        &record,
        &json!({"pid":runtime_pid, "process_start":runtime_birth,
        "coords_path":fixture.data.join("retained-child-coords.json")}),
    )
    .unwrap();
    let record_bytes = fs::read(&record).unwrap();
    let mut controller = Controller {
        receipt: read_private_json(&fixture.directory.join(RECEIPT)).unwrap(),
        directory: fixture.directory.clone(),
        child: Some(owned),
        request: Some(request.clone()),
        previous_binary_sha256: String::new(),
        previous_version: request.current_version.clone(),
        generation: generation.clone(),
        host_ready: true,
        carrier: None,
        carrier_close: None,
        download_meter: Default::default(),
        test_readiness: None,
    };
    let stopped = controller.stop_child().await;
    assert!(stopped.is_err());
    assert!(format!("{:#}", stopped.as_ref().unwrap_err()).contains("still need reconciliation"));
    assert!(!controller.host_ready);
    assert_eq!(controller.generation, generation);
    let retained = controller
        .child
        .as_ref()
        .expect("uncertain custody stays with its owner");
    assert_eq!(retained.pid(), pid);
    assert!(retained.observed_exit().unwrap().is_some());
    assert!(child::generation_gone(pid, &birth).unwrap());
    assert!(runtime.observed_exit().unwrap().is_none());
    assert_eq!(fs::read(&record).unwrap(), record_bytes);
    assert_eq!(fs::read(&active).unwrap(), active_bytes);
    assert!(controller.publish_ready_result().is_err());
    // Exercise the same status selector used by serve after a failed apply.
    controller.publish_apply_result(&stopped).unwrap();
    let projected = status(&fixture.data).unwrap().unwrap();
    assert_eq!(projected.phase, "failed");
    assert_eq!(projected.id.as_deref(), Some(request.id.as_str()));
    assert!(projected.message.contains("recover"));
    assert!(!projected.message.contains("ready"));
    let mut next_request = request;
    next_request.id = "f".repeat(32);
    assert!(queue_update(&fixture.data, next_request).is_err());
    assert!(!fixture.directory.join(REQUEST).exists());
    assert_eq!(fs::read(&active).unwrap(), active_bytes);
    // Once the recorded runtime is gone, retry sweeps its record and releases
    // the already reaped host.
    runtime.stop().await.unwrap();
    assert!(child::generation_gone(runtime_pid, &runtime_birth).unwrap());
    controller.stop_child().await.unwrap();
    assert!(!record.exists());
    assert!(!records.exists());
    assert!(controller.child.is_none());
    assert!(!controller.host_ready);
    assert!(controller.generation.is_empty());
    assert!(child::generation_gone(pid, &birth).unwrap());
}

/// A Home that was copied while it ran brings along the record of an app process
/// of its old place. The copy stops for an update like any Home. The process and
/// the records of the old place stay, and so does a record of the copy itself.
#[tokio::test]
async fn a_copied_home_stops_for_an_update_and_leaves_its_old_place_alone() {
    use crate::runtime_control::gateway_children::refuse_unreconciled_groups;
    let _heavy = crate::test_support::enter_heavy_test().await;
    let sleeping = || {
        let mut command = tokio::process::Command::new("/bin/sleep");
        command.arg("60");
        child::OwnedChild::spawn(&mut command).unwrap()
    };
    let record = |data: &Path, pid: u32| {
        let folder = data.join("gateway-owned-runtimes").join("a".repeat(64));
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join(format!("{pid}.json"));
        let coords_path = data.join("home-runtime-coords.json");
        write_private(
            &path,
            &json!({"pid": pid, "process_start": process_start(pid).unwrap(),
            "coords_path": coords_path}),
        )
        .unwrap();
        path
    };
    let old = PrivateFixture::new();
    publish_retained_receipt(&old);
    let old_app = sleeping();
    let old_record = record(&old.data, old_app.pid());
    let old_bytes = fs::read(&old_record).unwrap();

    let place = tempfile::tempdir().unwrap();
    let data = fs::canonicalize(place.path()).unwrap().join("elastos");
    let copied = std::process::Command::new("cp")
        .arg("-Rp")
        .args([&old.data, &data])
        .status()
        .unwrap();
    assert!(copied.success());
    let refused = refuse_unreconciled_groups(&data).unwrap_err().to_string();
    assert!(
        refused.contains("outside their owner data root"),
        "{refused}"
    );

    let mut own_app = sleeping();
    let own_record = record(&data, own_app.pid());
    let binary = data.join("installed-runtime");
    drop_receipt_from_elsewhere(&data, &binary).unwrap();
    let left = fs::read_dir(own_record.parent().unwrap()).unwrap();
    let left: Vec<_> = left.map(|entry| entry.unwrap().path()).collect();
    assert_eq!(left, [own_record]);
    let refused = refuse_unreconciled_groups(&data).unwrap_err().to_string();
    assert!(refused.contains("still need reconciliation"), "{refused}");
    own_app.stop().await.unwrap();

    let (_, request, _) = choice_fixture();
    let mut receipt: Receipt = read_private_json(&old.directory.join(RECEIPT)).unwrap();
    receipt.data_dir = data.clone();
    receipt.binary = binary;
    let mut controller = Controller {
        receipt,
        directory: data.join(DIRECTORY),
        child: Some(sleeping()),
        request: None,
        previous_binary_sha256: String::new(),
        previous_version: request.current_version,
        generation: "e".repeat(32),
        host_ready: true,
        carrier: None,
        carrier_close: None,
        download_meter: Default::default(),
        test_readiness: None,
    };
    controller.stop_child().await.unwrap();
    assert!(controller.child.is_none());
    assert!(old_app.observed_exit().unwrap().is_none());
    assert_eq!(fs::read(&old_record).unwrap(), old_bytes);
    assert!(old.directory.join(RECEIPT).exists());
}

struct StagingRestartOwner {
    controller: Controller,
    host: Option<crate::host_lock::FileLock>,
    stops: usize,
    starts: usize,
    fail_candidate: bool,
    candidate_support: PathBuf,
}

impl crate::update::RestartOwner for StagingRestartOwner {
    fn started_home_runs(&self) -> anyhow::Result<()> {
        Ok(())
    }
    fn download_plan(&self, completed: u64, total: Option<u64>) -> Result<()> {
        crate::update::RestartOwner::download_plan(&self.controller, completed, total)
    }
    fn progress(&self, phase: &str, message: &str) -> Result<()> {
        self.controller.publish(phase, message)
    }
    fn plan(&self, support: String, previous: &str, candidate: &str) -> Result<RestartPlan> {
        crate::update::RestartOwner::plan(&self.controller, support, previous, candidate)
    }
    fn stop<'a>(
        &'a mut self,
    ) -> Pin<Box<dyn std::future::Future<Output = Result<()>> + Send + 'a>> {
        Box::pin(async move {
            if self.stops == 0 {
                let data = &self.controller.receipt.data_dir;
                assert_eq!(
                    fs::read(&self.controller.receipt.binary).unwrap(),
                    b"signed fixture Runtime"
                );
                assert_eq!(
                    fs::read(data.join("bin/fixture-provider")).unwrap(),
                    b"old support"
                );
                for (destination, name) in [
                    (self.controller.receipt.binary.clone(), "runtime_binary"),
                    (data.join("components.json"), "components"),
                    (data.join("sources.json"), "sources"),
                    (installation_release_head_path(data), "release_head"),
                    (installation_release_manifest_path(data), "release_manifest"),
                ] {
                    assert!(
                        destination
                            .parent()
                            .unwrap()
                            .join(".elastos.update-stage")
                            .join(name)
                            .is_file(),
                        "{name} is not staged"
                    );
                }
                assert!(fs::read_dir(data.join(".elastos.update-support"))
                    .unwrap()
                    .any(|entry| entry
                        .unwrap()
                        .file_name()
                        .to_string_lossy()
                        .starts_with("stage-")));
                assert!(self.controller.child.is_some());
                assert_eq!(status(data)?.unwrap().phase, "restarting");
            }
            self.stops += 1;
            self.host.take();
            self.controller.stop_child().await?;
            Ok(())
        })
    }
    fn start<'a>(
        &'a mut self,
        transaction: &'a InstallTransaction,
        record: RestartRecord,
    ) -> Pin<Box<dyn std::future::Future<Output = Result<()>> + Send + 'a>> {
        Box::pin(async move {
            self.starts += 1;
            if self.fail_candidate && record.phase == RestartPhase::CandidateStartClaimed {
                bail!("fixture candidate failed to start");
            }
            let previous = record.phase == RestartPhase::PreviousStartClaimed;
            assert_eq!(
                fs::read(transaction.data_dir().join(if previous {
                    Path::new("bin/fixture-provider")
                } else {
                    &self.candidate_support
                }))?,
                if previous {
                    b"old support".as_slice()
                } else {
                    b"new support".as_slice()
                }
            );
            transaction.verify_support(previous)?;
            let mut command = tokio::process::Command::new("/bin/sh");
            command.args(["-c", "exec sleep 60"]);
            let child = child::OwnedChild::spawn(&mut command)?;
            transaction.record_started(
                &record.generation,
                child.pid(),
                process_start(child.pid()).unwrap(),
            )?;
            self.controller.child = Some(child);
            self.controller.generation = record.generation;
            self.controller.host_ready = true;
            Ok(())
        })
    }
}

#[tokio::test]
async fn home_launch_and_browser_paths_refuse_a_release_whose_record_differs_before_writing() {
    let app = b"fixture app archive";
    let row = json!({"install_path":"capsules/fixture-app", "extract_path":"fixture-app",
        "release_path":"fixture-app.tar.gz", "cid":raw_cid(app),
        "checksum":format!("sha256:{}", digest(app)), "size":app.len()});
    let components = serde_json::to_vec(&json!({
        "schema":"elastos.components/v1", "capsules":{}, "profiles":{},
        "external":{"fixture-app":{"install_path":"capsules/fixture-app","platforms":{"*":row}}}
    }))
    .unwrap();
    let did = crate::crypto::encode_signing_key_did(&test_key());
    let record = |size: usize| {
        crate::capsule_record::signed_record_v2(
            &test_key(),
            json!({"schema":"elastos.capsule.record/v2", "bundle_cid": "bafkreid46p2l75p47opclbxhh56vvq2355cg3ohh7ruypnygjuy2p52ibu", "name":"fixture-app", "platform":"*",
                "capsule_version":null, "sha256":digest(app), "size":size, "cid":raw_cid(app),
                "release_path":"fixture-app.tar.gz", "signer_did":did}),
        )
    };
    let fixture = PrivateFixture::new();
    fixture.publish_installed_release_listing(
        &components,
        crate::capsule_record::record_release_fields(&test_key(), vec![record(app.len() + 1)]),
    );
    // The refusal names the record, so it comes before any Carrier fetch.
    let error =
        crate::setup::ensure_capsule_component_for_home_launch(&fixture.data, "fixture-app")
            .await
            .unwrap_err();
    assert!(
        format!("{error:#}").contains("differs from the release components"),
        "{error:#}"
    );
    // The shared check the Browser helper and image downloads run first.
    let error = crate::setup::admit_installed_components(
        &fixture.data,
        crate::setup::FirstPartyCarrierContext::Runtime,
    )
    .err()
    .expect("a differing record is refused");
    assert!(error
        .to_string()
        .contains("differs from the release components"));
    assert!(!fixture.data.join("capsules/fixture-app").exists());

    let fixture = PrivateFixture::new();
    fixture.publish_installed_release_listing(
        &components,
        crate::capsule_record::record_release_fields(&test_key(), vec![record(app.len())]),
    );
    let admitted = crate::setup::admit_installed_components(
        &fixture.data,
        crate::setup::FirstPartyCarrierContext::Runtime,
    )
    .unwrap()
    .unwrap();
    assert_eq!(admitted.bytes, components);
    // A Runtime admission holds the installation writer until it is dropped.
    assert!(crate::install_transaction::acquire_installed_writer(&fixture.data).is_err());
    drop(admitted);
    assert!(crate::install_transaction::acquire_installed_writer(&fixture.data).is_ok());
}

#[test]
fn host_start_signed_reader_refuses_unclaimed_or_invalid_installations() {
    let fixture = PrivateFixture::new();
    let source = fixture.publish_installed_release();
    // A normal signed start has no journal. That absence never admits a
    // different executable under the host-start reader.
    crate::installed_release::read_signed_release(
        &fixture.data,
        &fixture.binary,
        &source,
        false,
        true,
    )
    .unwrap();
    let other_binary = fixture.data.join("other-runtime");
    fixture.file(&other_binary, b"other Runtime", 0o755);
    let error = crate::installed_release::read_signed_release(
        &fixture.data,
        &other_binary,
        &source,
        false,
        true,
    )
    .unwrap_err();
    assert!(
        format!("{error:#}").contains("Installed source binary path differs from its writer"),
        "{error:#}"
    );

    let writer = prepare_host_fence_release(&fixture, &fixture.binary, false);
    let error = crate::installed_release::read_signed_release(
        &fixture.data,
        &fixture.binary,
        &source,
        false,
        true,
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("Run `elastos update` again"),
        "{error:#}"
    );
    assert!(crate::setup::installed_release_signers(&fixture.data).is_err());
    drop(writer);

    let fixture = PrivateFixture::new();
    let source = fixture.publish_installed_release();
    let writer = prepare_host_fence_release(&fixture, &fixture.binary, true);
    writer.commit_checked(|| Ok(())).unwrap();
    let claim = writer.claim_start(false).unwrap();
    let wrong_generation = "00000000000000000000000000000000";
    assert_ne!(claim.generation, wrong_generation);
    assert!(
        crate::install_transaction::authorize_host_start_with_generation(
            &fixture.data,
            &fixture.binary,
            Some(wrong_generation),
            std::process::id(),
        )
        .is_err()
    );
    let other_binary = fixture.data.join("alternate-bin/installed-runtime");
    fs::create_dir(other_binary.parent().unwrap()).unwrap();
    fixture.file(&other_binary, b"candidate fixture Runtime", 0o755);
    let error = crate::install_transaction::authorize_host_start_with_generation(
        &fixture.data,
        &other_binary,
        Some(&claim.generation),
        std::process::id(),
    )
    .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("differs from the installation retained for recovery"),
        "{error:#}"
    );
    assert_ne!(
        std::env::var("ELASTOS_UPDATE_GENERATION").ok().as_deref(),
        Some(claim.generation.as_str()),
        "this test needs an unclaimed process"
    );
    let error = crate::installed_release::read_signed_release(
        &fixture.data,
        &fixture.binary,
        &source,
        false,
        true,
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("claimed generation"),
        "{error:#}"
    );
    let error = crate::setup::installed_release_signers(&fixture.data).unwrap_err();
    assert!(
        error.to_string().contains("claimed generation"),
        "{error:#}"
    );
    let error = crate::installed_release::read_signed_release(
        &fixture.data,
        &other_binary,
        &source,
        false,
        true,
    )
    .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("differs from the installation retained for recovery"),
        "{error:#}"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn installed_private_exec_copy_update_rollback_and_recovery_pass_host_start() {
    use crate::install_transaction::authorize_host_start_with_generation;
    use crate::setup::verified_executable::VerifiedExecutable;

    let fixture = PrivateFixture::new();
    fixture.publish_installed_release();
    publish_retained_receipt(&fixture);
    let mut writer = prepare_host_fence_release(&fixture, &fixture.binary, true);
    writer.commit_checked(|| Ok(())).unwrap();
    let mut previous_generation = None;
    for journey in ["update", "rollback", "recovery"] {
        let claim = writer.claim_start(journey != "update").unwrap();
        let expected = format!("sha256:{}", digest(&fs::read(&fixture.binary).unwrap()));
        let held = VerifiedExecutable::prepare(&fixture.binary, &expected).unwrap();
        assert_ne!(held.exec_path(), fixture.binary);
        assert_eq!(
            fs::metadata(held.exec_path()).unwrap().mode() & 0o777,
            0o500
        );
        authorize_host_start_with_generation(
            &fixture.data,
            held.exec_path(),
            Some(&claim.generation),
            std::process::id(),
        )
        .unwrap_or_else(|error| panic!("{journey}: {error:#}"));
        assert!(authorize_host_start_with_generation(
            &fixture.data,
            held.exec_path(),
            previous_generation.as_deref(),
            std::process::id(),
        )
        .is_err());
        // A private directory grants location ownership, not byte authority.
        fs::set_permissions(held.exec_path(), fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(held.exec_path(), b"replacement image").unwrap();
        fs::set_permissions(held.exec_path(), fs::Permissions::from_mode(0o500)).unwrap();
        let error = authorize_host_start_with_generation(
            &fixture.data,
            held.exec_path(),
            Some(&claim.generation),
            std::process::id(),
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("claimed Runtime binary changed"),
            "{error:#}"
        );
        writer
            .record_started(
                &claim.generation,
                std::process::id(),
                "fixture birth".into(),
            )
            .unwrap();
        match journey {
            "update" => writer.restore_for_restart().unwrap(),
            "rollback" => {
                writer.retire_previous_start().unwrap();
                drop(writer);
                writer = InstallTransaction::acquire(&fixture.data, &fixture.binary).unwrap();
            }
            "recovery" => {
                let journal_name = ".elastos.update-journal.json";
                let mut copy_journal: Value =
                    read_private_json(&fixture.data.join(journal_name)).unwrap();
                writer
                    .record_ready(&claim.generation, std::process::id())
                    .unwrap();
                writer.finish_restart().unwrap();
                // Only the installation's journal can admit a private copy.
                let unowned = VerifiedExecutable::prepare(&fixture.binary, &expected).unwrap();
                copy_journal["binary_basename"] = json!("executable");
                write_private(
                    &unowned.exec_path().parent().unwrap().join(journal_name),
                    &copy_journal,
                )
                .unwrap();
                let error = authorize_host_start_with_generation(
                    &fixture.data,
                    unowned.exec_path(),
                    Some(&claim.generation),
                    std::process::id(),
                )
                .unwrap_err();
                assert!(
                    error
                        .to_string()
                        .contains("differs from the installation retained"),
                    "{error:#}"
                );
            }
            _ => unreachable!(),
        }
        previous_generation = Some(claim.generation);
    }
    assert_no_recovery_files(&fixture);
}

/// A claimed update restart reads its signed pair while that update's own
/// private scratch folders still sit beside it in `installation/`. Nothing
/// else is admitted there, and without a claimed restart the folders refuse.
#[tokio::test]
async fn host_start_reader_admits_only_the_claimed_updates_private_scratch_folders() {
    let _heavy = crate::test_support::enter_heavy_test().await;
    let installation = |fixture: &PrivateFixture| fixture.data.join("installation");
    let read = |fixture: &PrivateFixture, generation: Option<&str>, pid: u32| {
        let source = crate::setup::installed_release_source(&fixture.data)
            .unwrap()
            .unwrap();
        crate::installed_release::read_signed_release_for_host_start_with_generation(
            &fixture.data,
            &fixture.binary,
            &source,
            false,
            generation,
            pid,
        )
    };
    let refused = |result: Result<(Vec<u8>, Vec<u8>)>| {
        let error = format!("{:#}", result.unwrap_err());
        assert!(
            error.contains("Installed release inputs require repair"),
            "{error}"
        );
    };

    // (b) No journal: the update folders are not installed inputs.
    let fixture = PrivateFixture::new();
    fixture.publish_installed_release();
    read(&fixture, None, std::process::id()).unwrap();
    for name in [".elastos.update-stage", ".elastos.update-rollback"] {
        fs::DirBuilder::new()
            .mode(0o700)
            .create(installation(&fixture).join(name))
            .unwrap();
        refused(read(&fixture, None, std::process::id()));
    }

    // (a) The real update's restart hop leaves both folders until finalize.
    let (fixture, _) = dead_previous_start(&_heavy).await;
    let record = InstallTransaction::acquire(&fixture.data, &fixture.binary)
        .unwrap()
        .restart_record()
        .unwrap();
    let stage = installation(&fixture).join(".elastos.update-stage");
    let rollback = installation(&fixture).join(".elastos.update-rollback");
    assert!(stage.is_dir() && rollback.is_dir());
    let pid = record.pid.unwrap();
    let claimed = || read(&fixture, Some(&record.generation), pid);
    let (release, _) = claimed().unwrap();
    assert_eq!(
        release,
        fs::read(installation_release_manifest_path(&fixture.data)).unwrap()
    );
    // An unclaimed start still meets the pending journal's fence.
    assert!(read(&fixture, None, pid).is_err());

    // (c) Each folder must pass the strict private directory check.
    fs::set_permissions(&stage, fs::Permissions::from_mode(0o755)).unwrap();
    refused(claimed());
    fs::set_permissions(&stage, fs::Permissions::from_mode(0o700)).unwrap();
    claimed().unwrap();
    let held = fixture.data.join("held-stage");
    fs::rename(&stage, &held).unwrap();
    symlink(&held, &stage).unwrap();
    refused(claimed());
    fs::remove_file(&stage).unwrap();
    fs::rename(&held, &stage).unwrap();
    claimed().unwrap();

    // (d) Any other entry is still refused, even a private folder.
    for name in [
        ".elastos.update-journal.json",
        ".elastos.update-stage2",
        "extra",
    ] {
        let extra = installation(&fixture).join(name);
        fs::DirBuilder::new().mode(0o700).create(&extra).unwrap();
        refused(claimed());
        fs::remove_dir(&extra).unwrap();
    }
    fixture.file(&installation(&fixture).join("extra"), b"extra", 0o600);
    refused(claimed());
}

#[test]
fn installed_release_signers_name_only_rows_their_signed_record_matches() {
    let app = b"fixture app archive";
    let row = json!({"install_path":"capsules/fixture-app", "extract_path":"fixture-app",
        "release_path":"fixture-app.tar.gz", "cid":raw_cid(app),
        "checksum":format!("sha256:{}", digest(app)), "size":app.len()});
    let components = serde_json::to_vec(&json!({
        "schema":"elastos.components/v1", "capsules":{}, "profiles":{},
        "external":{"fixture-app":{"install_path":"capsules/fixture-app","platforms":{"*":row}}}
    }))
    .unwrap();
    let did = crate::crypto::encode_signing_key_did(&test_key());
    let record = |size: usize| {
        crate::capsule_record::signed_record_v2(
            &test_key(),
            json!({"schema":"elastos.capsule.record/v2", "bundle_cid": "bafkreid46p2l75p47opclbxhh56vvq2355cg3ohh7ruypnygjuy2p52ibu", "name":"fixture-app", "platform":"*",
                "capsule_version":null, "sha256":digest(app), "size":size, "cid":raw_cid(app),
                "release_path":"fixture-app.tar.gz", "signer_did":did}),
        )
    };
    // A Home without a signed release names no signer.
    let fixture = PrivateFixture::new();
    assert!(crate::setup::installed_release_signers(&fixture.data)
        .unwrap()
        .is_empty());
    // A signed release needs records before it can name any signer.
    fixture.publish_installed_release_listing(&components, json!({}));
    assert!(crate::setup::installed_release_signers(&fixture.data).is_err());

    let fixture = PrivateFixture::new();
    fixture.publish_installed_release_listing(
        &components,
        crate::capsule_record::record_release_fields(&test_key(), vec![record(app.len())]),
    );
    assert_eq!(
        crate::setup::installed_release_signers(&fixture.data).unwrap(),
        std::collections::BTreeMap::from([("fixture-app".to_owned(), did.clone())])
    );

    // A signed record also requires the archive CID on its components row.
    let fixture = PrivateFixture::new();
    let mut missing_cid: Value = serde_json::from_slice(&components).unwrap();
    missing_cid["external"]["fixture-app"]["platforms"]["*"]
        .as_object_mut()
        .unwrap()
        .remove("cid");
    fixture.publish_installed_release_listing(
        &serde_json::to_vec(&missing_cid).unwrap(),
        crate::capsule_record::record_release_fields(&test_key(), vec![record(app.len())]),
    );
    assert!(crate::setup::installed_release_signers(&fixture.data).is_err());

    // A record that differs from its row names nobody.
    let fixture = PrivateFixture::new();
    fixture.publish_installed_release_listing(
        &components,
        crate::capsule_record::record_release_fields(&test_key(), vec![record(app.len() + 1)]),
    );
    assert!(crate::setup::installed_release_signers(&fixture.data).is_err());

    // Nor does a record signed by a key the Home does not trust.
    let fixture = PrivateFixture::new();
    let other = ed25519_dalek::SigningKey::from_bytes(&[44; 32]);
    let foreign = crate::capsule_record::signed_record_v2(
        &other,
        json!({"schema":"elastos.capsule.record/v2", "bundle_cid": "bafkreid46p2l75p47opclbxhh56vvq2355cg3ohh7ruypnygjuy2p52ibu", "name":"fixture-app", "platform":"*",
            "capsule_version":null, "sha256":digest(app), "size":app.len(), "cid":raw_cid(app),
            "release_path":"fixture-app.tar.gz",
            "signer_did":crate::crypto::encode_signing_key_did(&other)}),
    );
    fixture.publish_installed_release_listing(
        &components,
        crate::capsule_record::record_release_fields(&test_key(), vec![foreign]),
    );
    assert!(crate::setup::installed_release_signers(&fixture.data).is_err());
}

#[tokio::test]
async fn staged_support_skips_linux_only_home_component_on_darwin() {
    let fixture = PrivateFixture::new();
    fixture.publish_installed_release();
    publish_retained_receipt(&fixture);
    let mut owner = Controller {
        receipt: read_private_json(&fixture.directory.join(RECEIPT)).unwrap(),
        directory: fixture.directory.clone(),
        child: None,
        request: None,
        previous_binary_sha256: digest(b"signed fixture Runtime"),
        previous_version: "0.7.0".into(),
        generation: String::new(),
        host_ready: false,
        carrier: None,
        carrier_close: None,
        download_meter: Default::default(),
        test_readiness: None,
    };
    let components = serde_json::to_vec(&json!({
        "schema":"elastos.components/v1", "capsules":{},
        "profiles":{"home":{"components":["browser-stream-bridge"]}},
        "external":{"browser-stream-bridge":{
            "install_path":"bin/browser-stream-bridge",
            "platforms":{"linux-arm64":{
                "release_path":"browser-stream-bridge-linux-arm64", "cid":raw_cid(b"linux support"),
                "checksum":format!("sha256:{}", digest(b"linux support")), "size":b"linux support".len()
            }}
        }}
    }))
    .unwrap();
    let fetch: crate::update::FetchFn = Box::new(|_| panic!("unavailable support fetched"));
    let (_, paths) = crate::setup::stage_update_support(
        &fixture.data,
        &fs::read(fixture.data.join("components.json")).unwrap(),
        &components,
        "darwin-arm64",
        &crate::capsule_record::UpdateRecords {
            installed: None,
            next: crate::capsule_record::test_release_admission(&components, 71),
        },
        &fetch,
        &mut owner,
    )
    .await
    .unwrap();
    assert!(paths.is_empty());
}

#[tokio::test]
async fn staged_support_replaces_a_component_left_by_an_interrupted_undo() {
    let fixture = PrivateFixture::new();
    fixture.publish_installed_release();
    publish_retained_receipt(&fixture);
    let mut owner = Controller {
        receipt: read_private_json(&fixture.directory.join(RECEIPT)).unwrap(),
        directory: fixture.directory.clone(),
        child: None,
        request: None,
        previous_binary_sha256: digest(b"signed fixture Runtime"),
        previous_version: "0.7.0".into(),
        generation: String::new(),
        host_ready: false,
        carrier: None,
        carrier_close: None,
        download_meter: Default::default(),
        test_readiness: None,
    };
    // The description is unchanged; the installed bytes are another release's.
    fs::create_dir(fixture.data.join("bin")).unwrap();
    fixture.file(
        &fixture.data.join("bin/fixture-provider"),
        b"previous release support",
        0o755,
    );
    let signed = b"this release support";
    let cid = raw_cid(signed);
    let components = serde_json::to_vec(&json!({
        "schema":"elastos.components/v1", "capsules":{}, "profiles":{},
        "external":{"fixture-provider":{"install_path":"bin/fixture-provider", "platforms":{
            (crate::setup::detect_platform()): {"release_path":"fixture-provider", "cid":cid, "checksum":format!("sha256:{}", digest(signed)), "size":signed.len()}
        }}}
    }))
    .unwrap();
    let fetch: crate::update::FetchFn = Box::new(move |key| {
        assert_eq!(key, cid);
        Box::pin(async move { Ok(signed.to_vec()) })
    });
    let (_stage, paths) = crate::setup::stage_update_support(
        &fixture.data,
        &components,
        &components,
        &crate::setup::detect_platform(),
        &crate::capsule_record::UpdateRecords {
            installed: None,
            next: crate::capsule_record::test_release_admission(&components, 71),
        },
        &fetch,
        &mut owner,
    )
    .await
    .unwrap();
    assert_eq!(paths.len(), 1);
    assert_eq!(paths[0].0, Path::new("bin/fixture-provider"));
    assert_eq!(fs::read(&paths[0].1).unwrap(), signed);
}

/// An installed release whose Home profile needs one signed provider and whose
/// components pin a signed catalogue; neither is installed yet.
fn release_with_provider_and_catalogue(
    fixture: &PrivateFixture,
) -> (TrustedSource, Vec<u8>, String, Vec<u8>) {
    let provider = b"this release provider".to_vec();
    let mut payload = crate::api::capsule_inventory::tests::model_catalog_fixture();
    payload["published_at"] = json!(1);
    let (trust, catalogue) = crate::api::capsule_inventory::tests::sign_model_catalog(&payload);
    let components = serde_json::to_vec(&json!({
        "schema":"elastos.components/v1", "capsules":{}, "model_catalog":trust,
        "profiles":{"home":{"components":["fixture-provider"]}},
        "external":{"fixture-provider":{"install_path":"bin/fixture-provider","platforms":{"*":{
            "release_path":"fixture-provider","cid":raw_cid(&provider),
            "checksum":format!("sha256:{}", digest(&provider)),"size":provider.len()}}}}
    }))
    .unwrap();
    fs::create_dir(fixture.data.join("bin")).unwrap();
    let source = fixture.publish_installed_release_with_components(&components);
    (source, provider, trust.head_cid, catalogue)
}

#[tokio::test]
async fn system_update_and_undo_repair_the_installed_release_before_admission() {
    for case in ["catalogue", "component", "catalogue offline"] {
        let fixture = PrivateFixture::new();
        let (mut source, provider, catalogue_cid, catalogue) =
            release_with_provider_and_catalogue(&fixture);
        let mut server = None;
        if case == "component" {
            // An Undo stopped halfway left the other release's provider.
            fixture.file(
                &fixture.data.join("bin/fixture-provider"),
                b"other release provider",
                0o755,
            );
            fixture.file(&fixture.data.join("model-catalog.json"), &catalogue, 0o600);
            let (reachable, endpoint, serving) = crate::setup::tests::carrier_cid_source(
                &fixture.data,
                &source,
                std::collections::HashMap::from([(raw_cid(&provider), provider.clone())]),
            )
            .await;
            source = reachable;
            server = Some((endpoint, serving));
        } else {
            // An older updater installed this release without its catalogue.
            fixture.file(&fixture.data.join("bin/fixture-provider"), &provider, 0o755);
        }
        let served = (catalogue_cid.clone(), catalogue.clone());
        let offline = case == "catalogue offline";
        let fetch: crate::update::FetchFn = Box::new(move |cid| {
            let bytes = if offline {
                Err(anyhow::Error::from(crate::update::UpdateSourceUnavailable))
            } else {
                assert_eq!(cid, served.0);
                Ok(served.1.clone())
            };
            Box::pin(async move { bytes })
        });
        let result = admit_for_update(&fixture.data, &fixture.binary, &source, &fetch).await;
        if let Some((endpoint, serving)) = server {
            endpoint.close().await;
            // Repair downloads the provider, then checks the signed record by the same CID.
            assert_eq!(
                serving.await.unwrap(),
                [raw_cid(&provider), raw_cid(&provider)]
            );
        }
        if offline {
            let error = result.unwrap_err();
            assert!(
                format!("{error:#}").contains("Check that this computer is online, then try again"),
                "{error:#}"
            );
            assert!(matches!(
                classify_apply_failure(&error),
                ApplyFailure::SourceUnavailable
            ));
            assert!(!fixture.data.join("model-catalog.json").exists());
            continue;
        }
        assert_eq!(
            result.unwrap(),
            digest(&fs::read(&fixture.binary).unwrap()),
            "{case}"
        );
        assert_eq!(
            fs::read(fixture.data.join("bin/fixture-provider")).unwrap(),
            provider
        );
        assert_eq!(
            fs::read(fixture.data.join("model-catalog.json")).unwrap(),
            catalogue
        );
    }
}

/// Home was ended while an update unpacked its parts and tried the new program.
/// The next update removes both, and only them.
#[tokio::test]
async fn an_update_removes_what_a_cut_one_left() {
    let fixture = PrivateFixture::new();
    let (source, provider, catalogue_cid, catalogue) =
        release_with_provider_and_catalogue(&fixture);
    fixture.file(&fixture.data.join("bin/fixture-provider"), &provider, 0o755);
    let served = [(raw_cid(&provider), provider), (catalogue_cid, catalogue)];
    let served = std::collections::HashMap::from(served);
    let fetch: crate::update::FetchFn = Box::new(move |cid| {
        let bytes = Ok(served[&cid].clone());
        Box::pin(async move { bytes })
    });
    let components = fs::read(fixture.data.join("components.json")).unwrap();
    let records = crate::capsule_record::UpdateRecords {
        installed: None,
        next: crate::capsule_record::test_release_admission(&components, 71),
    };
    let (unpacked, _) = crate::setup::stage_update_support(
        &fixture.data,
        &components,
        &components,
        &crate::setup::detect_platform(),
        &records,
        &fetch,
        &mut (),
    )
    .await
    .unwrap();
    // The process ended here, so nothing removed the folder.
    let unpacked = std::mem::ManuallyDrop::new(unpacked).path().to_path_buf();
    fs::write(unpacked.join("part"), b"unpacked").unwrap();
    let programs = fixture.binary.parent().unwrap();
    let candidate = programs.join(format!("{}x", crate::update::CANDIDATE_CHECK));
    fixture.file(&candidate, b"new program", 0o700);
    let others = [fixture.data.join(".tmpother"), programs.join(".tmpother")];
    for other in &others {
        fs::write(other, b"not of an update").unwrap();
    }
    admit_for_update(&fixture.data, &fixture.binary, &source, &fetch)
        .await
        .unwrap();
    assert!(!unpacked.exists(), "{}", unpacked.display());
    assert!(!candidate.exists());
    assert!(others.iter().all(|other| other.exists()));
}

/// System Update asks first whether the Home is ready, so a refused one leaves
/// even the installed release's damaged files alone.
#[cfg(feature = "passphrase-unlock")]
#[tokio::test]
async fn system_update_of_a_home_that_is_not_ready_repairs_nothing() {
    let fixture = PrivateFixture::new();
    let (source, _, _, catalogue) = release_with_provider_and_catalogue(&fixture);
    let data = fixture.data.canonicalize().unwrap();
    let (_, document) = crate::auth::reads::locked_startup::locked_root(&data).unwrap();
    fs::write(document.with_file_name("plain.md"), b"not protected").unwrap();
    let provider = data.join("bin/fixture-provider");
    fixture.file(&provider, b"other release provider", 0o755);
    let leftover = data.join("bin/.fixture-provider.elastos-replace/partial");
    fs::create_dir_all(&leftover).unwrap();
    let fetch: crate::update::FetchFn = Box::new(move |_| {
        let bytes = Ok(catalogue.clone());
        Box::pin(async move { bytes })
    });
    let result = admit_for_update(&data, &fixture.binary, &source, &fetch).await;
    let error = format!("{:#}", result.unwrap_err());
    assert!(error.contains("not encrypted"), "{error}");
    assert_eq!(fs::read(&provider).unwrap(), b"other release provider");
    assert!(leftover.exists(), "{error}");
    assert!(!data.join("model-catalog.json").exists(), "{error}");
}

#[tokio::test]
async fn home_starts_offline_without_its_catalogue_and_restores_it_once_reachable() {
    let fixture = PrivateFixture::new();
    let (source, provider, catalogue_cid, catalogue) =
        release_with_provider_and_catalogue(&fixture);
    fixture.file(&fixture.data.join("bin/fixture-provider"), &provider, 0o755);
    // The fixture source has no reachable Carrier address.
    repair_installed_support(&fixture.data, &fixture.binary, &source)
        .await
        .unwrap();
    assert!(!fixture.data.join("model-catalog.json").exists());
    crate::installed_release::read_without_migration(&fixture.data, &fixture.binary, &source)
        .unwrap();
    let error = crate::setup::retry_model_catalog(&fixture.data)
        .await
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("Check that this computer is online, then try again"),
        "{error:#}"
    );
    assert!(crate::api::capsule_inventory::model_catalog_entries(&fixture.data).is_err());

    // The next start reaches the source and restores the pinned catalogue.
    let (source, server, serving) = crate::setup::tests::carrier_cid_source(
        &fixture.data,
        &source,
        std::collections::HashMap::from([(catalogue_cid.clone(), catalogue.clone())]),
    )
    .await;
    repair_installed_support(&fixture.data, &fixture.binary, &source)
        .await
        .unwrap();
    server.close().await;
    assert_eq!(serving.await.unwrap(), [catalogue_cid]);
    assert_eq!(
        fs::read(fixture.data.join("model-catalog.json")).unwrap(),
        catalogue
    );
    assert_eq!(
        fs::metadata(fixture.data.join("model-catalog.json"))
            .unwrap()
            .mode()
            & 0o777,
        0o600
    );
}

#[tokio::test]
async fn stage_before_stop_preserves_home_on_fetch_or_verify_failure_and_restarts_once() {
    for outcome in [
        "head fetch",
        "head verify",
        "release fetch",
        "release verify",
        "components fetch",
        "components verify",
        "candidate verify",
        "binary fetch",
        "binary verify",
        "support fetch",
        "support verify",
        "missing checksum",
        "development strategy",
        "optional missing checksum",
        "metadata development strategy",
        "updated",
        "app fetch",
        "app verify",
        "app manifest",
        "support path",
        "support path fetch",
        "moved",
        "moved restored",
        "bundle",
        "bundle restored",
        "restored",
        "optional restored",
        "optional moved restored",
        "catalogue",
        "catalogue restored",
        "catalogue fetch",
        "canary updated",
    ] {
        let fixture = PrivateFixture::new();
        fs::create_dir(fixture.data.join("bin")).unwrap();
        fixture.file(
            &fixture.data.join("bin/fixture-provider"),
            b"old support",
            0o755,
        );
        let manifest = |bytes: &[u8]| {
            serde_json::to_vec(&json!({
            "schema":"elastos.components/v1", "profiles":{}, "capsules":{},
            "external":{"fixture-provider":{"install_path":"bin/fixture-provider", "platforms":{
                (crate::setup::detect_platform()): {"release_path":"fixture-provider", "cid":raw_cid(bytes), "checksum":format!("sha256:{}", digest(bytes)), "size":bytes.len()}
            }}}
        })).unwrap()
        };
        fs::create_dir_all(fixture.data.join("capsules/fixture-app")).unwrap();
        fixture.file(
            &fixture.data.join("capsules/fixture-app/capsule.json"),
            b"old app",
            0o644,
        );
        // The cached app is staged through the capsule closure check, so the
        // next app is a capsule. "app manifest" ships bytes that are not one.
        let new_app = if outcome == "app manifest" {
            b"new app".to_vec()
        } else {
            serde_json::to_vec(&json!({
                "schema":"elastos.capsule/v1", "name":"fixture-app", "version":"0.7.1",
                "role":"content", "type":"data", "projections":["content"],
                "entrypoint":"payload.bin"
            }))
            .unwrap()
        };
        let mut archive = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ));
        for (name, bytes) in [
            ("fixture-app/capsule.json", new_app.as_slice()),
            ("fixture-app/payload.bin", b"app".as_slice()),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            archive.append_data(&mut header, name, bytes).unwrap();
        }
        let app = archive.into_inner().unwrap().finish().unwrap();
        let mut old_value: Value = serde_json::from_slice(&manifest(b"old support")).unwrap();
        let candidate_support = if outcome.starts_with("moved") {
            PathBuf::from("bin/new-parent/fixture-provider")
        } else if outcome.starts_with("bundle") {
            PathBuf::from("tools/fixture-provider/runner")
        } else {
            PathBuf::from("bin/fixture-provider")
        };
        let mut value: Value = serde_json::from_slice(&manifest(b"new support")).unwrap();
        if outcome.starts_with("optional") {
            // A records release signs every row that has a release path, including
            // an optional support file the planner leaves unfetched while it is absent.
            let optional_bytes = b"optional support".as_slice();
            let optional = json!({
                "install_path": "libexec/optional/v2/runner",
                "platforms": {
                    (crate::setup::detect_platform()): {
                        "release_path": "optional",
                        "cid": raw_cid(optional_bytes),
                        "checksum": format!("sha256:{}", digest(optional_bytes)),
                        "size": optional_bytes.len()
                    }
                }
            });
            if outcome == "optional moved restored" {
                old_value["external"]["optional"] = optional.clone();
                old_value["external"]["optional"]["install_path"] =
                    json!("libexec/optional/v1/runner");
            }
            value["external"]["optional"] = optional;
        }
        value["external"]["fixture-provider"]["install_path"] = json!(candidate_support);
        let support = if outcome.starts_with("bundle") {
            let mut archive = tar::Builder::new(flate2::write::GzEncoder::new(
                Vec::new(),
                flate2::Compression::fast(),
            ));
            let mut header = tar::Header::new_gnu();
            header.set_size(11);
            header.set_mode(0o755);
            header.set_cksum();
            archive
                .append_data(
                    &mut header,
                    "fixture-provider/runner",
                    b"new support".as_slice(),
                )
                .unwrap();
            let bytes = archive.into_inner().unwrap().finish().unwrap();
            value["external"]["fixture-provider"]["install_path"] = json!("tools/fixture-provider");
            value["external"]["fixture-provider"]["platforms"][crate::setup::detect_platform()] = json!({
                "release_path":"fixture-provider.tar.gz", "cid":raw_cid(&bytes), "checksum":format!("sha256:{}", digest(&bytes)), "size":bytes.len(),
                "install_path":"tools/fixture-provider", "extract_path":"fixture-provider", "binary_path":"runner"
            });
            bytes
        } else {
            b"new support".to_vec()
        };
        value["external"]["fixture-app"] = json!({
            "install_path":"capsules/fixture-app",
            "platforms":{(crate::setup::detect_platform()):{
                "release_path":"fixture-app.tar.gz", "cid":raw_cid(&app),
                "checksum":format!("sha256:{}", digest(&app)), "size":app.len(),
                "extract_path":"fixture-app"
            }}
        });
        if outcome == "missing checksum" {
            value["external"]["fixture-provider"]["platforms"][crate::setup::detect_platform()]
                .as_object_mut()
                .unwrap()
                .remove("checksum");
        } else if outcome == "development strategy" {
            value["external"]["fixture-provider"]["platforms"][crate::setup::detect_platform()]
                ["strategy"] = json!("source-build");
        } else if outcome == "optional missing checksum" {
            value["external"]["optional"] =
                json!({"platforms":{"*":{"release_path":"optional", "cid":raw_cid(b"optional")}}});
        } else if outcome == "metadata development strategy" {
            value["external"]["fixture-provider"]["capsule_metadata"] = json!({
                "platforms":{"*":{"strategy":"local-copy", "checksum":format!("sha256:{}", digest(b"metadata"))}}
            });
        }
        let [old_catalogue, catalogue] = [1, 2].map(|published_at| {
            let mut payload = crate::api::capsule_inventory::tests::model_catalog_fixture();
            payload["published_at"] = json!(published_at);
            crate::api::capsule_inventory::tests::sign_model_catalog(&payload)
        });
        let catalogue_cid = catalogue.0.head_cid.clone();
        if outcome.starts_with("catalogue") {
            // The next release pins a new signed catalogue.
            old_value["model_catalog"] = serde_json::to_value(&old_catalogue.0).unwrap();
            value["model_catalog"] = serde_json::to_value(&catalogue.0).unwrap();
            fixture.file(
                &fixture.data.join("model-catalog.json"),
                &old_catalogue.1,
                0o600,
            );
        }
        let old_components = serde_json::to_vec(&old_value).unwrap();
        let components = serde_json::to_vec(&value).unwrap();
        fixture.publish_installed_release_with_components(&old_components);
        publish_retained_receipt(&fixture);
        let binary = if outcome == "candidate verify" {
            b"#!/bin/sh\nprintf 'elastos 0.7.0\\n'\n".as_slice()
        } else {
            b"#!/bin/sh\nprintf 'elastos 0.7.1\\n'\n".as_slice()
        };
        let descriptor =
            |bytes: &[u8]| json!({"cid":raw_cid(bytes),"sha256":digest(bytes),"size":bytes.len()});
        let app_bundle = {
            let scratch = tempfile::tempdir().unwrap();
            tar::Archive::new(flate2::read::GzDecoder::new(app.as_slice()))
                .unpack(scratch.path())
                .unwrap();
            let folder = scratch.path().join("fixture-app");
            fs::write(folder.join(".elastos-cid"), format!("{}\n", raw_cid(&app))).unwrap();
            fs::write(
                folder.join(".elastos-artifact-sha256"),
                format!("{}\n", digest(&app)),
            )
            .unwrap();
            elastos_bundle_identity::folder_cid_within(
                &folder,
                crate::bundle_admission::BUNDLE_WALK_BUDGET,
            )
            .unwrap()
            .to_string()
        };
        let release = signed(
            crate::capsule_record::with_record_fields(
                json!({
                    "schema":"elastos.release/v1","version":"0.7.1","channel":"stable",
                    "platforms":{(crate::update::detect_release_platform()):{"binary":descriptor(binary),"components":descriptor(&components)}}
                }),
                crate::capsule_record::records_matching_components_with(
                    &components,
                    &test_key(),
                    |name, _| (name == "fixture-app").then(|| app_bundle.clone()),
                ),
            ),
            "elastos.release.v1",
        );
        let head = signed(
            json!({
                "schema":"elastos.release.head/v1","version":"0.7.1","channel":"stable",
                "latest_release_cid":raw_cid(&release),"release_sha256":digest(&release)
            }),
            "elastos.release.head.v1",
        );
        let (_, mut request, _) = choice_fixture();
        request.head_cid = raw_cid(&head);
        request.release_cid = raw_cid(&release);
        if outcome == "canary updated" {
            // A canary Home: the owner approved the offered stable head, and the
            // controller admits that choice as `apply` does before staging it.
            let mut sources = crate::sources::load_trusted_sources(&fixture.data).unwrap();
            sources.sources[0].channel = "canary".into();
            crate::sources::save_trusted_sources(&fixture.data, &sources).unwrap();
            let source = installed_source(&fixture.data).unwrap();
            assert_eq!(request.channel, "stable");
            assert!(owner_choice_matches_source(&request, &source));
            verify_update_choice(&head, &request, &source).unwrap();
        }
        let mut command = tokio::process::Command::new("/bin/sh");
        command.args(["-c", "exec sleep 60"]);
        let child = child::OwnedChild::spawn(&mut command).unwrap();
        let pid = child.pid();
        let birth = process_start(pid).unwrap();
        let mut owner = StagingRestartOwner {
            controller: Controller {
                receipt: read_private_json(&fixture.directory.join(RECEIPT)).unwrap(),
                directory: fixture.directory.clone(),
                child: Some(child),
                request: Some(request.clone()),
                previous_binary_sha256: digest(b"signed fixture Runtime"),
                previous_version: "0.7.0".into(),
                generation: "a".repeat(32),
                host_ready: true,
                carrier: None,
                carrier_close: None,
                download_meter: Default::default(),
                test_readiness: None,
            },
            host: Some(
                crate::host_lock::acquire_host_process_lock(&fixture.data, "home", "fixture")
                    .unwrap(),
            ),
            stops: 0,
            starts: 0,
            fail_candidate: outcome.ends_with("restored"),
            candidate_support: candidate_support.clone(),
        };
        owner
            .controller
            .publish("staging", "Checking the signed update.")
            .unwrap();
        let data = fixture.data.clone();
        let original_binary = fixture.binary.clone();
        let binary_cid = raw_cid(binary);
        let support_cid = raw_cid(&support);
        let head_cid = request.head_cid.clone();
        let release_cid = request.release_cid.clone();
        let components_cid = raw_cid(&components);
        let app_cid = raw_cid(&app);
        let original_sources = fs::read(fixture.data.join("sources.json")).unwrap();
        let expected_total = (binary.len() + components.len() + support.len() + app.len()) as u64;
        let items = std::collections::BTreeMap::from([
            (request.head_cid.clone(), head),
            (request.release_cid.clone(), release),
            (binary_cid.clone(), binary.to_vec()),
            (raw_cid(&components), components),
            (support_cid.clone(), support),
            (app_cid.clone(), app),
            (catalogue_cid.clone(), catalogue.1.clone()),
        ]);
        let fetch: crate::update::FetchFn = Box::new(move |cid| {
            if [
                "missing checksum",
                "development strategy",
                "optional missing checksum",
                "metadata development strategy",
            ]
            .contains(&outcome)
            {
                assert!(
                    cid != support_cid && cid != app_cid,
                    "support fetched before manifest admission: {outcome}"
                );
            }
            let bytes = items.get(&cid).unwrap().clone();
            let data = data.clone();
            let original_binary = original_binary.clone();
            let birth = birth.clone();
            let binary_fetch = cid == binary_cid;
            let support_fetch = cid == support_cid;
            let app_fetch = cid == app_cid;
            let failure_target = match outcome.split_whitespace().next().unwrap() {
                "head" => cid == head_cid,
                "release" => cid == release_cid,
                "components" => cid == components_cid,
                "binary" => binary_fetch,
                "support" => support_fetch,
                "app" => app_fetch,
                "catalogue" => cid == catalogue_cid,
                _ => false,
            };
            Box::pin(async move {
                assert!(
                    !child::generation_gone(pid, &birth).unwrap(),
                    "Home stopped during fetch: {outcome}"
                );
                assert_eq!(
                    fs::read(original_binary).unwrap(),
                    b"signed fixture Runtime"
                );
                assert_eq!(
                    fs::read(data.join("bin/fixture-provider")).unwrap(),
                    b"old support"
                );
                assert_eq!(
                    fs::read(data.join("capsules/fixture-app/capsule.json")).unwrap(),
                    b"old app"
                );
                if binary_fetch || support_fetch || app_fetch {
                    let status = status(&data)?.unwrap();
                    assert_eq!(status.phase, "downloading");
                    assert_eq!(status.message, crate::update::DOWNLOAD_MESSAGE);
                    assert_eq!(status.total_bytes, Some(expected_total), "one signed-size plan for binary, components, support and cached app: {outcome}");
                }
                if outcome.ends_with("fetch") && failure_target {
                    return Err(crate::update::UpdateSourceUnavailable.into());
                }
                if outcome.ends_with("verify") && failure_target {
                    return Ok(b"tampered fixture".to_vec());
                }
                Ok(bytes)
            })
        });
        let result = crate::update::run_restarting_update(
            &fixture.data,
            &fetch,
            request.head_cid,
            &mut owner,
        )
        .await;
        owner.controller.publish_apply_result(&result).unwrap();
        let status = status(&fixture.data).unwrap().unwrap();
        let updated = [
            "updated",
            "support path",
            "moved",
            "bundle",
            "catalogue",
            "canary updated",
        ];
        if updated.contains(&outcome) {
            result.unwrap();
            assert_eq!(
                fs::read(fixture.data.join("capsules/fixture-app/capsule.json")).unwrap(),
                new_app
            );
            assert_eq!((owner.stops, owner.starts), (1, 1));
            assert_eq!(status.phase, "updated");
            assert_eq!(fs::read(&fixture.binary).unwrap(), binary);
            assert_eq!(
                fs::read(fixture.data.join(&candidate_support)).unwrap(),
                b"new support"
            );
            if outcome == "canary updated" {
                // The Home runs the stable release and keeps its canary subscription.
                let source = installed_source(&fixture.data).unwrap();
                assert_eq!(
                    (source.channel.as_str(), source.installed_version.as_str()),
                    ("canary", "0.7.1")
                );
                crate::installed_release::read_without_migration(
                    &fixture.data,
                    &fixture.binary,
                    &source,
                )
                .unwrap();
            }
        } else if outcome.ends_with("restored") {
            assert!(result.is_err(), "{outcome}");
            assert_eq!((owner.stops, owner.starts), (2, 2), "{outcome}");
            assert_eq!(status.phase, "restored");
            assert!(owner.controller.child.is_some(), "previous Home is running");
            if outcome.starts_with("optional") {
                assert!(!fixture.data.join("libexec").exists());
            }
            assert_eq!(
                fs::read(&fixture.binary).unwrap(),
                b"signed fixture Runtime"
            );
            assert_eq!(
                fs::read(fixture.data.join("components.json")).unwrap(),
                old_components
            );
            assert_eq!(
                fs::read(fixture.data.join("bin/fixture-provider")).unwrap(),
                b"old support"
            );
            if outcome.starts_with("moved") {
                assert!(!fixture.data.join("bin/new-parent").exists());
            }
            if outcome.starts_with("bundle") {
                assert!(!fixture.data.join("tools").exists());
            }
        } else {
            assert!(result.is_err(), "{outcome}");
            assert_eq!((owner.stops, owner.starts), (0, 0), "{outcome}");
            if outcome == "app manifest" {
                // The capsule closure check refuses the app before Home stops.
                let error = format!("{:#}", result.as_ref().unwrap_err());
                assert!(error.contains("bundle_walk_manifest_unparsed"), "{error}");
            }
            assert_eq!(owner.controller.child.as_ref().unwrap().pid(), pid);
            assert_eq!(status.phase, "failed");
            assert!(status.message.contains("unchanged"));
            assert_eq!(
                fs::read(fixture.data.join("sources.json")).unwrap(),
                original_sources
            );
            if outcome.ends_with("fetch") {
                assert!(
                    status
                        .message
                        .contains("Check that the computer that runs Home is online, then select Update again."),
                    "{outcome}: {}",
                    status.message
                );
                assert!(!fixture.directory.join(REFUSED).exists(), "{outcome}");
            }
            if [
                "head verify",
                "release verify",
                "components verify",
                "binary verify",
            ]
            .contains(&outcome)
            {
                // Fetched bytes that differ from the signed digest may be transport damage.
                assert_eq!(
                    status.message,
                    ApplyFailure::DownloadMismatch.message(),
                    "{outcome}"
                );
                assert!(!fixture.directory.join(REFUSED).exists(), "{outcome}");
            }
            if outcome == "head verify" {
                // A publisher-statement refusal binds the exact release; others stay offered.
                let first = owner.controller.request.clone().unwrap();
                let signature = || {
                    crate::update::refused::<()>(Err(anyhow::anyhow!(
                        "Signed envelope signature verification failed"
                    )))
                };
                owner.controller.publish("staging", "Checking.").unwrap();
                owner.controller.publish_apply_result(&signature()).unwrap();
                let refused = super::status(&fixture.data).unwrap().unwrap();
                assert_eq!(refused.message, REFUSED_MESSAGE);
                let mut second = first.clone();
                second.head_cid = "second-head".into();
                second.release_cid = "second-release".into();
                owner.controller.request = Some(second.clone());
                owner.controller.publish("staging", "Checking.").unwrap();
                owner.controller.publish_apply_result(&signature()).unwrap();
                for request in [&first, &second] {
                    assert!(release_refused(&fixture.data, &request.head_cid, "other").unwrap());
                    assert!(release_refused(&fixture.data, "other", &request.release_cid).unwrap());
                }
                assert!(!release_refused(&fixture.data, "next-head", "next-release").unwrap());
                // Installing a release clears only that release's refusal.
                owner.controller.publish_apply_result(&Ok(())).unwrap();
                assert!(!release_refused(&fixture.data, &second.head_cid, "other").unwrap());
                assert!(release_refused(&fixture.data, &first.head_cid, "other").unwrap());
                owner.controller.request = Some(first);
            }
            assert_eq!(
                fs::read(&fixture.binary).unwrap(),
                b"signed fixture Runtime"
            );
            assert_eq!(
                fs::read(fixture.data.join("components.json")).unwrap(),
                old_components
            );
        }
        assert!(
            !InstallTransaction::has_pending_recovery(&fixture.binary),
            "{outcome}"
        );
        assert!(!fixture.data.join(".elastos.update-support").exists());
        if outcome.starts_with("catalogue") {
            // The catalogue moves with the release; a refused or restored update keeps the old one.
            assert_eq!(
                &fs::read(fixture.data.join("model-catalog.json")).unwrap(),
                if outcome == "catalogue" {
                    &catalogue.1
                } else {
                    &old_catalogue.1
                },
                "{outcome}"
            );
        }
        if !updated.contains(&outcome) {
            assert_eq!(
                fs::read(fixture.data.join("capsules/fixture-app/capsule.json")).unwrap(),
                b"old app"
            );
        }
        owner.host.take();
        owner.controller.stop_child().await.unwrap();
    }
}

#[tokio::test]
async fn system_update_fetches_the_pinned_network_before_stop_and_joins_after_activation() {
    restarting_network_update(false).await;
}

#[tokio::test]
async fn system_update_with_symlinked_binary_parent() {
    restarting_network_update(true).await;
}

#[test]
fn linked_path_helper_linked_parent() {
    let fixture = PrivateFixture::new();
    let parent = fixture.data.join("linked-parent");
    symlink(&fixture.data, &parent).unwrap();
    let linked = parent.join("installed-runtime");
    for (saved, current) in [(&fixture.binary, &linked), (&linked, &fixture.binary)] {
        assert_eq!(
            installed_runtime(saved.to_str().unwrap(), Ok(current.clone())),
            Some(fixture.binary.clone())
        );
    }
}

#[test]
fn linked_path_helper_link_from_elsewhere() {
    let fixture = PrivateFixture::new();
    fs::create_dir(fixture.data.join("elsewhere")).unwrap();
    let linked = fixture.data.join("elsewhere/runtime");
    symlink(&fixture.binary, &linked).unwrap();
    assert_eq!(
        installed_runtime(fixture.binary.to_str().unwrap(), Ok(linked)),
        Some(fixture.binary.clone())
    );
}

#[test]
fn linked_path_helper_refuses_a_hard_link_at_another_path() {
    let fixture = PrivateFixture::new();
    let other = fixture.data.join("hard-link");
    fs::hard_link(&fixture.binary, &other).unwrap();
    assert_eq!(
        installed_runtime(fixture.binary.to_str().unwrap(), Ok(other)),
        None
    );
}

#[test]
fn linked_path_helper_normalizes_parent_segments() {
    let fixture = PrivateFixture::new();
    fs::create_dir(fixture.data.join("child")).unwrap();
    let dotted = fixture.data.join("child/../installed-runtime");
    assert_eq!(
        installed_runtime(fixture.binary.to_str().unwrap(), Ok(dotted)),
        Some(fixture.binary.clone())
    );
}

#[test]
fn linked_path_helper_missing_saved_path_keeps_controller_off() {
    let fixture = PrivateFixture::new();
    assert_eq!(
        installed_runtime(
            fixture.data.join("missing").to_str().unwrap(),
            Ok(fixture.binary.clone())
        ),
        None
    );
    assert_eq!(installed_runtime("", Ok(fixture.binary.clone())), None);
}

#[test]
fn linked_path_helper_unresolvable_current_keeps_controller_off() {
    let fixture = PrivateFixture::new();
    assert_eq!(
        installed_runtime(
            fixture.binary.to_str().unwrap(),
            Ok(fixture.data.join("missing"))
        ),
        None
    );
    assert_eq!(
        installed_runtime(
            fixture.binary.to_str().unwrap(),
            Err(std::io::ErrorKind::PermissionDenied.into())
        ),
        None
    );
    let inaccessible = fixture.data.join("unsearchable");
    fs::create_dir(&inaccessible).unwrap();
    fixture.file(&inaccessible.join("runtime"), b"fixture", 0o755);
    fs::set_permissions(&inaccessible, fs::Permissions::from_mode(0o0)).unwrap();
    let decision = installed_runtime(
        inaccessible.join("runtime").to_str().unwrap(),
        Ok(fixture.binary.clone()),
    );
    fs::set_permissions(&inaccessible, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(decision, None);
}

// The integration runner passes its outer selection. Direct library runs have
// no prebuilt binary guarantee and use package shape when the variable is unset.
fn linked_workspace_shape() -> bool {
    std::env::var("ELASTOS_LINKED_JOURNEYS_SHAPE").as_deref() == Ok("workspace")
}

// The outer cargo test and this example must select the same compile units.
// `cargo test` uses the test profile. `cargo build` defaults to dev, and a
// package-scoped example resolves a smaller feature set than
// `cargo test --workspace`. Either difference is a new serde_json unit: Cargo
// compiles it, and the freshness check rejects that build. The example
// therefore uses the test profile and, on the workspace lane, `--workspace`.
// Directories and compiler flags are inherited, so the units stay in the
// build directory the outer test already filled.
// Use the compiled lane's features: CARGO_FEATURE_* is only set for build scripts.
fn linked_cargo_command(
    ready_binary: bool,
    workspace: bool,
    profile: &OsStr,
) -> std::process::Command {
    let mut command = std::process::Command::new(env!("CARGO"));
    command.arg(if ready_binary { "test" } else { "build" });
    command
        .arg("--manifest-path")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join(if workspace {
            "../../Cargo.toml"
        } else {
            "Cargo.toml"
        }));
    if workspace {
        // Include every workspace member so resolver 2 enables the same dev
        // features the outer `cargo test --workspace` already compiled.
        command.arg("--workspace");
        if ready_binary {
            command.arg("--no-run");
        } else {
            command.args(["--example", "linked_start_fixture"]);
        }
    } else if ready_binary {
        command.args(["-p", "elastos-server", "--bin", "elastos", "--no-run"]);
    } else {
        command.args(["-p", "elastos-server", "--example", "linked_start_fixture"]);
    }
    command
        .args([
            "--message-format=json",
            "--locked",
            "--offline",
            "--jobs",
            "1",
        ])
        .env_remove("CARGO_MAKEFLAGS")
        .env_remove("MAKEFLAGS")
        .env_remove("MFLAGS");
    // Cargo's package/build-script context describes this test, not the next
    // build. ring tracks these variables and otherwise flips its fingerprint
    // between outer and nested Cargo even when features and flags are equal.
    for key in [
        "CARGO_MANIFEST_DIR",
        "CARGO_MANIFEST_PATH",
        "CARGO_MANIFEST_LINKS",
        "CARGO_CRATE_NAME",
        "CARGO_BIN_NAME",
        "CARGO_PRIMARY_PACKAGE",
        "CARGO_TARGET_TMPDIR",
        "OUT_DIR",
    ] {
        command.env_remove(key);
    }
    for (key, _) in std::env::vars_os() {
        let name = key.to_string_lossy();
        if ["CARGO_PKG_", "CARGO_CFG_", "CARGO_FEATURE_"]
            .iter()
            .any(|prefix| name.starts_with(prefix))
        {
            command.env_remove(key);
        }
    }

    if !cfg!(feature = "product-bundle") {
        command.arg("--no-default-features");
    }
    if cfg!(feature = "prototype-agents") {
        command.args([
            "--features",
            if workspace {
                "elastos-server/prototype-agents"
            } else {
                "prototype-agents"
            },
        ]);
    }
    if !ready_binary && profile == "debug" {
        // `cargo build` would otherwise select dev. The harness directory
        // `debug` is the test profile's output directory.
        command.args(["--profile", "test"]);
    } else if profile != "debug" {
        command.arg("--profile").arg(profile);
    }
    eprintln!("nested fixture Cargo: {command:?}; profile={profile:?}");
    for key in [
        "CARGO_TARGET_DIR",
        "CARGO_BUILD_TARGET_DIR",
        "CARGO_BUILD_BUILD_DIR",
        "RUSTFLAGS",
        "CARGO_ENCODED_RUSTFLAGS",
        "CARGO_INCREMENTAL",
        "RUSTC_WRAPPER",
    ] {
        let pinned = command
            .get_envs()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| value.map(OsString::from));
        match pinned {
            Some(value) => eprintln!("{key}={value:?} (command)"),
            None => eprintln!("{key}={:?}", std::env::var_os(key)),
        }
    }
    command
}

#[test]
fn linked_cargo_commands_match_workspace_lane() {
    for (ready_binary, workspace) in [(true, true), (true, false), (false, true), (false, false)] {
        let command = linked_cargo_command(ready_binary, workspace, OsStr::new("debug"));
        let args: Vec<_> = command
            .get_args()
            .map(|arg| arg.to_str().unwrap())
            .collect();
        assert_eq!(args[0], if ready_binary { "test" } else { "build" });
        for flag in ["--locked", "--offline"] {
            assert!(args.contains(&flag), "{args:?}");
        }
        let manifest = args
            .windows(2)
            .find(|pair| pair[0] == "--manifest-path")
            .expect("manifest path")[1];
        assert_eq!(
            Path::new(manifest).ends_with("elastos-server/Cargo.toml"),
            !workspace,
            "{manifest}"
        );
        for context in ["CARGO_MANIFEST_DIR", "CARGO_PKG_NAME", "OUT_DIR"] {
            assert!(command
                .get_envs()
                .any(|(key, value)| key == context && value.is_none()));
        }
        assert_eq!(args.contains(&"--workspace"), workspace);
        assert_eq!(args.contains(&"--example"), !ready_binary);
        assert_eq!(args.contains(&"-p"), !workspace);
        assert_eq!(args.contains(&"--no-run"), ready_binary);
        assert_eq!(args.contains(&"--bin"), ready_binary && !workspace);
        assert!(
            !args.contains(&"-C") && !args.contains(&"strip=debuginfo"),
            "example rustc flags would be a different unit from the outer test: {args:?}"
        );
        assert_eq!(
            args.contains(&"--no-default-features"),
            !cfg!(feature = "product-bundle")
        );
        let feature = if workspace {
            "elastos-server/prototype-agents"
        } else {
            "prototype-agents"
        };
        assert_eq!(
            args.windows(2).any(|pair| pair == ["--features", feature]),
            cfg!(feature = "prototype-agents")
        );
        // A debug harness is the test profile. `cargo test` selects it by
        // default; `cargo build` must name it or it selects dev.
        assert_eq!(
            args.windows(2).any(|pair| pair == ["--profile", "test"]),
            !ready_binary,
            "{args:?}"
        );
        let env_value = |command: &std::process::Command, name| {
            command
                .get_envs()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.map(PathBuf::from))
        };
        assert!(command
            .get_envs()
            .any(|(key, value)| key == "MAKEFLAGS" && value.is_none()));
        for name in [
            "CARGO_TARGET_DIR",
            "CARGO_BUILD_BUILD_DIR",
            "CARGO_BUILD_TARGET_DIR",
            "RUSTFLAGS",
            "CARGO_ENCODED_RUSTFLAGS",
            "RUSTC_WRAPPER",
        ] {
            assert_eq!(
                env_value(&command, name),
                None,
                "{name} must be inherited so the example reuses the outer units"
            );
        }
        let custom = linked_cargo_command(ready_binary, workspace, OsStr::new("release"));
        let args: Vec<_> = custom.get_args().collect();
        assert!(args
            .windows(2)
            .any(|pair| pair == [OsStr::new("--profile"), OsStr::new("release")]));
        assert!(!args
            .windows(2)
            .any(|pair| pair == [OsStr::new("--profile"), OsStr::new("test")]));
    }
}

fn linked_dependencies_are_fresh(output: &std::process::Output) -> bool {
    !String::from_utf8_lossy(&output.stdout).lines().any(|line| {
        serde_json::from_str::<Value>(line)
            .ok()
            .is_some_and(|message| {
                message["reason"] == "compiler-artifact"
                    && message["target"]["name"] != "linked_start_fixture"
                    && message["fresh"].as_bool() != Some(true)
            })
    })
}

fn assert_linked_dependencies_fresh(output: &std::process::Output) {
    // Cargo prints "Compiling elastos-server" for the small example itself, too.
    // JSON distinguishes that expected rebuild (fixture settings change) from
    // rebuilding the large library or test executables we intend to reuse.
    for message in String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
    {
        if message["reason"] == "compiler-artifact"
            && message["target"]["name"] != "linked_start_fixture"
        {
            assert_eq!(
                message["fresh"].as_bool(),
                Some(true),
                "linked fixture rebuilt a dependency: {message}\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
}

#[test]
fn linked_freshness_check_accepts_example_rebuild_but_rejects_library_rebuild() {
    use std::os::unix::process::ExitStatusExt;
    let output = |name: &str, fresh: bool| std::process::Output {
        status: std::process::ExitStatus::from_raw(0),
        stdout: serde_json::to_vec(&json!({
            "reason": "compiler-artifact",
            "target": { "name": name },
            "fresh": fresh,
        }))
        .unwrap(),
        stderr: Vec::new(),
    };
    assert_linked_dependencies_fresh(&output("linked_start_fixture", false));
    assert!(linked_dependencies_are_fresh(&output(
        "linked_start_fixture",
        false
    )));
    for name in [
        "elastos_server",
        "elastos_runtime",
        "elastos_provider_fence",
        "ring",
        "rustls",
        "serde_json",
    ] {
        assert_linked_dependencies_fresh(&output(name, true));
        assert!(linked_dependencies_are_fresh(&output(name, true)));
        assert!(!linked_dependencies_are_fresh(&output(name, false)));
        assert!(std::panic::catch_unwind(|| {
            assert_linked_dependencies_fresh(&output(name, false));
        })
        .is_err());
    }
}

fn linked_ready_test_binary(
    repository: &Path,
    workspace: bool,
    profile: &OsStr,
) -> &'static PathBuf {
    static BINARY: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    BINARY.get_or_init(|| {
        if let Some(executable) = std::env::var_os("ELASTOS_LINKED_READY_TEST_EXE") {
            let executable = PathBuf::from(executable);
            assert!(
                executable.is_absolute() && executable.is_file(),
                "invalid ready test executable: {executable:?}"
            );
            return executable;
        }
        let output = linked_cargo_command(true, workspace, profile)
            .current_dir(repository)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        print!("{}", String::from_utf8_lossy(&output.stderr));
        if workspace {
            assert_linked_dependencies_fresh(&output);
        }
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .find_map(|message| {
                if message["reason"] == "compiler-artifact"
                    && message["target"]["name"] == "elastos"
                    && message["profile"]["test"].as_bool() == Some(true)
                {
                    message["executable"].as_str().map(PathBuf::from)
                } else {
                    None
                }
            })
            .expect("Cargo built the real ready-callback test binary")
    })
}

struct LinkedExampleRequest<'a> {
    repository: &'a Path,
    workspace: bool,
    profile: &'a OsStr,
    harness: &'a Path,
    version: &'a str,
    role: &'a str,
    controller_test: &'a str,
    home_test: &'a str,
}

impl LinkedExampleRequest<'_> {
    fn output(&self) -> std::process::Output {
        let ready = linked_ready_test_binary(self.repository, self.workspace, self.profile);
        let output = linked_cargo_command(false, self.workspace, self.profile)
            .current_dir(self.repository)
            .env("ELASTOS_LINKED_FIXTURE_READY_TEST_EXE", ready)
            .env("ELASTOS_LINKED_FIXTURE_VERSION", self.version)
            .env("ELASTOS_LINKED_FIXTURE_ROLE", self.role)
            .env("ELASTOS_LINKED_FIXTURE_TEST_EXE", self.harness)
            .env(
                "ELASTOS_LINKED_FIXTURE_CONTROLLER_TEST",
                self.controller_test,
            )
            .env("ELASTOS_LINKED_FIXTURE_HOME_TEST", self.home_test)
            .output()
            .unwrap();
        print!("{}", String::from_utf8_lossy(&output.stderr));
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        if self.workspace {
            assert_linked_dependencies_fresh(&output);
        }
        output
    }
}

/// Cargo reports the candidate native executable. Omit debug information so
/// its signed payload fits the same Carrier content bound as a release.
fn linked_start_binary(directory: &Path, version: &str, role: &str) -> Vec<u8> {
    static BUILD: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _build = BUILD.lock().unwrap_or_else(|error| error.into_inner());
    let workspace = linked_workspace_shape();
    let harness = std::env::current_exe().unwrap();
    let repository = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(3)
        .unwrap();
    let profile = harness
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .file_name()
        .unwrap();
    let test = |name: &str| format!("{}::{name}", module_path!().split_once("::").unwrap().1);
    let controller_test = test("linked_start_controller_fixture");
    let home_test = test("restart_home_fixture");
    let output = LinkedExampleRequest {
        repository,
        workspace,
        profile,
        harness: &harness,
        version,
        role,
        controller_test: &controller_test,
        home_test: &home_test,
    }
    .output();
    fs::write(directory.join("fixture-cargo.log"), &output.stderr).unwrap();
    let executable = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find_map(|message| {
            if message["reason"] == "compiler-artifact"
                && message["target"]["name"] == "linked_start_fixture"
                && message["profile"]["test"].as_bool() == Some(false)
            {
                message["executable"].as_str().map(PathBuf::from)
            } else {
                None
            }
        })
        .expect("Cargo built the linked startup fixture executable");
    let binary = strip_linked_fixture_debuginfo(&executable, directory);
    assert!(
        binary.len() <= elastos_common::MAX_WHOLE_CONTENT_BYTES,
        "linked-start fixture exceeds Carrier's whole-content bound ({} bytes)",
        binary.len()
    );
    binary
}

// `-C strip=debuginfo` on `cargo rustc` is a compiler flag the outer test
// build does not use. Strip the fixture copy instead, so dependency units
// stay the ones Cargo already compiled.
fn strip_linked_fixture_debuginfo(executable: &Path, directory: &Path) -> Vec<u8> {
    let stripped = directory.join("linked-start-fixture.stripped");
    fs::copy(executable, &stripped).unwrap();
    let status = std::process::Command::new("strip")
        .arg("-S")
        .arg(&stripped)
        .status()
        .expect("strip is required to drop debug information from the linked fixture");
    assert!(
        status.success(),
        "strip -S failed for the linked startup fixture: {status}"
    );
    fs::read(stripped).unwrap()
}

// A package-scoped example resolves a smaller feature set than
// `cargo test --workspace`, so serde_json is a different unit. The freshness
// check must reject that unit. The workspace example command must not.
// The stand-in is a path crate. The fixture lock names no registry package,
// so a clean runner does not resolve the index or download a crate.
#[test]
fn linked_package_scoped_features_rebuild_serde_json() {
    let root = tempfile::tempdir().unwrap();
    let member = root.path().join("member");
    let other = root.path().join("other");
    let serde_json_crate = root.path().join("serde_json");
    fs::create_dir_all(member.join("src")).unwrap();
    fs::create_dir_all(member.join("examples")).unwrap();
    fs::create_dir_all(other.join("src")).unwrap();
    fs::create_dir_all(serde_json_crate.join("src")).unwrap();
    fs::write(
        root.path().join("Cargo.toml"),
        r#"[workspace]
members = ["member", "other"]
resolver = "2"

[profile.dev]
opt-level = 0
debug = false

[profile.dev.package."*"]
opt-level = 1

[profile.test]
opt-level = 0
debug = false
"#,
    )
    .unwrap();
    fs::write(
        serde_json_crate.join("Cargo.toml"),
        r#"[package]
name = "serde_json"
version = "0.1.0"
edition = "2021"

[features]
preserve_order = []
"#,
    )
    .unwrap();
    fs::write(
        serde_json_crate.join("src/lib.rs"),
        "pub fn marker() -> u8 {\n    1\n}\n",
    )
    .unwrap();
    fs::write(
        member.join("Cargo.toml"),
        r#"[package]
name = "probe"
version = "0.1.0"
edition = "2021"

[dependencies]
serde_json = { path = "../serde_json" }
"#,
    )
    .unwrap();
    fs::write(
        member.join("src/lib.rs"),
        "pub fn value() -> u8 {\n    serde_json::marker()\n}\n",
    )
    .unwrap();
    fs::write(
        member.join("examples/ex.rs"),
        "fn main() {\n    let _ = probe::value();\n}\n",
    )
    .unwrap();
    fs::write(
        other.join("Cargo.toml"),
        r#"[package]
name = "other"
version = "0.1.0"
edition = "2021"

[dev-dependencies]
serde_json = { path = "../serde_json", features = ["preserve_order"] }
"#,
    )
    .unwrap();
    fs::write(
        other.join("src/lib.rs"),
        "pub fn other() -> u8 {\n    1\n}\n",
    )
    .unwrap();

    let target = root.path().join("target");
    let cargo = |args: &[&str]| {
        let mut command = std::process::Command::new(env!("CARGO"));
        command
            .current_dir(root.path())
            .env("CARGO_TARGET_DIR", &target)
            .env("CARGO_BUILD_BUILD_DIR", &target)
            .env("RUSTUP_TOOLCHAIN", "1.95.0")
            .env_remove("CARGO_BUILD_TARGET_DIR")
            .env_remove("CARGO_MAKEFLAGS")
            .env_remove("MAKEFLAGS")
            .env_remove("MFLAGS")
            .args(args);
        for key in [
            "CARGO_MANIFEST_DIR",
            "CARGO_MANIFEST_PATH",
            "CARGO_MANIFEST_LINKS",
            "CARGO_CRATE_NAME",
            "CARGO_BIN_NAME",
            "CARGO_PRIMARY_PACKAGE",
            "CARGO_TARGET_TMPDIR",
            "OUT_DIR",
        ] {
            command.env_remove(key);
        }
        for (key, _) in std::env::vars_os() {
            let name = key.to_string_lossy();
            if ["CARGO_PKG_", "CARGO_CFG_", "CARGO_FEATURE_"]
                .iter()
                .any(|prefix| name.starts_with(prefix))
            {
                command.env_remove(key);
            }
        }
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        output
    };
    cargo(&["generate-lockfile", "--offline"]);
    let lock = fs::read_to_string(root.path().join("Cargo.lock")).unwrap();
    assert!(
        lock.contains("name = \"serde_json\""),
        "fixture lock is missing the path crate: {lock}"
    );
    assert!(
        !lock.contains("source = "),
        "fixture lock resolved a registry package: {lock}"
    );
    cargo(&[
        "test",
        "--offline",
        "--locked",
        "--workspace",
        "--no-run",
        "--message-format=json",
    ]);
    let package_scoped = cargo(&[
        "build",
        "--offline",
        "--locked",
        "-p",
        "probe",
        "--example",
        "ex",
        "--profile",
        "test",
        "--message-format=json",
    ]);
    let package_json = serde_json_artifact(&package_scoped);
    assert_eq!(
        package_json["fresh"].as_bool(),
        Some(false),
        "{package_json}"
    );
    assert!(
        !feature_enabled(&package_json, "preserve_order"),
        "{package_json}"
    );
    let rejected = std::panic::catch_unwind(|| assert_linked_dependencies_fresh(&package_scoped));
    let rejected = rejected.expect_err("a rebuilt serde_json must fail the freshness check");
    let rejected = panic_text(rejected);
    eprintln!("falsifier package-scoped serde_json: {package_json}");
    eprintln!("falsifier freshness rejection: {rejected}");
    assert!(
        rejected.contains("rebuilt a dependency"),
        "freshness failure was not the rebuild check: {rejected}"
    );
    assert!(
        rejected.contains("serde_json"),
        "freshness failure did not name serde_json: {rejected}"
    );

    let workspace_example = cargo(&[
        "build",
        "--offline",
        "--locked",
        "--workspace",
        "--example",
        "ex",
        "--profile",
        "test",
        "--message-format=json",
    ]);
    let workspace_json = serde_json_artifact(&workspace_example);
    eprintln!("falsifier workspace serde_json: {workspace_json}");
    assert_eq!(
        workspace_json["fresh"].as_bool(),
        Some(true),
        "{workspace_json}"
    );
    assert!(
        feature_enabled(&workspace_json, "preserve_order"),
        "{workspace_json}"
    );
    assert_linked_dependencies_fresh(&workspace_example);
}

fn feature_enabled(message: &Value, feature: &str) -> bool {
    message["features"]
        .as_array()
        .is_some_and(|features| features.iter().any(|item| item == feature))
}

fn panic_text(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(message) = payload.downcast_ref::<String>() {
        return message.clone();
    }
    if let Some(message) = payload.downcast_ref::<&str>() {
        return (*message).to_owned();
    }
    String::new()
}

fn serde_json_artifact(output: &std::process::Output) -> Value {
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|message| {
            message["reason"] == "compiler-artifact" && message["target"]["name"] == "serde_json"
        })
        .expect("cargo reported serde_json")
}

pub(crate) struct LinkedStartFixture {
    fixture: PrivateFixture,
    alias: PathBuf,
    listener: tokio::net::UnixListener,
    process: Option<child::OwnedChild>,
    stream: Option<tokio::net::UnixStream>,
    _heavy: crate::test_support::HeavyTestPermit,
}

impl Drop for LinkedStartFixture {
    fn drop(&mut self) {
        self.stream.take();
        self.process.take();
    }
}

impl LinkedStartFixture {
    pub(crate) fn new(record_link: bool) -> Self {
        let heavy = crate::test_support::enter_heavy_test_blocking();
        let fixture = PrivateFixture::for_start();
        let binary = linked_start_binary(&fixture.data, "0.7.0", "previous");
        crate::test_support::write_from_child(&fixture.binary, binary, 0o755);
        let home = fixture.data.join("capsules/home");
        fs::create_dir_all(home.join("browser")).unwrap();
        fixture.file(&home.join("capsule.json"), br#"{"schema":"elastos.capsule/v1","name":"home","version":"0.1.0","description":"Linked start fixture","author":"fixture","role":"app","type":"data","entrypoint":"browser/index.html"}"#, 0o600);
        fixture.file(
            &home.join("browser/index.html"),
            b"linked start Home",
            0o600,
        );
        fixture.publish_installed_release_listing(br#"{"schema":"elastos.components/v1","capsules":{},"profiles":{},"external":{"home":{"install_path":"capsules/home","platforms":{}}}}"#, json!({ "capsule_records": [], "capsule_records_v2": [] }));
        let alias = fixture.data.join("linked-bin");
        symlink(&fixture.data, &alias).unwrap();
        let alias = alias.join("installed-runtime");
        if record_link {
            let mut sources = load_trusted_sources(&fixture.data).unwrap();
            sources.sources[0].install_path = alias.to_str().unwrap().into();
            crate::sources::save_trusted_sources(&fixture.data, &sources).unwrap();
        }
        let listener =
            tokio::net::UnixListener::bind(fixture.data.join("linked-start.sock")).unwrap();
        Self {
            fixture,
            alias,
            listener,
            process: None,
            stream: None,
            _heavy: heavy,
        }
    }

    pub(crate) fn data(&self) -> &Path {
        &self.fixture.data
    }

    fn command(&self, binary: &Path, platform: &str) -> tokio::process::Command {
        let suffix = match platform {
            "macos" => "Library/Application Support/elastos",
            "linux" => "xdg/elastos",
            other => panic!("unsupported linked-start fixture platform: {other}"),
        };
        let data_link = self.fixture.data.join(suffix);
        fs::create_dir_all(data_link.parent().unwrap()).unwrap();
        if !data_link.exists() {
            symlink(&self.fixture.data, data_link).unwrap();
        }
        let mut command = tokio::process::Command::new(binary);
        command
            .env_remove(HOST_ENV)
            .env("HOME", &self.fixture.data)
            .env("XDG_DATA_HOME", self.fixture.data.join("xdg"))
            .current_dir(&self.fixture.data);
        command
    }

    pub(crate) async fn start(&mut self) {
        self.start_with_choice(false).await;
    }

    async fn start_with_choice(&mut self, no_open: bool) {
        use tokio::io::AsyncReadExt;
        let mut exited =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::child()).unwrap();
        let mut command = self.command(&self.alias, std::env::consts::OS);
        command.args(["home", "--browser"]);
        if no_open {
            command.arg("--no-open");
        }
        self.process = Some(child::OwnedChild::spawn(&mut command).unwrap());
        let accepted = tokio::time::timeout(READY_TIMEOUT, async {
            loop {
                tokio::select! {
                    accepted = self.listener.accept() => break accepted,
                    _ = exited.recv() => {
                        assert!(self.process.as_ref().unwrap().observed_exit().unwrap().is_none(),
                            "linked startup exited before the controller handshake");
                    }
                }
            }
        })
        .await;
        let (mut stream, _) = accepted
            .expect("fresh linked start must reach the controller")
            .unwrap();
        assert_eq!(stream.read_u8().await.unwrap(), b'R');
        self.stream = Some(stream);
        assert!(status(self.data()).unwrap().is_some());
    }

    pub(crate) async fn stop(&mut self) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        if let Some(mut stream) = self.stream.take() {
            stream.write_all(b"S").await.unwrap();
            assert_eq!(stream.read_u8().await.unwrap(), b'S');
        }
        if let Some(mut process) = self.process.take() {
            process.stop().await.unwrap();
        }
    }

    pub(crate) async fn update(&mut self, version: &str) {
        self.update_with_outcome(version, "updated").await;
    }

    fn stage_update(&self, version: &str) {
        let binary = linked_start_binary(&self.fixture.data, version, "candidate");
        let components = fs::read(self.fixture.data.join("components.json")).unwrap();
        let descriptor =
            |bytes: &[u8]| json!({"cid":raw_cid(bytes),"sha256":digest(bytes),"size":bytes.len()});
        let release = signed(
            json!({"schema":"elastos.release/v1","version":version,"channel":"stable","capsule_records": [], "capsule_records_v2": [],"platforms":{(crate::update::detect_release_platform()):{"binary":descriptor(&binary),"components":descriptor(&components)}}}),
            "elastos.release.v1",
        );
        let head = signed(
            json!({"schema":"elastos.release.head/v1","version":version,"channel":"stable","latest_release_cid":raw_cid(&release),"release_sha256":digest(&release)}),
            "elastos.release.head.v1",
        );
        let (_, mut request, _) = choice_fixture();
        request.current_version = load_trusted_sources(self.data()).unwrap().sources[0]
            .installed_version
            .clone();
        request.new_version = version.into();
        request.head_cid = raw_cid(&head);
        request.release_cid = raw_cid(&release);
        let items = std::collections::BTreeMap::from([
            (raw_cid(&head), head),
            (raw_cid(&release), release),
            (raw_cid(&binary), binary),
            (raw_cid(&components), components),
        ]);
        let payloads = self.data().join("linked-start-payloads");
        fs::create_dir_all(&payloads).unwrap();
        for (cid, bytes) in items {
            fs::write(payloads.join(cid), bytes).unwrap();
        }
        write_private(&self.data().join("linked-start-update.json"), &request).unwrap();
    }

    async fn update_with_outcome(&mut self, version: &str, phase: &str) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let previous = load_trusted_sources(self.data()).unwrap().sources[0]
            .installed_version
            .clone();
        self.stage_update(version);
        let stream = self.stream.as_mut().unwrap();
        stream.write_all(b"U").await.unwrap();
        assert_eq!(
            tokio::time::timeout(READY_TIMEOUT, stream.read_u8())
                .await
                .unwrap()
                .unwrap(),
            b'U'
        );
        let source = load_trusted_sources(self.data()).unwrap().sources.remove(0);
        assert_eq!(status(self.data()).unwrap().unwrap().phase, phase);
        assert_eq!(
            source.installed_version,
            if phase == "updated" {
                version
            } else {
                &previous
            }
        );
        if phase == "updated" {
            assert_eq!(Path::new(&source.install_path), self.fixture.binary);
        }
    }

    async fn interrupt_update(&mut self, version: &str) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        self.stage_update(version);
        let mut stream = self.stream.take().unwrap();
        stream.write_all(b"I").await.unwrap();
        let mut byte = [0];
        assert_eq!(
            tokio::time::timeout(READY_TIMEOUT, stream.read(&mut byte))
                .await
                .unwrap()
                .unwrap(),
            0
        );
        let mut process = self.process.take().unwrap();
        tokio::time::timeout(READY_TIMEOUT, async {
            while process.observed_exit().unwrap().is_none() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        process.stop().await.unwrap();
        let transaction = InstallTransaction::acquire(self.data(), &self.fixture.binary).unwrap();
        assert_eq!(
            transaction.restart_record().unwrap().phase,
            RestartPhase::CandidateReady
        );
    }

    fn assert_quiet_launches(&self, versions: &[&str]) {
        let receipt: Receipt = read_private_json(&self.fixture.directory.join(RECEIPT)).unwrap();
        assert_eq!(receipt.binary, fs::canonicalize(&self.alias).unwrap());
        assert!(
            receipt.launch.args.contains(&BASE64.encode(b"--no-open")),
            "quiet choice lost from receipt"
        );
        assert_eq!(receipt.launch.sha256().unwrap(), receipt.launch_sha256);
        let events: Vec<Value> =
            fs::read_to_string(self.data().join("linked-start-launches.jsonl"))
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
        assert_eq!(events.len(), versions.len(), "{events:?}");
        for (event, version) in events.iter().zip(versions) {
            assert_eq!(event["version"], *version);
            assert_eq!(
                event["marker"], "1",
                "quiet launch lost suppression: {event}"
            );
            assert_eq!(event["args"], json!(["home", "--browser"]));
        }
    }
}

#[tokio::test]
#[ignore = "controller process for linked startup tests"]
async fn linked_start_controller_fixture() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let path = PathBuf::from(std::env::var_os("LINKED_START_RECEIPT").unwrap());
    child::watch_parent().unwrap();
    let receipt: Receipt = read_private_json(&path).unwrap();
    let directory = receipt.data_dir.join(DIRECTORY);
    take_inherited_lease();
    let _lease = inherited_or_new_lease(&directory).unwrap();
    // The native image recorded its executable before execing this libtest helper.
    let native = PathBuf::from(std::env::var_os("LINKED_START_CONTROLLER").unwrap());
    #[cfg(not(target_os = "macos"))]
    assert_eq!(fs::canonicalize(&native).unwrap(), receipt.controller);
    #[cfg(target_os = "macos")]
    let _private_copy = {
        let directory = crate::setup::verified_executable::private_exec_dir(&native).unwrap();
        // The native fixture execs libtest, so current_exe now names the harness.
        // Keep cleanup tied to the original native image across every return.
        struct PrivateCopy(PathBuf);
        impl Drop for PrivateCopy {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        PrivateCopy(directory)
    };
    assert_eq!(
        crate::runtime_control::sha256_file(&native).unwrap(),
        receipt.controller_sha256
    );
    validate_retained_receipt(&receipt).unwrap();
    let mut controller = Controller {
        receipt,
        directory,
        child: None,
        request: None,
        previous_binary_sha256: String::new(),
        previous_version: String::new(),
        generation: String::new(),
        host_ready: false,
        carrier: None,
        carrier_close: None,
        download_meter: Default::default(),
        // The fixture Home it starts waits for this clock to release readiness.
        test_readiness: Some(ReadinessClock::new(None)),
    };
    if InstallTransaction::has_pending_recovery(&controller.receipt.binary) {
        controller.reconcile_pending().await.unwrap();
        controller.complete_reconciliation().await.unwrap();
    } else if let Err(error) = controller.start_initial().await {
        // Each fixture Home writes its own output to the controller's start log.
        panic!(
            "{error:#}\n--- start log ---\n{}",
            fs::read_to_string(controller.directory.join(RUNTIME_LOG)).unwrap_or_default()
        );
    }
    let initial_launch_sha256 = controller.receipt.launch.sha256().unwrap();
    let data = controller.receipt.data_dir.clone();
    let mut stream = tokio::net::UnixStream::connect(data.join("linked-start.sock"))
        .await
        .unwrap();
    stream.write_all(b"R").await.unwrap();
    loop {
        let action = stream.read_u8().await.unwrap();
        if action == b'S' {
            break;
        }
        assert!(matches!(action, b'U' | b'I'));
        let request: UpdateRequest =
            read_private_json(&data.join("linked-start-update.json")).unwrap();
        let payloads = data.join("linked-start-payloads");
        let items: std::collections::HashMap<String, Vec<u8>> = fs::read_dir(payloads)
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                (
                    path.file_name().unwrap().to_str().unwrap().to_owned(),
                    fs::read(path).unwrap(),
                )
            })
            .collect();
        let source = installed_source(&data).unwrap();
        if action == b'I' {
            let items = Arc::new(items);
            let fetch: crate::update::FetchFn = Box::new(move |cid| {
                let bytes = items.get(&cid).cloned();
                Box::pin(async move { bytes.context("linked interrupted-update payload missing") })
            });
            queue_update(&data, request.clone()).unwrap();
            fs::rename(
                controller.directory.join(REQUEST),
                controller.directory.join(ACTIVE_REQUEST),
            )
            .unwrap();
            controller.request = Some(request.clone());
            controller.previous_binary_sha256 =
                admit_for_update(&data, &controller.receipt.binary, &source, &fetch)
                    .await
                    .unwrap();
            controller.previous_version = source.installed_version;
            let mut owner = RealRestartOwner {
                controller,
                starts: Vec::new(),
                stops: 0,
                candidate_process: None,
                candidate_exit: None,
                candidate_phase: None,
                interrupt_at: Some(RestartPhase::CandidateReady),
                end_candidate: EndCandidate::Never,
                obstruct_at: None,
                abort: false,
                app_arrives: false,
            };
            let stopped = tokio::spawn(async move {
                crate::update::on_heap(|| {
                    crate::update::run_restarting_update(
                        &data,
                        &fetch,
                        request.head_cid,
                        &mut owner,
                    )
                })
                .await
            })
            .await
            .expect_err("linked interruption fixture must stop at CandidateReady");
            assert!(stopped.is_panic());
            let panic = stopped.into_panic();
            assert_eq!(
                panic.downcast_ref::<String>().map(String::as_str),
                Some("fixture lost its controller at CandidateReady")
            );
            eprintln!("linked fixture observed expected controller loss at CandidateReady");
            return;
        }
        let (_, server, serving) =
            crate::setup::tests::carrier_cid_source(&data, &source, items).await;
        queue_update(&data, request).unwrap();
        let processed = controller.process_request().await;
        let update_status = status(&data);
        let keep_running = processed.unwrap_or_else(|error| {
            panic!(
                "linked fixture process_request failed: {error:#}; published status: {update_status:#?}"
            )
        });
        assert!(keep_running, "published status: {update_status:#?}");
        let update_status = update_status.unwrap().unwrap();
        assert!(
            matches!(update_status.phase.as_str(), "updated" | "restored"),
            "{update_status:#?}"
        );
        assert_eq!(
            controller.receipt.launch.sha256().unwrap(),
            initial_launch_sha256,
            "controller lost its stored start choice"
        );
        server.close().await;
        serving.await.unwrap();
        stream.write_all(b"U").await.unwrap();
    }
    controller.stop_child().await.unwrap();
    stream.write_all(b"S").await.unwrap();
}

#[tokio::test]
#[ignore = "run by the Cargo linked_path_journeys integration target"]
async fn linked_start_journey_first_start_keeps_controller() {
    let mut fixture = LinkedStartFixture::new(true);
    fixture.start().await;
    fixture.stop().await;
}

#[tokio::test]
#[ignore = "run by the Cargo linked_path_journeys integration target"]
async fn linked_start_journey_quiet_first_start() {
    let mut fixture = LinkedStartFixture::new(true);
    fixture.start_with_choice(true).await;
    fixture.assert_quiet_launches(&["0.7.0"]);
    fixture.stop().await;
}

#[tokio::test]
#[ignore = "run by the Cargo linked_path_journeys integration target"]
async fn linked_start_journey_quiet_update() {
    let mut fixture = LinkedStartFixture::new(true);
    fixture.start_with_choice(true).await;
    fixture.update("0.7.1").await;
    fixture.assert_quiet_launches(&["0.7.0", "0.7.1"]);
    // On macOS the fixture records this only after admitting the private copy.
    assert_eq!(
        fs::read(fixture.data().join("candidate-starts")).unwrap(),
        b"start\n"
    );
    fixture.stop().await;
}

#[tokio::test]
#[ignore = "run by the Cargo linked_path_journeys integration target"]
async fn linked_start_journey_quiet_restores_previous() {
    let mut fixture = LinkedStartFixture::new(true);
    fixture.start_with_choice(true).await;
    fs::write(fixture.data().join("linked-start-candidate-fail"), b"").unwrap();
    fixture.update_with_outcome("0.7.1", "restored").await;
    fixture.assert_quiet_launches(&["0.7.0", "0.7.1", "0.7.0"]);
    // On macOS the fixture records this only after checking the installed path and mode.
    assert_eq!(
        fs::read(fixture.data().join("previous-starts")).unwrap(),
        b"start\n"
    );
    fixture.stop().await;
}

#[tokio::test]
#[ignore = "run by the Cargo linked_path_journeys integration target"]
async fn linked_start_journey_quiet_restart_recovery() {
    let mut fixture = LinkedStartFixture::new(true);
    fixture.start_with_choice(true).await;
    fixture.interrupt_update("0.7.1").await;
    // The update saved the physical path; recovery still launches through linked-bin.
    fixture.start_with_choice(true).await;
    assert!(!InstallTransaction::has_pending_recovery(
        &fixture.fixture.binary
    ));
    assert_eq!(status(fixture.data()).unwrap().unwrap().phase, "updated");
    fixture.assert_quiet_launches(&["0.7.0", "0.7.1", "0.7.1"]);
    fixture.stop().await;
}

#[tokio::test]
#[ignore = "run by the Cargo linked_path_journeys integration target"]
async fn linked_start_journey_different_binary_is_refused() {
    let fixture = LinkedStartFixture::new(true);
    let other = fixture.data().join("different-runtime");
    crate::test_support::write_from_child(
        &other,
        fs::read(&fixture.fixture.binary).unwrap(),
        0o755,
    );
    // If startup reaches controller admission, this unsafe directory is an error.
    // A successful refusal therefore cannot be a later low-space skip.
    fs::set_permissions(
        &fixture.fixture.directory,
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    // Even identical signed bytes at another path do not own this installation.
    let output = fixture
        .command(&other, std::env::consts::OS)
        .env("LINKED_START_EXPECT_REFUSAL", "1")
        .args(["home", "--browser"])
        .output()
        .await
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(42),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("fixture different executable refused")
    );
    assert!(!fixture.fixture.directory.join(RECEIPT).exists());
    assert!(status(fixture.data()).unwrap().is_none());
}

#[tokio::test]
#[ignore = "run by the Cargo linked_path_journeys integration target"]
async fn linked_start_journey_restart_recovery_keeps_controller() {
    use crate::install_transaction::ReleaseFile;
    let fixture = LinkedStartFixture::new(false);
    publish_retained_receipt(&fixture.fixture);
    let binary = fs::read(&fixture.fixture.binary).unwrap();
    let components = fs::read(fixture.data().join("components.json")).unwrap();
    let sources = fs::read(fixture.data().join("sources.json")).unwrap();
    let head = fs::read(installation_release_head_path(fixture.data())).unwrap();
    let release = fs::read(installation_release_manifest_path(fixture.data())).unwrap();
    let transaction = InstallTransaction::acquire(fixture.data(), &fixture.fixture.binary).unwrap();
    transaction
        .prepare(&[
            (ReleaseFile::RuntimeBinary, &binary),
            (ReleaseFile::Components, &components),
            (ReleaseFile::Sources, &sources),
            (ReleaseFile::ReleaseHead, &head),
            (ReleaseFile::ReleaseManifest, &release),
        ])
        .unwrap();
    let receipt: Receipt = read_private_json(&fixture.fixture.directory.join(RECEIPT)).unwrap();
    transaction
        .prepare_restart(RestartPlan {
            request_id: "c".repeat(32),
            controller_sha256: receipt.controller_sha256,
            launch_plan_sha256: receipt.launch_sha256,
            support_sha256: digest(b"fixture support"),
            support_paths: Default::default(),
            previous_version: "0.7.0".into(),
            candidate_version: "0.7.0".into(),
            previous_binary_sha256: digest(&binary),
        })
        .unwrap();
    drop(transaction);
    let output = fixture
        .command(&fixture.alias, std::env::consts::OS)
        .args(["home", "--browser"])
        .env("LINKED_START_RECOVERY_ONLY", "1")
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("retained recovery controller entered")
    );
}

#[tokio::test]
#[ignore = "run by the Cargo linked_path_journeys integration target"]
async fn linked_start_journey_missing_saved_path_opens_home() {
    let fixture = LinkedStartFixture::new(false);
    let mut sources = load_trusted_sources(fixture.data()).unwrap();
    sources.sources[0].install_path = fixture
        .data()
        .join("missing-runtime")
        .to_str()
        .unwrap()
        .into();
    crate::sources::save_trusted_sources(fixture.data(), &sources).unwrap();
    let output = fixture
        .command(&fixture.alias, std::env::consts::OS)
        .args(["home", "--browser"])
        .output()
        .await
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(42),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout)
        .contains("fixture ordinary Home startup continued without controller"));
    assert!(!fixture.fixture.directory.join(RECEIPT).exists());
}

#[tokio::test]
#[ignore = "run by the Cargo linked_path_journeys integration target"]
async fn linked_start_journey_unresolvable_current_opens_home() {
    let fixture = LinkedStartFixture::new(false);
    let other = fixture.data().join("removed-running-runtime");
    crate::test_support::write_from_child(
        &other,
        fs::read(&fixture.fixture.binary).unwrap(),
        0o755,
    );
    let output = fixture
        .command(&other, std::env::consts::OS)
        .env("LINKED_START_REMOVE_CURRENT", "1")
        .args(["home", "--browser"])
        .output()
        .await
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(42),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout)
        .contains("fixture ordinary Home startup continued without controller"));
    assert!(!fixture.fixture.directory.join(RECEIPT).exists());
}

async fn restarting_network_update(symlinked_parent: bool) {
    let config_file = crate::collaboration_startup::COLLABORATION_STARTUP_CONFIG_FILE;
    for outcome in [
        "joined",
        "tampered",
        "isolated",
        "join fails",
        "candidate fails",
    ] {
        let fixture = PrivateFixture::new();
        fs::create_dir(fixture.data.join("bin")).unwrap();
        fixture.file(
            &fixture.data.join("bin/fixture-provider"),
            b"old support",
            0o755,
        );
        let manifest = |bytes: &[u8]| {
            json!({
                "schema":"elastos.components/v1", "profiles":{}, "capsules":{},
                "external":{"fixture-provider":{"install_path":"bin/fixture-provider", "platforms":{
                    (crate::setup::detect_platform()): {"release_path":"fixture-provider", "cid":raw_cid(bytes), "checksum":format!("sha256:{}", digest(bytes)), "size":bytes.len()}
                }}}
            })
        };
        let (_signer, chain) =
            crate::collaboration_release_network::tests::signed_profile_chain_config(1);
        let network = chain[0].clone();
        let parsed: Value = serde_json::from_slice(&network).unwrap();
        let network_cid = crate::setup::catalog_head_cid(&network).unwrap();
        let mut value = manifest(b"new support");
        value["collaboration_network"] = json!({
            "head_cid": network_cid,
            "expected_network_id": parsed["expected_network_id"],
            "trusted_profile_signer_dids": parsed["trusted_profile_signer_dids"],
        });
        let old_components = serde_json::to_vec(&manifest(b"old support")).unwrap();
        let components = serde_json::to_vec(&value).unwrap();
        fixture.publish_installed_release_with_components(&old_components);
        publish_retained_receipt(&fixture);
        if symlinked_parent {
            let alias = fixture.data.join("linked-bin");
            symlink(&fixture.data, &alias).unwrap();
            let mut sources = crate::sources::load_trusted_sources(&fixture.data).unwrap();
            sources.sources[0].install_path =
                alias.join("installed-runtime").to_str().unwrap().into();
            crate::sources::save_trusted_sources(&fixture.data, &sources).unwrap();
        }
        if outcome == "isolated" {
            crate::collaboration_release_network::choose_isolated(&fixture.data).unwrap();
        }
        if outcome == "join fails" {
            // Nothing can be joined where a directory holds the config path.
            fs::create_dir(fixture.data.join(config_file)).unwrap();
        }
        let binary = b"#!/bin/sh\nprintf 'elastos 0.7.1\\n'\n".as_slice();
        let descriptor =
            |bytes: &[u8]| json!({"cid":raw_cid(bytes),"sha256":digest(bytes),"size":bytes.len()});
        let release = signed(
            crate::capsule_record::with_record_fields(
                json!({
                    "schema":"elastos.release/v1","version":"0.7.1","channel":"stable",
                    "platforms":{(crate::update::detect_release_platform()):{"binary":descriptor(binary),"components":descriptor(&components)}}
                }),
                crate::capsule_record::records_matching_components(&components, &test_key()),
            ),
            "elastos.release.v1",
        );
        let head = signed(
            json!({
                "schema":"elastos.release.head/v1","version":"0.7.1","channel":"stable",
                "latest_release_cid":raw_cid(&release),"release_sha256":digest(&release)
            }),
            "elastos.release.head.v1",
        );
        let (_, mut request, _) = choice_fixture();
        request.head_cid = raw_cid(&head);
        request.release_cid = raw_cid(&release);
        let mut command = tokio::process::Command::new("/bin/sh");
        command.args(["-c", "exec sleep 60"]);
        let child = child::OwnedChild::spawn(&mut command).unwrap();
        let pid = child.pid();
        let birth = process_start(pid).unwrap();
        let mut owner = StagingRestartOwner {
            controller: Controller {
                receipt: read_private_json(&fixture.directory.join(RECEIPT)).unwrap(),
                directory: fixture.directory.clone(),
                child: Some(child),
                request: Some(request.clone()),
                previous_binary_sha256: digest(b"signed fixture Runtime"),
                previous_version: "0.7.0".into(),
                generation: "a".repeat(32),
                host_ready: true,
                carrier: None,
                carrier_close: None,
                download_meter: Default::default(),
                test_readiness: None,
            },
            host: Some(
                crate::host_lock::acquire_host_process_lock(&fixture.data, "home", "fixture")
                    .unwrap(),
            ),
            stops: 0,
            starts: 0,
            fail_candidate: outcome == "candidate fails",
            candidate_support: PathBuf::from("bin/fixture-provider"),
        };
        owner
            .controller
            .publish("staging", "Checking the signed update.")
            .unwrap();
        let served_network = if outcome == "tampered" {
            crate::collaboration_release_network::tests::signed_profile_chain_config(1).1[0].clone()
        } else {
            network.clone()
        };
        let components_count = components.len() as u64;
        let payload_completed = (binary.len() + components.len()) as u64;
        let payload_total = payload_completed + b"new support".len() as u64;
        let items = std::collections::BTreeMap::from([
            (request.head_cid.clone(), head),
            (request.release_cid.clone(), release),
            (raw_cid(binary), binary.to_vec()),
            (raw_cid(&components), components),
            (raw_cid(b"new support"), b"new support".to_vec()),
            (network_cid.clone(), served_network),
        ]);
        let network_fetches = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let observed = network_fetches.clone();
        let data = fixture.data.clone();
        let fetch: crate::update::FetchFn = Box::new(move |cid| {
            let bytes = items.get(&cid).cloned();
            let network_fetch = cid == network_cid;
            let support_fetch = cid == raw_cid(b"new support");
            let observed = observed.clone();
            let birth = birth.clone();
            let data = data.clone();
            Box::pin(async move {
                if network_fetch {
                    let progress = status(&data)?.unwrap();
                    assert_eq!(
                        progress.total_bytes,
                        Some(payload_total),
                        "metadata holds the signed payload total"
                    );
                    assert!(progress.completed_bytes >= components_count);
                    assert!(progress.completed_bytes <= payload_completed);
                    assert_eq!(
                        progress.message,
                        "Checking the update. Home restarts when the update is ready."
                    );
                    observed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    // The network comes with the other downloads, while the
                    // current Home still runs on the current release.
                    assert!(!child::generation_gone(pid, &birth).unwrap());
                    assert_eq!(
                        fs::read(data.join("bin/fixture-provider")).unwrap(),
                        b"old support"
                    );
                }
                if support_fetch {
                    let progress = status(&data)?.unwrap();
                    assert_eq!(
                        progress.total_bytes,
                        Some(payload_total),
                        "the signed payload total resumes unchanged"
                    );
                    assert!(progress.completed_bytes >= components_count);
                    assert!(
                        progress.completed_bytes <= payload_completed,
                        "metadata bytes are outside the payload count"
                    );
                    assert_eq!(progress.message, crate::update::DOWNLOAD_MESSAGE);
                }
                bytes.ok_or_else(|| anyhow::anyhow!("content {cid} is not published"))
            })
        });
        let result = crate::update::run_restarting_update(
            &fixture.data,
            &fetch,
            request.head_cid,
            &mut owner,
        )
        .await;
        owner.controller.publish_apply_result(&result).unwrap();
        let status = status(&fixture.data).unwrap().unwrap();
        let joined_network = || fs::read(fixture.data.join(config_file)).ok();
        match outcome {
            "joined" => {
                result.unwrap();
                assert_eq!((owner.stops, owner.starts), (1, 1));
                assert_eq!(status.phase, "updated");
                assert_eq!(joined_network(), Some(network.clone()));
                assert_eq!(
                    fs::metadata(fixture.data.join(config_file))
                        .unwrap()
                        .permissions()
                        .mode()
                        & 0o777,
                    0o600
                );
            }
            "isolated" => {
                result.unwrap();
                assert_eq!(network_fetches.load(std::sync::atomic::Ordering::SeqCst), 0);
                assert_eq!(joined_network(), None);
            }
            "tampered" => {
                let error = format!("{:#}", result.unwrap_err());
                assert!(error.contains("does not match the pinned"), "{error}");
                assert_eq!((owner.stops, owner.starts), (0, 0));
                assert_eq!(status.phase, "failed");
                assert!(status.message.contains("unchanged"));
                assert_eq!(joined_network(), None);
                assert_eq!(
                    fs::read(&fixture.binary).unwrap(),
                    b"signed fixture Runtime"
                );
            }
            "join fails" => {
                assert!(result.is_err());
                assert_eq!((owner.stops, owner.starts), (2, 1));
                assert_eq!(status.phase, "restored");
                assert!(fixture.data.join(config_file).is_dir());
            }
            "candidate fails" => {
                assert!(result.is_err());
                assert_eq!((owner.stops, owner.starts), (2, 2));
                assert_eq!(status.phase, "restored");
                // The previous release comes back; the joined network stays.
                assert_eq!(joined_network(), Some(network.clone()));
            }
            _ => unreachable!(),
        }
        if outcome != "tampered" && outcome != "isolated" {
            assert_eq!(network_fetches.load(std::sync::atomic::Ordering::SeqCst), 1);
        }
        if ["join fails", "candidate fails"].contains(&outcome) {
            assert!(owner.controller.child.is_some(), "previous Home is running");
            assert_eq!(
                fs::read(&fixture.binary).unwrap(),
                b"signed fixture Runtime"
            );
            assert_eq!(
                fs::read(fixture.data.join("components.json")).unwrap(),
                old_components
            );
        }
        assert!(
            !InstallTransaction::has_pending_recovery(&fixture.binary),
            "{outcome}"
        );
        assert!(!fixture.data.join(".elastos.update-support").exists());
        owner.host.take();
        owner.controller.stop_child().await.unwrap();
    }
}

#[test]
fn apply_failures_are_classified_only_from_typed_evidence() {
    for (error, expected) in [
        (
            anyhow::Error::from(crate::update::VersionCheckTimeout(Duration::from_secs(60)))
                .context("staging"),
            ApplyFailure::VersionCheckTimeout,
        ),
        (
            anyhow::anyhow!(say!("cli.version_check_timed_out")),
            ApplyFailure::Unknown,
        ),
        (
            anyhow::Error::from(crate::update::UpdateSourceUnavailable).context("private endpoint"),
            ApplyFailure::SourceUnavailable,
        ),
        (
            anyhow::Error::from(elastos_common::NotEnoughFreeSpace { needed: 1 }),
            ApplyFailure::NotEnoughSpace,
        ),
        (
            anyhow::Error::from(std::io::Error::from_raw_os_error(libc::ENOSPC)),
            ApplyFailure::NotEnoughSpace,
        ),
        (
            anyhow::Error::from(crate::install_transaction::InstallationLockBusy),
            ApplyFailure::AnotherWriter,
        ),
        (
            crate::update::mismatched::<()>(Err(anyhow::anyhow!("Binary SHA-256 mismatch!")))
                .unwrap_err()
                .context("staging"),
            ApplyFailure::DownloadMismatch,
        ),
        (
            crate::update::refused::<()>(Err(anyhow::anyhow!(
                "Signed envelope signature verification failed"
            )))
            .unwrap_err()
            .context("staging"),
            ApplyFailure::Refused,
        ),
        (
            // A newer signed format or kind: plain words and the command, never "not valid".
            crate::update::installer_required::<()>(
                &serde_json::from_value(json!({"name":"fixture", "publisher_dids":["did:key:fixture"],
                    "gateways":["https://publisher.example"]}))
                .unwrap(),
                "0.9.0",
                crate::update::refused(Err(anyhow::anyhow!("release components use schema v2"))),
            )
            .unwrap_err()
            .context("staging"),
            ApplyFailure::InstallerRequired("ElastOS 0.9.0 needs the install command once; this Home cannot apply it itself. Your current version is unchanged. Run this once: curl -fsSL 'https://publisher.example/install.sh' | bash".into()),
        ),
        (
            anyhow::anyhow!("Binary SHA-256 mismatch!"),
            ApplyFailure::Unknown,
        ),
        (anyhow::anyhow!("unexpected"), ApplyFailure::Unknown),
    ] {
        assert_eq!(classify_apply_failure(&error), expected, "{error:#}");
    }
    let refused =
        crate::update::refused::<()>(Err(anyhow::anyhow!("Binary SHA-256 mismatch!"))).unwrap_err();
    assert_eq!(refused.to_string(), "Binary SHA-256 mismatch!");
    for failure in [
        ApplyFailure::SourceUnavailable,
        ApplyFailure::NotEnoughSpace,
        ApplyFailure::AnotherWriter,
        ApplyFailure::DownloadMismatch,
        ApplyFailure::Unknown,
    ] {
        assert!(failure
            .message()
            .to_lowercase()
            .contains("select update again."));
        assert!(!failure.message().contains("refused"));
    }
    assert!(ApplyFailure::NotEnoughSpace
        .message()
        .contains("free disk space"));
    assert!(!REFUSED_MESSAGE
        .to_lowercase()
        .contains("select update again"));
}

#[test]
fn refused_releases_live_outside_status_and_keep_the_latest_eight() {
    let fixture = PrivateFixture::new();
    // The status format older controllers wrote and read stays exactly the same.
    let older: UpdateStatus = serde_json::from_value(serde_json::json!({
        "id": null, "phase": "failed", "current_version": "0.7.0", "new_version": null,
        "message": "older controller", "controller_pid": 1, "controller_start": "s",
        "host_pid": null, "generation": "",
    }))
    .unwrap();
    assert_eq!(
        serde_json::to_value(&older)
            .unwrap()
            .as_object()
            .unwrap()
            .len(),
        9
    );
    let request = |n: usize| UpdateRequest {
        id: "a".repeat(32),
        source_name: "s".into(),
        channel: "stable".into(),
        publisher_did: "did".into(),
        current_version: "0.7.0".into(),
        new_version: "0.7.1".into(),
        head_cid: format!("head-{n}"),
        release_cid: format!("release-{n}"),
    };
    for n in 0..10 {
        record_refused_release(&fixture.directory, &request(n)).unwrap();
    }
    record_refused_release(&fixture.directory, &request(9)).unwrap();
    let kept = read_refused_releases(&fixture.directory).unwrap();
    assert_eq!(kept.len(), MAX_REFUSED);
    assert_eq!(kept.first().unwrap().head_cid, "head-2");
    assert_eq!(kept.last().unwrap().head_cid, "head-9");
    assert!(!release_refused(&fixture.data, "head-1", "release-1").unwrap());
    assert!(release_refused(&fixture.data, "head-2", "x").unwrap());
    forget_refused_release(&fixture.directory, &request(5)).unwrap();
    assert!(!release_refused(&fixture.data, "head-5", "release-5").unwrap());
    assert!(release_refused(&fixture.data, "head-6", "release-6").unwrap());
}

#[tokio::test(start_paused = true)]
async fn first_home_start_notes_progress_while_it_waits() {
    let mut notes = Vec::new();
    let ready = note_while_starting(
        async {
            tokio::time::sleep(Duration::from_secs(65)).await;
            7
        },
        |seconds| notes.push(seconds),
    )
    .await;
    assert_eq!(ready, 7);
    assert_eq!(notes, [20, 40, 60]);
    // A quick start prints nothing more.
    let mut quick = Vec::new();
    note_while_starting(async {}, |seconds| quick.push(seconds)).await;
    assert!(quick.is_empty());
}

#[cfg(test)]
#[test]
fn a_copied_or_damaged_receipt_is_not_an_update_and_the_check_does_not_hash() {
    let fixture = PrivateFixture::new();
    publish_retained_receipt(&fixture);
    let runtime = fixture.controller();
    fs::remove_file(&runtime).unwrap();
    fs::create_dir(&runtime).unwrap();
    assert!(
        !update_can_roll_back(&fixture.data),
        "a receipt whose controller file cannot be hashed trapped local apps"
    );
    fs::write(fixture.directory.join(ACTIVE_REQUEST), b"{}").unwrap();
    assert!(
        !update_can_roll_back(&fixture.data),
        "an orphaned request trapped local apps"
    );
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(fixture.directory.join("controller.lock"))
        .unwrap();
    let lock = FileLock::try_exclusive(lock).unwrap();
    // Keep the description inherited by a parallel spawn open past drop(lock),
    // rather than relying on the scheduler to pause a child before exec.
    let _command = SpawnedWhileOpen::new(&fixture.directory.join("controller.lock"));
    assert!(
        update_can_roll_back(&fixture.data),
        "a held lease was not an update"
    );
    drop(lock);
    assert!(!update_can_roll_back(&fixture.data));
    fs::write(
        fixture
            .binary
            .parent()
            .unwrap()
            .join(".elastos.update-journal.json"),
        b"{}",
    )
    .unwrap();
    assert!(update_can_roll_back(&fixture.data), "a journal was missed");
    let copy_root = tempfile::tempdir().unwrap();
    let copy = fs::canonicalize(copy_root.path()).unwrap();
    fs::create_dir(copy.join(DIRECTORY)).unwrap();
    let copied = copy.join(DIRECTORY).join(RECEIPT);
    fs::copy(fixture.directory.join(RECEIPT), &copied).unwrap();
    fs::set_permissions(&copied, fs::Permissions::from_mode(0o600)).unwrap();
    assert!(
        !update_can_roll_back(&copy),
        "a copied receipt trapped local apps"
    );
    // The question itself, and in the other file the program it asks about.
    let question = include_str!("beside.rs");
    assert!(question.contains("pub fn update_can_roll_back"));
    let src = include_str!("../update_controller.rs");
    let start = src.find("pub(crate) fn rollback_binary").unwrap();
    let end = src.find("pub(crate) fn installed_writer_binary").unwrap();
    let body = format!("{question}{}", &src[start..end]);
    assert!(!body.contains("controller_file_digest"), "{body}");
    assert!(!body.contains("validate_retained_receipt"), "{body}");
    assert!(!body.contains("installed_writer_binary"), "{body}");
}

#[test]
fn file_move_claim_refuses_a_hard_linked_lock_file() {
    let dir = tempfile::tempdir().unwrap();
    let data = fs::canonicalize(dir.path()).unwrap();
    let identity = data.join("identity");
    fs::create_dir(&identity).unwrap();
    let lock = identity.join(FILE_MOVE_LOCK);
    fs::write(&lock, b"lock").unwrap();
    fs::hard_link(&lock, identity.join("alias.lock")).unwrap();
    match try_claim_file_move(&data) {
        Err(err) => assert!(
            err.to_string()
                .contains("localhost file-move lock is linked from another path"),
            "{err}"
        ),
        Ok(_) => panic!("a hard-linked file-move lock was claimed"),
    }
}

/// The controller runs beside Home all day. An hour in which nothing happens passes on Tokio's clock, and its looks are
/// counted. A queued update is still taken as soon as Home says so, and Home's end is seen.
#[tokio::test]
async fn a_resting_controller_seldom_looks_and_hears_at_once() {
    let parks = || {
        tokio::runtime::Handle::current()
            .metrics()
            .worker_park_count(0)
    };
    for ends in [false, true] {
        let fixture = PrivateFixture::new();
        publish_retained_receipt(&fixture);
        let mut command = tokio::process::Command::new("/bin/sh");
        command.args(["-c", "exec sleep 600"]);
        let home = child::OwnedChild::spawn(&mut command).unwrap();
        let pid = home.pid();
        let mut controller = Controller {
            receipt: read_private_json(&fixture.directory.join(RECEIPT)).unwrap(),
            directory: fixture.directory.clone(),
            child: Some(home),
            request: None,
            previous_binary_sha256: String::new(),
            previous_version: String::new(),
            generation: "b".repeat(32),
            host_ready: false,
            carrier: None,
            carrier_close: None,
            download_meter: Default::default(),
            test_readiness: None,
        };
        let serve = tokio::spawn(async move { controller.serve().await });
        tokio::time::sleep(Duration::from_millis(100)).await;
        tokio::time::pause();
        let before = parks();
        tokio::time::sleep(Duration::from_secs(3600)).await;
        let looks = parks() - before;
        // One look each five seconds, and Tokio stops up to three times for one.
        assert!(
            looks <= 3 * 720 + 40,
            "{looks} wake-ups of a resting controller"
        );
        // The clock stands still now, so only a word can end the wait.
        if ends {
            assert_eq!(unsafe { libc::kill(pid as i32, libc::SIGKILL) }, 0);
        } else {
            let (_, request, _) = choice_fixture();
            write_private(&fixture.directory.join(REQUEST), &request).unwrap();
            News::tell(std::process::id());
        }
        let heard = || match ends {
            true => serve.is_finished(),
            false => fixture.directory.join(ACTIVE_REQUEST).is_file(),
        };
        let limit = std::time::Instant::now() + Duration::from_secs(60);
        while !heard() {
            assert!(std::time::Instant::now() < limit, "nobody was heard");
            tokio::task::yield_now().await;
        }
        serve.abort();
        if let (true, Ok(answer)) = (ends, serve.await) {
            let words = answer.unwrap_err().to_string();
            assert_eq!(words, "Home stopped. Start Home again.");
        }
        tokio::time::resume();
    }
}

/// `Controller::serve` leaves `request.json` in place while the file-move claim
/// is held, and renames it once that claim is released.
#[tokio::test]
async fn serve_does_not_rename_request_json_while_the_file_move_claim_is_held() {
    let fixture = PrivateFixture::new();
    publish_retained_receipt(&fixture);
    let (_, request, _) = choice_fixture();
    write_private(&fixture.directory.join(REQUEST), &request).unwrap();
    let claim = try_claim_file_move(&fixture.data)
        .unwrap()
        .expect("this test holds the file-move claim");
    let mut command = tokio::process::Command::new("/bin/sh");
    command.args(["-c", "exec sleep 60"]);
    let mut controller = Controller {
        receipt: read_private_json(&fixture.directory.join(RECEIPT)).unwrap(),
        directory: fixture.directory.clone(),
        child: Some(child::OwnedChild::spawn(&mut command).unwrap()),
        request: None,
        previous_binary_sha256: String::new(),
        previous_version: String::new(),
        generation: "b".repeat(32),
        host_ready: false,
        carrier: None,
        carrier_close: None,
        download_meter: Default::default(),
        test_readiness: None,
    };
    let request_path = fixture.directory.join(REQUEST);
    let active_path = fixture.directory.join(ACTIVE_REQUEST);
    struct AbortServe(tokio::task::JoinHandle<Result<()>>);
    impl Drop for AbortServe {
        fn drop(&mut self) {
            self.0.abort();
        }
    }
    let mut serve = AbortServe(tokio::spawn(async move { controller.serve().await }));
    let deadline = tokio::time::Instant::now() + Duration::from_millis(500);
    while tokio::time::Instant::now() < deadline {
        assert!(
            request_path.is_file(),
            "request.json was renamed while the file-move claim was held"
        );
        assert!(
            !active_path.exists(),
            "active-request.json appeared while the file-move claim was held"
        );
        assert!(
            !serve.0.is_finished(),
            "serve stopped while the file-move claim was held"
        );
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    drop(claim);
    let joined = tokio::time::timeout(Duration::from_secs(3), &mut serve.0).await;
    assert!(
        joined.is_ok(),
        "serve did not finish after the file-move claim was released"
    );
    assert!(
        !request_path.exists(),
        "request.json remained after the file-move claim was released"
    );
    assert!(
        active_path.is_file(),
        "active-request.json was missing after the file-move claim was released"
    );
    let active: UpdateRequest = read_private_json(&active_path).unwrap();
    assert_eq!(active.id, request.id);
}

#[tokio::test]
async fn installed_folder_differs_from_record_bundle_cid_is_refused() {
    // Keep the archive, folder, receipts and release descriptors consistent.
    // Only the publisher's signed folder CID differs in the second run.
    for wrong_cid in [false, true] {
        let fixture = PrivateFixture::new();
        let folder = fixture.data.join("capsules/fixture-app");
        fs::create_dir_all(&folder).unwrap();
        let mut manifest: Value = serde_json::from_slice(include_bytes!(
            "../../../../tests/fixtures/components/bus-v1/capsule.json"
        ))
        .unwrap();
        manifest["name"] = json!("fixture-app");
        fs::write(
            folder.join("capsule.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        fs::write(
            folder.join("bus-v1-conformance.component.wasm"),
            b"fixture component",
        )
        .unwrap();
        let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut archive = tar::Builder::new(encoder);
        archive.append_dir_all("fixture-app", &folder).unwrap();
        let bytes = archive.into_inner().unwrap().finish().unwrap();
        let row = json!({"install_path":"capsules/fixture-app", "extract_path":"fixture-app",
            "release_path":"fixture-app.tar.gz", "cid":raw_cid(&bytes),
            "checksum":format!("sha256:{}", digest(&bytes)), "size":bytes.len()});
        let info = serde_json::from_value(row.clone()).unwrap();
        crate::setup::write_platform_cache_metadata(&info, &folder).unwrap();
        let actual = crate::stage_cmd::bundle_cid(&folder).unwrap();
        let claimed = if wrong_cid {
            raw_cid(b"another folder")
        } else {
            actual.clone()
        };
        let did = crate::crypto::encode_signing_key_did(&test_key());
        let record = crate::capsule_record::signed_record_v2(
            &test_key(),
            json!({
                "schema":"elastos.capsule.record/v2", "name":"fixture-app", "platform":"*",
                "capsule_version":null, "sha256":digest(&bytes), "size":bytes.len(), "cid":raw_cid(&bytes),
                "bundle_cid":claimed, "release_path":"fixture-app.tar.gz", "signer_did":did
            }),
        );
        let components = serde_json::to_vec(&json!({"profiles":{}, "capsules":{},
            "external":{"fixture-app":{"platforms":{"*":row}}}}))
        .unwrap();
        fixture.publish_installed_release_listing(
            &components,
            crate::capsule_record::record_release_fields(&test_key(), vec![record]),
        );
        let archives = fixture.data.join("capsules/.archives");
        fs::create_dir_all(&archives).unwrap();
        fs::write(archives.join(digest(&bytes)), bytes).unwrap();
        let closure =
            crate::setup::verify_installed_launch_closure(&fixture.data, "fixture-app").await;
        let capsule =
            crate::setup::verify_installed_release_capsule(&fixture.data, "fixture-app", &folder);
        let results = [closure, capsule];
        if wrong_cid {
            assert!(
                results.iter().all(|result| result
                    .as_ref()
                    .is_err_and(
                        |error| format!("{error:#}").contains("signed capsule record bundle CID")
                    )),
                "both launch entries must refuse: {results:?}"
            );
        } else {
            for result in results {
                result.unwrap();
            }
        }
        assert_eq!(crate::stage_cmd::bundle_cid(&folder).unwrap(), actual);
    }
}

#[tokio::test]
async fn release_without_records_is_refused_at_both_launch_entries() {
    let fixture = PrivateFixture::new();
    fixture.publish_installed_release();
    let folder = fixture.data.join("capsules/fixture-app");
    for result in [
        crate::setup::verify_installed_launch_closure(&fixture.data, "fixture-app").await,
        crate::setup::verify_installed_release_capsule(&fixture.data, "fixture-app", &folder),
    ] {
        let error = result.unwrap_err();
        assert!(
            format!("{error:#}").contains("capsule records"),
            "{error:#}"
        );
    }
    // An explicit source Home uses source trust, not pre-records release trust.
    let unsigned = PrivateFixture::new();
    fs::write(unsigned.data.join("config.toml"), "dev_mode = true\n").unwrap();
    assert!(
        crate::setup::verify_installed_launch_closure(&unsigned.data, "fixture-app")
            .await
            .is_ok()
    );
    assert!(
        crate::setup::verify_installed_release_capsule(&unsigned.data, "fixture-app", &folder)
            .is_err()
    );
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn rollback_launch_keeps_the_legacy_images_installed_path_and_mode() {
    let fixture = PrivateFixture::new();
    let wrapper = br#"#!/bin/sh
set -eu
printf 'attempt\n' >> rollback-attempts
installed_dir=$(pwd -P)
running_dir=$(cd "$(/usr/bin/dirname "$0")" && pwd -P)
if [ "$running_dir" != "$installed_dir" ] ||
   [ "$(/usr/bin/basename "$0")" != installed-runtime ] ||
   [ "$(/usr/bin/stat -f '%Lp' "$0")" != 755 ]; then
    echo 'Home start differs from the installation retained for recovery.' >&2
    exit 1
fi
exit 0
"#;
    fs::write(&fixture.binary, wrapper).unwrap();
    let mut controller = download_progress_controller(&fixture);
    let expected = digest(wrapper);
    let (generation, purpose) = ("a".repeat(32), "legacy rollback test");
    let error = controller
        .spawn(&generation, true, true, &digest(b"unrelated"), purpose)
        .unwrap_err();
    assert!(error.to_string().contains("digest"), "{error:#}");
    assert!(controller.child.is_none());
    assert!(!fixture.data.join("rollback-attempts").exists());

    controller
        .spawn(&generation, true, true, &expected, purpose)
        .unwrap();
    let child = controller.child.as_ref().unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        while child.observed_exit().unwrap().is_none() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        child.observed_exit().unwrap().unwrap().code(),
        Some(0),
        "{}",
        fs::read_to_string(fixture.directory.join(RUNTIME_LOG)).unwrap()
    );
    controller.stop_child().await.unwrap();
    assert_eq!(
        fs::read(fixture.data.join("rollback-attempts")).unwrap(),
        b"attempt\n"
    );
}

#[tokio::test]
async fn restart_refuses_runtime_replaced_after_admission_before_child_effect() {
    let fixture = PrivateFixture::new();
    fixture.publish_installed_release();
    publish_retained_receipt(&fixture);
    let expected = digest(&fs::read(&fixture.binary).unwrap());
    let marker = fixture.data.join("child-effect");
    fs::write(
        &fixture.binary,
        format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
    )
    .unwrap();
    let mut controller = Controller {
        receipt: read_private_json(&fixture.directory.join(RECEIPT)).unwrap(),
        directory: fixture.directory.clone(),
        child: None,
        request: None,
        previous_binary_sha256: String::new(),
        previous_version: String::new(),
        generation: String::new(),
        host_ready: false,
        carrier: None,
        carrier_close: None,
        download_meter: Default::default(),
        test_readiness: None,
    };
    let error = controller
        .spawn(&"a".repeat(32), true, false, &expected, "replacement test")
        .unwrap_err();
    assert!(error.to_string().contains("digest"), "{error:#}");
    assert!(controller.child.is_none());
    assert!(!marker.exists());
}

/// The number of the lease comes from outside. A file that is not the lease
/// belongs to somebody else in this process, so a refusal leaves it open.
#[test]
fn a_descriptor_that_is_not_the_lease_stays_open() {
    use std::os::fd::IntoRawFd;
    let fixture = PrivateFixture::new();
    drop(acquire_lease(&fixture.directory).unwrap());
    let lease = fixture.directory.join("controller.lock");
    let open = |path: &Path| {
        let file = OpenOptions::new().read(true).write(true).open(path);
        file.unwrap().into_raw_fd()
    };
    let (private, shared) = (fixture.data.join("private"), fixture.data.join("shared"));
    fixture.file(&private, b"", 0o600);
    fixture.file(&shared, b"", 0o644);
    for (other, reason) in [(private, "identity changed"), (shared, "unsafe")] {
        let fd = open(&other);
        let error =
            adopt_lease(&fixture.directory, &fd.to_string()).expect_err("another file is no lease");
        assert!(error.to_string().contains(reason), "{error:#}");
        // SAFETY: fstat and close only take the number, which this test owns.
        unsafe {
            let mut now: libc::stat = std::mem::zeroed();
            assert_eq!(
                libc::fstat(fd, &mut now),
                0,
                "{} is closed",
                other.display()
            );
            assert_eq!(now.st_ino, fs::metadata(&other).unwrap().ino());
            assert_eq!(libc::close(fd), 0);
        }
    }

    let held = adopt_lease(&fixture.directory, &open(&lease).to_string()).unwrap();
    let flags = unsafe { libc::fcntl(held.as_raw_fd(), libc::F_GETFD) };
    assert_eq!(flags & libc::FD_CLOEXEC, libc::FD_CLOEXEC);
    assert!(acquire_lease(&fixture.directory).is_err());
    drop(held);
    acquire_lease(&fixture.directory).unwrap();
}

/// Any thread may read the environment at any time, so Home changes it in one
/// place only, and there before its first thread.
#[test]
fn home_changes_its_environment_only_before_the_first_thread() {
    use crate::start_census_tests::{code_only, enclosing_fn, production_sources};
    let sources = production_sources();
    let mut sites = Vec::new();
    for (file, text) in &sources {
        let code = code_only(text);
        for call in ["env::set_var(", "env::remove_var("] {
            for (at, _) in code.match_indices(call) {
                sites.push((file.clone(), enclosing_fn(&code, at)));
            }
        }
    }
    let only = (
        "elastos-server/src/update_controller.rs",
        "take_inherited_lease",
    );
    assert_eq!(sites, [(only.0.to_string(), only.1.to_string())]);

    let main = code_only(&sources["elastos-server/src/main.rs"]);
    let place = |needle: &str| {
        let mut found = main.match_indices(needle).map(|(at, _)| at);
        let at = found.next().unwrap_or_else(|| panic!("{needle}"));
        assert_eq!(found.next(), None, "{needle}");
        assert_eq!(enclosing_fn(&main, at), "main", "{needle}");
        at
    };
    assert!(place("take_inherited_lease()") < place("Builder::new_multi_thread()"));
}

#[test]
fn recovery_exec_refuses_controller_replaced_after_admission() {
    if !crate::binaries::run_isolated(
        "update_controller::tests::recovery_exec_refuses_controller_replaced_after_admission",
    ) {
        return;
    }
    let fixture = PrivateFixture::new();
    // The verified image cannot exec: its interpreter is absent. A replacement
    // can exec and write the marker, so reopening the checked path fails this test.
    let original = b"#!/elastos-fixture-missing-interpreter\n";
    fs::write(&fixture.binary, original).unwrap();
    fixture.publish_installed_release();
    publish_retained_receipt(&fixture);
    let receipt = fixture.directory.join(RECEIPT);
    let record: Receipt = read_private_json(&receipt).unwrap();
    validate_retained_receipt(&record).unwrap();
    let marker = fixture.data.join("controller-effect");
    fs::write(
        fixture.controller(),
        format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
    )
    .unwrap();
    let lease = acquire_lease(&fixture.directory).unwrap();
    let error = exec_controller(&fixture.controller(), &receipt, &lease);
    assert!(error.to_string().contains("signed receipt"), "{error:#}");
    assert!(!marker.exists());

    let restored = fixture.directory.join("restored-controller");
    fixture.file(&restored, original, 0o700);
    fs::rename(restored, fixture.controller()).unwrap();
    let replacement = fixture.directory.join("replacement-controller");
    fixture.file(
        &replacement,
        format!("#!/bin/sh\ntouch '{}'\n", marker.display()).as_bytes(),
        0o700,
    );
    let controller = fixture.controller();
    let replacement_for_hook = replacement.clone();
    CONTROLLER_EXEC_PREPARED_HOOK.with(|hook| {
        *hook.borrow_mut() = Some(Box::new(move || {
            fs::rename(replacement_for_hook, controller).unwrap();
        }));
    });
    let error = exec_controller(&fixture.controller(), &receipt, &lease);
    assert!(!replacement.exists(), "replacement ran after preparation");
    assert_eq!(
        error
            .downcast_ref::<std::io::Error>()
            .unwrap()
            .raw_os_error(),
        Some(libc::ENOENT),
        "only the held image has the absent interpreter: {error:#}"
    );
    assert!(!marker.exists());
}

/// `update_controller::run` adopts the macOS private exec copy created by
/// `VerifiedExecutable::prepare`, holds `.exec-copy.lock` against
/// `reap_dead_exec_copies` while it runs, and removes the private directory
/// when `run` returns.
#[cfg(target_os = "macos")]
#[test]
fn macos_controller_run_holds_and_cleans_private_exec_copy() {
    use crate::setup::verified_executable::{reap_dead_exec_copies, VerifiedExecutable};

    const TEST_NAME: &str =
        "update_controller::tests::macos_controller_run_holds_and_cleans_private_exec_copy";
    const RECEIPT_ENV: &str = "ELASTOS_TEST_CONTROLLER_EXEC_COPY_RECEIPT";

    if let Some(receipt) = std::env::var_os(RECEIPT_ENV) {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let result = runtime.block_on(run(PathBuf::from(receipt)));
        result.expect("update_controller::run should return cleanly on SIGTERM");
        return;
    }

    struct CleanupChild {
        pgid: libc::pid_t,
        reaped: bool,
        private_dir: PathBuf,
    }

    impl Drop for CleanupChild {
        fn drop(&mut self) {
            if !self.reaped {
                unsafe {
                    libc::kill(-self.pgid, libc::SIGKILL);
                    libc::waitpid(self.pgid, std::ptr::null_mut(), 0);
                }
            }
            let _ = fs::remove_dir_all(&self.private_dir);
        }
    }

    let fixture = PrivateFixture::new();
    let started = fixture.data.join("home-started");
    let script = b"#!/bin/sh\n: > home-started\nexec sleep 60\n";
    fs::write(&fixture.binary, script).unwrap();
    let capsule = fixture.data.join("capsules/home");
    fs::create_dir_all(capsule.join("web")).unwrap();
    let manifest = json!({
        "schema": "elastos.capsule/v1",
        "name": "home",
        "version": "0.1.0",
        "description": "Controller exec copy fixture",
        "author": "fixture",
        "role": "app",
        "type": "data",
        "entrypoint": "web/home.html"
    });
    fixture.file(
        &capsule.join("capsule.json"),
        &serde_json::to_vec(&manifest).unwrap(),
        0o600,
    );
    fixture.file(&capsule.join("web/home.html"), b"fixture home", 0o600);
    let components_json = json!({
        "schema": "elastos.components/v1",
        "external": {"home": {"install_path": "capsules/home", "platforms": {}}},
        "capsules": {},
        "profiles": {}
    });
    let components = serde_json::to_vec(&components_json).unwrap();
    fixture.publish_installed_release_with_components(&components);

    let exe = std::env::current_exe().unwrap();
    let controller = fixture.controller();
    fs::copy(&exe, &controller).unwrap();
    fs::set_permissions(&controller, fs::Permissions::from_mode(0o700)).unwrap();
    let controller_sha256 = crate::runtime_control::sha256_file(&controller).unwrap();
    let launch = LaunchPlan {
        args: Vec::new(),
        environment: vec![(BASE64.encode(b"PATH"), BASE64.encode(b"/usr/bin:/bin"))],
        cwd: BASE64.encode(fixture.data.as_os_str().as_bytes()),
    };
    let receipt = Receipt {
        schema: "elastos.update-controller/v1".into(),
        data_dir: fixture.data.clone(),
        binary: fixture.binary.clone(),
        controller: controller.clone(),
        controller_sha256: controller_sha256.clone(),
        signed_controller_release: BASE64.encode(signed_release(&controller_sha256)),
        trusted_source: source_config(&fixture.binary).sources.remove(0),
        launch_sha256: launch.sha256().unwrap(),
        launch,
    };
    let receipt_path = fixture.directory.join(RECEIPT);
    write_private(&receipt_path, &receipt).unwrap();
    validate_retained_receipt(&receipt).unwrap();

    let checksum = format!("sha256:{controller_sha256}");
    let mut prepared = VerifiedExecutable::prepare(&controller, &checksum).unwrap();
    let exec_path = prepared.exec_path().to_path_buf();
    let private_dir = exec_path.parent().unwrap().to_path_buf();
    assert!(
        private_dir
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("elastos-exec-")),
        "private copy path {}",
        exec_path.display()
    );

    // A failed wait ends it and removes the copy, so macOS checks it first.
    elastos_common::first_check::let_macos_check([exec_path.clone()]);
    let mut command = std::process::Command::new(&exec_path);
    command
        .arg("--exact")
        .arg(TEST_NAME)
        .env(RECEIPT_ENV, &receipt_path)
        .env_remove(LEASE_ENV)
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .process_group(0);
    let mut child = command.spawn().unwrap();
    let mut cleanup = CleanupChild {
        pgid: child.id() as libc::pid_t,
        reaped: false,
        private_dir: private_dir.clone(),
    };

    let start_deadline = std::time::Instant::now() + Duration::from_secs(60);
    while !started.exists() {
        if let Some(status) = child.try_wait().unwrap() {
            cleanup.reaped = true;
            panic!("controller child exited before starting Home: {status}");
        }
        assert!(
            std::time::Instant::now() < start_deadline,
            "controller child did not start fixture Home within 60s"
        );
        std::thread::sleep(Duration::from_millis(50));
    }

    // Release the parent's copy lock and TempDir cleanup, matching exec_controller.
    prepared.persist_private_copy();
    drop(prepared);

    let lock_path = private_dir.join(".exec-copy.lock");
    let old = std::time::SystemTime::now() - Duration::from_secs(120);
    File::open(&private_dir).unwrap().set_modified(old).unwrap();
    File::open(&lock_path).unwrap().set_modified(old).unwrap();

    let probe = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&lock_path)
        .unwrap();
    assert!(
        matches!(probe.try_lock(), Err(fs::TryLockError::WouldBlock)),
        "update_controller::run did not hold .exec-copy.lock"
    );
    drop(probe);

    reap_dead_exec_copies();
    assert!(
        private_dir.exists() && exec_path.exists(),
        "reap_dead_exec_copies removed the running controller's private copy"
    );
    assert!(
        child.try_wait().unwrap().is_none(),
        "controller child exited while running"
    );

    let kill_rc = unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
    assert_eq!(
        kill_rc,
        0,
        "failed to send SIGTERM to controller child: {}",
        std::io::Error::last_os_error()
    );
    let exit_deadline = std::time::Instant::now() + Duration::from_secs(30);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            cleanup.reaped = true;
            break status;
        }
        assert!(
            std::time::Instant::now() < exit_deadline,
            "controller child did not exit after SIGTERM"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(status.success(), "controller child failed: {status}");
    assert!(
        !private_dir.exists(),
        "private exec copy directory {} remained after update_controller::run returned",
        private_dir.display()
    );
}

fn download_progress_controller(fixture: &PrivateFixture) -> Controller {
    fixture.publish_installed_release();
    publish_retained_receipt(fixture);
    fixture_controller_from_receipt(fixture)
}

fn fixture_controller_from_receipt(fixture: &PrivateFixture) -> Controller {
    Controller {
        receipt: read_private_json(&fixture.directory.join(RECEIPT)).unwrap(),
        directory: fixture.directory.clone(),
        child: None,
        request: None,
        previous_binary_sha256: String::new(),
        previous_version: String::new(),
        generation: String::new(),
        host_ready: false,
        carrier: None,
        carrier_close: None,
        download_meter: Default::default(),
        test_readiness: None,
    }
}

#[test]
fn download_status_reads_both_legacy_directions_and_binds_progress_to_its_owner() {
    use crate::update::RestartOwner;
    let fixture = PrivateFixture::new();
    let mut controller = download_progress_controller(&fixture);
    let (_, request, _) = choice_fixture();
    controller.request = Some(request.clone());
    controller.download_plan(250, Some(1000)).unwrap();
    controller
        .publish("downloading", crate::update::DOWNLOAD_MESSAGE)
        .unwrap();
    // The old reader rejects unknown fields. Keep its exact pinned wire shape.
    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct LegacyStatus {
        id: Option<String>,
        phase: String,
        current_version: String,
        new_version: Option<String>,
        message: String,
        controller_pid: u32,
        controller_start: String,
        host_pid: Option<u32>,
        generation: String,
    }
    let bytes = fs::read(fixture.directory.join(STATUS)).unwrap();
    let legacy: LegacyStatus = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(legacy.phase, "downloading", "new writer -> old reader");
    let old_bytes = serde_json::to_vec(&legacy).unwrap();
    let next: UpdateStatus = serde_json::from_slice(&old_bytes).unwrap();
    assert_eq!(
        (next.completed_bytes, next.total_bytes),
        (0, None),
        "old writer -> new reader"
    );
    let joined = status(&fixture.data).unwrap().unwrap();
    assert_eq!(
        (joined.completed_bytes, joined.total_bytes),
        (250, Some(1000))
    );
    let saved_progress = fs::read(fixture.directory.join(DOWNLOAD_PROGRESS)).unwrap();
    controller
        .publish("updated", "Home is up to date.")
        .unwrap();
    assert!(!fixture.directory.join(DOWNLOAD_PROGRESS).exists());
    assert_eq!(status(&fixture.data).unwrap().unwrap().total_bytes, None);
    fixture.file(
        &fixture.directory.join(DOWNLOAD_PROGRESS),
        &saved_progress,
        0o600,
    );
    controller.request.as_mut().unwrap().id = "e".repeat(32);
    controller
        .publish("downloading", crate::update::DOWNLOAD_MESSAGE)
        .unwrap();
    assert_eq!(
        status(&fixture.data).unwrap().unwrap().total_bytes,
        None,
        "previous request cannot supply progress"
    );
    controller.request = Some(request);
    let mut progress: DownloadProgress =
        read_private_json(&fixture.directory.join(DOWNLOAD_PROGRESS)).unwrap();
    progress.controller_start = "previous controller".into();
    write_private(&fixture.directory.join(DOWNLOAD_PROGRESS), &progress).unwrap();
    controller
        .publish("downloading", crate::update::DOWNLOAD_MESSAGE)
        .unwrap();
    assert_eq!(
        status(&fixture.data).unwrap().unwrap().total_bytes,
        None,
        "previous process cannot supply progress"
    );
}

#[tokio::test]
async fn update_fetch_reports_monotonic_bytes_against_one_total_over_carrier() {
    use crate::update::RestartOwner;
    let fixture = PrivateFixture::new();
    let mut controller = download_progress_controller(&fixture);
    let (_, request, _) = choice_fixture();
    controller.request = Some(request.clone());
    let items: Vec<Vec<u8>> = [262_144, 524_288, 1_048_576]
        .into_iter()
        .enumerate()
        .map(|(index, size)| vec![index as u8; size])
        .collect();
    let total: u64 = items.iter().map(|bytes| bytes.len() as u64).sum();
    use tokio::io::AsyncBufReadExt;
    let endpoint = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .clear_ip_transports()
        .portmapper_config(iroh::endpoint::PortmapperConfig::Disabled)
        .alpns(vec![b"elastos/carrier/1".to_vec()])
        .bind_addr("127.0.0.1:0".parse::<std::net::SocketAddr>().unwrap())
        .unwrap()
        .bind()
        .await
        .unwrap();
    let address = crate::carrier::tests::wait_for_direct_endpoint_addr(&endpoint).await;
    let serving_endpoint = endpoint.clone();
    let serving_items = items.clone();
    let data = fixture.data.clone();
    let observed = Arc::new(std::sync::Mutex::new(vec![0]));
    let intermediate = observed.clone();
    let serving = tokio::spawn(async move {
        let connection = serving_endpoint.accept().await.unwrap().await.unwrap();
        let mut base = 0;
        for bytes in serving_items {
            let (mut send, recv) = connection.accept_bi().await.unwrap();
            let mut request = String::new();
            tokio::io::BufReader::new(recv)
                .read_line(&mut request)
                .await
                .unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(&request).unwrap()["cid"],
                raw_cid(&bytes)
            );
            send.write_all(&(bytes.len() as u64).to_be_bytes())
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(110)).await;
            let half = bytes.len() / 2;
            send.write_all(&bytes[..half]).await.unwrap();
            // With no Carrier progress scope this waits for an impossible
            // mid-reply observation and fails before the reply can complete.
            tokio::time::timeout(Duration::from_millis(500), async {
                loop {
                    let progress = status(&data).unwrap().unwrap();
                    assert_eq!(progress.total_bytes, Some(total));
                    if progress.completed_bytes > base
                        && progress.completed_bytes <= base + half as u64
                    {
                        intermediate.lock().unwrap().push(progress.completed_bytes);
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
            })
            .await
            .expect("controller must publish bytes before fetch returns");
            send.write_all(&bytes[half..]).await.unwrap();
            send.finish().unwrap();
            base += bytes.len() as u64;
        }
        connection.closed().await;
    });
    let client = crate::carrier::CarrierClient::connect_endpoint_addr(address, 15)
        .await
        .unwrap();
    controller.download_plan(0, Some(total)).unwrap();
    controller
        .publish("downloading", crate::update::DOWNLOAD_MESSAGE)
        .unwrap();
    for bytes in &items {
        // Rate limiting has its own elapsed-time test. Make this transport
        // observation eligible without exceeding Carrier's one-second idle limit.
        controller.download_meter.lock().unwrap().last_write =
            std::time::Instant::now().checked_sub(Duration::from_secs(1));
        let received = track_update_fetch(
            &fixture.directory,
            &request.id,
            &controller.download_meter,
            client.fetch_content(&raw_cid(bytes), None),
        )
        .await
        .unwrap();
        assert_eq!(&received, bytes);
        let meter = controller.download_meter.lock().unwrap();
        let progress = meter.progress.as_ref().unwrap();
        assert_eq!(progress.total_bytes, Some(total));
        observed.lock().unwrap().push(progress.completed_bytes);
    }
    let observed = observed.lock().unwrap().clone();
    assert_eq!(observed.len(), 7);
    assert_eq!(observed[0], 0);
    assert_eq!(*observed.last().unwrap(), total);
    assert!(observed.windows(2).all(|pair| pair[0] < pair[1]));
    client.close().await;
    endpoint.close().await;
    serving.await.unwrap();
}

#[tokio::test]
async fn advisory_progress_errors_preserve_status_and_fetch() {
    use crate::update::RestartOwner;
    for record in [b"broken".as_slice(), br#"{"future_shape":true}"#, b""] {
        let fixture = PrivateFixture::new();
        let mut controller = download_progress_controller(&fixture);
        let (_, request, _) = choice_fixture();
        controller.request = Some(request.clone());
        controller.download_plan(250, Some(1000)).unwrap();
        controller
            .publish("downloading", crate::update::DOWNLOAD_MESSAGE)
            .unwrap();
        fs::write(fixture.directory.join(DOWNLOAD_PROGRESS), record).unwrap();
        let current = status(&fixture.data).unwrap().unwrap();
        assert_eq!(current.message, crate::update::DOWNLOAD_MESSAGE);
        assert_eq!((current.completed_bytes, current.total_bytes), (0, None));
        assert_eq!(
            track_update_fetch(
                &fixture.directory,
                &request.id,
                &controller.download_meter,
                async { Ok(vec![1, 2]) }
            )
            .await
            .unwrap(),
            vec![1, 2]
        );
    }
}

#[test]
fn future_progress_fields_are_optional_and_terminal_phases_remove_progress() {
    use crate::update::RestartOwner;
    for phase in ["updated", "failed", "restored", "recovery_required", "idle"] {
        let fixture = PrivateFixture::new();
        let mut controller = download_progress_controller(&fixture);
        let (_, request, _) = choice_fixture();
        controller.request = Some(request);
        controller.download_plan(250, Some(1000)).unwrap();
        controller
            .publish("downloading", crate::update::DOWNLOAD_MESSAGE)
            .unwrap();
        let path = fixture.directory.join(DOWNLOAD_PROGRESS);
        let mut record: Value = read_private_json(&path).unwrap();
        record["future_field"] = json!(true);
        write_private(&path, &record).unwrap();
        assert_eq!(
            status(&fixture.data).unwrap().unwrap().total_bytes,
            Some(1000)
        );
        controller.publish(phase, "Update ended.").unwrap();
        assert!(!path.exists(), "{phase} must remove advisory progress");
    }
}

#[test]
fn progress_plan_writes_at_most_once_per_second() {
    use crate::update::RestartOwner;
    let fixture = PrivateFixture::new();
    let mut controller = download_progress_controller(&fixture);
    controller.request = Some(choice_fixture().1);
    // The test says when the last write was, however slow the disk is.
    let written_at = |controller: &Controller, at: Option<std::time::Instant>| {
        let mut meter = controller.download_meter.lock().unwrap();
        assert!(meter.last_write.is_some(), "a write notes its time");
        meter.last_write = Some(at.unwrap());
    };
    let now = std::time::Instant::now;
    controller.download_plan(250, Some(1000)).unwrap();
    let path = fixture.directory.join(DOWNLOAD_PROGRESS);
    let before = fs::read(&path).unwrap();
    written_at(&controller, now().checked_add(Duration::from_secs(3600)));
    controller.download_plan(500, Some(1000)).unwrap();
    assert_eq!(
        fs::read(&path).unwrap(),
        before,
        "rapid plan writes are coalesced"
    );
    written_at(&controller, now().checked_sub(Duration::from_secs(1)));
    controller.download_plan(750, Some(1000)).unwrap();
    let progress: DownloadProgress = read_private_json(&path).unwrap();
    assert_eq!(progress.completed_bytes, 750);
}

#[test]
fn terminal_status_write_failure_keeps_the_last_progress_record() {
    use crate::update::RestartOwner;
    let fixture = PrivateFixture::new();
    let mut controller = download_progress_controller(&fixture);
    controller.request = Some(choice_fixture().1);
    controller.download_plan(250, Some(1000)).unwrap();
    controller
        .publish("downloading", crate::update::DOWNLOAD_MESSAGE)
        .unwrap();
    let progress_path = fixture.directory.join(DOWNLOAD_PROGRESS);
    let before = fs::read(&progress_path).unwrap();
    // Refuse the terminal status write after the current progress exists.
    let status_path = fixture.directory.join(STATUS);
    fs::remove_file(&status_path).unwrap();
    fs::create_dir(&status_path).unwrap();
    assert!(controller
        .publish("updated", "Home is up to date.")
        .is_err());
    assert_eq!(fs::read(&progress_path).unwrap(), before);
}

#[test]
fn version_check_timeout_keeps_the_same_release_available_for_retry() {
    use crate::update::RestartOwner;
    let fixture = PrivateFixture::new();
    let mut controller = download_progress_controller(&fixture);
    let request = choice_fixture().1;
    controller.request = Some(request.clone());
    controller.host_ready = true;
    controller.checking_version().unwrap();
    let checking = status(&fixture.data).unwrap().unwrap();
    assert_eq!(checking.phase, "verifying");
    assert_eq!(checking.message, say!("cli.version_check_in_progress"));
    let error = crate::update::VersionCheckTimeout(Duration::from_secs(60));
    controller.save_apply_result(&Err(error.into())).unwrap();
    let failed = status(&fixture.data).unwrap().unwrap();
    assert_eq!(failed.phase, "failed");
    assert_eq!(failed.message, say!("cli.version_check_timed_out"));
    assert!(failed.allows_update());
    assert!(!release_refused(&fixture.data, &request.head_cid, &request.release_cid).unwrap());
}

#[test]
fn verifying_flushes_final_download_progress_before_its_status() {
    use crate::update::RestartOwner;
    let fixture = PrivateFixture::new();
    let mut controller = download_progress_controller(&fixture);
    controller.request = Some(choice_fixture().1);
    controller.download_plan(250, Some(1000)).unwrap();
    controller
        .publish("downloading", crate::update::DOWNLOAD_MESSAGE)
        .unwrap();
    controller.download_plan(1000, Some(1000)).unwrap();
    let path = fixture.directory.join(DOWNLOAD_PROGRESS);
    let coalesced: DownloadProgress = read_private_json(&path).unwrap();
    assert_eq!(coalesced.completed_bytes, 250);
    // Refuse the phase write: the final download record must already be visible.
    let status_path = fixture.directory.join(STATUS);
    fs::remove_file(&status_path).unwrap();
    fs::create_dir(&status_path).unwrap();
    assert!(controller
        .publish("verifying", "Verifying the update.")
        .is_err());
    let final_progress: DownloadProgress = read_private_json(&path).unwrap();
    assert_eq!(final_progress.completed_bytes, 1000);
    assert_eq!(final_progress.total_bytes, Some(1000));
    fs::remove_dir(&status_path).unwrap();
    controller
        .publish("verifying", "Verifying the update.")
        .unwrap();
    let current = status(&fixture.data).unwrap().unwrap();
    assert_eq!(current.phase, "verifying");
    assert_eq!(current.completed_bytes, 1000);
    assert_eq!(current.total_bytes, Some(1000));
}

#[tokio::test]
async fn download_progress_startup_removes_only_stale_private_temp_files_under_lease() {
    let fixture = PrivateFixture::new();
    publish_retained_receipt(&fixture);
    let receipt_path = fixture.directory.join(RECEIPT);
    // Stop startup after lease acquisition, before it can start a Home.
    let mut receipt: Receipt = read_private_json(&receipt_path).unwrap();
    receipt.schema = "invalid fixture".into();
    write_private(&receipt_path, &receipt).unwrap();
    let stale = fixture
        .directory
        .join("download-progress.0123456789abcdef0123456789abcdef.tmp");
    fixture.file(&stale, b"interrupted progress", 0o600);
    let unrelated = fixture
        .directory
        .join("status.0123456789abcdef0123456789abcdef.tmp");
    fixture.file(&unrelated, b"keep", 0o600);
    let malformed = fixture.directory.join("download-progress.other.tmp");
    fixture.file(&malformed, b"keep", 0o600);
    let target = fixture.data.join("outside-progress");
    fixture.file(&target, b"keep target", 0o600);
    let linked = fixture
        .directory
        .join("download-progress.aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.tmp");
    symlink(&target, &linked).unwrap();
    let nested = fixture
        .directory
        .join("download-progress.bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb.tmp");
    fs::create_dir(&nested).unwrap();
    let current = fixture.directory.join(DOWNLOAD_PROGRESS);
    fixture.file(&current, b"keep current", 0o600);

    let lease = acquire_lease(&fixture.directory).unwrap();
    assert!(run(receipt_path.clone()).await.is_err());
    assert!(stale.exists(), "live controller's write stays protected");
    drop(lease);
    assert!(run(receipt_path).await.is_err());
    assert!(
        !stale.exists(),
        "orphan progress temporary removed at startup"
    );
    for path in [&unrelated, &malformed, &target, &linked, &nested, &current] {
        assert!(
            fs::symlink_metadata(path).is_ok(),
            "kept {}",
            path.display()
        );
    }
    assert_eq!(fs::read(target).unwrap(), b"keep target");
}

#[tokio::test]
async fn managed_home_refuses_before_controller_handoff() {
    // The admission calls read this process's data directory. The child half
    // runs them against a temporary home; a suite run must not touch the real one.
    if std::env::var_os("MANAGED_HOME_ADMISSION_FIXTURE").is_some() {
        managed_home_admission().await;
        return;
    }
    for (source, host, expected) in [
        ("missing", "0", "trusted source"),
        ("present", "0", "system service"),
        ("present", "1", "system service"),
    ] {
        let home = tempfile::tempdir().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "update_controller::tests::managed_home_refuses_before_controller_handoff",
                "--nocapture",
            ])
            .env("HOME", home.path())
            .env("XDG_DATA_HOME", home.path())
            .env(HOST_ENV, host)
            .env("MANAGED_HOME_ADMISSION_FIXTURE", "1")
            .env("MANAGED_SOURCE_FIXTURE", source)
            .env("MANAGED_EXPECTED_REFUSAL", expected)
            .output()
            .unwrap();
        let reported = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            output.status.success() && reported.contains("1 passed"),
            "{source}/{host}: {reported}"
        );
    }
}

async fn managed_home_admission() {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    let data = crate::sources::default_data_dir();
    assert!(data.starts_with(&home));
    let mark = data.join("managed-install");
    fs::create_dir_all(&mark).unwrap();
    let key = elastos_identity::load_or_create_device_key(&data).unwrap();
    let key_path = data.join("identity/device.key");
    let bytes = fs::read(&key_path).unwrap();
    let (_, did) = elastos_identity::derive_did(&key);
    if std::env::var("MANAGED_SOURCE_FIXTURE").unwrap() == "present" {
        let config = source_config(&data.join("installed-runtime"));
        crate::sources::save_trusted_sources(&data, &config).unwrap();
    }
    let expected = std::env::var("MANAGED_EXPECTED_REFUSAL").unwrap();
    let recovery = resume_restart_recovery();
    let launch = enter_browser_home(true).await;
    assert_eq!(fs::read(&key_path).unwrap(), bytes);
    let current = elastos_identity::load_or_create_device_key(&data).unwrap();
    assert_eq!(elastos_identity::derive_did(&current).1, did);
    assert!(!data.join(DIRECTORY).exists());
    for result in [recovery, launch] {
        let error = result.expect_err("managed start must stop before controller handoff");
        assert!(error.to_string().contains(&expected), "{error:#}");
        assert!(
            error.to_string().contains("Ask your administrator"),
            "{error:#}"
        );
        // Each refusal names the folder and the command that opens Home again.
        let text = error.to_string();
        let (_, command) = text.split_once(", run: ").expect("the way back");
        let (remove_mark, rest) = command.split_once(" && ").expect("the way back");
        assert_eq!(rest, "elastos setup && elastos home --browser");
        fs::create_dir_all(&mark).unwrap();
        let removed = std::process::Command::new("/bin/sh")
            .args(["-c", remove_mark])
            .status()
            .unwrap();
        assert!(removed.success() && !mark.exists(), "{remove_mark}");
        resume_restart_recovery().unwrap();
        enter_browser_home(true).await.unwrap();
        assert_eq!(fs::read(&key_path).unwrap(), bytes);
    }
}

fn repair_source() -> crate::sources::TrustedSource {
    serde_json::from_value(json!({"name": "fixture"})).unwrap()
}

// Linux keeps the parent-death signal on the thread that crossed exec.
// The test harness runs the test on a new thread whose setting starts at zero.
#[cfg(target_os = "linux")]
fn parent_death_signal_at_startup() -> libc::c_int {
    use std::sync::atomic::{AtomicI32, Ordering};

    static SIGNAL: AtomicI32 = AtomicI32::new(-1);

    // SAFETY: This test-only ELF initializer has the C startup ABI. It only
    // reads the kernel setting and stores it without using the Rust runtime.
    #[used]
    #[unsafe(link_section = ".init_array")]
    static CAPTURE: extern "C" fn() = capture;

    extern "C" fn capture() {
        let mut signal: libc::c_int = 0;
        if unsafe { libc::prctl(libc::PR_GET_PDEATHSIG, &mut signal) } == 0 {
            SIGNAL.store(signal, Ordering::Relaxed);
        }
    }

    SIGNAL.load(Ordering::Relaxed)
}

#[tokio::test]
async fn signed_archive_repair_restart_keeps_the_controller_watch() {
    use elastos_common::process_lifetime::ParentLifetime;
    use tokio::signal::unix::{signal, SignalKind};

    const READY: &str = "ELASTOS_TEST_RESTART_WATCH_READY";
    let executable = std::env::current_exe().unwrap();
    if let Some(ready) = std::env::var_os(READY) {
        let mut terminate = signal(SignalKind::terminate()).unwrap();
        if std::env::var_os(HOME_ARCHIVE_REPAIR_RESTARTED).is_none() {
            watch_parent().unwrap();
            let digest = crate::running_executable::RunningExecutable::current()
                .unwrap()
                .sha256;
            restart_home_host_after_archive_repair(&executable, &format!("sha256:{digest}"))
                .unwrap();
            panic!("restart returned without replacing the image");
        }
        #[cfg(target_os = "linux")]
        assert_eq!(parent_death_signal_at_startup(), libc::SIGTERM);
        watch_parent().unwrap();
        fs::write(ready, b"watching").unwrap();
        tokio::time::timeout(Duration::from_secs(5), terminate.recv())
            .await
            .expect("restarted Home missed controller exit")
            .unwrap();
        return;
    }

    let root = tempfile::tempdir().unwrap();
    let ready = root.path().join("watch-ready");
    let lifetime = ParentLifetime::new().unwrap();
    let mut command = tokio::process::Command::new(executable);
    command
        .args([
            "--exact",
            "update_controller::tests::signed_archive_repair_restart_keeps_the_controller_watch",
            "--nocapture",
        ])
        .env(READY, &ready)
        .env_remove(HOME_ARCHIVE_REPAIR_RESTARTED)
        .kill_on_drop(true);
    lifetime.configure(command.as_std_mut()).unwrap();
    let mut child = command.spawn().unwrap();
    wait_for_fixture("Home did not restart", || {
        assert!(
            child.try_wait().unwrap().is_none(),
            "Home exited before restart"
        );
        ready.exists()
    })
    .await;
    drop(lifetime);
    assert!(child.wait().await.unwrap().success());
}

#[tokio::test]
async fn signed_archive_repair_queued_before_arming_signals_home() {
    use tokio::signal::unix::{signal, SignalKind};

    // Isolate the process-wide restart slot and SIGTERM from the test runner.
    const CHILD: &str = "ELASTOS_TEST_EARLY_REPAIR";
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "update_controller::tests::signed_archive_repair_queued_before_arming_signals_home",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env_remove(HOME_ARCHIVE_REPAIR_RESTARTED)
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let fixture = crate::installed_release::tests::Fixture::new();
    let sources = load_trusted_sources(&fixture.data).unwrap();
    let source = sources.default_source().unwrap();
    let mut terminate = signal(SignalKind::terminate()).unwrap();
    request_home_restart_after_archive_repair(
        &fixture.data,
        Path::new(&source.install_path),
        source,
    )
    .unwrap();
    let shutdown = crate::api::gateway::shutdown_signal().unwrap();
    tokio::time::timeout(Duration::from_secs(2), shutdown)
        .await
        .expect("arming missed the queued repair restart");
    assert!(
        tokio::time::timeout(Duration::from_millis(100), terminate.recv())
            .await
            .is_err(),
        "queued repair drain sent SIGTERM to this process"
    );
}

#[tokio::test]
async fn a_cutover_with_every_archive_already_in_place_does_not_restart() {
    check_cutover_restart(Cutover::Intact).await;
}

#[tokio::test]
async fn a_cutover_that_repairs_one_archive_restarts_once_through_the_armed_sigterm_drain() {
    check_cutover_restart(Cutover::Repair).await;
}

#[tokio::test]
async fn a_cutover_remembers_a_boot_refusal_through_a_symlinked_ancestor() {
    check_cutover_restart(Cutover::RestoredByUpdater).await;
}

#[tokio::test]
async fn a_cutover_stops_on_sigterm_during_repair() {
    check_cutover_restart(Cutover::Stop(libc::SIGTERM)).await;
}

#[tokio::test]
async fn a_cutover_stops_on_sigint_during_repair() {
    check_cutover_restart(Cutover::Stop(libc::SIGINT)).await;
}

#[derive(Clone, Copy)]
enum Cutover {
    Intact,
    Repair,
    RestoredByUpdater,
    Stop(i32),
}

async fn check_cutover_restart(case: Cutover) {
    use crate::installed_release::tests::{install_signed_localhost_provider, Fixture};
    use crate::setup::release_closure_tests::transport::FILES;
    use tokio::time::timeout;

    // Isolate the installation lock, SIGTERM and exec from the test runner.
    const CHILD: &str = "ELASTOS_TEST_CUTOVER_RESTART";
    let expect_restart = matches!(case, Cutover::Repair | Cutover::RestoredByUpdater);
    let Some(data) = std::env::var_os(CHILD).map(PathBuf::from) else {
        let root = elastos_common::ProgramDir::new().unwrap();
        let runtime = root.path().join("runtime");
        copy_of_this_program(&runtime);
        let mut fixture = Fixture::bound_to(&runtime);
        install_signed_localhost_provider(&mut fixture);
        let mut child = std::process::Command::new(&runtime)
            .args([
                "--exact",
                std::thread::current().name().unwrap(),
                "--nocapture",
            ])
            .env(CHILD, &fixture.data)
            .env_remove(HOME_ARCHIVE_REPAIR_RESTARTED)
            .spawn()
            .unwrap();
        assert!(child.wait().unwrap().success());
        let boots = fs::read_to_string(fixture.data.join("boots")).unwrap();
        assert_eq!(
            boots,
            format!("{}\n", child.id()).repeat(if expect_restart { 2 } else { 1 })
        );
        return;
    };

    let mut boots = OpenOptions::new()
        .create(true)
        .append(true)
        .open(data.join("boots"))
        .unwrap();
    writeln!(boots, "{}", std::process::id()).unwrap();
    let provider = data.join("bin/localhost-provider");
    if std::env::var(HOME_ARCHIVE_REPAIR_RESTARTED).as_deref() == Ok("1") {
        assert!(
            expect_restart,
            "Home replaced its image after an external stop"
        );
        assert!(crate::binaries::AdmittedProvider::admit_path(
            &data,
            "localhost-provider",
            &provider
        )
        .unwrap()
        .is_some());
        return;
    }

    let sources = load_trusted_sources(&data).unwrap();
    let source = sources.default_source().unwrap();
    let binary = Path::new(&source.install_path);
    let cached = fs::read_dir(data.join("capsules/.archives"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let archive = fs::read(&cached).unwrap();
    let bytes = fs::read(provider).unwrap();
    if !matches!(case, Cutover::Intact) {
        fs::remove_file(&cached).unwrap();
    }
    if matches!(case, Cutover::RestoredByUpdater) {
        let root = tempfile::tempdir().unwrap();
        let link = root.path().join("home");
        symlink(data.parent().unwrap(), &link).unwrap();
        let alias = link.join(data.file_name().unwrap());
        assert_eq!(fs::canonicalize(&alias).unwrap(), data);
        home_restart().boot = Some(CutoverBoot {
            data: data.clone(),
            binary: None,
            cutover: Arc::default(),
            native_refused: false,
        });
        let Err(error) = crate::binaries::AdmittedProvider::admit_path(
            &alias,
            "localhost-provider",
            &alias.join("bin/localhost-provider"),
        ) else {
            panic!("admitted the provider without its archive");
        };
        assert!(format!("{error:#}").contains("repair"), "{error:#}");
    }
    let files = std::collections::HashMap::from([
        (raw_cid(&archive), archive.clone()),
        (raw_cid(&bytes), bytes),
    ]);
    let journal = binary
        .parent()
        .unwrap()
        .join(".elastos.update-journal.json");
    fs::write(&journal, b"{}").unwrap();
    let repair = || {
        let deadline = tokio::time::Instant::now() + signed_archive_repair_budget();
        repair_signed_archives_until(&data, binary, source, deadline)
    };
    let shutdown = crate::api::gateway::shutdown_signal().unwrap();
    tokio::pin!(shutdown);
    let first = FILES.scope(files, repair());
    tokio::pin!(first);
    assert!(timeout(SIGNED_ARCHIVE_REPAIR_POLL, &mut first)
        .await
        .is_err());
    if matches!(case, Cutover::RestoredByUpdater) {
        fs::write(&cached, &archive).unwrap();
    }
    fs::remove_file(journal).unwrap();
    if let Cutover::Stop(signal) = case {
        // Hold the writer until the gateway enters drain. The pending repair
        // then finishes before the gateway returns to the Home entry point.
        let writer =
            crate::install_transaction::InstallationGuard::acquire(binary.parent().unwrap())
                .unwrap();
        assert!(timeout(SIGNED_ARCHIVE_REPAIR_POLL * 2, &mut first)
            .await
            .is_err());
        assert_eq!(unsafe { libc::kill(libc::getpid(), signal) }, 0);
        timeout(Duration::from_secs(2), &mut shutdown)
            .await
            .expect("gateway missed the external stop");
        drop(writer);
    }
    timeout(Duration::from_secs(60), first)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(fs::read(cached).unwrap(), archive);
    let take_plan = || home_restart().restart.take();
    if matches!(case, Cutover::Stop(_)) {
        restart_home_after_signed_archive_repair().unwrap();
        return;
    }
    if expect_restart {
        timeout(Duration::from_secs(2), &mut shutdown)
            .await
            .expect("repair did not signal the armed gateway");
        let plan = take_plan().unwrap();
        assert_eq!(plan.binary, binary);
        // A repeat check before exec must not queue a second restart.
        repair().await.unwrap();
        assert!(
            take_plan().is_none(),
            "an intact installation queued another Home restart"
        );
        restart_home_host_after_archive_repair(&plan.binary, &plan.checksum).unwrap();
        panic!("restart returned without replacing the image");
    }
    assert!(
        take_plan().is_none(),
        "an intact installation queued another Home restart"
    );
    assert!(timeout(Duration::from_millis(100), shutdown).await.is_err());
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Unsettled {
    NothingToRepair,
    SecondStart,
    RepairFails,
    RepairHangs,
}

#[tokio::test]
async fn an_update_without_a_second_start_settles() {
    check_update_settles(Unsettled::NothingToRepair).await;
}

#[tokio::test]
async fn an_update_stays_unsettled_until_its_second_start() {
    check_update_settles(Unsettled::SecondStart).await;
}

#[tokio::test]
async fn an_update_whose_repair_fails_settles() {
    check_update_settles(Unsettled::RepairFails).await;
}

#[tokio::test]
async fn an_update_whose_repair_hangs_settles_at_the_limit_for_this_run() {
    check_update_settles(Unsettled::RepairHangs).await;
}

/// System's window reads this state through its summary. It must hold without
/// a break from the first start to the second one, and end when none follows.
async fn check_update_settles(case: Unsettled) {
    use crate::installed_release::tests::{install_signed_localhost_provider, Fixture};
    use crate::setup::release_closure_tests::transport::set_process_fixture_files;

    // Isolate the process-wide restart slot from the test runner.
    const CHILD: &str = "ELASTOS_TEST_UPDATE_SETTLES";
    let Some(data) = std::env::var_os(CHILD).map(PathBuf::from) else {
        let root = elastos_common::ProgramDir::new().unwrap();
        let runtime = root.path().join("runtime");
        copy_of_this_program(&runtime);
        let mut fixture = Fixture::bound_to(&runtime);
        install_signed_localhost_provider(&mut fixture);
        let status = std::process::Command::new(&runtime)
            .args([
                "--exact",
                std::thread::current().name().unwrap(),
                "--nocapture",
            ])
            .env(CHILD, &fixture.data)
            .env_remove(HOME_ARCHIVE_REPAIR_RESTARTED)
            .status()
            .unwrap();
        assert!(status.success());
        return;
    };

    let sources = load_trusted_sources(&data).unwrap();
    let source = sources.default_source().unwrap().clone();
    let binary = PathBuf::from(&source.install_path);
    let cached = fs::read_dir(data.join("capsules/.archives"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let archive = fs::read(&cached).unwrap();
    let provider = fs::read(data.join("bin/localhost-provider")).unwrap();
    let mut files = std::collections::HashMap::new();
    if matches!(case, Unsettled::SecondStart | Unsettled::RepairHangs) {
        files.insert(raw_cid(&archive), archive);
        files.insert(raw_cid(&provider), provider);
    }
    set_process_fixture_files(files);
    if case != Unsettled::NothingToRepair {
        fs::remove_file(&cached).unwrap();
    }
    let journal = binary
        .parent()
        .unwrap()
        .join(".elastos.update-journal.json");
    fs::write(&journal, b"{}").unwrap();
    let shutdown = crate::api::gateway::shutdown_signal().unwrap();
    tokio::pin!(shutdown);

    assert!(!home_update_unsettled(&data));
    schedule_signed_archive_repair_after_cutover(data.clone(), binary, source);
    assert!(home_update_unsettled(&data));
    let other = tempfile::tempdir().unwrap();
    assert!(!home_update_unsettled(other.path()));
    let reader = signed_archive_cutover_gate(&data)
        .unwrap()
        .read_owned()
        .await;
    fs::remove_file(journal).unwrap();
    if case == Unsettled::RepairHangs {
        let gate = signed_archive_cutover_gate(&data).unwrap();
        wait_for_fixture("repair did not reach the gate", || gate.try_read().is_err()).await;
        tokio::time::pause();
        // One second before the limit, however long this computer took so far.
        let until = home_restart().unsettled.as_ref().unwrap().1;
        let left = until - Duration::from_secs(1) - tokio::time::Instant::now();
        tokio::time::advance(left).await;
        assert!(home_update_unsettled(&data));
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(signed_archive_repair_pending(&data));
        assert!(!home_update_unsettled(&data));
        assert_eq!(home_start_needed(&data), None);
        tokio::time::resume();
        // System may reload from here on, so the late repair ends without a
        // second start. The next start of Home finds the archive in place.
        drop(reader);
        wait_for_fixture("the late repair did not end", || {
            !signed_archive_repair_pending(&data)
        })
        .await;
        assert!(
            tokio::time::timeout(Duration::from_secs(1), &mut shutdown)
                .await
                .is_err(),
            "Home started again after System was told that the update is over"
        );
        assert!(cached.is_file());
        assert_eq!(home_start_needed(&data), Some(HOME_REPAIRED_LATE));
        assert!(home_restart().restart.is_none());
        assert!(!home_update_unsettled(&data));
        return;
    }
    tokio::time::sleep(SIGNED_ARCHIVE_REPAIR_POLL * 4).await;
    assert!(home_update_unsettled(&data));
    drop(reader);

    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    if case == Unsettled::SecondStart {
        while futures_lite::future::poll_once(&mut shutdown)
            .await
            .is_none()
        {
            assert!(
                home_update_unsettled(&data),
                "the update settled before the second start"
            );
            assert!(tokio::time::Instant::now() < deadline, "no second start");
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        tokio::time::sleep(SIGNED_ARCHIVE_REPAIR_POLL * 4).await;
        assert!(!signed_archive_repair_pending(&data));
        assert!(home_restart().restart.is_some());
        assert!(
            home_update_unsettled(&data),
            "the update settled while Home drained for the second start"
        );
        tokio::time::pause();
        tokio::time::advance(signed_archive_repair_budget()).await;
        assert!(
            home_update_unsettled(&data),
            "the limit ended the hold while a second start was planned"
        );
        return;
    }
    while home_update_unsettled(&data) {
        assert!(
            tokio::time::Instant::now() < deadline,
            "no second start follows, but the update never settled"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!signed_archive_repair_pending(&data));
    assert!(home_restart().restart.is_none());
}

/// An open System window asks 150 times, 2 s apart, and then gives up. So does
/// the published 2.0.2, which no later release can change. Its longest update
/// must end within that wait.
#[test]
fn the_longest_update_fits_into_the_wait_of_an_open_system_window() {
    const PUBLISHED_POLLS: u64 = 150;
    let system = include_str!("../../../../../capsules/home/browser/settings/system.js");
    let polls = system
        .split_once("const RUNTIME_UPDATE_RESTART_POLLS = ")
        .and_then(|(_, rest)| rest.split_once(';'))
        .map(|(polls, _)| polls.parse::<u64>().unwrap())
        .unwrap();
    let wait = Duration::from_secs(2 * polls.min(PUBLISHED_POLLS));
    // The old Home stops and its files are replaced: 11 s measured, at most
    // 14 s of it for the stop.
    let before_first_start = Duration::from_secs(30);
    // Home drains for 2 s and ends its helpers. A stop from outside gets 15 s
    // for the same work.
    let stop = Duration::from_secs(15);
    let longest = before_first_start + signed_archive_repair_budget() + stop + READY_TIMEOUT;
    assert!(longest <= wait, "{longest:?} is longer than {wait:?}");
}

#[test]
fn signed_archive_repair_budget_covers_home_ready_and_the_lock_wait() {
    assert_eq!(READY_TIMEOUT, std::time::Duration::from_secs(120));
    assert_eq!(
        signed_archive_repair_budget(),
        std::time::Duration::from_secs(130)
    );
}

#[test]
fn signed_archive_repair_waits_only_for_typed_causes() {
    use crate::install_transaction::InstallationLockBusy;
    use crate::installed_release::PendingRecoveryOwner;

    assert!(signed_archive_repair_should_wait(&anyhow::Error::from(
        InstallationLockBusy
    )));
    assert!(signed_archive_repair_should_wait(&anyhow::Error::from(
        SignedArchiveJournalPending
    )));
    assert!(signed_archive_repair_should_wait(
        &anyhow::Error::from(PendingRecoveryOwner).context("wrapped")
    ));
    assert!(!signed_archive_repair_should_wait(&anyhow::anyhow!(
        "another writer owns the installation lock"
    )));
    assert!(!signed_archive_repair_should_wait(&anyhow::anyhow!(
        "signed archive repair waits until the update journal is clear"
    )));
    assert!(!signed_archive_repair_should_wait(&anyhow::Error::from(
        std::io::Error::new(std::io::ErrorKind::WouldBlock, "busy")
    )));
}

#[test]
fn installation_lock_busy_is_not_an_io_error() {
    use crate::install_transaction::{InstallationGuard, InstallationLockBusy};

    let dir = tempfile::tempdir().unwrap();
    let path = fs::canonicalize(dir.path()).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    let held = InstallationGuard::acquire(&path).unwrap();
    let error = match InstallationGuard::acquire(&path) {
        Ok(_second) => panic!("second installation writer acquired the lock"),
        Err(error) => error,
    };
    assert!(error.is::<InstallationLockBusy>(), "{error:#}");
    assert!(error.downcast_ref::<std::io::Error>().is_none());
    assert!(error
        .to_string()
        .contains("another writer owns the installation lock"));
    drop(held);
}

struct RestoreMode(PathBuf);

impl Drop for RestoreMode {
    fn drop(&mut self) {
        let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o700));
    }
}

#[tokio::test]
async fn signed_archive_repair_stops_while_the_journal_file_stays() {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    let binary = root.join("elastos");
    fs::write(root.join(".elastos.update-journal.json"), b"{}\n").unwrap();
    let started = std::time::Instant::now();
    let error = repair_signed_archives_until(
        &root,
        &binary,
        &repair_source(),
        tokio::time::Instant::now() + std::time::Duration::from_millis(150),
    )
    .await
    .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("signed archive repair stopped waiting for the update journal"),
        "{error:#}"
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
}

#[tokio::test]
async fn signed_archive_repair_stops_when_journal_metadata_stays_denied() {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(root.join(".elastos.update-journal.json"), b"{}\n").unwrap();
    let restore = RestoreMode(root.clone());
    fs::set_permissions(&root, fs::Permissions::from_mode(0o000)).unwrap();
    let started = std::time::Instant::now();
    let error = repair_signed_archives_until(
        &root,
        &root.join("elastos"),
        &repair_source(),
        tokio::time::Instant::now() + std::time::Duration::from_millis(150),
    )
    .await
    .unwrap_err();
    drop(restore);
    assert!(
        error
            .to_string()
            .contains("signed archive repair stopped waiting for the update journal"),
        "{error:#}"
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
    assert!(
        crate::install_transaction::InstallTransaction::has_pending_recovery(&root.join("elastos"))
    );
}

fn isolated_elastos_data(root: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        root.join("Library/Application Support/elastos")
    } else {
        root.join("elastos")
    }
}

fn copy_tree_modes(from: &Path, to: &Path) {
    let from_meta = fs::symlink_metadata(from).unwrap();
    fs::create_dir_all(to).unwrap();
    let mut permissions = fs::metadata(to).unwrap().permissions();
    permissions.set_mode(from_meta.mode() & 0o777);
    fs::set_permissions(to, permissions).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let dest = to.join(entry.file_name());
        let meta = fs::symlink_metadata(entry.path()).unwrap();
        if meta.is_dir() {
            copy_tree_modes(&entry.path(), &dest);
        } else if meta.file_type().is_symlink() {
            symlink(fs::read_link(entry.path()).unwrap(), &dest).unwrap();
        } else {
            fs::copy(entry.path(), &dest).unwrap();
            let mut permissions = fs::metadata(&dest).unwrap().permissions();
            permissions.set_mode(meta.mode() & 0o777);
            fs::set_permissions(&dest, permissions).unwrap();
        }
    }
}

fn stream_sha256(path: &Path) -> (String, u64, [u8; 32]) {
    let mut file = File::open(path).unwrap();
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 1024 * 1024];
    let mut size = 0u64;
    loop {
        let count = std::io::Read::read(&mut file, &mut buffer).unwrap();
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
        size += count as u64;
    }
    let digest = hasher.finalize();
    let mut bytes = [0u8; 32];
    bytes.copy_from_slice(&digest);
    (hex::encode(digest), size, bytes)
}

fn raw_cid_from_sha256(digest: &[u8; 32]) -> String {
    let multihash = cid::multihash::Multihash::<64>::wrap(0x12, digest).unwrap();
    cid::Cid::new_v1(0x55, multihash).to_string()
}

fn sign_fixture_envelope(
    key: &ed25519_dalek::SigningKey,
    domain: &str,
    payload: &Value,
) -> Vec<u8> {
    let (signature, signer_did) =
        crate::crypto::domain_separated_sign(key, domain, &serde_json::to_vec(payload).unwrap());
    serde_json::to_vec(&json!({
        "payload": payload,
        "signature": signature,
        "signer_did": signer_did,
    }))
    .unwrap()
}

fn replace_keeping_mode(path: &Path, bytes: &[u8]) {
    let mode = fs::symlink_metadata(path).unwrap().mode() & 0o777;
    fs::write(path, bytes).unwrap();
    let mut permissions = fs::metadata(path).unwrap().permissions();
    permissions.set_mode(mode);
    fs::set_permissions(path, permissions).unwrap();
}

/// Point the closure fixture's signed runtime at `runtime` without changing its publisher key.
pub(crate) fn resign_installed_runtime(data: &Path, runtime: &Path) {
    use elastos_common::localhost::{
        installation_release_head_path, installation_release_manifest_path,
        publisher_release_head_path, publisher_release_manifest_path,
    };
    let key_bytes = fs::read(data.join("fixture-key.bin")).unwrap();
    let seed = <[u8; 32]>::try_from(key_bytes.as_slice()).unwrap();
    let key = ed25519_dalek::SigningKey::from_bytes(&seed);
    let (sha256, size, digest) = stream_sha256(runtime);
    let mut release: Value =
        serde_json::from_slice(&fs::read(installation_release_manifest_path(data)).unwrap())
            .unwrap();
    let platform = crate::update::detect_release_platform();
    let descriptor = release["payload"]["platforms"][platform]["binary"]
        .as_object_mut()
        .unwrap_or_else(|| panic!("release platform {platform} has no binary object"));
    descriptor.insert("sha256".into(), json!(sha256));
    descriptor.insert("cid".into(), json!(raw_cid_from_sha256(&digest)));
    descriptor.insert("size".into(), json!(size));
    let payload = release["payload"].clone();
    let release_bytes = sign_fixture_envelope(&key, "elastos.release.v1", &payload);
    let mut head: Value =
        serde_json::from_slice(&fs::read(installation_release_head_path(data)).unwrap()).unwrap();
    head["payload"]["latest_release_cid"] = json!(raw_cid(&release_bytes));
    head["payload"]["release_sha256"] = json!(hex::encode(Sha256::digest(&release_bytes)));
    let head_bytes = sign_fixture_envelope(&key, "elastos.release.head.v1", &head["payload"]);
    for path in [
        installation_release_manifest_path(data),
        publisher_release_manifest_path(data),
    ] {
        replace_keeping_mode(&path, &release_bytes);
    }
    for path in [
        installation_release_head_path(data),
        publisher_release_head_path(data),
    ] {
        replace_keeping_mode(&path, &head_bytes);
    }
    let mut sources: crate::sources::TrustedSourcesConfig =
        serde_json::from_slice(&fs::read(data.join("sources.json")).unwrap()).unwrap();
    let default_name = sources.default_source.clone();
    let source = sources
        .sources
        .iter_mut()
        .find(|source| source.name == default_name)
        .expect("default trusted source");
    source.install_path = runtime.to_str().expect("runtime path").to_owned();
    source.head_cid = raw_cid(&head_bytes);
    replace_keeping_mode(
        &data.join("sources.json"),
        &serde_json::to_vec(&sources).unwrap(),
    );
}

fn take_home_archive(data: &Path) -> (String, Vec<u8>) {
    let components: Value =
        serde_json::from_slice(&fs::read(data.join("components.json")).unwrap()).unwrap();
    let platforms = components["external"]["home"]["platforms"]
        .as_object()
        .expect("home platforms");
    let cid = platforms
        .values()
        .find_map(|info| info["cid"].as_str())
        .expect("home archive cid")
        .to_owned();
    let archives = data.join("capsules/.archives");
    let files: Vec<_> = fs::read_dir(&archives)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_file())
        .collect();
    assert_eq!(files.len(), 1, "home fixture keeps one signed archive");
    let bytes = fs::read(&files[0]).unwrap();
    fs::remove_dir_all(&archives).unwrap();
    (cid, bytes)
}

fn home_capsule_archive() -> Vec<u8> {
    crate::setup::tests::pack_manifest(
        &json!({
            "schema": "elastos.capsule/v1",
            "name": "home",
            "version": "0.1.0",
            "description": "Home admission fixture",
            "author": "elastos",
            "role": "app",
            "type": "data",
            "entrypoint": "index.html",
        }),
        &[("index.html", b"<!doctype html><p>Home</p>")],
    )
}

/// Restart archives already serialize the write. Admission must finish while
/// the simulated repair boot is still set, or a gate-only check is missing.
#[tokio::test]
async fn browser_admission_does_not_wait_on_repair_when_the_cutover_gate_is_held() {
    const CHILD: &str = "ELASTOS_TEST_CUTOVER_GATE_ADMISSION";
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                std::thread::current().name().unwrap(),
                "--nocapture",
            ])
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }

    let (home, _) = crate::setup::release_closure_tests::install_browser_admission_fixture(
        "home",
        home_capsule_archive(),
    );
    let data = fs::canonicalize(&home.data).unwrap();
    let (cid, bytes) = take_home_archive(&data);
    begin_signed_archive_repair_for_test(&data);
    let served = std::collections::HashMap::from([(cid, bytes)]);
    let archives = crate::setup::release_closure_tests::transport::FILES
        .scope(
            served,
            crate::release_closure::RestartArchives::prepare(&data),
        )
        .await
        .expect("restart archives cover the missing home archive");
    assert!(
        crate::release_closure::RestartArchives::cutover_gate(&data).is_some(),
        "prepare holds the cutover gate"
    );
    assert!(signed_archive_repair_pending(&data));
    let admitted = tokio::time::timeout(
        Duration::from_secs(2),
        crate::setup::admit_browser_capsule_folder(&data, "home"),
    )
    .await
    .expect("cutover gate lets admission finish while repair is still marked");
    admitted.expect("restart archives admit the home document");
    assert!(
        signed_archive_repair_pending(&data),
        "the repair boot stays set until repair ends"
    );
    end_signed_archive_repair_for_test(&data);
    drop(archives);
}

#[tokio::test]
async fn published_archives_keep_the_browser_gate_until_repair_finishes() {
    use crate::release_closure::{archive_path, restart_copy, RestartArchives};
    use crate::setup::release_closure_tests::{install_browser_admission_fixture, transport};

    let (home, row) = install_browser_admission_fixture("home", home_capsule_archive());
    let data = fs::canonicalize(&home.data).unwrap();
    let path = archive_path(&data, &row).unwrap();
    let (cid, bytes) = take_home_archive(&data);
    begin_signed_archive_repair_for_test(&data);
    let _archives = transport::FILES
        .scope(
            std::collections::HashMap::from([(cid, bytes)]),
            RestartArchives::prepare(&data),
        )
        .await
        .unwrap();
    let gate = RestartArchives::cutover_gate(&data).unwrap();
    let other = tempfile::tempdir().unwrap();
    assert!(signed_archive_cutover_gate(&other.path().canonicalize().unwrap()).is_none());
    assert!(restart_copy(&path).is_some());
    RestartArchives::publish_for_runtime(&data).await.unwrap();
    assert!(restart_copy(&path).is_none());
    assert!(path.is_file());

    // A fresh request can also reach admission when the 45 s repair wait
    // expires. Advance virtual time and check its guard through the read.
    tokio::time::pause();
    let asset = crate::setup::admit_browser_capsule_folder(&data, "home")
        .await
        .unwrap();
    tokio::time::resume();
    assert!(
        gate.try_write().is_err(),
        "admission dropped the boot gate after publication"
    );
    assert_eq!(
        asset
            .read_asset(data.join("capsules/home/index.html"))
            .await
            .unwrap(),
        b"<!doctype html><p>Home</p>"
    );

    // A reader that looked up the gate before publication can wake after
    // the last private copy disappears. Repair must queue on that same gate.
    let reader = gate.read().await;
    let source = installed_source(&data).unwrap();
    let repair =
        repair_signed_archives_after_cutover(&data, Path::new(&source.install_path), &source);
    tokio::pin!(repair);
    // It looks at the apps first, and pages still open meanwhile. The step that
    // ends the look also asks for the gate, so look at the gate after each step.
    let queued = std::future::poll_fn(|step| {
        assert!(
            std::future::Future::poll(repair.as_mut(), step).is_pending(),
            "repair bypassed the browser reader after publication"
        );
        if gate.try_read().is_err() {
            std::task::Poll::Ready(())
        } else {
            std::task::Poll::Pending
        }
    });
    tokio::time::timeout(Duration::from_secs(30), queued)
        .await
        .expect("repair did not queue on the original gate");
    assert!(
        futures_lite::future::poll_once(&mut repair).await.is_none(),
        "repair went on while the browser reader held the gate"
    );
    // It found nothing to repair, and no other writer may change that before
    // it has the gate.
    let runtime = Path::new(&source.install_path).parent().unwrap();
    let writer = || crate::install_transaction::InstallationGuard::acquire(runtime);
    assert!(
        signed_archive_repair_should_wait(&writer().err().expect("a writer got in")),
        "what repair found did not hold until it had the gate"
    );
    assert!(signed_archive_repair_pending(&data));
    drop(reader);
    tokio::time::timeout(Duration::from_secs(5), repair)
        .await
        .unwrap()
        .unwrap();
    assert!(!signed_archive_repair_pending(&data));
    assert!(signed_archive_cutover_gate(&data).is_none());
    assert!(RestartArchives::cutover_gate(&data).is_none());
    let admitted = crate::setup::admit_browser_capsule_folder(&data, "home")
        .await
        .unwrap();
    assert_eq!(
        admitted
            .read_asset(data.join("capsules/home/index.html"))
            .await
            .unwrap(),
        b"<!doctype html><p>Home</p>"
    );
}

/// A Home that an update started and that already answers, with the updater that
/// has yet to end the update, and the generation it recorded.
fn home_whose_update_has_not_ended() -> (
    crate::installed_release::tests::Fixture,
    InstallTransaction,
    String,
) {
    use crate::install_transaction::ReleaseFile;

    let (home, _) = crate::setup::release_closure_tests::install_browser_admission_fixture(
        "home",
        home_capsule_archive(),
    );
    let binary = PathBuf::from(&installed_source(&home.data).unwrap().install_path);
    let files = [
        (ReleaseFile::RuntimeBinary, binary.clone()),
        (ReleaseFile::Components, home.data.join("components.json")),
        (ReleaseFile::Sources, home.data.join("sources.json")),
        (
            ReleaseFile::ReleaseHead,
            installation_release_head_path(&home.data),
        ),
        (
            ReleaseFile::ReleaseManifest,
            installation_release_manifest_path(&home.data),
        ),
    ]
    .map(|(id, path)| (id, fs::read(path).unwrap()));
    let expected = digest(&files[0].1);
    let writer = InstallTransaction::acquire(&home.data, &binary).unwrap();
    writer
        .prepare(&files.each_ref().map(|(id, bytes)| (*id, bytes.as_slice())))
        .unwrap();
    writer
        .prepare_restart(RestartPlan {
            request_id: "c".repeat(32),
            controller_sha256: expected.clone(),
            launch_plan_sha256: digest(b"fixture launch"),
            support_sha256: digest(b"fixture support"),
            support_paths: Default::default(),
            previous_version: "3.0.0".into(),
            candidate_version: "3.0.1".into(),
            previous_binary_sha256: expected,
        })
        .unwrap();
    writer.commit_checked(|| Ok(())).unwrap();
    let generation = writer.claim_start(false).unwrap().generation;
    let pid = std::process::id();
    writer
        .record_started(&generation, pid, "fixture start".into())
        .unwrap();
    // Only an isolated child calls this, so no parallel test reads the variable.
    std::env::set_var("ELASTOS_UPDATE_GENERATION", &generation);
    (home, writer, generation)
}

async fn page_of(data: &Path, route: &str) -> (axum::http::StatusCode, Vec<u8>) {
    use tower::ServiceExt;

    let router = crate::api::gateway::gateway_router(crate::api::gateway::GatewayState {
        provider_registry: None,
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        carrier_endpoint: None,
        collaboration_discovery_service: None,
        browser_internet: Default::default(),
        walletconnect: Default::default(),
        identity_manager: Default::default(),
        cache_dir: data.join("cache"),
        data_dir: data.to_path_buf(),
    });
    let request = axum::http::Request::get(route)
        .header("host", "localhost")
        .body(axum::body::Body::empty())
        .unwrap();
    let page = router.oneshot(request).await.unwrap();
    let status = page.status();
    let body = axum::body::to_bytes(page.into_body(), 4096).await.unwrap();
    (status, body.to_vec())
}

/// Home answers before the updater has cleared its journal and backups. A page
/// that loads in that moment opens, and so does each file it asks for.
#[tokio::test]
async fn the_home_page_opens_while_the_update_that_started_home_ends() {
    const CHILD: &str = "ELASTOS_TEST_HOME_PAGE_AT_UPDATE_END";
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                std::thread::current().name().unwrap(),
                "--nocapture",
            ])
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }

    let pid = std::process::id();
    let opened = (
        axum::http::StatusCode::OK,
        b"<!doctype html><p>Home</p>".to_vec(),
    );
    for route in ["/home/", "/home/index.html"] {
        // The whole end of the update falls into the check.
        let (home, writer, generation) = home_whose_update_has_not_ended();
        let (ended, was_ended) = std::sync::mpsc::channel();
        crate::setup::during_next_browser_check(&home.data, move || {
            writer.record_undecided(&generation, pid).unwrap();
            writer.record_ready(&generation, pid).unwrap();
            writer.finish_restart().unwrap();
            ended.send(()).unwrap();
        });
        assert_eq!(page_of(&home.data, route).await, opened, "{route}");
        was_ended
            .try_recv()
            .expect("the update did not end inside the check");

        // The page asks between two of the updater's last steps. A Home that went
        // back to the version before has only one record to end with.
        for (went_back, ready) in [(false, false), (false, true), (true, true)] {
            let (home, writer, mut generation) = home_whose_update_has_not_ended();
            if went_back {
                writer.restore_for_restart().unwrap();
                generation = writer.claim_start(true).unwrap().generation;
                writer
                    .record_started(&generation, pid, "fixture start".into())
                    .unwrap();
                std::env::set_var("ELASTOS_UPDATE_GENERATION", &generation);
            } else {
                writer.record_undecided(&generation, pid).unwrap();
            }
            if ready {
                writer.record_ready(&generation, pid).unwrap();
            }
            let case = format!("{route}, went_back={went_back}, ready={ready}");
            let page = page_of(&home.data, route);
            tokio::pin!(page);
            let early = tokio::time::timeout(Duration::from_millis(300), &mut page).await;
            assert!(early.is_err(), "{case}: {early:?}");
            if !ready {
                writer.record_ready(&generation, pid).unwrap();
            }
            writer.finish_restart().unwrap();
            let page = tokio::time::timeout(Duration::from_secs(30), page).await;
            assert_eq!(page.unwrap(), opened, "{case}");
        }
    }

    // A record of another start is no update of this Home: refused, not awaited.
    let (home, writer, generation) = home_whose_update_has_not_ended();
    writer.record_undecided(&generation, pid).unwrap();
    std::env::set_var("ELASTOS_UPDATE_GENERATION", "d".repeat(32));
    let refused = tokio::time::timeout(Duration::from_secs(30), page_of(&home.data, "/home/"));
    let refused = refused
        .await
        .expect("Home waited for another Home's update");
    assert_eq!(refused, (axum::http::StatusCode::NOT_FOUND, Vec::new()));
}

/// After an update Home looks at every installed component. That takes seconds
/// on a slow machine, and nothing may need a repair. Home answers meanwhile, and
/// its page opens. This test has one thread for Home's answers and the look
/// stands still until both came, so a look on that thread or a page that waits
/// for it ends the look without them.
#[tokio::test]
async fn home_answers_and_opens_its_page_while_it_looks_at_its_apps_after_an_update() {
    const CHILD: &str = "ELASTOS_TEST_HOME_OPENS_DURING_REPAIR";
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                std::thread::current().name().unwrap(),
                "--nocapture",
            ])
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }

    let (home, _) = crate::setup::release_closure_tests::install_browser_admission_fixture(
        "home",
        home_capsule_archive(),
    );
    let data = fs::canonicalize(&home.data).unwrap();
    let source = installed_source(&data).unwrap();
    let binary = PathBuf::from(&source.install_path);
    let journal = InstallTransaction::pending_recovery_path(&binary).unwrap();
    fs::write(&journal, b"{}").unwrap();

    let (looks, looking) = tokio::sync::oneshot::channel();
    let (answers, answered) = std::sync::mpsc::channel();
    let (ends, ended) = tokio::sync::oneshot::channel();
    crate::setup::during_next_installed_support_check(&data, move || {
        looks.send(()).unwrap();
        // The answers that Home gave while this thread stood still.
        let wait = Duration::from_secs(20);
        let answers: Vec<&str> = (0..2)
            .map_while(|_| answered.recv_timeout(wait).ok())
            .collect();
        ends.send(answers).unwrap();
    });
    schedule_signed_archive_repair_after_cutover(data.clone(), binary, source);
    fs::remove_file(journal).unwrap();
    looking.await.unwrap();
    assert!(signed_archive_repair_pending(&data));
    // Neither is answered in time if the look has this thread or the page waits.
    let health = page_of(&data, "/healthz").await.0;
    let _ = answers.send("health");
    let page = page_of(&data, "/home/").await;
    let _ = answers.send("the page");
    assert_eq!(ended.await.unwrap(), ["health", "the page"]);
    assert_eq!(health, axum::http::StatusCode::OK);
    assert_eq!(
        page,
        (
            axum::http::StatusCode::OK,
            b"<!doctype html><p>Home</p>".to_vec()
        )
    );
    // Home notes the end of the update when the repair's own thread is done.
    wait_for_fixture("the update did not settle", || {
        !home_update_unsettled(&data)
    })
    .await;
    assert!(!signed_archive_repair_pending(&data));
}

/// The look before a repair finds each thing that a repair would change.
#[tokio::test]
async fn a_look_finds_what_a_repair_would_change() {
    let (home, _) = crate::setup::release_closure_tests::install_browser_admission_fixture(
        "home",
        home_capsule_archive(),
    );
    let data = fs::canonicalize(&home.data).unwrap();
    let source = installed_source(&data).unwrap();
    let binary = PathBuf::from(&source.install_path);
    let whole = || async {
        let writer = installed_support_is_whole(&data, &binary, &source).await?;
        anyhow::Ok(writer.is_some())
    };
    assert!(whole().await.unwrap());

    // An interrupted replacement left its folder beside the app.
    let leftover = data.join("capsules/.home.elastos-replace");
    fs::create_dir(&leftover).unwrap();
    assert!(!whole().await.unwrap());
    fs::remove_dir(&leftover).unwrap();
    assert!(whole().await.unwrap());

    // The writer that changes these files now decides, not the look.
    let writer = crate::install_transaction::InstallationGuard::acquire(binary.parent().unwrap());
    let busy = whole().await.unwrap_err();
    assert!(signed_archive_repair_should_wait(&busy), "{busy:#}");
    drop(writer);

    // The updater of an earlier release keeps no archive of the app.
    take_home_archive(&data);
    assert!(!whole().await.unwrap());
}

/// The folder name of the app in [`home_with_an_app_that_an_earlier_updater_placed`].
pub(crate) const PLACED_APP: &str = "people";

pub(crate) fn home_with_an_app_that_an_earlier_updater_placed(
) -> crate::installed_release::tests::Fixture {
    let app = include_str!("../../../../../capsules/_next/people/capsule.json");
    let app: Value = serde_json::from_str(app).unwrap();
    let program = crate::runtime::tests::quiet_component();
    let entrypoint = app["entrypoint"].as_str().unwrap();
    let archive = crate::setup::tests::pack_manifest(&app, &[(entrypoint, &program)]);
    crate::setup::release_closure_tests::install_browser_admission_fixture(PLACED_APP, archive).0
}

/// Release 2.0.2 places the apps of the next release and does not note them in
/// this Home's list, which a start of an app reads. After the update the archives
/// can be saved before Home looks. It then finds every file whole, and still has
/// to note the app, or the app never opens.
#[tokio::test]
async fn an_app_that_an_earlier_updater_placed_is_noted_after_the_update() {
    let home = home_with_an_app_that_an_earlier_updater_placed();
    let data = fs::canonicalize(&home.data).unwrap();
    let source = installed_source(&data).unwrap();
    let binary = PathBuf::from(&source.install_path);
    let folder = data.join("capsules").join(PLACED_APP);
    let noted = || crate::setup::recorded_install_cid(&data, &folder);
    let signed = crate::stage_cmd::bundle_cid(&folder).unwrap();
    assert_eq!(noted(), None);

    // As in a Home that an update started: the look decides whether to repair.
    begin_signed_archive_repair_for_test(&data);
    let restart = repair_signed_archives_after_cutover(&data, &binary, &source).await;
    assert!(!restart.unwrap(), "a note needs no second start of Home");
    assert_eq!(noted(), Some(signed.clone()));
    let whole = installed_support_is_whole(&data, &binary, &source).await;
    assert!(whole.unwrap().is_some(), "the next start has nothing to do");

    // An Undo and another update can leave the note of another release.
    let list = data.join("capsules/install-cids.json");
    let other = fs::read_to_string(&list).unwrap().replace(&signed, "other");
    fs::write(&list, other).unwrap();
    assert_eq!(noted().as_deref(), Some("other"));
    let whole = installed_support_is_whole(&data, &binary, &source).await;
    assert!(whole.unwrap().is_none(), "the look missed the other note");
    let restart = repair_signed_archives_after_cutover(&data, &binary, &source).await;
    assert!(!restart.unwrap());
    assert_eq!(noted(), Some(signed));
}

/// Home cannot write its list of installed apps. The repair says so and is not
/// finished: Home starts a second time and tries again. It opens nevertheless,
/// and an update or an Undo goes on. A start that can write lists the app.
#[tokio::test]
async fn a_repair_that_cannot_list_an_app_says_so_and_home_opens() {
    const CHILD: &str = "ELASTOS_TEST_APP_NOT_LISTED";
    if std::env::var_os(CHILD).is_none() {
        let root = elastos_common::ProgramDir::new().unwrap();
        let root = fs::canonicalize(root.path()).unwrap();
        let runtime = root.join("runtime");
        copy_of_this_program(&runtime);
        let home = home_with_an_app_that_an_earlier_updater_placed();
        resign_installed_runtime(&home.data, &runtime);
        let data = isolated_elastos_data(&root);
        copy_tree_modes(&home.data, &data);
        fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();
        let status = std::process::Command::new(&runtime)
            .args([
                "--exact",
                std::thread::current().name().unwrap(),
                "--nocapture",
            ])
            .env("HOME", &root)
            .env("XDG_DATA_HOME", &root)
            .env(HOST_ENV, "1")
            .env(CHILD, "1")
            .env_remove(HOME_ARCHIVE_REPAIR_RESTARTED)
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }

    let data = fs::canonicalize(crate::sources::default_data_dir()).unwrap();
    let source = installed_source(&data).unwrap();
    let binary = PathBuf::from(&source.install_path);
    let folder = data.join("capsules").join(PLACED_APP);
    let noted = || crate::setup::recorded_install_cid(&data, &folder);
    // A folder where Home wants to lock its list.
    let blocked = data.join("capsules/.install-cids.lock");
    fs::create_dir(&blocked).unwrap();

    begin_signed_archive_repair_for_test(&data);
    let until = tokio::time::Instant::now() + signed_archive_repair_budget();
    let error = repair_signed_archives_until(&data, &binary, &source, until)
        .await
        .expect_err("a repair that listed nothing counts as finished");
    assert!(error.is::<crate::setup::AppsNotListed>(), "{error:#}");
    assert!(error.to_string().contains(PLACED_APP), "{error:#}");
    assert_eq!(noted(), None);
    let second_start = home_restart().restart.take();
    assert!(second_start.is_some(), "Home does not try again");
    let update = crate::update::allow_pre_records_update(error);
    assert!(!update.expect("the update or Undo stopped"));

    enter_browser_home(true)
        .await
        .expect("Home stayed closed because of one app");
    assert_eq!(noted(), None);

    fs::remove_dir(&blocked).unwrap();
    enter_browser_home(true).await.unwrap();
    assert_eq!(noted(), crate::stage_cmd::bundle_cid(&folder).ok());
}

/// Home stops at once while the repair after an update waits. Here a page that
/// is still open keeps it waiting for good.
#[test]
fn home_stops_while_the_repair_after_an_update_waits() {
    const CHILD: &str = "ELASTOS_TEST_HOME_STOPS_DURING_REPAIR";
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                std::thread::current().name().unwrap(),
                "--nocapture",
            ])
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }

    let (home, _) = crate::setup::release_closure_tests::install_browser_admission_fixture(
        "home",
        home_capsule_archive(),
    );
    let data = fs::canonicalize(&home.data).unwrap();
    take_home_archive(&data);
    let source = installed_source(&data).unwrap();
    let binary = PathBuf::from(&source.install_path);
    let journal = InstallTransaction::pending_recovery_path(&binary).unwrap();
    fs::write(&journal, b"{}").unwrap();

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let page = runtime.block_on(async {
        schedule_signed_archive_repair_after_cutover(data.clone(), binary, source);
        let gate = signed_archive_cutover_gate(&data).unwrap();
        let page = Arc::clone(&gate).read_owned().await;
        fs::remove_file(journal).unwrap();
        wait_for_fixture("repair did not reach the gate", || gate.try_read().is_err()).await;
        page
    });
    let (stops, stopped) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        drop(runtime);
        stops.send(()).unwrap();
    });
    stopped
        .recv_timeout(Duration::from_secs(30))
        .expect("Home waited for the repair before it stopped");
    drop(page);
}

/// The wait for the end of the update and the wait for the installation lock
/// share one limit, the one that System's window is told.
#[tokio::test]
async fn a_repair_beside_home_ends_at_its_one_limit() {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    let _writer = crate::install_transaction::InstallationGuard::acquire(&root).unwrap();
    let limit = tokio::time::Instant::now() + SIGNED_ARCHIVE_REPAIR_POLL * 4;
    let binary = root.join("elastos");
    let error = repair_signed_archives_beside_home(root, binary, repair_source(), limit)
        .await
        .unwrap_err();
    assert_eq!(error.to_string(), SIGNED_ARCHIVE_REPAIR_STOPPED);
}

/// Every name in a Home, with all that a page's check compares about it.
fn names_and_stamps(folder: &Path, all: &mut std::collections::BTreeMap<PathBuf, [i64; 9]>) {
    let state = fs::symlink_metadata(folder).unwrap();
    all.insert(
        folder.to_path_buf(),
        [
            state.dev() as i64,
            state.ino() as i64,
            state.nlink() as i64,
            state.len() as i64,
            i64::from(state.mode()),
            state.mtime(),
            state.mtime_nsec(),
            state.ctime(),
            state.ctime_nsec(),
        ],
    );
    if state.is_dir() {
        for entry in fs::read_dir(folder).unwrap() {
            names_and_stamps(&entry.unwrap().path(), all);
        }
    }
}

/// Pages open while Home looks at its apps after an update. A page is refused
/// when a file of its app changes between its check and its answer, also when
/// only the file's link count or times change. So the look only reads.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_page_opens_during_two_hundred_looks_at_the_apps() {
    let (home, _) = crate::setup::release_closure_tests::install_browser_admission_fixture(
        "home",
        home_capsule_archive(),
    );
    let data = fs::canonicalize(&home.data).unwrap();
    let source = installed_source(&data).unwrap();
    let binary = PathBuf::from(&source.install_path);
    // The first look makes the installation lock, which stays.
    let first = installed_support_is_whole(&data, &binary, &source).await;
    assert!(first.unwrap().is_some());

    // A change in this second could leave the times as they are.
    crate::setup::wait_until_browser_stamps_are_stable(&data);
    let (mut before, mut after) = Default::default();
    names_and_stamps(&data, &mut before);
    let second = installed_support_is_whole(&data, &binary, &source).await;
    assert!(second.unwrap().is_some());
    names_and_stamps(&data, &mut after);
    assert_eq!(before, after, "a look changed the installation");

    let runtime = tokio::runtime::Handle::current();
    let looked_at = data.clone();
    let looks = tokio::task::spawn_blocking(move || {
        for look in 0..200 {
            let whole = installed_support_is_whole(&looked_at, &binary, &source);
            assert!(runtime.block_on(whole).unwrap().is_some(), "look {look}");
        }
    });
    let opened = (
        axum::http::StatusCode::OK,
        b"<!doctype html><p>Home</p>".to_vec(),
    );
    let mut pages = 0;
    while !looks.is_finished() {
        for route in ["/home/", "/home/index.html"] {
            assert_eq!(page_of(&data, route).await, opened, "{route}, page {pages}");
            pages += 1;
        }
    }
    looks.await.unwrap();
    println!("{pages} pages opened during 200 looks");
    assert!(pages > 0, "no page was asked during the looks");
}

/// Repair writes `capsules/` while RestartArchives still owns the cutover gate.
/// A reader on that gate must stall the rewrite, or admission can observe a
/// half-written folder and return 404.
#[tokio::test]
async fn cutover_repair_holds_the_gate_before_rewriting_capsules() {
    const CHILD: &str = "ELASTOS_TEST_CUTOVER_REPAIR_GATE";
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                std::thread::current().name().unwrap(),
                "--nocapture",
            ])
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }

    let (home, _) = crate::setup::release_closure_tests::install_browser_admission_fixture(
        "home",
        home_capsule_archive(),
    );
    let data = fs::canonicalize(&home.data).unwrap();
    let (cid, bytes) = take_home_archive(&data);
    let served = std::collections::HashMap::from([(cid, bytes)]);
    crate::setup::release_closure_tests::transport::set_process_fixture_files(served.clone());
    let archives = crate::setup::release_closure_tests::transport::FILES
        .scope(
            served,
            crate::release_closure::RestartArchives::prepare(&data),
        )
        .await
        .expect("restart archives cover the missing home archive");
    let gate = crate::release_closure::RestartArchives::cutover_gate(&data)
        .expect("prepare holds the cutover gate");
    let reader = gate.clone().read_owned().await;
    let sources = load_trusted_sources(&data).unwrap();
    let source = sources.default_source().unwrap().clone();
    let binary = PathBuf::from(&source.install_path);
    let repair_data = data.clone();
    let repair = tokio::spawn(async move {
        repair_signed_archives_after_cutover(&repair_data, &binary, &source).await
    });
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(
        !repair.is_finished(),
        "repair rewrote capsules while a reader held the cutover gate"
    );
    let admit = tokio::spawn({
        let data = data.clone();
        async move { crate::setup::admit_browser_capsule_folder(&data, "home").await }
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        !admit.is_finished(),
        "browser admission read capsules while repair waited on the cutover gate"
    );
    drop(reader);
    tokio::time::timeout(Duration::from_secs(30), repair)
        .await
        .expect("repair finished after the reader released the gate")
        .unwrap()
        .expect("repair restored the signed home archive");
    tokio::time::timeout(Duration::from_secs(5), admit)
        .await
        .expect("admission finished after repair released the gate")
        .unwrap()
        .expect("home document is readable after gated repair");
    crate::setup::release_closure_tests::transport::clear_process_fixture_files();
    drop(archives);
}

/// Archive repair asks the gateway to drain without signalling this process.
/// A self-SIGTERM trips the process-group fuse in the real Home binary.
#[tokio::test]
async fn repair_drain_notifies_the_gateway_without_sigterm() {
    use tokio::signal::unix::{signal, SignalKind};

    const CHILD: &str = "ELASTOS_TEST_REPAIR_DRAIN_NO_TERM";
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                std::thread::current().name().unwrap(),
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env_remove(HOME_ARCHIVE_REPAIR_RESTARTED)
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }

    let fixture = crate::installed_release::tests::Fixture::new();
    let sources = load_trusted_sources(&fixture.data).unwrap();
    let source = sources.default_source().unwrap();
    let mut terminate = signal(SignalKind::terminate()).unwrap();
    let shutdown = crate::api::gateway::shutdown_signal().unwrap();
    tokio::pin!(shutdown);
    request_home_restart_after_archive_repair(
        &fixture.data,
        Path::new(&source.install_path),
        source,
    )
    .unwrap();
    tokio::time::timeout(Duration::from_secs(2), &mut shutdown)
        .await
        .expect("repair drain did not reach the gateway");
    assert!(
        tokio::time::timeout(Duration::from_millis(150), terminate.recv())
            .await
            .is_err(),
        "repair drain sent SIGTERM to this process"
    );
    assert!(
        home_restart().restart.is_some(),
        "repair drain dropped the restart plan"
    );
}

/// After repair starts the drain, an external stop still owns Home. The
/// restart plan must clear so the process does not exec a fresh Home.
#[tokio::test]
async fn external_sigterm_during_repair_drain_clears_restart() {
    const CHILD: &str = "ELASTOS_TEST_REPAIR_DRAIN_STOP";
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                std::thread::current().name().unwrap(),
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env_remove(HOME_ARCHIVE_REPAIR_RESTARTED)
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }

    let fixture = crate::installed_release::tests::Fixture::new();
    let sources = load_trusted_sources(&fixture.data).unwrap();
    let source = sources.default_source().unwrap();
    let shutdown = crate::api::gateway::shutdown_signal().unwrap();
    tokio::pin!(shutdown);
    request_home_restart_after_archive_repair(
        &fixture.data,
        Path::new(&source.install_path),
        source,
    )
    .unwrap();
    tokio::time::timeout(Duration::from_secs(2), &mut shutdown)
        .await
        .expect("repair drain did not reach the gateway");
    assert!(home_restart().restart.is_some());
    assert_eq!(unsafe { libc::kill(libc::getpid(), libc::SIGTERM) }, 0);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    while home_restart().restart.is_some() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        home_restart().restart.is_none(),
        "an external stop during repair drain kept the restart plan"
    );
    restart_home_after_signed_archive_repair().unwrap();
}

async fn controller_home_serves_while_the_journal_is_pending() {
    let data = fs::canonicalize(crate::sources::default_data_dir()).unwrap();
    let source = installed_source(&data).expect("isolated home source");
    let binary = fs::canonicalize(&source.install_path).unwrap();
    let runtime = fs::read(&binary).expect("signed runtime bytes");
    let expected = digest(&runtime);
    let components = fs::read(data.join("components.json")).unwrap();
    let sources = fs::read(data.join("sources.json")).unwrap();
    let head = fs::read(installation_release_head_path(&data)).unwrap();
    let manifest = fs::read(installation_release_manifest_path(&data)).unwrap();
    use crate::install_transaction::ReleaseFile;
    let writer = InstallTransaction::acquire(&data, &binary).expect("installation writer");
    writer
        .prepare(&[
            (ReleaseFile::RuntimeBinary, runtime.as_slice()),
            (ReleaseFile::Components, components.as_slice()),
            (ReleaseFile::Sources, sources.as_slice()),
            (ReleaseFile::ReleaseHead, head.as_slice()),
            (ReleaseFile::ReleaseManifest, manifest.as_slice()),
        ])
        .expect("stage the claimed runtime");
    drop(runtime);
    writer
        .prepare_restart(RestartPlan {
            request_id: "c".repeat(32),
            controller_sha256: expected.clone(),
            launch_plan_sha256: digest(b"fixture launch"),
            support_sha256: digest(b"fixture support"),
            support_paths: Default::default(),
            previous_version: "0.7.0".into(),
            candidate_version: "0.7.0".into(),
            previous_binary_sha256: expected.clone(),
        })
        .expect("restart plan");
    writer
        .commit_checked(|| Ok(()))
        .expect("commit claimed runtime");
    let generation = writer.claim_start(false).expect("claim start").generation;
    drop(writer);
    std::env::set_var("ELASTOS_UPDATE_GENERATION", &generation);
    std::env::set_var("ELASTOS_UPDATE_RESTART", "1");
    let journal = InstallTransaction::pending_recovery_path(&binary).unwrap();
    assert!(
        journal.is_file(),
        "the controller still holds the update journal"
    );

    enter_browser_home(true)
        .await
        .expect("schedule archive repair and return for readiness");
    assert!(
        signed_archive_repair_pending(&data),
        "enter_browser_home arms repair while the journal remains"
    );
    assert!(crate::release_closure::RestartArchives::cutover_gate(&data).is_none());
    if signed_archive_repair_blocks_browser_admission(&data) {
        let detail = {
            let state = home_restart();
            match state.boot.as_ref() {
                Some(boot) => format!(
                    "data={} binary={:?} journal_visible={}",
                    boot.data.display(),
                    boot.binary,
                    boot.binary
                        .as_ref()
                        .is_some_and(|binary| { InstallTransaction::has_pending_recovery(binary) })
                ),
                None => "boot missing".to_owned(),
            }
        };
        panic!("a pending update journal must leave browser admission unblocked: {detail}");
    }
    // The signed runtime is this test executable. Catalogue admission hashes it.
    // Thirty seconds stays under the 45 second repair wait, so a regression that
    // waits out that budget still fails this bound.
    let refused = tokio::time::timeout(
        Duration::from_secs(30),
        crate::setup::admit_browser_capsule_folder(&data, "home"),
    )
    .await
    .expect("journal-pending admission must not wait out archive repair");
    assert!(
        refused.is_err(),
        "missing archives refuse home before restart copies exist"
    );

    let archive_path = PathBuf::from(std::env::var("ELASTOS_TEST_HOME_ARCHIVE").unwrap());
    let cid = std::env::var("ELASTOS_TEST_HOME_ARCHIVE_CID").unwrap();
    let bytes = fs::read(&archive_path).unwrap();
    let served = std::collections::HashMap::from([(cid, bytes)]);
    let archives = crate::setup::release_closure_tests::transport::FILES
        .scope(
            served,
            crate::release_closure::RestartArchives::prepare(&data),
        )
        .await
        .expect("restart archives while the journal is still pending");
    assert!(crate::release_closure::RestartArchives::cutover_gate(&data).is_some());
    assert!(signed_archive_repair_pending(&data));
    let admitted = tokio::time::timeout(
        Duration::from_secs(30),
        crate::setup::admit_browser_capsule_folder(&data, "home"),
    )
    .await
    .expect("held cutover gate lets admission finish during the journal");
    admitted.expect("home document is readable through restart archives");
    assert!(
        journal.is_file(),
        "repair has not cleared the controller journal"
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let state = crate::api::gateway::GatewayState {
        provider_registry: None,
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        carrier_endpoint: None,
        collaboration_discovery_service: None,
        browser_internet: Default::default(),
        walletconnect: Default::default(),
        identity_manager: std::sync::Arc::new(std::sync::OnceLock::new()),
        cache_dir: data.clone(),
        data_dir: data.clone(),
    };
    let app = axum::Router::new()
        .route(
            "/api/health",
            axum::routing::get(|| async {
                axum::Json(json!({"status": "ok", "version": "0.7.0"}))
            }),
        )
        .route(
            "/api/auth/attach",
            axum::routing::post(|| async { axum::Json(json!({"token": "fixture-token"})) }),
        )
        .route(
            "/home/",
            axum::routing::get(crate::api::browser_capsules::serve_home_index),
        )
        .with_state(state);
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let coords = json!({
        "api_url": format!("http://127.0.0.1:{port}"),
        "home_url": format!("http://127.0.0.1:{port}/home/"),
        "attach_secret": "fixture-attach-secret",
        "runtime_kind": "gateway",
        "pid": std::process::id(),
        "generation": generation,
        "binary_sha256": expected,
    });
    write_private(
        &crate::runtime_control::gateway_runtime_coord_path(&data),
        &coords,
    )
    .unwrap();
    write_private(
        &data.join("host-process.lock"),
        &json!({
            "pid": std::process::id(),
            "generation": generation,
            "role": "gateway",
            "addr": format!("127.0.0.1:{port}"),
        }),
    )
    .unwrap();
    write_private(&data.join("readiness-port"), &port).unwrap();
    tokio::task::yield_now().await;
    // The test reads the file as soon as it is there, so it comes whole.
    let ready = PathBuf::from(std::env::var("HOME").unwrap()).join("home-ready");
    let written = ready.with_extension("new");
    fs::write(&written, format!("{generation}\n{expected}\n")).unwrap();
    fs::rename(written, ready).unwrap();
    let _archives = archives;
    std::future::pending::<()>().await;
}

/// The controller keeps the update journal until GET /home/ succeeds. Admission
/// that waits for archive repair during that window never becomes ready.
/// The journal-pending check and the cutover-gate check are both required:
/// this test has no gate on the first admission, and the gate test has no journal.
#[tokio::test]
async fn controller_wait_ready_reads_home_while_signed_archive_repair_waits_on_the_journal() {
    const CHILD: &str = "ELASTOS_TEST_CONTROLLER_HOME_READY";
    if std::env::var_os(CHILD).is_some() {
        controller_home_serves_while_the_journal_is_pending().await;
        return;
    }

    let root_dir = elastos_common::ProgramDir::new().unwrap();
    fs::set_permissions(root_dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let root = fs::canonicalize(root_dir.path()).unwrap();
    let (home, _) = crate::setup::release_closure_tests::install_browser_admission_fixture(
        "home",
        home_capsule_archive(),
    );
    let runtime = root.join("runtime-under-test");
    copy_of_this_program(&runtime);
    fs::set_permissions(&runtime, fs::Permissions::from_mode(0o755)).unwrap();
    let runtime = fs::canonicalize(&runtime).unwrap();
    resign_installed_runtime(&home.data, &runtime);
    let (cid, bytes) = take_home_archive(&home.data);
    let archive_path = root.join("home-archive.bin");
    fs::write(&archive_path, &bytes).unwrap();
    let data = isolated_elastos_data(&root);
    copy_tree_modes(&home.data, &data);
    fs::set_permissions(&data, fs::Permissions::from_mode(0o700)).unwrap();

    let mut command = tokio::process::Command::new(&runtime);
    command
        .args([
            "--exact",
            std::thread::current().name().unwrap(),
            "--nocapture",
        ])
        .env("HOME", &root)
        .env("XDG_DATA_HOME", &root)
        .env(HOST_ENV, "1")
        .env(CHILD, "1")
        .env("ELASTOS_TEST_HOME_ARCHIVE", &archive_path)
        .env("ELASTOS_TEST_HOME_ARCHIVE_CID", &cid)
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    let owned = child::OwnedChild::spawn(&mut command).expect("spawn the signed home runtime");
    let ready_path = root.join("home-ready");
    let deadline = std::time::Instant::now() + Duration::from_secs(180);
    loop {
        if ready_path.is_file() {
            break;
        }
        if owned.observed_exit().unwrap().is_some() {
            panic!("home child exited before it became ready");
        }
        if std::time::Instant::now() >= deadline {
            panic!("home child did not report readiness");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let ready_text = fs::read_to_string(&ready_path).unwrap();
    let mut lines = ready_text.lines();
    let generation = lines.next().expect("generation").to_owned();
    let binary_sha256 = lines.next().expect("binary sha256").to_owned();
    let source = installed_source(&data).unwrap();
    let launch = LaunchPlan {
        args: Vec::new(),
        environment: Vec::new(),
        cwd: BASE64.encode(data.as_os_str().as_bytes()),
    };
    let receipt = Receipt {
        schema: "elastos.update-controller/v1".into(),
        data_dir: data.clone(),
        binary: runtime.clone(),
        controller: data.join("controller"),
        controller_sha256: binary_sha256.clone(),
        signed_controller_release: String::new(),
        trusted_source: source,
        launch_sha256: launch.sha256().unwrap(),
        launch,
    };
    let mut controller = Controller {
        receipt,
        directory: data.clone(),
        child: Some(owned),
        request: None,
        previous_binary_sha256: String::new(),
        previous_version: String::new(),
        generation: generation.clone(),
        host_ready: false,
        carrier: None,
        carrier_close: None,
        download_meter: std::sync::Arc::new(std::sync::Mutex::new(DownloadMeter {
            progress: None,
            last_write: None,
            paused: false,
        })),
        test_readiness: None,
    };
    let ready = controller
        .supervise_new_generation_until_ready(
            &generation,
            "0.7.0",
            &binary_sha256,
            Duration::from_secs(30),
            tokio::time::Instant::now(),
        )
        .await;
    let journal = InstallTransaction::pending_recovery_path(&runtime).unwrap();
    assert!(
        journal.is_file(),
        "the update journal remains until the controller sees Home ready"
    );
    let stopped = controller.stop_child().await;
    ready.expect("GET /home/ succeeds while signed-archive repair waits on the journal");
    stopped.expect("stop the home child");
    // Keep the signed fixture and the copied runtime until the child has exited.
    drop(home);
    drop(root_dir);
}

/// Home keys move only on a version that Home accepted, with no update running.
#[cfg(unix)]
#[test]
fn an_unfinished_update_keeps_the_key_files_in_place() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    let binary = root.join("elastos");
    let refused = |binary: &Path| match accepted_binary(binary) {
        Ok(_) => String::new(),
        Err(error) => error.to_string(),
    };
    assert!(accepted_binary(&binary).unwrap().is_some());
    let journal =
        crate::install_transaction::InstallTransaction::pending_recovery_path(&binary).unwrap();
    fs::write(&journal, b"{}").unwrap();
    assert_eq!(refused(&binary), UPDATE_UNFINISHED);
    fs::remove_file(&journal).unwrap();
    let writer = crate::install_transaction::InstallationGuard::acquire(&root).unwrap();
    assert_eq!(refused(&binary), UPDATE_UNFINISHED);
    drop(writer);
    // A folder that everybody can write to has no lock Home can rely on.
    fs::set_permissions(&root, fs::Permissions::from_mode(0o707)).unwrap();
    assert_eq!(refused(&binary), UPDATE_UNCHECKED);
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    // Nobody holds the lock and the folder is right, but the lock cannot open.
    let lock = root.join(".elastos.install.lock");
    fs::remove_file(&lock).unwrap();
    fs::create_dir(&lock).unwrap();
    assert_eq!(refused(&binary), UPDATE_UNCHECKED);
    fs::remove_dir(&lock).unwrap();
    let held = accepted_binary(&binary).unwrap();
    // The next update waits while the keys move.
    assert!(crate::install_transaction::InstallationGuard::acquire(&root).is_err());
    drop(held);
    assert!(crate::install_transaction::InstallationGuard::acquire(&root).is_ok());
}

/// A person's Home runs from a private copy of its program, as this test does.
/// The question goes to the installed release that the data belongs to.
#[cfg(unix)]
#[test]
fn the_installed_release_answers_whatever_program_runs() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let data = root.join("data");
    let bin = root.join("bin");
    for folder in [&data, &bin] {
        fs::create_dir(folder).unwrap();
        fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).unwrap();
    }
    // Nothing is installed, so no update can start.
    assert!(accepted_installation(&data).unwrap().is_none());
    let binary = bin.join("elastos");
    fs::write(&binary, b"program").unwrap();
    crate::sources::save_trusted_sources(&data, &source_config(&binary)).unwrap();
    assert_ne!(std::env::current_exe().unwrap(), binary);
    let refused = || match accepted_installation(&data) {
        Ok(_) => String::new(),
        Err(error) => error.to_string(),
    };
    assert!(accepted_installation(&data).unwrap().is_some());
    let journal =
        crate::install_transaction::InstallTransaction::pending_recovery_path(&binary).unwrap();
    fs::write(&journal, b"{}").unwrap();
    assert_eq!(refused(), UPDATE_UNFINISHED);
    fs::remove_file(&journal).unwrap();
    // A program that is not in its place says nothing about an update.
    fs::rename(&binary, bin.join("elsewhere")).unwrap();
    assert_eq!(refused(), UPDATE_UNCHECKED);
    fs::rename(&bin, root.join("moved")).unwrap();
    assert_eq!(refused(), UPDATE_UNCHECKED);
}

/// A cut update that System did not start is finished when Home starts.
#[test]
fn the_start_of_home_finishes_a_cut_update() {
    use crate::install_transaction::ReleaseFile;

    let cut = || {
        let fixture = PrivateFixture::new();
        fixture.publish_installed_release();
        let writer = InstallTransaction::acquire(&fixture.data, &fixture.binary).unwrap();
        let files = [
            ReleaseFile::RuntimeBinary,
            ReleaseFile::Components,
            ReleaseFile::Sources,
            ReleaseFile::ReleaseHead,
            ReleaseFile::ReleaseManifest,
        ]
        .map(|id| {
            let bytes = if id == ReleaseFile::Sources {
                fs::read(fixture.data.join("sources.json")).unwrap()
            } else {
                format!("candidate {id:?}").into_bytes()
            };
            (id, bytes)
        });
        let borrowed = files.each_ref().map(|(id, bytes)| (*id, bytes.as_slice()));
        writer.prepare(&borrowed).unwrap();
        drop(writer);
        fixture
    };

    let fixture = cut();
    beside::finish_cut_update(&fixture.data, &fixture.binary).unwrap();
    assert!(!InstallTransaction::has_pending_recovery(&fixture.binary));

    // System's updater takes its own request up again.
    let fixture = cut();
    fs::write(fixture.directory.join("active-request.json"), b"{}").unwrap();
    beside::finish_cut_update(&fixture.data, &fixture.binary).unwrap();
    assert!(InstallTransaction::has_pending_recovery(&fixture.binary));
}
