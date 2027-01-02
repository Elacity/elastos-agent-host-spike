use super::tests::{pack_manifest, pack_tree, tree_snapshot};
use super::*;
use ed25519_dalek::Signer as _;
use rand::RngCore as _;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::process::Stdio;

/// Serializes tests that set `ELASTOS_UPDATE_GENERATION`. The variable is
/// process-wide, and the heavy-test gate runs two tests at once.
pub(crate) static UPDATE_GENERATION_LOCK: tokio::sync::Mutex<()> =
    tokio::sync::Mutex::const_new(());

pub(super) fn signed_closure_fixture(
    archives: &[(String, Vec<u8>)],
    provider_names: &[&str],
    selected: &[&str],
) -> (
    crate::installed_release::tests::Fixture,
    crate::capsule_record::Admission,
    HashMap<String, Vec<u8>>,
) {
    signed_closure_with_seed(archives, provider_names, selected, None)
}

pub(crate) fn signed_closure_with_seed(
    archives: &[(String, Vec<u8>)],
    provider_names: &[&str],
    selected: &[&str],
    seed: Option<[u8; 32]>,
) -> (
    crate::installed_release::tests::Fixture,
    crate::capsule_record::Admission,
    HashMap<String, Vec<u8>>,
) {
    signed_closure_with_paths(
        archives,
        provider_names,
        selected,
        seed,
        &[],
        &[],
        ClosureExtras::default(),
    )
}

/// Install paths that live on the component, and one metadata companion whose
/// executable receipt is part of the signed folder CID.
#[derive(Default)]
struct ClosureExtras<'a> {
    component_install: &'a [&'a str],
    archive_tool: Option<&'a [u8]>,
    archive_cids: &'a [(&'a str, &'a str)],
    bin_only_provider: bool,
    storage_provider: bool,
    home_profile: bool,
    model_catalog: Option<&'a [u8]>,
}

/// As `signed_closure_with_seed`, with a signed `install_path` replaced for each
/// name in `paths`.
fn signed_closure_with_paths(
    archives: &[(String, Vec<u8>)],
    provider_names: &[&str],
    selected: &[&str],
    seed: Option<[u8; 32]>,
    paths: &[(&str, &str)],
    bundle_cid_overrides: &[(&str, &str)],
    extras: ClosureExtras<'_>,
) -> (
    crate::installed_release::tests::Fixture,
    crate::capsule_record::Admission,
    HashMap<String, Vec<u8>>,
) {
    let mut home = crate::installed_release::tests::Fixture::new();
    let repo_components: serde_json::Value =
        serde_json::from_slice(include_bytes!("../../../../../components.json")).unwrap();
    let mut external = serde_json::Map::new();
    let mut served = HashMap::new();
    for (name, archive) in archives {
        let install_path = paths
            .iter()
            .find(|(path_name, _)| *path_name == name.as_str())
            .map_or_else(|| format!("capsules/{name}"), |(_, path)| path.to_string());
        let inherited = extras.component_install.contains(&name.as_str());
        let archive_cid = extras
            .archive_cids
            .iter()
            .find(|(candidate, _)| *candidate == name)
            .map_or_else(
                || catalog_head_cid(archive).unwrap(),
                |(_, cid)| (*cid).into(),
            );
        let mut row = serde_json::json!({
            "release_path":format!("{name}-capsule.tar.gz"),
            "extract_path":"pkg",
            "checksum":format!("sha256:{:x}",sha2::Sha256::digest(archive)),
            "size":archive.len(), "cid":archive_cid
        });
        if !inherited {
            row["install_path"] = serde_json::json!(install_path.clone());
        }
        served.insert(archive_cid, archive.clone());
        let mut component = if provider_names.contains(&name.as_str()) {
            let binary = format!("fixture native provider {name}").into_bytes();
            let cid = catalog_head_cid(&binary).unwrap();
            served.insert(cid.clone(), binary.clone());
            serde_json::json!({"provider_runtime":repo_components["external"][name]["provider_runtime"],"platforms":{(detect_platform()):{
                "release_path":name, "install_path":format!("bin/{name}"),
                "cid":cid, "checksum":format!("sha256:{:x}",sha2::Sha256::digest(&binary)), "size":binary.len()
            }},"capsule_metadata":{"platforms":{"*":row}}})
        } else {
            serde_json::json!({"platforms":{(detect_platform()):row}})
        };
        if inherited {
            component["install_path"] = serde_json::json!(install_path);
        }
        if name == "chain-provider" && provider_names.contains(&name.as_str()) {
            component["install_path"] = format!("bin/{name}").into();
        }
        if let Some(version) = repo_components["external"][name]["version"].as_str() {
            component["version"] = version.into();
        }
        // Metadata for a platform this host does not use. resolve fails, and
        // the signed components hash still matches.
        if name == "stranger" {
            component["capsule_metadata"] = serde_json::json!({
                "platforms": {"unused": {"install_path": format!("capsules/{name}")}}
            });
        }
        external.insert(name.clone(), component);
    }
    let kubo = b"fixture external kubo tool";
    external.insert(
        "kubo".into(),
        serde_json::json!({"platforms":{(detect_platform()):{
            "release_path":"kubo", "install_path":"bin/kubo", "cid":catalog_head_cid(kubo).unwrap(),
            "checksum":format!("sha256:{:x}",sha2::Sha256::digest(kubo)), "size":kubo.len()
        }}}),
    );
    served.insert(catalog_head_cid(kubo).unwrap(), kubo.to_vec());
    if extras.bin_only_provider {
        external.insert("did-provider".into(), external["kubo"].clone());
        external["did-provider"]["platforms"][detect_platform()]["install_path"] =
            "bin/did-provider".into();
    }
    if extras.storage_provider {
        external.insert("ipfs-provider".into(), external["kubo"].clone());
        external["ipfs-provider"]["platforms"][detect_platform()]["install_path"] =
            "bin/ipfs-provider".into();
    }
    if let Some(archive) = extras.archive_tool {
        let cid = catalog_head_cid(archive).unwrap();
        let checksum = format!("sha256:{:x}", sha2::Sha256::digest(archive));
        served.insert(cid.clone(), archive.to_vec());
        external.insert(
            "archive-tool".into(),
            serde_json::json!({
                "platforms": { (detect_platform()): {
                    "release_path": "archive-tool-bin.tar.gz",
                    "extract_path": "pkg/ipfs",
                    "install_path": "bin/archive-tool",
                    "checksum": checksum.clone(),
                    "size": archive.len(),
                    "cid": cid.clone()
                }},
                "capsule_metadata": {
                    "install_path": "capsules/archive-tool",
                    "platforms": { "*": {
                        "release_path": "archive-tool.tar.gz",
                        "extract_path": "pkg",
                        "checksum": checksum,
                        "size": archive.len(),
                        "cid": cid
                    }}
                }
            }),
        );
    }
    let mut components = serde_json::json!({"schema":"elastos.components/v1",
        "external":external,"capsules":{},"profiles":{"fixture":{"components":selected}}
    });
    if extras.home_profile {
        components["profiles"]["home"] = components["profiles"]["fixture"].clone();
    }
    if let Some(catalogue) = extras.model_catalog {
        let publisher = ed25519_dalek::SigningKey::from_bytes(&[71; 32]);
        components["model_catalog"] = serde_json::json!({
            "head_cid": catalog_head_cid(catalogue).unwrap(),
            "publisher_dids": [crate::crypto::encode_signing_key_did(&publisher)],
        });
    }
    for (name, component) in components["external"].as_object_mut().unwrap() {
        let metadata = component.get("capsule_metadata").cloned();
        let snapshot = component.clone();
        for info in component["platforms"].as_object_mut().unwrap().values_mut() {
            info["bundle_cid"] =
                fixture_bundle_cid_value(name, info, &snapshot, &served, bundle_cid_overrides);
        }
        if let Some(mut metadata) = metadata {
            for info in metadata["platforms"].as_object_mut().unwrap().values_mut() {
                if info.get("release_path").is_some() {
                    info["bundle_cid"] = fixture_bundle_cid_value(
                        name,
                        info,
                        &snapshot,
                        &served,
                        bundle_cid_overrides,
                    );
                }
            }
            component["capsule_metadata"] = metadata;
        }
    }
    let components = serde_json::to_vec(&components).unwrap();
    fs::write(home.data.join("components.json"), &components).unwrap();
    home.bind_components();
    let release_path = elastos_common::localhost::publisher_release_manifest_path(&home.data);
    fs::write(
        home.data.join("release-input.json"),
        fs::read(release_path).unwrap(),
    )
    .unwrap();
    match seed {
        Some(seed) => sign_fixture_digests_with_seed(&home.data, &seed),
        None => sign_fixture_digests(&home.data),
    }
    let release = fs::read(home.data.join("signed-fixture-release.json")).unwrap();
    let head = fs::read(home.data.join("signed-fixture-head.json")).unwrap();
    let envelope: serde_json::Value = serde_json::from_slice(&release).unwrap();
    let did = envelope["signer_did"].as_str().unwrap().to_owned();
    assert_eq!(
        did,
        crate::crypto::encode_signing_key_did(&fixture_key(&home.data))
    );
    home.trust_fixture_publisher(did.clone());
    let (manifest, admission) = crate::capsule_record::admit_release(
        &release,
        &[did],
        &components,
        crate::update::detect_release_platform(),
    )
    .unwrap();
    assert!(manifest.capsules.is_empty());
    assert!(admission.records().is_some());
    home.publish_exact("0.7.0", head, release);
    home.publish_consumed();
    served.insert(catalog_head_cid(&components).unwrap(), components);
    (home, admission, served)
}

/// Match the folder and deterministic receipts setup installs. A folder past
/// the walk's byte or leaf limit is named by its archive CID for release-closure
/// checks and verified component launches. Deliberately invalid archives get
/// a syntactically valid pin so acquisition, rather than fixture signing,
/// remains the check under test.
fn fixture_bundle_cid_value(
    name: &str,
    info: &serde_json::Value,
    component: &serde_json::Value,
    served: &HashMap<String, Vec<u8>>,
    overrides: &[(&str, &str)],
) -> serde_json::Value {
    overrides
        .iter()
        .find(|(override_name, _)| *override_name == name)
        .map(|(_, cid)| (*cid).to_owned())
        .unwrap_or_else(|| fixture_bundle_cid(name, info, component, served))
        .into()
}

fn fixture_bundle_cid(
    name: &str,
    info: &serde_json::Value,
    component: &serde_json::Value,
    served: &HashMap<String, Vec<u8>>,
) -> String {
    let scratch = tempfile::tempdir().unwrap();
    let archive = &served[info["cid"].as_str().unwrap()];
    let folder = if let Some(extract) = info["extract_path"].as_str() {
        let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(archive.as_slice()));
        if tar.unpack(scratch.path()).is_err() {
            return crate::bundle_admission::tests::CID_A.to_owned();
        }
        let folder = scratch.path().join(extract);
        // A single installed file has no receipt folder. The signed archive
        // CID names it, the same fallback the signer uses for an unwalkable row.
        if folder.is_file() {
            return info["cid"].as_str().unwrap().to_owned();
        }
        fs::write(
            folder.join(".elastos-cid"),
            format!("{}\n", info["cid"].as_str().unwrap()),
        )
        .unwrap();
        fs::write(
            folder.join(".elastos-artifact-sha256"),
            format!(
                "{}\n",
                info["checksum"]
                    .as_str()
                    .unwrap()
                    .trim_start_matches("sha256:")
            ),
        )
        .unwrap();
        fixture_write_metadata_executable(component, info, &folder);
        if name == "home-cli" {
            let executable = folder.join("bin/home-cli");
            if executable.is_file() {
                fs::write(
                    folder.join(".elastos-executable-sha256"),
                    format!(
                        "{:x}\n",
                        sha2::Sha256::digest(fs::read(&executable).unwrap())
                    ),
                )
                .unwrap();
            }
        }
        folder
    } else {
        fs::write(scratch.path().join(name), archive).unwrap();
        scratch.path().to_owned()
    };
    match elastos_bundle_identity::folder_cid_within(
        &folder,
        crate::bundle_admission::BUNDLE_WALK_BUDGET,
    ) {
        Ok(cid) => cid.to_string(),
        Err(elastos_bundle_identity::Refusal::OverBudget {
            limit: "total bytes",
            ..
        }) => info["cid"].as_str().unwrap().to_owned(),
        Err(elastos_bundle_identity::Refusal::FileOverLeafLimit { .. }) => {
            info["cid"].as_str().unwrap().to_owned()
        }
        Err(_) => crate::bundle_admission::tests::CID_A.to_owned(),
    }
}

/// The companion executable receipt `release-signer.py` hashes into a
/// `capsule_metadata` folder: one checksum, no `binary_path`, and an extract
/// path under the metadata extract path.
fn fixture_write_metadata_executable(
    component: &serde_json::Value,
    info: &serde_json::Value,
    folder: &Path,
) {
    let Some(platforms) = component
        .get("capsule_metadata")
        .and_then(|metadata| metadata.get("platforms"))
        .and_then(|platforms| platforms.as_object())
    else {
        return;
    };
    let is_metadata = platforms.values().any(|platform| {
        platform.get("release_path") == info.get("release_path")
            && platform.get("extract_path") == info.get("extract_path")
            && platform.get("checksum") == info.get("checksum")
            && platform.get("cid") == info.get("cid")
    });
    if !is_metadata {
        return;
    }
    let Some(extract) = info["extract_path"].as_str() else {
        return;
    };
    let prefix = format!("{extract}/");
    let checksum = info["checksum"].as_str().unwrap_or("");
    let mut hashes = std::collections::BTreeSet::new();
    let Some(binaries) = component
        .get("platforms")
        .and_then(|platforms| platforms.as_object())
    else {
        return;
    };
    for binary in binaries.values() {
        if binary.get("binary_path").is_some() {
            continue;
        }
        if binary.get("checksum").and_then(|value| value.as_str()) != Some(checksum) {
            continue;
        }
        let Some(path) = binary.get("extract_path").and_then(|value| value.as_str()) else {
            continue;
        };
        if !path.starts_with(&prefix) {
            continue;
        }
        let bytes = fs::read(folder.join(&path[prefix.len()..])).unwrap();
        hashes.insert(format!("{:x}", sha2::Sha256::digest(bytes)));
    }
    assert!(
        hashes.len() <= 1,
        "metadata executable receipts differ across platforms"
    );
    if let Some(hash) = hashes.iter().next() {
        fs::write(
            folder.join(".elastos-executable-sha256"),
            format!("{hash}\n"),
        )
        .unwrap();
    }
}

pub(crate) fn closure_manifest(name: &str, names: &[&str]) -> serde_json::Value {
    serde_json::json!({"schema":"elastos.capsule/v1","name":name,"version":"0.1.0",
        "role":"content","type":"data","projections":["content"],"entrypoint":"payload.bin",
        "requires":names.iter().map(|name| serde_json::json!({"name":name,"kind":"capsule"})).collect::<Vec<_>>()})
}

#[tokio::test]
async fn admit_capsule_refuses_unsigned_changed_unpinned_and_wrong_publisher_slots() {
    use crate::bundle_admission::{
        admit_capsule, bundle_signature_path, bundle_slot, BUNDLE_WALK_BUDGET,
    };

    for (requirements, expected) in [
        (&[][..], "accepted"),
        (&[][..], "bundle_missing"),
        (&[][..], "bundle_unsigned"),
        (&[][..], "bundle_cid_mismatch"),
        (&["unlisted-dependency"][..], "bundle_requirement_unpinned"),
        (&[][..], "bundle_signature_not_accepted"),
    ] {
        let data = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let manifest = closure_manifest("root", requirements);
        fs::write(
            root.path().join("capsule.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        fs::write(root.path().join("payload.bin"), b"original").unwrap();
        let cid: elastos_bundle_identity::LabCid = crate::stage_cmd::bundle_cid(root.path())
            .unwrap()
            .parse()
            .unwrap();
        let slot = bundle_slot(data.path(), &cid);
        copy_dir_recursive(root.path(), &slot).unwrap();
        let archive = pack_manifest(&manifest, &[("payload.bin", b"original")]);
        let components = serde_json::to_vec(&serde_json::json!({
            "external": {"root": {"platforms": {(detect_platform()): {
                "release_path": "root.tar.gz", "install_path": "capsules/root",
                "extract_path": "pkg", "checksum": format!("sha256:{:x}", sha2::Sha256::digest(&archive)),
                "size": archive.len(), "cid": catalog_head_cid(&archive).unwrap(),
                "bundle_cid": cid.to_string()
            }}}},
            "profiles": {}, "capsules": {}
        })).unwrap();
        // Both signers are trusted by the release. Only key 71 signs this row.
        let admission = crate::capsule_record::test_release_admission(&components, 72);
        let pins = admission.pins.as_deref().unwrap();
        let row = pins.resolve("root", false).unwrap();
        let bytes: &[u8] = if expected == "bundle_cid_mismatch" {
            b"Original"
        } else {
            b"original"
        };
        fs::write(slot.join("payload.bin"), bytes).unwrap();
        if expected != "bundle_unsigned" {
            let seed = if expected == "bundle_signature_not_accepted" {
                72
            } else {
                71
            };
            fs::write(
                bundle_signature_path(data.path(), &cid),
                crate::bundle_admission::tests::signed(
                    &cid.to_string(),
                    &crate::bundle_admission::tests::key(seed),
                ),
            )
            .unwrap();
        }
        if expected == "bundle_missing" {
            fs::remove_dir_all(&slot).unwrap();
        }
        let verdict = admit_capsule(
            data.path(),
            (&cid).into(),
            crate::bundle_admission::AdmissionPolicy::Release { pins, row: &row },
            BUNDLE_WALK_BUDGET,
            data.path(),
        )
        .await;
        if expected == "accepted" {
            verdict.unwrap();
        } else {
            let error = verdict.unwrap_err();
            assert_eq!(error.code(), expected, "{error}");
        }
    }
}

/// A Carrier admitted through `admit_capsule`'s local slot, with no
/// `record.json`, is refused. Removing that `admit_module_record` call
/// makes this return `Ok`, so the assertion fails.
#[tokio::test]
async fn admit_capsule_refuses_a_carrier_with_no_record() {
    use crate::bundle_admission::{
        admit_capsule, bundle_signature_path, bundle_slot, BUNDLE_WALK_BUDGET,
    };

    let data = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let manifest = serde_json::json!({
        "schema": "elastos.capsule/v1",
        "name": "carrier",
        "version": "0.1.0",
        "role": "provider",
        "type": "native-provider",
        "execution": "native-provider",
        "runtime_abi": "elastos.provider-stdio/v1",
        "entrypoint": "payload.bin",
        "provides": "elastos://carrier",
        "asks": [{"resource": "elastos://test/bus/probe", "actions": ["read"]}],
        "authority": {
            "reason": "Serve the Carrier",
            "capabilities": [{
                "resource": "elastos://carrier/*",
                "actions": ["read"],
                "operations": ["get"]
            }],
            "audit_events": ["carrier.read"]
        }
    });
    fs::write(
        root.path().join("capsule.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    fs::write(root.path().join("payload.bin"), b"original").unwrap();
    let cid: elastos_bundle_identity::LabCid = crate::stage_cmd::bundle_cid(root.path())
        .unwrap()
        .parse()
        .unwrap();
    let slot = bundle_slot(data.path(), &cid);
    copy_dir_recursive(root.path(), &slot).unwrap();
    let archive = pack_manifest(&manifest, &[("payload.bin", b"original")]);
    let checksum = format!("sha256:{:x}", sha2::Sha256::digest(&archive));
    let components = serde_json::to_vec(&serde_json::json!({
        "external": {"root": {"platforms": {(detect_platform()): {
            "release_path": "root.tar.gz",
            "install_path": "capsules/root",
            "extract_path": "pkg",
            "checksum": checksum,
            "size": archive.len(),
            "cid": catalog_head_cid(&archive).unwrap(),
            "bundle_cid": cid.to_string()
        }}}},
        "profiles": {}, "capsules": {}
    }))
    .unwrap();
    let admission = crate::capsule_record::test_release_admission(&components, 72);
    let pins = admission.pins.as_deref().unwrap();
    let row = pins.resolve("root", false).unwrap();
    fs::write(
        bundle_signature_path(data.path(), &cid),
        crate::bundle_admission::tests::signed(
            &cid.to_string(),
            &crate::bundle_admission::tests::key(71),
        ),
    )
    .unwrap();
    let error = admit_capsule(
        data.path(),
        (&cid).into(),
        crate::bundle_admission::AdmissionPolicy::Release { pins, row: &row },
        BUNDLE_WALK_BUDGET,
        data.path(),
    )
    .await
    .unwrap_err();
    assert_eq!(error.code(), "bundle_record_missing", "{error}");
}

#[tokio::test]
async fn admit_capsule_folder_shares_one_budget_with_both_pinned_hops() {
    use crate::bundle_admission::{
        admit_capsule, bundle_signature_path, AdmissionPolicy, CapsuleSource, BUNDLE_WALK_BUDGET,
    };

    let payload: &[(&str, &[u8])] = &[("payload.bin", b"fixture")];
    let leaf = pack_manifest(&closure_manifest("leaf", &[]), payload);
    let middle = pack_manifest(&closure_manifest("middle", &["leaf"]), payload);
    let middle_cid = bundle_cid_of(&middle);
    let root = pack_manifest(
        &explicit_requirement("root", "middle", &middle_cid),
        payload,
    );
    let root_cid = bundle_cid_of(&root);
    let archives = [
        ("leaf".into(), leaf),
        ("middle".into(), middle),
        ("root".into(), root),
    ];
    // The fixture signs the two-file root and middle folders as they are.
    // The leaf's signed folder includes the installed receipts.
    let (home, admission, _) = signed_closure_with_paths(
        &archives,
        &[],
        &[],
        None,
        &[],
        &[("middle", &middle_cid), ("root", &root_cid)],
        ClosureExtras::default(),
    );
    let pins = admission.pins.as_deref().unwrap();
    for (name, bytes) in &archives[..2] {
        let row = pins.resolve(name, false).unwrap();
        let (_temp, folder) = crate::release_closure::unpack(bytes, &row).unwrap();
        let dest = home.data.join(row.info().install_path.as_ref().unwrap());
        copy_dir_recursive(&folder, &dest).unwrap();
        if name == "leaf" {
            super::write_recorded_receipts(&row, &dest, Some(pins)).unwrap();
        }
        atomic_write_file(
            &crate::release_closure::archive_path(&home.data, &row).unwrap(),
            bytes,
        )
        .unwrap();
    }
    let row = pins.resolve("root", false).unwrap();
    let (_temp, folder) = crate::release_closure::unpack(&archives[2].1, &row).unwrap();
    let cid = root_cid.parse().unwrap();
    let signature = bundle_signature_path(&home.data, &cid);
    fs::create_dir_all(signature.parent().unwrap()).unwrap();
    fs::write(
        signature,
        crate::bundle_admission::tests::signed(&root_cid, &fixture_key(&home.data)),
    )
    .unwrap();

    // The root and middle are two-file folder walks. The leaf is named, so
    // its check also reserves the receipt entries. Nine covers all three.
    // Eight stops on the leaf.
    let admit = |max_entries| {
        admit_capsule(
            &home.data,
            CapsuleSource::Folder(&folder),
            AdmissionPolicy::Release { pins, row: &row },
            elastos_bundle_identity::Budget {
                max_entries,
                ..BUNDLE_WALK_BUDGET
            },
            &home.data,
        )
    };
    admit(9).await.unwrap();
    let error = admit(8).await.unwrap_err().to_string();
    assert!(
        error.contains("leaf:")
            && error.contains("bundle_walk_over_budget")
            && (error.contains("entry limit") || error.contains("entries")),
        "{error}"
    );
}

fn fixture_key(data: &Path) -> ed25519_dalek::SigningKey {
    let bytes = fs::read(data.join("fixture-key.bin")).unwrap();
    let seed: [u8; 32] = bytes.try_into().unwrap();
    ed25519_dalek::SigningKey::from_bytes(&seed)
}

fn sign_fixture_digests(data: &Path) {
    let mut seed = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut seed);
    sign_fixture_digests_with_seed(data, &seed);
}

/// The production signer shapes the release. Each digest it writes is signed
/// here, with the workspace Ed25519 key, and the 64-byte signature is written
/// back. The child never receives the seed.
fn sign_fixture_digests_with_seed(data: &Path, seed: &[u8; 32]) {
    let key = ed25519_dalek::SigningKey::from_bytes(seed);
    let key_path = data.join("fixture-key.bin");
    fs::write(&key_path, seed).unwrap();
    let mut permissions = fs::metadata(&key_path).unwrap().permissions();
    permissions.set_mode(0o600);
    fs::set_permissions(&key_path, permissions).unwrap();
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let mut child = Command::new("python3")
        .arg(repo.join("elastos/crates/elastos-server/tests/fixtures/release-closure-signer.py"))
        .arg(repo.join("scripts/release-signer.py"))
        .arg(data)
        .arg(hex::encode(key.verifying_key().to_bytes()))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut signer_in = child.stdin.take().unwrap();
    let mut signer_out = child.stdout.take().unwrap();
    let mut signer_err = child.stderr.take().unwrap();
    let errors = std::thread::spawn(move || {
        let mut buffer = Vec::new();
        signer_err.read_to_end(&mut buffer).unwrap();
        buffer
    });
    let mut signatures = 0usize;
    while let Some(digest) = read_fixture_digest(&mut signer_out) {
        let signature = key.sign(&digest);
        signer_in.write_all(&signature.to_bytes()).unwrap();
        signer_in.flush().unwrap();
        signatures += 1;
    }
    drop(signer_in);
    let status = child.wait().unwrap();
    let errors = errors.join().unwrap();
    assert!(status.success(), "{}", String::from_utf8_lossy(&errors));
    assert!(signatures > 0, "fixture signer produced no signature");
}

fn read_fixture_digest(source: &mut impl Read) -> Option<[u8; 32]> {
    let mut digest = [0u8; 32];
    let mut filled = 0usize;
    while filled < digest.len() {
        match source.read(&mut digest[filled..]) {
            Ok(0) if filled == 0 => return None,
            Ok(0) => panic!("fixture signer closed during a digest"),
            Ok(count) => filled += count,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => panic!("fixture signer read failed: {error}"),
        }
    }
    Some(digest)
}

fn fixture_fetch(files: HashMap<String, Vec<u8>>) -> crate::update::FetchFn {
    Box::new(move |cid| {
        let bytes = files.get(&cid).cloned();
        Box::pin(async move { bytes.ok_or_else(|| anyhow::anyhow!("fixture CID missing: {cid}")) })
    })
}

#[tokio::test]
async fn a_release_installs_the_six_carrier_capsules() {
    let six = [
        "browser",
        "library",
        "archive-manager",
        "gba-emulator",
        "elacity-player",
        "ipfs-provider",
    ];
    let providers = [
        "object-provider",
        "browser-engine-adapter",
        "exit-provider",
        "net-provider",
        "wallet-provider",
        "ipfs-provider",
    ];
    let mut archives = Vec::new();
    for name in six
        .iter()
        .chain(providers.iter())
        .copied()
        .collect::<std::collections::BTreeSet<_>>()
    {
        let source = crate::api::capsule_inventory::development_capsule_dir(name);
        let bytes = fs::read(source.join("capsule.json")).unwrap();
        let manifest: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let folder = scratch.path().join("pkg");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("capsule.json"), &bytes).unwrap();
        for directory in ["browser", "icons"] {
            let assets = source.join(directory);
            if assets.is_dir() {
                copy_dir_recursive(&assets, &folder.join(directory)).unwrap();
            }
        }
        let entrypoint = folder.join(manifest["entrypoint"].as_str().unwrap());
        if !providers.contains(&name) {
            // A sealed app has its program, built from its source, and no page.
            if manifest["execution"] == "component" {
                let (_, program) = crate::runtime::tests::shipped_guest(name);
                fs::write(&entrypoint, program).unwrap();
            }
            assert!(entrypoint.is_file());
        }
        archives.push((name.to_owned(), pack_tree(&folder, "pkg")));
    }
    let (home, _, served) = signed_closure_fixture(&archives, &providers, &six);
    transport::FILES
        .scope(
            served,
            run_with_data_dir(
                home.data.clone(),
                Some("fixture".into()),
                Vec::new(),
                Vec::new(),
                false,
                false,
                None,
            ),
        )
        .await
        .unwrap();
    for name in six {
        let dest = home.data.join("capsules").join(name);
        assert!(dest.join("capsule.json").is_file(), "{name}");
        verify_installed_release_capsule(&home.data, name, &dest).unwrap();
    }
}

#[tokio::test]
async fn a_signed_dependency_archive_mismatch_is_named_and_writes_nothing() {
    let root = pack_manifest(
        &closure_manifest("root", &["dep"]),
        &[("payload.bin", b"root")],
    );
    let dep = pack_manifest(&closure_manifest("dep", &[]), &[("payload.bin", b"dep")]);
    let (home, admission, mut served) = signed_closure_fixture(
        &[("root".into(), root.clone()), ("dep".into(), dep.clone())],
        &[],
        &[],
    );
    // A gzip timestamp changes archive bytes without changing length or files.
    // Extraction and the bundle walk still pass if the archive hash check is removed.
    let mut altered = dep.clone();
    altered[4] ^= 1;
    served.insert(catalog_head_cid(&dep).unwrap(), altered);
    let row = admission
        .pins
        .as_ref()
        .unwrap()
        .resolve("root", false)
        .unwrap();
    let row = admission.row("root", row.info()).unwrap();
    let before = tree_snapshot(&home.data);
    let error = extract_release_tarball(
        &home.data,
        &home.data,
        &root,
        &home.data.join("capsules/root"),
        &row,
        Some(&fixture_fetch(served)),
    )
    .await
    .unwrap_err();
    let text = format!("{error:#}");
    assert!(
        text.contains("dep") && text.contains("bundle_release_bytes"),
        "{text}"
    );
    assert_eq!(tree_snapshot(&home.data), before);
}

async fn install_and_start_depth(graph: &[(&str, &[&str])]) {
    let archives: Vec<_> = graph
        .iter()
        .map(|(name, deps)| {
            (
                (*name).to_owned(),
                pack_manifest(
                    &closure_manifest(name, deps),
                    &[("payload.bin", name.as_bytes())],
                ),
            )
        })
        .collect();
    let (home, admission, mut served) = signed_closure_fixture(&archives, &[], &[]);
    // The supplied root archive is already walked; a back-edge may not fetch it.
    served.remove(&catalog_head_cid(&archives[0].1).unwrap());
    let pins = admission.pins.as_ref().unwrap();
    let row = pins.resolve(graph[0].0, false).unwrap();
    let row = admission.row(row.name(), row.info()).unwrap();
    let dest = home.data.join(row.info().install_path.as_ref().unwrap());
    let before = tree_snapshot(&home.data);
    let install = extract_release_tarball(
        &home.data,
        &home.data,
        &archives[0].1,
        &dest,
        &row,
        Some(&fixture_fetch(served)),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(install.contains("bundle_closure_too_deep"), "{install}");
    assert_eq!(tree_snapshot(&home.data), before);
    for (name, bytes) in &archives {
        let row = pins.resolve(name, false).unwrap();
        let (_temp, folder) = crate::release_closure::unpack(bytes, &row).unwrap();
        let installed = home.data.join(row.info().install_path.as_ref().unwrap());
        copy_dir_recursive(&folder, &installed).unwrap();
        // The signed folder includes the receipts the record hashes. The
        // refusal under test is the closure depth, not a missing receipt.
        write_recorded_receipts(&row, &installed, row.pins.as_deref()).unwrap();
        atomic_write_file(
            &crate::release_closure::archive_path(&home.data, &row).unwrap(),
            bytes,
        )
        .unwrap();
    }
    let start = crate::bundle_admission::verify_bundle_closure(
        &dest,
        &release_trust(&home.data).unwrap(),
        crate::bundle_admission::BUNDLE_WALK_BUDGET,
        Some(&home.data),
        crate::bundle_admission::RequirementRelease::Pins(pins),
    )
    .unwrap_err()
    .to_string();
    assert_eq!(install, start);
}

#[tokio::test]
async fn an_install_cycle_is_the_start_refusal() {
    install_and_start_depth(&[("root", &["x"]), ("x", &["a"]), ("a", &["x"])]).await;
}

#[tokio::test]
async fn an_install_cycle_including_its_root_is_the_start_refusal() {
    install_and_start_depth(&[("root", &["x"]), ("x", &["root"])]).await;
}

#[tokio::test]
async fn an_install_depth_six_diamond_is_the_start_refusal() {
    install_and_start_depth(&[
        ("root", &["x", "a"]),
        ("x", &["y"]),
        ("y", &["z"]),
        ("z", &[]),
        ("a", &["b"]),
        ("b", &["x"]),
    ])
    .await;
}

#[test]
fn a_listed_capsule_without_a_manifest_is_refused_before_it_is_written() {
    let archive = pack_manifest(&closure_manifest("root", &[]), &[("payload.bin", b"root")]);
    let (home, _, _) = signed_closure_fixture(&[("root".into(), archive)], &[], &[]);
    let bare = tempfile::tempdir().unwrap();
    fs::write(bare.path().join("payload.bin"), b"bare").unwrap();
    let before = tree_snapshot(&home.data);
    let error = publish_checked_dir(
        &home.data,
        bare.path(),
        &home.data.join("capsules/root"),
        crate::bundle_admission::BUNDLE_WALK_BUDGET,
    )
    .unwrap_err();
    assert!(
        error.to_string().contains("capsule.json is missing"),
        "{error:#}"
    );
    assert_eq!(tree_snapshot(&home.data), before);
}

/// A signed by-CID dependency cannot replace the installed release records.
#[test]
fn a_pre_records_home_refuses_a_by_cid_dependency_until_updated() {
    let home = crate::installed_release::tests::Fixture::new();
    let release = fs::read(elastos_common::localhost::publisher_release_manifest_path(
        &home.data,
    ))
    .unwrap();
    let envelope: serde_json::Value = serde_json::from_slice(&release).unwrap();
    assert!(envelope["payload"].get("capsule_records").is_none());
    let error = installed_release_pins(&home.data).err().unwrap();
    assert!(error.is::<crate::capsule_record::UpdateRequired>());
    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("capsule.json"),
        serde_json::to_vec(&closure_manifest("dep", &["loose"])).unwrap(),
    )
    .unwrap();
    fs::write(temp.path().join("payload.bin"), b"dep").unwrap();
    let cid = crate::stage_cmd::bundle_cid(temp.path()).unwrap();
    let parsed = cid.parse().unwrap();
    copy_dir_recursive(
        temp.path(),
        &crate::bundle_admission::bundle_slot(&home.data, &parsed),
    )
    .unwrap();
    fs::write(
        crate::bundle_admission::bundle_signature_path(&home.data, &parsed),
        crate::bundle_admission::tests::signed(&cid, &crate::bundle_admission::tests::key(71)),
    )
    .unwrap();
    let root = tempfile::tempdir().unwrap();
    let mut manifest = closure_manifest("root", &[]);
    manifest["requires"] = serde_json::json!([{
        "name": "dep",
        "kind": "capsule",
        "cid": cid
    }]);
    fs::write(
        root.path().join("capsule.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    fs::write(root.path().join("payload.bin"), b"root").unwrap();
    let dest = home.data.join("capsules/root");
    let before = tree_snapshot(&home.data);
    let error = publish_checked_dir(
        &home.data,
        root.path(),
        &dest,
        crate::bundle_admission::BUNDLE_WALK_BUDGET,
    )
    .unwrap_err();
    let text = format!("{error:#}");
    assert!(
        error.is::<crate::capsule_record::UpdateRequired>()
            && text.contains("predates signed capsule records"),
        "{text}"
    );
    assert!(!dest.exists(), "{}", dest.display());
    assert_eq!(tree_snapshot(&home.data), before);
}

/// A legacy capsule tarball on a pre-records Home is the update refusal.
/// The extracted tree is not published.
#[tokio::test]
async fn a_pre_records_home_does_not_publish_a_legacy_capsule_tarball() {
    let archive = pack_manifest(&closure_manifest("root", &[]), &[("payload.bin", b"root")]);
    let home = crate::installed_release::tests::Fixture::new();
    let info: PlatformInfo = serde_json::from_value(serde_json::json!({
        "release_path": "root.tar.gz",
        "install_path": "capsules/root",
        "extract_path": "pkg",
        "checksum": format!("sha256:{:x}", sha2::Sha256::digest(&archive))
    }))
    .unwrap();
    let row = crate::capsule_record::AdmittedRow::for_test("root", &info);
    let dest = home.data.join("capsules/root");
    let before = tree_snapshot(&home.data);
    let error = extract_release_tarball(&home.data, &home.data, &archive, &dest, &row, None)
        .await
        .unwrap_err();
    let text = format!("{error:#}");
    assert!(
        error.is::<crate::capsule_record::UpdateRequired>()
            && text.contains("predates signed capsule records"),
        "{text}"
    );
    assert!(!dest.exists(), "{}", dest.display());
    assert_eq!(tree_snapshot(&home.data), before);
}

#[test]
fn a_failed_tool_copy_preserves_the_install_cid() {
    let data = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    let dest = data.path().join("tool");
    fs::create_dir(&dest).unwrap();
    let record = install_cid_record(&dest).unwrap();
    fs::write(&record, b"keep").unwrap();
    // A FIFO is refused by the existing copy gate after manifest absence.
    let fifo = source.path().join("fifo");
    assert!(Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap()
        .success());
    assert!(publish_checked_dir(
        data.path(),
        source.path(),
        &dest,
        crate::bundle_admission::BUNDLE_WALK_BUDGET
    )
    .is_err());
    assert_eq!(fs::read(record).unwrap(), b"keep");
}

#[tokio::test]
async fn a_release_on_demand_install_materializes_its_dependency() {
    let root = pack_manifest(
        &closure_manifest("root", &["dep"]),
        &[("payload.bin", b"root")],
    );
    let dep = pack_manifest(&closure_manifest("dep", &[]), &[("payload.bin", b"dep")]);
    let (home, _, served) =
        signed_closure_fixture(&[("root".into(), root), ("dep".into(), dep)], &[], &[]);
    let result = transport::FILES
        .scope(
            served,
            ensure_capsule_component_for_home_launch(&home.data, "root"),
        )
        .await;
    assert_eq!(result.unwrap().status, "materialized");
    for name in ["root", "dep"] {
        verify_installed_release_capsule(&home.data, name, &home.data.join("capsules").join(name))
            .unwrap();
    }
    fs::write(
        home.data.join("capsules/dep/payload.bin"),
        b"tampered with receipt intact",
    )
    .unwrap();
    let pins = installed_release_pins(&home.data).unwrap().unwrap();
    let error = crate::bundle_admission::verify_bundle_closure(
        &home.data.join("capsules/root"),
        &release_trust(&home.data).unwrap(),
        crate::bundle_admission::BUNDLE_WALK_BUDGET,
        Some(&home.data),
        crate::bundle_admission::RequirementRelease::Pins(&pins),
    )
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("bundle_release_bytes") && error.contains("dep"),
        "{error}"
    );
}

#[tokio::test]
async fn home_media_installs_by_default_and_survives_the_change_from_optional() {
    let manifest: ComponentsManifest =
        serde_json::from_str(include_str!("../../../../../components.json")).unwrap();
    let profile = resolve_components(&manifest, Some("home"), &[], &[]).unwrap();
    let names = ["media-viewer", "gba-emulator", "gba-nonogram"];
    assert!(!profile.iter().any(|name| name == "gba-ucity"));
    let program = wat::parse_str(include_str!(
        "../../../../tests/fixtures/components/v2-resident.wat"
    ))
    .unwrap();
    let mut archives = Vec::new();
    for name in names {
        assert!(profile.iter().any(|item| item == name));
        let root = crate::api::capsule_inventory::development_capsule_dir(name);
        let card: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join("capsule.json")).unwrap()).unwrap();
        let entry = card["entrypoint"].as_str().unwrap();
        let archive = if name == "gba-nonogram" {
            pack_tree(&root, "pkg")
        } else {
            pack_manifest(&card, &[(entry, &program)])
        };
        archives.push((name.to_owned(), archive));
    }
    let seed = Some([71; 32]);
    let candidate = || {
        signed_closure_with_paths(
            &archives,
            &[],
            &names,
            seed,
            &[],
            &[],
            ClosureExtras {
                home_profile: true,
                ..ClosureExtras::default()
            },
        )
    };
    let (fresh, _, served) = candidate();
    let check = |data: &Path| {
        for name in names {
            let folder = data.join("capsules").join(name);
            verify_installed_release_capsule(data, name, &folder).unwrap();
        }
        assert!(!data.join("capsules/gba-ucity").exists());
    };
    transport::FILES
        .scope(
            served,
            run_with_data_dir(fresh.data.clone(), None, vec![], vec![], false, false, None),
        )
        .await
        .unwrap();
    check(&fresh.data);
    let rom = fs::read(fresh.data.join("capsules/gba-nonogram/nonogram.gba")).unwrap();
    let game = hex::encode(sha2::Sha256::digest(&rom));
    let owner = crate::auth::r4_fixture::HUMAN_ROOT;
    let folder = format!("{owner}/.AppData/LocalHost/GBA/nonogram");
    for optional in [false, true] {
        let (new, next, served) = candidate();
        let incoming = fs::read(new.data.join("components.json")).unwrap();
        let (old, previous, files) = signed_closure_with_seed(&archives, &[], &[], seed);
        let saves =
            elastos_common::localhost::rooted_localhost_fs_path(&old.data, &folder).unwrap();
        let progress = saves.join(format!("{game}.sav"));
        let state = saves.join(format!("states/{game}.ss1"));
        if optional {
            let with = names.into_iter().map(String::from).collect();
            transport::FILES
                .scope(
                    files,
                    run_with_data_dir(old.data.clone(), None, with, vec![], false, false, None),
                )
                .await
                .unwrap();
            check(&old.data);
            fs::create_dir_all(saves.join("states")).unwrap();
            fs::write(&progress, b"progress").unwrap();
            fs::write(&state, b"state").unwrap();
        } else {
            for name in names {
                assert!(!old.data.join("capsules").join(name).exists());
            }
        }
        let prior = fs::read(old.data.join("components.json")).unwrap();
        let records = crate::capsule_record::UpdateRecords {
            installed: previous.records().cloned(),
            next,
        };
        transport::FILES
            .scope(
                served,
                refresh_installed_components_for_update(
                    &old.data,
                    Some(&prior),
                    &incoming,
                    &detect_platform(),
                    &records,
                ),
            )
            .await
            .unwrap();
        check(&old.data);
        if optional {
            assert_eq!(fs::read(progress).unwrap(), b"progress");
            assert_eq!(fs::read(state).unwrap(), b"state");
        }
    }
}

#[tokio::test]
async fn each_released_game_installs_its_signed_emulator() {
    let viewer: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../capsules/gba-emulator/capsule.json"
    ))
    .unwrap();
    // Home looks at every program of a release, so this one is a real component.
    let program = wat::parse_str(include_str!(
        "../../../../tests/fixtures/components/v2-resident.wat"
    ))
    .unwrap();
    let emulator = pack_manifest(
        &viewer,
        &[(viewer["entrypoint"].as_str().unwrap(), program.as_slice())],
    );
    // The game that ships, and a second one that asks for the same emulator.
    let ships = include_str!("../../../../../capsules/gba-nonogram/capsule.json");
    let second = ships.replace("gba-nonogram", "gba-second");
    for source in [ships, second.as_str()] {
        let game: serde_json::Value = serde_json::from_str(source).unwrap();
        let name = game["name"].as_str().unwrap();
        let archive = pack_manifest(&game, &[(game["entrypoint"].as_str().unwrap(), b"rom")]);
        let (home, _, served) = signed_closure_fixture(
            &[
                (name.into(), archive),
                ("gba-emulator".into(), emulator.clone()),
            ],
            &[],
            &[],
        );
        let installed = transport::FILES
            .scope(
                served,
                ensure_capsule_component_for_home_launch(&home.data, name),
            )
            .await
            .unwrap();
        assert_eq!(installed.status, "materialized");
        for member in [name, "gba-emulator"] {
            let folder = home.data.join("capsules").join(member);
            verify_installed_release_capsule(&home.data, member, &folder).unwrap();
        }
    }
}

/// A missing capsule's first Home launch is refused when the signed record's
/// bundle CID is not the folder the archive and its receipts produce.
#[tokio::test]
async fn a_first_launch_refuses_a_wrong_record_bundle_cid() {
    let root = pack_manifest(&closure_manifest("root", &[]), &[("payload.bin", b"root")]);
    let (home, _, served) = signed_closure_with_paths(
        &[("root".into(), root)],
        &[],
        &[],
        None,
        &[],
        &[("root", crate::bundle_admission::tests::CID_A)],
        ClosureExtras::default(),
    );
    let error = transport::FILES
        .scope(
            served,
            ensure_capsule_component_for_home_launch(&home.data, "root"),
        )
        .await
        .unwrap_err();
    let text = format!("{error:#}");
    assert!(
        text.contains("signed capsule record bundle CID") && text.contains("root"),
        "{text}"
    );
    assert!(!home.data.join("capsules/root/capsule.json").is_file());
    assert!(recorded_install_cid(&home.data, &home.data.join("capsules/root")).is_none());
}

/// A dependency the first launch publishes is refused when its signed record
/// names a different bundle CID. The root is not swapped into place.
#[tokio::test]
async fn a_first_launch_refuses_a_dependency_with_a_wrong_record_bundle_cid() {
    let dep = pack_manifest(&closure_manifest("dep", &[]), &[("payload.bin", b"dep")]);
    let root = pack_manifest(
        &closure_manifest("root", &["dep"]),
        &[("payload.bin", b"root")],
    );
    let (home, _, served) = signed_closure_with_paths(
        &[("root".into(), root), ("dep".into(), dep)],
        &[],
        &[],
        None,
        &[],
        &[("dep", crate::bundle_admission::tests::CID_A)],
        ClosureExtras::default(),
    );
    let error = transport::FILES
        .scope(
            served,
            ensure_capsule_component_for_home_launch(&home.data, "root"),
        )
        .await
        .unwrap_err();
    let text = format!("{error:#}");
    assert!(
        text.contains("bundle_cid_mismatch") && text.contains("dep"),
        "{text}"
    );
    assert!(
        !home.data.join("capsules/root/capsule.json").is_file(),
        "the root was published after its dependency's bundle CID was refused"
    );
    assert!(!home.data.join("capsules/dep/capsule.json").is_file());
    assert!(recorded_install_cid(&home.data, &home.data.join("capsules/root")).is_none());
    assert!(recorded_install_cid(&home.data, &home.data.join("capsules/dep")).is_none());
}

/// A staged update is refused when its folder differs from
/// the signed record's bundle CID. The installed tree is left in place.
#[tokio::test]
async fn a_staged_update_refuses_a_wrong_record_bundle_cid() {
    let root = pack_manifest(&closure_manifest("root", &[]), &[("payload.bin", b"root")]);
    let (home, mut admission, served) = signed_closure_fixture(&[("root".into(), root)], &[], &[]);
    let bytes = fs::read(home.data.join("components.json")).unwrap();
    fs::create_dir_all(home.data.join("capsules/root")).unwrap();
    fs::write(home.data.join("capsules/root/capsule.json"), b"{}").unwrap();
    let before = tree_snapshot(&home.data);
    let pins = admission.pins.as_ref().unwrap().clone();
    let release_path = pins
        .resolve("root", false)
        .unwrap()
        .info()
        .release_path
        .clone()
        .unwrap();
    admission.pins = Some(std::sync::Arc::new(pins.rebind_bundle_cid(
        "root",
        &release_path,
        crate::bundle_admission::tests::CID_A,
    )));
    let error = stage_update_support(
        &home.data,
        &bytes,
        &bytes,
        &detect_platform(),
        &crate::capsule_record::UpdateRecords {
            installed: admission.records().cloned(),
            next: admission,
        },
        &fixture_fetch(served),
        &mut IdleOwner,
    )
    .await
    .unwrap_err();
    let text = format!("{error:#}");
    assert!(
        text.contains("signed capsule record bundle CID") && text.contains("root"),
        "{text}"
    );
    assert_eq!(tree_snapshot(&home.data), before);
}

fn archive_tool_manifest() -> serde_json::Value {
    serde_json::json!({
        "schema":"elastos.capsule/v1","name":"archive-tool","version":"0.1.0",
        "role":"content","type":"data","projections":["content"],"entrypoint":"ipfs"
    })
}

fn rebind_pins(admission: &mut crate::capsule_record::Admission, name: &str, release_path: &str) {
    let pins = admission.pins.as_ref().unwrap().clone();
    admission.pins = Some(std::sync::Arc::new(pins.rebind_bundle_cid(
        name,
        release_path,
        crate::bundle_admission::tests::CID_A,
    )));
}

/// Upstream host archives carry capsule.json without becoming capsule-store
/// members. Update and repair judge the signed archive, not a libexec closure.
#[tokio::test]
async fn judge_staged_capsule_accepts_libexec_upstream_manifests() {
    for name in ["llama-server", "python3", "node"] {
        let archive = pack_manifest(&closure_manifest(name, &[]), &[("tool", b"upstream")]);
        let install_path = format!("libexec/{name}");
        let (home, admission, _) = signed_closure_with_paths(
            &[(name.into(), archive.clone())],
            &[],
            &[],
            None,
            &[(name, &install_path)],
            &[],
            ClosureExtras::default(),
        );
        let pins = admission.pins.as_deref().unwrap();
        let manifest: ComponentsManifest =
            serde_json::from_slice(&fs::read(home.data.join("components.json")).unwrap()).unwrap();
        let info = resolve_platform_info(&manifest.external[name], &detect_platform()).unwrap();
        let row = admission.row(name, info).unwrap();
        let stage = tempfile::tempdir().unwrap();
        let folder = stage.path().join(&install_path);
        let (_temp, unpacked) = crate::release_closure::unpack(&archive, &row).unwrap();
        copy_dir_recursive(&unpacked, &folder).unwrap();
        assert!(folder.join("capsule.json").is_file());
        assert!(!pins.member(stage.path(), &folder));
        let records = crate::capsule_record::UpdateRecords {
            installed: admission.records().cloned(),
            next: admission,
        };
        judge_staged_capsule(
            &home.data,
            stage.path(),
            name,
            &row,
            &install_path,
            &records,
        )
        .await
        .unwrap();
        let wrong_path = format!("libexec/{name}-other");
        let error =
            judge_staged_capsule(&home.data, stage.path(), name, &row, &wrong_path, &records)
                .await
                .unwrap_err();
        assert!(
            error.to_string().contains("signed host row or destination"),
            "{error:#}"
        );
        let changed = row.with_install_path(&wrong_path);
        assert!(judge_staged_capsule(
            &home.data,
            stage.path(),
            name,
            &changed,
            &install_path,
            &records
        )
        .await
        .is_err());
    }
}

/// Initial install and update extraction use the same non-capsule ownership
/// rule as the staged judge, even when upstream ships a capsule manifest.
#[tokio::test]
async fn extract_release_tarball_accepts_libexec_upstream_manifests() {
    for name in ["python3", "node", "llama-server"] {
        let archive = pack_manifest(&closure_manifest(name, &[]), &[("tool", b"upstream")]);
        let install_path = format!("libexec/{name}");
        let archive_cid = catalog_head_cid(&archive).unwrap();
        let (home, admission, _) = signed_closure_with_paths(
            &[(name.into(), archive.clone())],
            &[],
            &[],
            None,
            &[(name, &install_path)],
            &[(name, &archive_cid)],
            ClosureExtras::default(),
        );
        let row = admission
            .pins
            .as_deref()
            .unwrap()
            .resolve(name, true)
            .unwrap();
        let row = admission.row(name, row.info()).unwrap();
        let dest = home.data.join(&install_path);
        extract_release_tarball(&home.data, &home.data, &archive, &dest, &row, None)
            .await
            .unwrap();
        assert_eq!(fs::read(dest.join("tool")).unwrap(), b"upstream");
        assert!(!dest.join(".elastos-executable-sha256").exists());
        // Update uses the same admitted extraction, replacing the old tree.
        fs::write(dest.join("tool"), b"old version").unwrap();
        extract_release_tarball(&home.data, &home.data, &archive, &dest, &row, None)
            .await
            .unwrap();
        assert_eq!(fs::read(dest.join("tool")).unwrap(), b"upstream");
        let wrong_dest = home.data.join(format!("libexec/{name}-other"));
        assert!(
            extract_release_tarball(&home.data, &home.data, &archive, &wrong_dest, &row, None)
                .await
                .is_err()
        );
        assert!(!wrong_dest.exists());
        let mut corrupt = archive.clone();
        corrupt[0] ^= 1;
        assert!(
            extract_release_tarball(&home.data, &home.data, &corrupt, &dest, &row, None)
                .await
                .is_err()
        );
        assert_eq!(fs::read(dest.join("tool")).unwrap(), b"upstream");
    }
}

/// Deleting `judge_staged_capsule` stops this test compiling. The install path
/// lives on the component, not the platform row, and a wrong bundle CID is
/// still refused.
#[tokio::test]
async fn judge_staged_capsule_refuses_an_inherited_install_path_with_a_wrong_bundle_cid() {
    let root = pack_manifest(&closure_manifest("root", &[]), &[("payload.bin", b"root")]);
    let (home, mut admission, _) = signed_closure_with_paths(
        &[("root".into(), root.clone())],
        &[],
        &[],
        None,
        &[],
        &[],
        ClosureExtras {
            component_install: &["root"],
            archive_tool: None,
            ..ClosureExtras::default()
        },
    );
    let manifest: ComponentsManifest =
        serde_json::from_slice(&fs::read(home.data.join("components.json")).unwrap()).unwrap();
    let component = manifest.external.get("root").unwrap();
    let info = resolve_platform_info(component, &detect_platform()).unwrap();
    assert!(info.install_path.is_none());
    assert_eq!(component.install_path.as_deref(), Some("capsules/root"));
    let release_path = info.release_path.clone().unwrap();
    rebind_pins(&mut admission, "root", &release_path);
    let row = admission.row("root", info).unwrap();
    assert!(row.info().install_path.is_none());
    let stage = tempfile::tempdir().unwrap();
    let folder = stage.path().join("capsules/root");
    let (_temp, unpacked) = crate::release_closure::unpack(&root, &row).unwrap();
    copy_dir_recursive(&unpacked, &folder).unwrap();
    write_recorded_receipts(&row, &folder, admission.pins.as_deref()).unwrap();
    let records = crate::capsule_record::UpdateRecords {
        installed: admission.records().cloned(),
        next: admission,
    };
    let error = judge_staged_capsule(
        &home.data,
        stage.path(),
        "root",
        &row,
        "capsules/root",
        &records,
    )
    .await
    .unwrap_err();
    let text = format!("{error:#}");
    assert!(text.contains("signed capsule record bundle CID"), "{text}");
}

/// Setup installs a root whose install path is inherited. A wrong bundle CID
/// is refused before the folder or the install ledger is published.
#[tokio::test]
async fn a_setup_root_with_an_inherited_install_path_refuses_before_the_install_ledger() {
    let root = pack_manifest(&closure_manifest("root", &[]), &[("payload.bin", b"root")]);
    let (home, mut admission, served) = signed_closure_with_paths(
        &[("root".into(), root)],
        &[],
        &[],
        None,
        &[],
        &[],
        ClosureExtras {
            component_install: &["root"],
            archive_tool: None,
            ..ClosureExtras::default()
        },
    );
    let manifest: ComponentsManifest =
        serde_json::from_slice(&fs::read(home.data.join("components.json")).unwrap()).unwrap();
    let info =
        resolve_platform_info(manifest.external.get("root").unwrap(), &detect_platform()).unwrap();
    assert!(info.install_path.is_none());
    let release_path = info.release_path.clone().unwrap();
    rebind_pins(&mut admission, "root", &release_path);
    let row = admission.row("root", info).unwrap();
    assert!(row.info().install_path.is_none());
    let before = tree_snapshot(&home.data);
    let dest = home.data.join("capsules/root");
    let error = transport::FILES
        .scope(
            served,
            download_component(&home.data, &row, &dest, FirstPartyCarrierContext::Setup),
        )
        .await
        .unwrap_err();
    let text = format!("{error:#}");
    assert!(
        text.contains("signed capsule record bundle CID") && text.contains("root"),
        "{text}"
    );
    assert!(!dest.join("capsule.json").is_file());
    assert!(recorded_install_cid(&home.data, &dest).is_none());
    assert_eq!(tree_snapshot(&home.data), before);
}

/// `elastos setup` installs capsule metadata only after the staged folder
/// matches the signed bundle CID, including the companion executable receipt.
#[tokio::test]
async fn a_setup_metadata_companion_receipt_matches_the_signed_bundle_cid() {
    let tool = pack_manifest(&archive_tool_manifest(), &[("ipfs", b"ipfs-bytes")]);
    let (home, admission, served) = signed_closure_with_paths(
        &[],
        &[],
        &[],
        None,
        &[],
        &[],
        ClosureExtras {
            component_install: &[],
            archive_tool: Some(&tool),
            ..ClosureExtras::default()
        },
    );
    let components: ComponentsManifest =
        serde_json::from_slice(&fs::read(home.data.join("components.json")).unwrap()).unwrap();
    let component = components.external.get("archive-tool").unwrap();
    transport::FILES
        .scope(
            served,
            ensure_component_capsule_metadata(
                &home.data,
                "archive-tool",
                component,
                &detect_platform(),
                &admission,
                FirstPartyCarrierContext::Setup,
            ),
        )
        .await
        .unwrap();
    let dest = home.data.join("capsules/archive-tool");
    let receipt = fs::read_to_string(dest.join(".elastos-executable-sha256")).unwrap();
    assert_eq!(
        receipt,
        format!("{:x}\n", sha2::Sha256::digest(b"ipfs-bytes"))
    );
    assert!(recorded_install_cid(&home.data, &dest).is_some());
}

/// A wrong metadata bundle CID is refused before setup publishes the folder
/// or records its install CID.
#[tokio::test]
async fn a_setup_metadata_wrong_bundle_cid_is_refused_before_the_install_ledger() {
    let tool = pack_manifest(&archive_tool_manifest(), &[("ipfs", b"ipfs-bytes")]);
    let (home, mut admission, served) = signed_closure_with_paths(
        &[],
        &[],
        &[],
        None,
        &[],
        &[],
        ClosureExtras {
            component_install: &[],
            archive_tool: Some(&tool),
            ..ClosureExtras::default()
        },
    );
    rebind_pins(&mut admission, "archive-tool", "archive-tool.tar.gz");
    let components: ComponentsManifest =
        serde_json::from_slice(&fs::read(home.data.join("components.json")).unwrap()).unwrap();
    let component = components.external.get("archive-tool").unwrap();
    let before = tree_snapshot(&home.data);
    let dest = home.data.join("capsules/archive-tool");
    let error = transport::FILES
        .scope(
            served,
            ensure_component_capsule_metadata(
                &home.data,
                "archive-tool",
                component,
                &detect_platform(),
                &admission,
                FirstPartyCarrierContext::Setup,
            ),
        )
        .await
        .unwrap_err();
    let text = format!("{error:#}");
    assert!(
        text.contains("signed capsule record bundle CID") && text.contains("archive-tool"),
        "{text}"
    );
    assert!(!dest.join("capsule.json").is_file());
    assert!(recorded_install_cid(&home.data, &dest).is_none());
    assert_eq!(tree_snapshot(&home.data), before);
}

/// A dependency published by the closure carries the same executable receipt
/// the signer hashed into the metadata folder's bundle CID.
#[tokio::test]
async fn a_published_metadata_dependency_carries_the_executable_receipt() {
    let tool = pack_manifest(&archive_tool_manifest(), &[("ipfs", b"ipfs-bytes")]);
    let root = pack_manifest(
        &closure_manifest("root", &["archive-tool"]),
        &[("payload.bin", b"root")],
    );
    let (home, _, served) = signed_closure_with_paths(
        &[("root".into(), root)],
        &[],
        &[],
        None,
        &[],
        &[],
        ClosureExtras {
            component_install: &[],
            archive_tool: Some(&tool),
            ..ClosureExtras::default()
        },
    );
    transport::FILES
        .scope(
            served,
            ensure_capsule_component_for_home_launch(&home.data, "root"),
        )
        .await
        .unwrap();
    let receipt = fs::read_to_string(
        home.data
            .join("capsules/archive-tool/.elastos-executable-sha256"),
    )
    .unwrap();
    assert_eq!(
        receipt,
        format!("{:x}\n", sha2::Sha256::digest(b"ipfs-bytes"))
    );
    assert!(home.data.join("capsules/root/capsule.json").is_file());
}

/// Each gap in a recorded publish is a repair, not a bundle CID wedge.
/// Stopping before the swap leaves the destination absent. Stopping after the
/// swap and before the archive, or with one receipt absent, puts the capsule
/// on the update plan and the staged replacement carries the receipts.
#[tokio::test]
async fn a_crash_between_recorded_publish_steps_is_repaired() {
    let root = pack_manifest(&closure_manifest("root", &[]), &[("payload.bin", b"root")]);
    let cli = pack_manifest(
        &closure_manifest("home-cli", &[]),
        &[("bin/home-cli", b"home-cli-bytes")],
    );
    let (home, admission, served) = signed_closure_fixture(
        &[
            ("root".into(), root.clone()),
            ("home-cli".into(), cli.clone()),
        ],
        &[],
        &[],
    );
    install_row(&home, &admission, "root", &root, true).await;
    install_row(&home, &admission, "home-cli", &cli, true).await;
    let bytes = fs::read(home.data.join("components.json")).unwrap();
    let records = admission.records().cloned().unwrap();
    let pins = admission.pins.clone().unwrap();
    let planned = |data: &Path| -> Vec<String> {
        let manifest: ComponentsManifest = serde_json::from_slice(&bytes).unwrap();
        let mut next = crate::capsule_record::Admission::listing(Some(records.clone()));
        next.pins = Some(pins.clone());
        let update = crate::capsule_record::UpdateRecords {
            installed: Some(records.clone()),
            next,
        };
        plan_update_support(
            data,
            &manifest,
            &manifest,
            &detect_platform(),
            true,
            &update,
        )
        .unwrap()
        .into_iter()
        .map(|item| item.name.to_string())
        .collect()
    };
    assert!(
        !planned(&home.data).iter().any(|name| name == "root"),
        "a complete folder was planned for repair"
    );

    let row = admission
        .row("root", pins.resolve("root", false).unwrap().info())
        .unwrap();
    let scratch = tempfile::tempdir_in(&home.data).unwrap();
    let staged = scratch.path().join("staged");
    let (_temp, folder) = crate::release_closure::unpack(&root, &row).unwrap();
    write_recorded_receipts(&row, &folder, row.pins.as_deref()).unwrap();
    let unswapped = staged.join("root");
    assert!(
        !unswapped.exists(),
        "a crash while receipts are staged publishes nothing"
    );
    atomic_copy_dir(&folder, &unswapped).unwrap();
    assert!(unswapped.join(".elastos-cid").is_file());
    assert!(unswapped.join(".elastos-artifact-sha256").is_file());
    assert!(
        !crate::release_closure::archive_path(scratch.path(), &row)
            .unwrap()
            .exists(),
        "a crash after the swap has not written the archive yet"
    );
    drop(scratch);

    let restore = |path: &Path, bytes: Vec<u8>| fs::write(path, bytes).unwrap();
    let archive = crate::release_closure::archive_path(&home.data, &row).unwrap();
    let archive_bytes = fs::read(&archive).unwrap();
    fs::remove_file(&archive).unwrap();
    assert!(planned(&home.data).iter().any(|name| name == "root"));
    restore(&archive, archive_bytes);

    for marker in [".elastos-cid", ".elastos-artifact-sha256"] {
        let path = home.data.join("capsules/root").join(marker);
        let saved = fs::read(&path).unwrap();
        fs::remove_file(&path).unwrap();
        assert!(
            planned(&home.data).iter().any(|name| name == "root"),
            "{marker} missing was not planned for repair"
        );
        let (_stage, _paths) = stage_update_support(
            &home.data,
            &bytes,
            &bytes,
            &detect_platform(),
            &crate::capsule_record::UpdateRecords {
                installed: Some(records.clone()),
                next: {
                    let mut next = crate::capsule_record::Admission::listing(Some(records.clone()));
                    next.pins = Some(pins.clone());
                    next
                },
            },
            &fixture_fetch(served.clone()),
            &mut IdleOwner,
        )
        .await
        .unwrap_or_else(|error| panic!("{marker} wedged the update: {error:#}"));
        restore(&path, saved);
        assert!(
            !planned(&home.data).iter().any(|name| name == "root"),
            "{marker} stayed planned after it was restored"
        );
    }

    let executable = home
        .data
        .join("capsules/home-cli/.elastos-executable-sha256");
    let saved = fs::read(&executable).unwrap();
    fs::remove_file(&executable).unwrap();
    assert!(
        planned(&home.data).iter().any(|name| name == "home-cli"),
        "a missing home-cli executable receipt was not planned for repair"
    );
    restore(&executable, saved);
}

#[tokio::test]
async fn an_installed_launch_does_not_take_the_installation_writer() {
    let root = pack_manifest(
        &closure_manifest("root", &["dep"]),
        &[("payload.bin", b"root")],
    );
    let dep = pack_manifest(&closure_manifest("dep", &[]), &[("payload.bin", b"dep")]);
    let (home, _, served) =
        signed_closure_fixture(&[("root".into(), root), ("dep".into(), dep)], &[], &[]);
    let first = transport::FILES
        .scope(
            served,
            ensure_capsule_component_for_home_launch(&home.data, "root"),
        )
        .await
        .unwrap();
    assert_eq!(first.status, "materialized");
    let _held = crate::install_transaction::InstallationGuard::acquire(&home.data).unwrap();
    let second = ensure_capsule_component_for_home_launch(&home.data, "root")
        .await
        .unwrap();
    assert_eq!(second.status, "installed");
    fs::remove_dir_all(home.data.join("capsules/dep")).unwrap();
    let blocked = ensure_capsule_component_for_home_launch(&home.data, "dep")
        .await
        .unwrap_err();
    let text = format!("{blocked:#}");
    assert!(
        text.contains("another writer owns the installation lock"),
        "{text}"
    );
}

/// A Home upgraded from before archives were kept: a root and its dependency
/// installed from the signed records, with no `capsules/.archives` at all.
pub(crate) async fn installed_without_archives() -> (
    crate::installed_release::tests::Fixture,
    crate::capsule_record::Admission,
    HashMap<String, Vec<u8>>,
) {
    let (home, admission, served) = installed_root_and_dep().await;
    let archives = home.data.join("capsules/.archives");
    assert!(archives.is_dir());
    fs::remove_dir_all(&archives).unwrap();
    (home, admission, served)
}

#[tokio::test]
async fn installed_launch_after_v2_cutover_accepts_a_symlinked_data_parent() {
    let (home, _, served) = installed_without_archives().await;
    let alias = tempfile::tempdir().unwrap();
    let parent = alias.path().join("linked");
    std::os::unix::fs::symlink(home.data.parent().unwrap(), &parent).unwrap();
    let data = parent.join(home.data.file_name().unwrap());
    let _archives = transport::FILES
        .scope(
            served,
            crate::release_closure::RestartArchives::prepare(&data),
        )
        .await
        .unwrap();
    verify_installed_launch_closure(&data, "root")
        .await
        .expect("launch must find the same restart archives through a symlinked parent");
}

/// After an update Home fetches the archives before it starts anything, and holds
/// them in its own process. The key keeper starts Wallet, the Library's files and
/// the DID helper in another one, which finds what Home wrote down.
#[tokio::test]
async fn the_key_keeper_finds_the_archives_of_a_restart() {
    use crate::release_closure::{archive_path, restart_copy, RestartArchives};
    const KEEPER_OF: &str = "ELASTOS_TEST_KEEPER_OF_RESTARTED_HOME";
    if let Some(data) = std::env::var_os(KEEPER_OF) {
        crate::key_keeper::be_a_keeper_in_this_test_process();
        verify_installed_launch_closure(Path::new(&data), "root")
            .await
            .expect("the keeper starts no helper");
        return;
    }

    let (home, admission, served) = installed_without_archives().await;
    let _held = transport::FILES
        .scope(served, RestartArchives::prepare(&home.data))
        .await
        .unwrap();
    let test = std::thread::current().name().unwrap().to_owned();
    // `None`: the keeper would start the helper. Else what it says.
    let keeper_refuses = || {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &test, "--nocapture"])
            .env(KEEPER_OF, &home.data)
            .output()
            .unwrap();
        let said = [child.stdout, child.stderr].concat();
        let said = String::from_utf8_lossy(&said).into_owned();
        assert!(said.contains("running 1 test"), "{said}");
        (!child.status.success()).then_some(said)
    };
    let pins = admission.pins.as_ref().unwrap();
    let row = pins.resolve("dep", false).unwrap();
    let path = archive_path(&home.data, &row).unwrap();
    assert!(!path.exists() && restart_copy(&path).is_some());
    assert_eq!(keeper_refuses(), None);

    // Only the signed bytes count, whoever wrote the file, and a link is no file.
    let kept = home
        .data
        .join("release-archives")
        .join(path.file_name().unwrap());
    let signed = fs::read(&kept).unwrap();
    let mut changed = signed.clone();
    changed[0] ^= 1;
    // Another file in the same place: Home still holds the one it wrote.
    fs::remove_file(&kept).unwrap();
    fs::write(&kept, changed).unwrap();
    let said = keeper_refuses().expect("changed bytes");
    assert!(said.contains("Checksum mismatch"), "{said}");
    let elsewhere = home.data.join("elsewhere");
    fs::write(&elsewhere, &signed).unwrap();
    fs::remove_file(&kept).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &kept).unwrap();
    let said = keeper_refuses().expect("a link");
    assert!(said.contains("dep: No such file"), "{said}");

    // Home has moved them to their place, and nothing waits outside any more.
    fs::remove_file(&kept).unwrap();
    fs::write(&kept, &signed).unwrap();
    RestartArchives::publish_for_runtime(&home.data)
        .await
        .unwrap();
    assert!(path.exists() && !kept.exists());
    assert_eq!(keeper_refuses(), None);
}

#[tokio::test]
async fn concurrent_browser_assets_survive_restart_publication() {
    use crate::release_closure::RestartArchives;
    let (home, _, served) = installed_without_archives().await;
    let _archives = transport::FILES
        .scope(served, RestartArchives::prepare(&home.data))
        .await
        .unwrap();

    // Pause a shell's parallel requests between admission and the asset read.
    let mut loads = tokio::task::JoinSet::new();
    for _ in 0..15 {
        let data = home.data.clone();
        loads.spawn(async move { admit_browser_capsule_folder(&data, "root").await.unwrap() });
    }
    let admitted = loads.join_all().await;
    let publish = RestartArchives::publish_for_runtime(&home.data);
    tokio::pin!(publish);
    let early = tokio::time::timeout(std::time::Duration::from_millis(100), &mut publish).await;
    let mut reads = tokio::task::JoinSet::new();
    for asset in admitted {
        let path = asset.data_dir().join("capsules/root/payload.bin");
        reads.spawn(asset.read_asset(path));
    }
    for result in reads.join_all().await {
        assert_eq!(result.unwrap(), b"root");
    }
    match early {
        Ok(result) => result.unwrap(),
        Err(_) => publish.await.unwrap(),
    }
    let asset = admit_browser_capsule_folder(&home.data, "root")
        .await
        .unwrap();
    let path = asset.data_dir().join("capsules/root/payload.bin");
    assert_eq!(asset.read_asset(path).await.unwrap(), b"root");
}

/// A start that ends before every archive arrived keeps what it has, outside
/// `capsules`. The next start fetches only the rest and what is damaged, and
/// nothing is left once the archives are in their place.
#[tokio::test]
async fn a_later_start_fetches_only_the_archives_that_did_not_arrive() {
    use crate::release_closure::{archive_path, RestartArchives};
    for damaged in [false, true] {
        let (home, admission, served) = installed_without_archives().await;
        let pins = admission.pins.as_ref().unwrap();
        let row = |name| pins.resolve(name, false).unwrap();
        let without = |name| {
            let mut files = served.clone();
            files
                .remove(row(name).info().cid.as_ref().unwrap())
                .unwrap();
            files
        };
        let ended = transport::FILES
            .scope(without("root"), RestartArchives::prepare(&home.data))
            .await;
        assert!(ended.is_err());
        let archives = home.data.join("capsules/.archives");
        assert!(!archives.exists());

        let arrived = home.data.join("release-archives");
        let next = if damaged {
            let dep = archive_path(&home.data, &row("dep")).unwrap();
            fs::write(arrived.join(dep.file_name().unwrap()), b"cut off").unwrap();
            served.clone()
        } else {
            without("dep")
        };
        let _archives = transport::FILES
            .scope(next, RestartArchives::prepare(&home.data))
            .await
            .unwrap();
        assert!(!archives.exists());
        verify_installed_launch_closure(&home.data, "root")
            .await
            .unwrap();
        RestartArchives::publish_for_runtime(&home.data)
            .await
            .unwrap();
        for name in ["root", "dep"] {
            let bytes = fs::read(archive_path(&home.data, &row(name)).unwrap()).unwrap();
            verify_release_bytes(name, &bytes, row(name).info()).unwrap();
        }
        assert!(!arrived.exists());
    }
}

/// A far release source costs one wait for several archives, not one for each.
#[tokio::test]
async fn a_start_fetches_several_archives_at_a_time() {
    use crate::release_closure::RestartArchives;
    let (home, _, served) = installed_without_archives().await;
    let most = transport::AT_ONCE
        .scope(Default::default(), async {
            let fetched = transport::FILES.scope(served, RestartArchives::prepare(&home.data));
            let _archives = fetched.await.unwrap();
            transport::AT_ONCE.with(|at_once| at_once.get().1)
        })
        .await;
    assert_eq!(most, 2);
}

#[tokio::test]
async fn gateway_saves_restart_archives_after_the_journal_clears() {
    use crate::install_transaction::{InstallTransaction, InstallationGuard};
    use crate::release_closure::{archive_path, restart_copy, RestartArchives};
    use tokio::time::{sleep, timeout, Duration};

    let (home, admission, served) = installed_without_archives().await;
    let writer = InstallationGuard::acquire(&home.data).unwrap();
    let archives = transport::FILES
        .scope(served, RestartArchives::prepare(&home.data))
        .await
        .unwrap();
    let journal = InstallTransaction::pending_recovery_path(&home.data.join("runtime")).unwrap();
    fs::write(&journal, b"pending").unwrap();
    let cache = home.data.join("capsules/.archives");
    let pins = admission.pins.as_ref().unwrap();
    let server = async {
        sleep(Duration::from_millis(300)).await;
        assert!(!cache.exists());
        fs::remove_file(journal).unwrap();
        sleep(Duration::from_millis(300)).await;
        assert!(!cache.exists());
        drop(writer);
        for name in ["root", "dep"] {
            let row = pins.resolve(name, false).unwrap();
            let path = archive_path(&home.data, &row).unwrap();
            while restart_copy(&path).is_some() {
                sleep(Duration::from_millis(20)).await;
            }
            verify_release_bytes(name, &fs::read(path).unwrap(), row.info()).unwrap();
        }
    };
    timeout(Duration::from_secs(10), archives.serve(server))
        .await
        .expect("the running gateway must save archives without a Runtime request");
}

#[tokio::test]
async fn runtime_publishes_after_the_installation_writer_releases() {
    use crate::install_transaction::InstallationGuard;
    use crate::release_closure::{archive_path, restart_copy, RestartArchives};
    use tokio::time::{sleep, timeout, Duration};

    let (home, admission, served) = installed_without_archives().await;
    let writer = InstallationGuard::acquire(&home.data).unwrap();
    let _archives = transport::FILES
        .scope(served, RestartArchives::prepare(&home.data))
        .await
        .unwrap();
    let finish_restart = async {
        sleep(Duration::from_secs(1)).await;
        assert!(!home.data.join("capsules/.archives").exists());
        let asset = admit_browser_capsule_folder(&home.data, "root")
            .await
            .unwrap();
        let path = asset.data_dir().join("capsules/root/payload.bin");
        assert_eq!(asset.read_asset(path).await.unwrap(), b"root");
        drop(writer);
    };
    let publish = RestartArchives::publish_for_runtime(&home.data);
    let (result, ()) = timeout(Duration::from_secs(10), async {
        tokio::join!(publish, finish_restart)
    })
    .await
    .expect("Home must remain readable while Runtime waits for the writer");
    result.unwrap();
    let pins = admission.pins.unwrap();
    for name in ["root", "dep"] {
        let row = pins.resolve(name, false).unwrap();
        let path = archive_path(&home.data, &row).unwrap();
        assert!(restart_copy(&path).is_none());
        verify_release_bytes(name, &fs::read(path).unwrap(), row.info()).unwrap();
    }
}

fn assert_publication_deadline(elapsed: std::time::Duration) {
    use std::time::Duration;
    // Tokio rounds the deadline up to the next millisecond.
    let budget = Duration::from_secs(20);
    assert!(
        (budget..=budget + Duration::from_millis(1)).contains(&elapsed),
        "{elapsed:?}"
    );
}

#[tokio::test]
async fn runtime_publication_caps_an_attempt_waiting_for_the_archive_gate() {
    use crate::release_closure::RestartArchives;
    use tokio::time::{timeout, Duration, Instant};

    let (home, _, served) = installed_without_archives().await;
    let _archives = transport::FILES
        .scope(served, RestartArchives::prepare(&home.data))
        .await
        .unwrap();
    let gate = RestartArchives::cutover_gate(&fs::canonicalize(&home.data).unwrap()).unwrap();
    let _reader = gate.read().await;
    tokio::time::pause();
    let start = Instant::now();
    let error = timeout(
        Duration::from_secs(21),
        RestartArchives::publish_for_runtime(&home.data),
    )
    .await
    .expect("even the first attempt must finish within the publication budget")
    .unwrap_err();
    assert_publication_deadline(start.elapsed());
    assert_eq!(
        error.downcast_ref::<std::io::Error>().map(|err| err.kind()),
        Some(std::io::ErrorKind::TimedOut)
    );
    assert!(!home.data.join("capsules/.archives").exists());
}

#[tokio::test]
async fn runtime_publication_skips_a_retry_that_wakes_after_the_deadline() {
    use crate::install_transaction::InstallationGuard;
    use crate::release_closure::RestartArchives;
    use tokio::time::{advance, timeout, Duration};

    let (home, _, served) = installed_without_archives().await;
    let _archives = transport::FILES
        .scope(served, RestartArchives::prepare(&home.data))
        .await
        .unwrap();
    let writer = InstallationGuard::acquire(&home.data).unwrap();
    tokio::time::pause();
    let publish = RestartArchives::publish_for_runtime(&home.data);
    tokio::pin!(publish);
    timeout(Duration::from_millis(500), &mut publish)
        .await
        .expect_err("the writer still owns the lock");
    // The writer released while the task was off the executor.
    drop(writer);
    advance(Duration::from_secs(20)).await;
    let error = publish.await.unwrap_err();
    assert_eq!(
        error.to_string(),
        "another writer owns the installation lock"
    );
    assert!(!home.data.join("capsules/.archives").exists());
}

#[tokio::test]
async fn runtime_returns_would_block_at_the_publication_deadline() {
    check_runtime_publication_deadline(false).await;
}

#[tokio::test]
async fn runtime_shares_one_publication_deadline_across_journal_and_lock() {
    check_runtime_publication_deadline(true).await;
}

async fn check_runtime_publication_deadline(journal_first: bool) {
    use crate::install_transaction::{InstallTransaction, InstallationGuard};
    use crate::release_closure::RestartArchives;
    use tokio::time::{timeout_at, Duration, Instant};

    let (home, _, served) = installed_without_archives().await;
    let _archives = transport::FILES
        .scope(served, RestartArchives::prepare(&home.data))
        .await
        .unwrap();
    let journal = InstallTransaction::pending_recovery_path(&home.data.join("runtime")).unwrap();
    tokio::time::pause();
    let start = Instant::now();
    let publish = RestartArchives::publish_for_runtime(&home.data);
    tokio::pin!(publish);
    if journal_first {
        fs::write(&journal, b"pending").unwrap();
        timeout_at(start + Duration::from_secs(15), &mut publish)
            .await
            .expect_err("Runtime must wait while the journal is pending");
    }
    let _writer = InstallationGuard::acquire(&home.data).unwrap();
    if journal_first {
        fs::remove_file(journal).unwrap();
    }
    let error = timeout_at(start + Duration::from_secs(21), publish)
        .await
        .expect("one deadline for both waits")
        .unwrap_err();
    assert_eq!(
        error.downcast_ref::<std::io::Error>().map(|err| err.kind()),
        Some(std::io::ErrorKind::WouldBlock),
        "{error:#}"
    );
    assert_eq!(
        error.to_string(),
        "another writer owns the installation lock"
    );
    assert_publication_deadline(start.elapsed());
    assert!(!home.data.join("capsules/.archives").exists());
}

#[tokio::test]
async fn managed_runtime_admits_documents_after_v2_cutover() {
    check_documents_after_cutover(true).await;
}

#[tokio::test]
async fn gateway_exit_without_runtime_keeps_documents_after_v2_cutover() {
    check_documents_after_cutover(false).await;
}

async fn check_documents_after_cutover(start_runtime: bool) {
    use crate::release_closure::RestartArchives;
    const CHILD_DATA: &str = "ELASTOS_TEST_CUTOVER_RUNTIME_DATA";
    if let Some(data) = std::env::var_os(CHILD_DATA) {
        let data = PathBuf::from(data);
        let folder = data.join("capsules/documents");
        verify_installed_release_capsule(&data, "documents", &folder)
            .expect("the managed Runtime must admit Documents without restarting Home");
        fs::write(folder.join("documents.component.wasm"), b"changed").unwrap();
        assert!(verify_installed_release_capsule(&data, "documents", &folder).is_err());
        println!("Documents admitted and changed folder refused");
        return;
    }

    let manifest = serde_json::from_slice(include_bytes!(
        "../../../../../capsules/documents/capsule.json"
    ))
    .unwrap();
    let documents = pack_manifest(&manifest, &[("documents.component.wasm", b"fixture")]);
    let (home, admission, served) = signed_closure_fixture(
        &[("documents".into(), documents.clone())],
        &[],
        &["documents"],
    );
    install_row(&home, &admission, "documents", &documents, true).await;
    let cache = home.data.join("capsules/.archives");
    fs::remove_dir_all(&cache).unwrap();
    let writer = crate::install_transaction::InstallationGuard::acquire(&home.data).unwrap();
    let archives = transport::FILES
        .scope(served, RestartArchives::prepare(&home.data))
        .await
        .unwrap();
    verify_installed_launch_closure(&home.data, "documents")
        .await
        .unwrap();
    if start_runtime {
        tokio::time::pause();
        assert!(RestartArchives::publish_for_runtime(&home.data)
            .await
            .is_err());
        tokio::time::resume();
    }
    assert!(!cache.exists());
    drop(writer);

    if start_runtime {
        RestartArchives::publish_for_runtime(&home.data)
            .await
            .unwrap();
    } else {
        archives.serve(std::future::ready(())).await;
    }
    let output = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            std::thread::current().name().unwrap(),
            "--nocapture",
        ])
        .env(CHILD_DATA, &home.data)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("Documents admitted and changed folder refused"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[tokio::test]
async fn restart_archives_require_a_clear_journal_and_signed_bytes() {
    use crate::release_closure::{archive_path, restart_copy, RestartArchives};
    use std::os::unix::fs::FileExt as _;
    let (home, admission, served) = installed_without_archives().await;
    let _archives = transport::FILES
        .scope(served, RestartArchives::prepare(&home.data))
        .await
        .unwrap();
    let journal = crate::install_transaction::InstallTransaction::pending_recovery_path(
        &home.data.join("runtime"),
    )
    .unwrap();
    fs::write(&journal, b"pending").unwrap();
    tokio::time::pause();
    let start = tokio::time::Instant::now();
    let error = RestartArchives::publish_for_runtime(&home.data)
        .await
        .unwrap_err();
    assert_publication_deadline(start.elapsed());
    tokio::time::resume();
    assert!(
        format!("{error:#}").contains("requires recovery"),
        "{error:#}"
    );
    let cache = home.data.join("capsules/.archives");
    assert!(!cache.exists());
    fs::remove_file(journal).unwrap();

    let outside = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(outside.path(), &cache).unwrap();
    assert!(RestartArchives::publish_for_runtime(&home.data)
        .await
        .is_err());
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
    fs::remove_file(&cache).unwrap();

    let pins = admission.pins.as_ref().unwrap();
    let path = archive_path(&home.data, &pins.resolve("dep", false).unwrap()).unwrap();
    let copy = restart_copy(&path).unwrap();
    let mut first = [0];
    copy.read_exact_at(&mut first, 0).unwrap();
    copy.write_all_at(&[first[0] ^ 1], 0).unwrap();
    let error = RestartArchives::publish_for_runtime(&home.data)
        .await
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("Checksum mismatch"),
        "{error:#}"
    );
    assert!(!path.exists());
    copy.write_all_at(&first, 0).unwrap();
    RestartArchives::publish_for_runtime(&home.data)
        .await
        .unwrap();
    for name in ["root", "dep"] {
        let row = pins.resolve(name, false).unwrap();
        let path = archive_path(&home.data, &row).unwrap();
        assert!(restart_copy(&path).is_none());
        verify_release_bytes(name, &fs::read(path).unwrap(), row.info()).unwrap();
    }
}

/// The published controller holds the writer through the first Home GET.
/// Its candidate inherits signed folders and receipts, but no archive cache.
#[tokio::test]
async fn browser_admission_after_v2_cutover_preserves_installed_folders() {
    use std::os::unix::fs::MetadataExt;
    let (home, _, served) = installed_without_archives().await;
    let _writer = crate::install_transaction::InstallationGuard::acquire(&home.data).unwrap();
    let root = home.data.join("capsules/root");
    let dep = home.data.join("capsules/dep");
    let identity = |path: &Path| {
        let meta = fs::metadata(path).unwrap();
        (meta.ino(), meta.uid(), meta.mode(), tree_snapshot(path))
    };
    let before = (identity(&root), identity(&dep));
    assert!(admit_browser_capsule_folder(&home.data, "root")
        .await
        .is_err());
    let archives = transport::FILES
        .scope(served, async {
            let archives = crate::release_closure::RestartArchives::prepare(&home.data)
                .await
                .unwrap();
            let admission = admit_browser_capsule_folder(&home.data, "root")
                .await
                .expect("the first browser request needs the signed archives before readiness");
            assert_eq!(
                admission
                    .read_asset(root.join("payload.bin"))
                    .await
                    .unwrap(),
                b"root"
            );
            archives
        })
        .await;
    assert!(!home.data.join("capsules/.archives").exists());
    assert_eq!(before, (identity(&root), identity(&dep)));
    fs::write(dep.join("payload.bin"), b"changed").unwrap();
    assert!(admit_browser_capsule_folder(&home.data, "root")
        .await
        .is_err());
    fs::write(dep.join("payload.bin"), b"dep").unwrap();
    wait_until_browser_stamps_are_stable(&home.data);
    let admitted = admit_browser_capsule_folder(&home.data, "root")
        .await
        .unwrap();
    assert!(admitted.snapshot.admits_cache_reuse());
    drop(archives);
    assert!(admit_browser_capsule_folder(&home.data, "root")
        .await
        .is_err());
}

/// The published updater leaves signed folders and no archives. Browser admission
/// refuses that start. After repair writes the archives, the same folder is served.
#[tokio::test]
async fn a_cutover_browser_request_reads_the_signed_folder_after_repair() {
    const CHILD: &str = "ELASTOS_TEST_CUTOVER_BROWSER_ASSET";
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

    use crate::release_closure::RestartArchives;
    let (home, _, served) = installed_without_archives().await;
    let data = home.data.clone();
    let refused = match admit_browser_capsule_folder(&data, "root").await {
        Err(error) => error,
        Ok(_) => panic!("missing archives refuse the browser start"),
    };
    assert!(
        format!("{refused:#}").contains("cannot be verified"),
        "{refused:#}"
    );
    crate::update_controller::begin_signed_archive_repair_for_test(&data);
    let pending = data.clone();
    let waiter = tokio::spawn(async move { admit_browser_capsule_folder(&pending, "root").await });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let publish_at = data.clone();
    transport::FILES
        .scope(served, async move {
            let prepared = RestartArchives::prepare(&publish_at).await.unwrap();
            RestartArchives::publish_for_runtime(&publish_at)
                .await
                .unwrap();
            drop(prepared);
        })
        .await;
    crate::update_controller::end_signed_archive_repair_for_test(&data);
    let admission = waiter.await.unwrap().expect("repaired folder is admitted");
    let payload_path = admission.data_dir().join("capsules/root/payload.bin");
    let payload = admission.read_asset(payload_path).await.unwrap();
    assert_eq!(payload, b"root");
}

/// Both a pre-archive upgrade and the old crash window leave installed
/// receipts without a root archive. Each state refuses launch by name.
async fn installed_archive_absence_refuses_launch(crash: bool) {
    let (home, admission, _) = installed_root_and_dep().await;
    if crash {
        let row = admission
            .pins
            .as_ref()
            .unwrap()
            .resolve("root", false)
            .unwrap();
        // Simulate the old two-write crash: folder and receipts survived,
        // dependency archive survived, root archive never reached disk.
        fs::remove_file(crate::release_closure::archive_path(&home.data, &row).unwrap()).unwrap();
        fs::write(home.data.join("capsules/dep/payload.bin"), b"tampered").unwrap();
    } else {
        fs::remove_dir_all(home.data.join("capsules/.archives")).unwrap();
        fs::remove_dir_all(home.data.join("capsules/dep")).unwrap();
    }
    let _held = crate::install_transaction::InstallationGuard::acquire(&home.data).unwrap();
    let error = transport::FILES
        .scope(
            HashMap::new(),
            ensure_capsule_component_for_home_launch(&home.data, "root"),
        )
        .await
        .unwrap_err();
    let text = format!("{error:#}");
    assert!(
        text.contains("capsule 'root' closure cannot be verified"),
        "{text}"
    );
    assert!(text.contains("repair"), "{text}");
}

#[tokio::test]
async fn an_installed_capsule_with_no_kept_archive_refuses_launch_by_name() {
    installed_archive_absence_refuses_launch(false).await;
}

#[tokio::test]
async fn a_crash_between_folder_and_archive_writes_refuses_launch_by_name() {
    installed_archive_absence_refuses_launch(true).await;
}

#[tokio::test]
async fn the_release_check_refuses_an_installed_capsule_with_no_kept_archive() {
    let (home, _, _) = installed_without_archives().await;
    for name in ["root", "dep"] {
        let error = verify_installed_release_capsule(
            &home.data,
            name,
            &home.data.join("capsules").join(name),
        )
        .unwrap_err();
        assert!(
            format!("{error:#}").contains(&format!("capsule '{name}' closure cannot be verified"))
        );
    }
}

/// A kept archive whose digest is not the signed one is refused by the launch
/// and by the release check, as before. A folder in the archive's place is
/// refused by both, without the installation writer.
#[tokio::test]
async fn a_kept_archive_with_the_wrong_digest_is_still_refused() {
    let (home, admission, _) = installed_root_and_dep().await;
    let row = admission
        .pins
        .as_ref()
        .unwrap()
        .resolve("dep", false)
        .unwrap();
    let archive = crate::release_closure::archive_path(&home.data, &row).unwrap();
    let mut wrong = fs::read(&archive).unwrap();
    wrong[0] ^= 1;
    fs::write(&archive, wrong).unwrap();
    let dep = home.data.join("capsules/dep");
    for name in ["dep", "root"] {
        let error = transport::FILES
            .scope(
                HashMap::new(),
                ensure_capsule_component_for_home_launch(&home.data, name),
            )
            .await
            .unwrap_err();
        let text = format!("{error:#}");
        assert!(text.contains("Checksum mismatch for dep"), "{name}: {text}");
    }
    let error = verify_installed_release_capsule(&home.data, "dep", &dep).unwrap_err();
    let text = format!("{error:#}");
    assert!(text.contains("Checksum mismatch for dep"), "{text}");
    fs::remove_file(&archive).unwrap();
    fs::create_dir(&archive).unwrap();
    verify_installed_release_capsule(&home.data, "dep", &dep).unwrap_err();
    let payload = fs::read(dep.join("payload.bin")).unwrap();
    let _held = crate::install_transaction::InstallationGuard::acquire(&home.data).unwrap();
    let error = ensure_capsule_component_for_home_launch(&home.data, "dep")
        .await
        .unwrap_err();
    let text = format!("{error:#}");
    assert!(
        text.contains("capsule 'dep' closure cannot be verified"),
        "{text}"
    );
    assert!(
        !text.contains("another writer owns the installation lock"),
        "{text}"
    );
    assert_eq!(fs::read(dep.join("payload.bin")).unwrap(), payload);
}

/// A folder, a dangling link, or a special file at the kept archive path is
/// present. Launch refuses it without taking the installation writer and
/// without replacing the installed capsule.
#[tokio::test]
async fn an_installed_launch_refuses_a_non_file_at_the_archive_path() {
    for kind in ["directory", "symlink", "fifo"] {
        let (home, admission, _) = installed_root_and_dep().await;
        let row = admission
            .pins
            .as_ref()
            .unwrap()
            .resolve("dep", false)
            .unwrap();
        let archive = crate::release_closure::archive_path(&home.data, &row).unwrap();
        let dep = home.data.join("capsules/dep");
        let payload = fs::read(dep.join("payload.bin")).unwrap();
        fs::remove_file(&archive).unwrap();
        match kind {
            "directory" => fs::create_dir(&archive).unwrap(),
            "symlink" => std::os::unix::fs::symlink("missing-kept-archive", &archive).unwrap(),
            "fifo" => {
                let status = std::process::Command::new("mkfifo")
                    .arg(&archive)
                    .status()
                    .unwrap();
                assert!(status.success(), "{kind}");
            }
            _ => unreachable!("{kind}"),
        }
        let _held = crate::install_transaction::InstallationGuard::acquire(&home.data).unwrap();
        for name in ["dep", "root"] {
            let launched = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                ensure_capsule_component_for_home_launch(&home.data, name),
            )
            .await
            .unwrap_or_else(|_| panic!("{kind} {name}: launch blocked on the archive"));
            let error = launched.expect_err(&format!(
                "{kind} {name}: launch rewrote the installed capsule"
            ));
            let text = format!("{error:#}");
            assert!(
                !text.contains("another writer owns the installation lock"),
                "{kind} {name}: {text}"
            );
            assert!(!text.contains("Carrier fetch"), "{kind} {name}: {text}");
            if name == "dep" {
                assert!(
                    text.contains("capsule 'dep' closure cannot be verified"),
                    "{kind}: {text}"
                );
            }
        }
        assert_eq!(
            fs::read(dep.join("payload.bin")).unwrap(),
            payload,
            "{kind}"
        );
        assert!(
            fs::symlink_metadata(&archive).is_ok_and(|meta| !meta.file_type().is_file()),
            "{kind}: archive path was replaced"
        );
    }
}

/// Every file of these apps is the signed one; only the archives that Home keeps
/// beside them are not there. A start without a connection cannot fetch them. It
/// must not call an app damaged: nothing was read that shows it.
#[tokio::test]
async fn a_repair_that_cannot_fetch_does_not_call_a_whole_part_damaged() {
    let (home, _, _) = installed_without_archives().await;
    let source = installed_release_source(&home.data).unwrap().unwrap();
    let repair = repair_installed_support(
        &home.data,
        Path::new(&source.install_path),
        &source,
        false,
        CatalogueRepair::Optional,
        FirstPartyCarrierContext::Setup,
    );
    let offline = HashMap::from([("offline".to_string(), Vec::new())]);
    let error = transport::FILES.scope(offline, repair).await.unwrap_err();
    let next = "Home could not fetch it again. Check that this computer is online and has free space, then start Home again.";
    let expected =
        ["dep", "root"].map(|name| format!("A part of Home is not ready: {name}. {next}"));
    assert!(expected.contains(&error.to_string()), "{error:#}");
}

/// Repair with Carrier available keeps the archives that Home never had, and
/// a launch then judges the closure from them.
#[tokio::test]
async fn a_repair_keeps_the_archives_a_home_never_had() {
    let (home, admission, served) = installed_without_archives().await;
    let source = installed_release_source(&home.data).unwrap().unwrap();
    transport::FILES
        .scope(
            served,
            repair_installed_support(
                &home.data,
                Path::new(&source.install_path),
                &source,
                false,
                CatalogueRepair::Optional,
                FirstPartyCarrierContext::Setup,
            ),
        )
        .await
        .unwrap();
    let pins = admission.pins.as_ref().unwrap();
    for name in ["root", "dep"] {
        let row = pins.resolve(name, false).unwrap();
        assert!(crate::release_closure::archive_path(&home.data, &row)
            .unwrap()
            .is_file());
    }
    verify_installed_launch_closure(&home.data, "root")
        .await
        .unwrap();
}

#[tokio::test]
async fn an_update_closes_over_the_next_release_in_private_staging() {
    struct Owner;
    impl crate::update::RestartOwner for Owner {
        fn started_home_runs(&self) -> anyhow::Result<()> {
            Ok(())
        }
        fn progress(&self, _: &str, _: &str) -> anyhow::Result<()> {
            Ok(())
        }
        fn download_plan(&self, _completed: u64, _total: Option<u64>) -> anyhow::Result<()> {
            Ok(())
        }
        fn plan(
            &self,
            _: String,
            _: &str,
            _: &str,
        ) -> anyhow::Result<crate::install_transaction::RestartPlan> {
            unreachable!()
        }
        fn start<'a>(
            &'a mut self,
            _: &'a crate::install_transaction::InstallTransaction,
            _: crate::install_transaction::RestartRecord,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<()>> + Send + 'a>>
        {
            unreachable!()
        }
        fn stop<'a>(
            &'a mut self,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<()>> + Send + 'a>>
        {
            unreachable!()
        }
    }
    let root = pack_manifest(
        &closure_manifest("root", &["dep"]),
        &[("payload.bin", b"next root")],
    );
    let dep = pack_manifest(
        &closure_manifest("dep", &[]),
        &[("payload.bin", b"next dep")],
    );
    let (home, admission, served) =
        signed_closure_fixture(&[("root".into(), root), ("dep".into(), dep)], &[], &[]);
    let next = fs::read(home.data.join("components.json")).unwrap();
    let root = home.data.join("capsules/root");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("previous"), b"old").unwrap();
    fs::write(
        home.data.join("components.json"),
        b"older installed release",
    )
    .unwrap();
    let before = tree_snapshot(&home.data);
    let records = crate::capsule_record::UpdateRecords {
        installed: None,
        next: admission,
    };
    let (stage, paths) = stage_update_support(
        &home.data,
        &next,
        &next,
        &detect_platform(),
        &records,
        &fixture_fetch(served),
        &mut Owner,
    )
    .await
    .unwrap();
    for name in ["root", "dep"] {
        assert!(stage
            .path()
            .join("capsules")
            .join(name)
            .join("capsule.json")
            .is_file());
        assert!(paths
            .iter()
            .any(|(relative, _)| relative == Path::new(&format!("capsules/{name}"))));
    }
    assert!(paths
        .iter()
        .all(|(relative, _)| relative != Path::new("capsules/install-cids.json")));
    drop(stage);
    assert_eq!(tree_snapshot(&home.data), before);
}

fn bundle_cid_of(archive: &[u8]) -> String {
    let unpacked = tempfile::tempdir().unwrap();
    tar::Archive::new(flate2::read::GzDecoder::new(archive))
        .unpack(unpacked.path())
        .unwrap();
    crate::bundle_admission::walk_folder(
        &unpacked.path().join("pkg"),
        crate::bundle_admission::BUNDLE_WALK_BUDGET,
    )
    .unwrap()
    .bundle
    .cid()
    .to_string()
}

fn explicit_requirement(name: &str, dependency: &str, cid: &str) -> serde_json::Value {
    let mut manifest = closure_manifest(name, &[]);
    manifest["requires"] = serde_json::json!([{
        "name": dependency,
        "kind": "capsule",
        "cid": cid
    }]);
    manifest
}

struct IdleOwner;
impl crate::update::RestartOwner for IdleOwner {
    fn started_home_runs(&self) -> anyhow::Result<()> {
        Ok(())
    }
    fn progress(&self, _: &str, _: &str) -> anyhow::Result<()> {
        Ok(())
    }
    fn download_plan(&self, _completed: u64, _total: Option<u64>) -> anyhow::Result<()> {
        Ok(())
    }
    fn plan(
        &self,
        _: String,
        _: &str,
        _: &str,
    ) -> anyhow::Result<crate::install_transaction::RestartPlan> {
        unreachable!("closure staging does not plan a restart")
    }
    fn start<'a>(
        &'a mut self,
        _: &'a crate::install_transaction::InstallTransaction,
        _: crate::install_transaction::RestartRecord,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<()>> + Send + 'a>> {
        unreachable!("closure staging does not start a host")
    }
    fn stop<'a>(
        &'a mut self,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<()>> + Send + 'a>> {
        unreachable!("closure staging does not stop a host")
    }
}

/// An explicit CID is still a member of the signed release. A store bundle
/// signed by the release key, and absent from the release records, is refused.
#[tokio::test]
async fn an_explicit_cid_outside_the_signed_release_is_refused() {
    let pinned = tempfile::tempdir().unwrap();
    fs::write(
        pinned.path().join("capsule.json"),
        serde_json::to_vec(&closure_manifest("pinned", &[])).unwrap(),
    )
    .unwrap();
    fs::write(pinned.path().join("payload.bin"), b"pinned").unwrap();
    let cid = crate::stage_cmd::bundle_cid(pinned.path()).unwrap();
    let root = pack_manifest(
        &explicit_requirement("root", "pinned", &cid),
        &[("payload.bin", b"root")],
    );
    let (home, admission, served) =
        signed_closure_fixture(&[("root".into(), root.clone())], &[], &[]);
    let parsed = cid.parse().unwrap();
    copy_dir_recursive(
        pinned.path(),
        &crate::bundle_admission::bundle_slot(&home.data, &parsed),
    )
    .unwrap();
    fs::write(
        crate::bundle_admission::bundle_signature_path(&home.data, &parsed),
        crate::bundle_admission::tests::signed(&cid, &fixture_key(&home.data)),
    )
    .unwrap();
    let resolved = admission
        .pins
        .as_ref()
        .unwrap()
        .resolve("root", false)
        .unwrap();
    let row = admission.row("root", resolved.info()).unwrap();
    let before = tree_snapshot(&home.data);
    let error = extract_release_tarball(
        &home.data,
        &home.data,
        &root,
        &home.data.join("capsules/root"),
        &row,
        Some(&fixture_fetch(served)),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(error.contains("not in the signed release"), "{error}");
    assert!(!home.data.join("capsules/root").exists());
    assert_eq!(tree_snapshot(&home.data), before);
}

/// The explicit CID of a recorded capsule is that capsule's bundle, and the
/// release archive is what gets installed.
#[tokio::test]
async fn an_explicit_cid_of_a_release_member_is_that_member() {
    let dep_dir = tempfile::tempdir().unwrap();
    fs::write(
        dep_dir.path().join("capsule.json"),
        serde_json::to_vec(&closure_manifest("dep", &[])).unwrap(),
    )
    .unwrap();
    fs::write(dep_dir.path().join("payload.bin"), b"dep").unwrap();
    let dep = pack_tree(dep_dir.path(), "pkg");
    let dep_cid = recorded_member_cid("dep", &dep);
    assert_ne!(dep_cid, bundle_cid_of(&dep));
    let root = pack_manifest(
        &explicit_requirement("root", "dep", &dep_cid),
        &[("payload.bin", b"root")],
    );
    let (home, admission, served) = signed_closure_fixture(
        &[("root".into(), root.clone()), ("dep".into(), dep)],
        &[],
        &[],
    );
    let resolved = admission
        .pins
        .as_ref()
        .unwrap()
        .resolve("root", false)
        .unwrap();
    let row = admission.row("root", resolved.info()).unwrap();
    extract_release_tarball(
        &home.data,
        &home.data,
        &root,
        &home.data.join("capsules/root"),
        &row,
        Some(&fixture_fetch(served)),
    )
    .await
    .unwrap();
    assert!(home.data.join("capsules/root/capsule.json").is_file());
    assert!(home.data.join("capsules/dep/payload.bin").is_file());
    assert_eq!(
        fs::read(home.data.join("capsules/dep/payload.bin")).unwrap(),
        b"dep"
    );
}

/// A recorded capsule's explicit CID has to be the bundle the release signed.
#[tokio::test]
async fn an_explicit_cid_of_a_release_member_must_match_its_bundle() {
    let dep = pack_manifest(&closure_manifest("dep", &[]), &[("payload.bin", b"dep")]);
    let root = pack_manifest(
        &explicit_requirement("root", "dep", crate::bundle_admission::tests::CID_A),
        &[("payload.bin", b"root")],
    );
    let (home, admission, served) = signed_closure_fixture(
        &[("root".into(), root.clone()), ("dep".into(), dep)],
        &[],
        &[],
    );
    let resolved = admission
        .pins
        .as_ref()
        .unwrap()
        .resolve("root", false)
        .unwrap();
    let row = admission.row("root", resolved.info()).unwrap();
    let error = extract_release_tarball(
        &home.data,
        &home.data,
        &root,
        &home.data.join("capsules/root"),
        &row,
        Some(&fixture_fetch(served)),
    )
    .await
    .unwrap_err()
    .to_string();
    let pins = admission.pins.as_deref().unwrap();
    let signed = &pins
        .record(&pins.resolve("dep", false).unwrap())
        .unwrap()
        .bundle_cid;
    assert!(error.contains("bundle_requirement_mismatch"), "{error}");
    assert!(
        error.contains(crate::bundle_admission::tests::CID_A) && error.contains(signed),
        "{error}"
    );
    assert!(!home.data.join("capsules/dep").exists());
    assert!(!home.data.join("capsules/root").exists());
}

/// Opening an installed root checks the dependency's bytes, not only the root's receipts.
#[tokio::test]
async fn an_installed_launch_refuses_a_changed_dependency() {
    let root = pack_manifest(
        &closure_manifest("root", &["dep"]),
        &[("payload.bin", b"root")],
    );
    let dep = pack_manifest(&closure_manifest("dep", &[]), &[("payload.bin", b"dep")]);
    let (home, _, served) =
        signed_closure_fixture(&[("root".into(), root), ("dep".into(), dep)], &[], &[]);
    let first = transport::FILES
        .scope(
            served,
            ensure_capsule_component_for_home_launch(&home.data, "root"),
        )
        .await
        .unwrap();
    assert_eq!(first.status, "materialized");
    let mut tampered = closure_manifest("dep", &[]);
    tampered["version"] = "9.9.9".into();
    fs::write(
        home.data.join("capsules/dep/capsule.json"),
        serde_json::to_vec(&tampered).unwrap(),
    )
    .unwrap();
    let error = ensure_capsule_component_for_home_launch(&home.data, "root")
        .await
        .unwrap_err();
    let text = format!("{error:#}");
    assert!(
        text.contains("dep") && text.contains("installed bytes differ"),
        "{text}"
    );
}

/// A root the next release keeps is refused when that release drops a dependency
/// the root's signed archive still requires. The root's own record is unchanged.
#[tokio::test]
async fn a_kept_root_is_refused_when_the_next_release_drops_its_dependency() {
    let root = pack_manifest(
        &closure_manifest("root", &["dep"]),
        &[("payload.bin", b"root")],
    );
    let dep = pack_manifest(&closure_manifest("dep", &[]), &[("payload.bin", b"dep")]);
    let (home, admission, _) = signed_closure_with_seed(
        &[("root".into(), root.clone()), ("dep".into(), dep.clone())],
        &[],
        &[],
        None,
    );
    install_row(&home, &admission, "dep", &dep, true).await;
    install_row(&home, &admission, "root", &root, true).await;
    let seed: [u8; 32] = fs::read(home.data.join("fixture-key.bin"))
        .unwrap()
        .try_into()
        .unwrap();
    let (home_b, admission_b, served_b) =
        signed_closure_with_seed(&[("root".into(), root)], &[], &[], Some(seed));
    let old_bytes = fs::read(home.data.join("components.json")).unwrap();
    let new_bytes = fs::read(home_b.data.join("components.json")).unwrap();
    let old_manifest: ComponentsManifest = serde_json::from_slice(&old_bytes).unwrap();
    let new_manifest: ComponentsManifest = serde_json::from_slice(&new_bytes).unwrap();
    let platform = detect_platform();
    let records = crate::capsule_record::UpdateRecords {
        installed: admission.records().cloned(),
        next: admission_b,
    };
    assert!(
        !records.changed(
            "root",
            resolve_platform_info(old_manifest.external.get("root").unwrap(), &platform),
            resolve_platform_info(new_manifest.external.get("root").unwrap(), &platform).unwrap(),
        ),
        "the kept root's record changed, so this row does not prove the gap"
    );
    let error = stage_update_support(
        &home.data,
        &old_bytes,
        &new_bytes,
        &platform,
        &records,
        &fixture_fetch(served_b),
        &mut IdleOwner,
    )
    .await
    .unwrap_err();
    let text = format!("{error:#}");
    assert!(
        text.contains("dep") && text.contains("not in the signed release"),
        "{text}"
    );
    assert!(home.data.join("capsules/dep/capsule.json").is_file());
}

/// A dependency the Home profile does not list is still repaired when a kept
/// root requires it and its directory is gone.
#[tokio::test]
async fn a_missing_dependency_outside_the_home_profile_is_repaired() {
    let root = pack_manifest(
        &closure_manifest("root", &["dep"]),
        &[("payload.bin", b"root")],
    );
    let dep = pack_manifest(&closure_manifest("dep", &[]), &[("payload.bin", b"dep")]);
    let (home, admission, served) = signed_closure_fixture(
        &[("root".into(), root.clone()), ("dep".into(), dep.clone())],
        &[],
        &[],
    );
    install_row(&home, &admission, "dep", &dep, true).await;
    install_row(&home, &admission, "root", &root, true).await;
    fs::remove_dir_all(home.data.join("capsules/dep")).unwrap();
    let components = fs::read(home.data.join("components.json")).unwrap();
    let records = crate::capsule_record::UpdateRecords {
        installed: admission.records().cloned(),
        next: admission,
    };
    let (_stage, paths) = stage_update_support(
        &home.data,
        &components,
        &components,
        &detect_platform(),
        &records,
        &fixture_fetch(served),
        &mut IdleOwner,
    )
    .await
    .unwrap();
    assert!(
        paths
            .iter()
            .any(|(relative, _)| relative == Path::new("capsules/dep")),
        "a kept root's missing dependency was left out of the repair: {paths:?}"
    );
}

/// A root and its dependency, installed with receipts and cached archives.
async fn installed_root_and_dep() -> (
    crate::installed_release::tests::Fixture,
    crate::capsule_record::Admission,
    HashMap<String, Vec<u8>>,
) {
    let root = pack_manifest(
        &closure_manifest("root", &["dep"]),
        &[("payload.bin", b"root")],
    );
    let dep = pack_manifest(&closure_manifest("dep", &[]), &[("payload.bin", b"dep")]);
    let (home, admission, served) = signed_closure_fixture(
        &[("root".into(), root.clone()), ("dep".into(), dep.clone())],
        &[],
        &["root", "dep"],
    );
    install_row(&home, &admission, "dep", &dep, true).await;
    install_row(&home, &admission, "root", &root, true).await;
    assert!(!installed_bytes_differ(&admission, &home.data, "dep"));
    (home, admission, served)
}

fn revoke_release_member(
    data: &Path,
    admission: &crate::capsule_record::Admission,
    name: &str,
) -> String {
    let pins = admission.pins.as_deref().unwrap();
    let row = pins.resolve(name, false).unwrap();
    let cid = pins.record(&row).unwrap().bundle_cid.clone();
    let notice = crate::bundle_start_tests::withdrawal(&fixture_key(data), &cid);
    crate::bundle_revocation::record_revocations(data, &[notice]).unwrap();
    cid
}

async fn assert_revoked_at_launch(data: &Path, root: &str, cid: String) {
    let error = verify_installed_launch_closure(data, root)
        .await
        .unwrap_err();
    let refusal = error
        .downcast::<crate::bundle_admission::BundleRefusal>()
        .unwrap();
    assert_eq!(refusal.code(), "bundle_revoked", "{refusal}");
    assert!(refusal.to_string().contains(&cid), "{refusal}");
}

#[tokio::test]
async fn launch_refuses_a_revoked_release_root() {
    let (home, admission, _) = installed_root_and_dep().await;
    verify_installed_launch_closure(&home.data, "root")
        .await
        .unwrap();
    let cid = revoke_release_member(&home.data, &admission, "root");
    assert_revoked_at_launch(&home.data, "root", cid).await;
}

#[tokio::test]
async fn launch_refuses_a_revoked_release_dependency() {
    let (home, admission, _) = installed_root_and_dep().await;
    verify_installed_launch_closure(&home.data, "root")
        .await
        .unwrap();
    let cid = revoke_release_member(&home.data, &admission, "dep");
    assert_revoked_at_launch(&home.data, "root", cid).await;
}

#[tokio::test]
async fn launch_refuses_a_revoked_release_cid_pin() {
    let dep = pack_manifest(&closure_manifest("dep", &[]), &[("payload.bin", b"dep")]);
    let root = pack_manifest(
        &explicit_requirement("root", "dep", &recorded_member_cid("dep", &dep)),
        &[("payload.bin", b"root")],
    );
    let (home, admission, _) = signed_closure_fixture(
        &[("root".into(), root.clone()), ("dep".into(), dep.clone())],
        &[],
        &[],
    );
    install_row(&home, &admission, "dep", &dep, true).await;
    install_row(&home, &admission, "root", &root, true).await;
    verify_installed_launch_closure(&home.data, "root")
        .await
        .unwrap();
    let cid = revoke_release_member(&home.data, &admission, "dep");
    assert_revoked_at_launch(&home.data, "root", cid).await;
}

#[tokio::test]
async fn kept_overlay_refuses_a_revoked_release_member() {
    let (home, admission, _) = installed_root_and_dep().await;
    let manifest =
        serde_json::from_slice(&fs::read(home.data.join("components.json")).unwrap()).unwrap();
    let records = crate::capsule_record::UpdateRecords {
        installed: admission.records().cloned(),
        next: admission,
    };
    let stage = tempfile::tempdir_in(&home.data).unwrap();
    let artifacts = std::collections::BTreeSet::new();
    let check = || {
        verify_kept_release_closures(
            &home.data,
            Some(stage.path()),
            &manifest,
            &artifacts,
            &records,
        )
    };
    check().await.unwrap();
    let cid = revoke_release_member(&home.data, &records.next, "root");
    let error = check().await.unwrap_err().to_string();
    assert!(
        error.contains("bundle_revoked") && error.contains(&cid),
        "{error}"
    );
}

/// The look after an update sees what is wrong beside the apps' own files. It
/// makes each refusal that a repair makes.
#[tokio::test]
async fn a_look_checks_the_catalogue_the_archives_and_each_kept_app() {
    let catalogue = b"the catalogue that this release names";
    let app = pack_manifest(&closure_manifest("home", &[]), &[("payload.bin", b"home")]);
    let (home, admission, _) = signed_closure_with_paths(
        &[("home".into(), app.clone())],
        &[],
        &[],
        None,
        &[],
        &[],
        ClosureExtras {
            model_catalog: Some(catalogue),
            ..Default::default()
        },
    );
    place_signed_route_fixture(&home.data, &admission, "home", &app);
    let source = installed_release_source(&home.data).unwrap().unwrap();
    let binary = PathBuf::from(&source.install_path);
    let look = || installed_support_is_whole(&home.data, &binary, &source);

    let file = home.data.join(MODEL_CATALOG_FILE);
    assert!(!look().await.unwrap(), "missed the absent catalogue");
    fs::write(&file, b"the catalogue of the release before").unwrap();
    assert!(!look().await.unwrap(), "missed the other catalogue");
    fs::write(&file, catalogue).unwrap();
    assert!(look().await.unwrap());

    let stray = home.data.join("capsules/.archives/folder");
    fs::create_dir(&stray).unwrap();
    let error = look().await.unwrap_err().to_string();
    assert!(error.contains("holds a non-file"), "{error}");
    fs::remove_dir(&stray).unwrap();
    assert!(look().await.unwrap());

    let cid = revoke_release_member(&home.data, &admission, "home");
    let error = look().await.unwrap_err().to_string();
    assert!(
        error.contains("bundle_revoked") && error.contains(&cid),
        "{error}"
    );
}

#[tokio::test]
async fn staged_install_refuses_an_app_revoked_only_in_home() -> anyhow::Result<()> {
    use crate::bundle_admission::{
        verify_bundle_closure_async, RequirementRelease, BUNDLE_WALK_BUDGET,
    };

    let root = pack_manifest(
        &closure_manifest("root", &["dep"]),
        &[("payload.bin", b"root")],
    );
    let dep = pack_manifest(&closure_manifest("dep", &[]), &[("payload.bin", b"dep")]);
    let (home, admission, served) = signed_closure_fixture(
        &[("root".into(), root.clone()), ("dep".into(), dep)],
        &[],
        &[],
    );
    let pins = admission.pins.as_deref().unwrap();
    let row = admission.row("root", pins.resolve("root", false)?.info())?;
    let stage = tempfile::tempdir_in(&home.data)?;
    let dest = stage.path().join("capsules/root");
    let fetch = fixture_fetch(served);
    let cid = revoke_release_member(&home.data, &admission, "root");
    let before = tree_snapshot(&home.data);

    let error = extract_release_tarball(stage.path(), &home.data, &root, &dest, &row, Some(&fetch))
        .await
        .expect_err("staged archive accepted a revoked app");
    let text = error.to_string();
    assert!(
        text.contains("bundle_revoked") && text.contains(&cid),
        "{text}"
    );

    // Legacy archives walk the unpacked bundle with the same Home and stage.
    let (_temp, folder) = crate::release_closure::unpack(&root, &row)?;
    let refusal = verify_bundle_closure_async(
        &folder,
        &pins.trust()?,
        BUNDLE_WALK_BUDGET,
        Some(&home.data),
        RequirementRelease::Pins(pins),
        Some(&fetch),
        Some(stage.path()),
    )
    .await
    .expect_err("staged bundle accepted a revoked app");
    assert_eq!(refusal.code(), "bundle_revoked", "{refusal}");
    assert!(refusal.to_string().contains(&cid), "{refusal}");
    assert_eq!(tree_snapshot(&home.data), before);
    Ok(())
}

#[tokio::test]
async fn staged_update_refuses_a_revoked_release_member() {
    let (home, admission, _) = installed_root_and_dep().await;
    let stage = tempfile::tempdir_in(&home.data).unwrap();
    fs::rename(home.data.join("capsules"), stage.path().join("capsules")).unwrap();
    let row = admission
        .pins
        .as_deref()
        .unwrap()
        .resolve("root", false)
        .unwrap();
    let records = crate::capsule_record::UpdateRecords {
        installed: admission.records().cloned(),
        next: admission,
    };
    let check = || {
        judge_staged_capsule(
            &home.data,
            stage.path(),
            "root",
            &row,
            "capsules/root",
            &records,
        )
    };
    check().await.unwrap();
    let cid = revoke_release_member(&home.data, &records.next, "dep");
    let error = check().await.unwrap_err().to_string();
    assert!(
        error.contains("bundle_revoked") && error.contains(&cid),
        "{error}"
    );
}

#[tokio::test]
async fn launch_refuses_a_revoked_archive_identity() {
    let _heavy = crate::test_support::enter_heavy_test().await;
    let size = crate::bundle_admission::BUNDLE_WALK_BUDGET.max_total_bytes as usize + 1;
    let archive = pack_manifest(
        &closure_manifest("large", &[]),
        &[("payload.bin", &vec![1; size])],
    );
    let (home, admission, _) =
        signed_closure_fixture(&[("large".into(), archive.clone())], &[], &[]);
    let row = install_row(&home, &admission, "large", &archive, true).await;
    verify_installed_launch_closure(&home.data, "large")
        .await
        .unwrap();
    let cid = revoke_release_member(&home.data, &admission, "large");
    assert_eq!(row.info().cid.as_ref(), Some(&cid));
    assert_revoked_at_launch(&home.data, "large", cid).await;
}

/// Repair keeps an installed dependency only when its bytes are the signed
/// archive's. Its manifest, receipts and cached archive stay; its payload
/// changes. Repair puts the archive's bytes back, and the root then opens.
#[tokio::test]
async fn a_repair_replaces_a_dependency_whose_installed_bytes_changed() {
    let (home, admission, served) = installed_root_and_dep().await;
    fs::write(home.data.join("capsules/dep/payload.bin"), b"changed").unwrap();
    assert!(installed_bytes_differ(&admission, &home.data, "dep"));
    let source = installed_release_source(&home.data).unwrap().unwrap();
    transport::FILES
        .scope(
            served,
            repair_installed_support(
                &home.data,
                Path::new(&source.install_path),
                &source,
                false,
                CatalogueRepair::Optional,
                FirstPartyCarrierContext::Setup,
            ),
        )
        .await
        .unwrap();
    assert_eq!(
        fs::read(home.data.join("capsules/dep/payload.bin")).unwrap(),
        b"dep"
    );
    verify_installed_launch_closure(&home.data, "root")
        .await
        .unwrap();
}

/// Repair judges a root the same way it judges a dependency. The root's
/// manifest, receipts and cached archive stay; its payload changes. Repair puts
/// the archive's bytes back instead of calling the release up to date.
#[tokio::test]
async fn a_repair_replaces_a_root_whose_installed_bytes_changed() {
    let (home, admission, served) = installed_root_and_dep().await;
    fs::write(home.data.join("capsules/root/payload.bin"), b"changed").unwrap();
    assert!(installed_bytes_differ(&admission, &home.data, "root"));
    let source = installed_release_source(&home.data).unwrap().unwrap();
    transport::FILES
        .scope(
            served,
            repair_installed_support(
                &home.data,
                Path::new(&source.install_path),
                &source,
                false,
                CatalogueRepair::Optional,
                FirstPartyCarrierContext::Setup,
            ),
        )
        .await
        .unwrap();
    assert_eq!(
        fs::read(home.data.join("capsules/root/payload.bin")).unwrap(),
        b"root"
    );
    verify_installed_launch_closure(&home.data, "root")
        .await
        .unwrap();
}

/// A file viewer can leave its own file in an app's folder. Home puts such a folder
/// right from the archive that it keeps, so a start needs no connection for it. A
/// kept archive that is not the signed one is not used.
#[tokio::test]
async fn a_changed_app_folder_is_put_right_without_a_connection() {
    let (home, admission, served) = installed_root_and_dep().await;
    let source = installed_release_source(&home.data).unwrap().unwrap();
    let repair = |files: HashMap<String, Vec<u8>>| {
        transport::FILES.scope(
            files,
            repair_installed_support(
                &home.data,
                Path::new(&source.install_path),
                &source,
                false,
                CatalogueRepair::Optional,
                FirstPartyCarrierContext::Runtime,
            ),
        )
    };
    let folder = home.data.join("capsules/dep");
    for changed in [".DS_Store", "payload.bin"] {
        fs::write(folder.join(changed), b"changed").unwrap();
        assert!(
            installed_bytes_differ(&admission, &home.data, "dep"),
            "{changed}"
        );
        repair(HashMap::new())
            .await
            .unwrap_or_else(|error| panic!("{changed}: {error:#}"));
        assert!(!installed_bytes_differ(&admission, &home.data, "dep"));
        assert!(!folder.join(".DS_Store").exists());
        assert_eq!(fs::read(folder.join("payload.bin")).unwrap(), b"dep");
        verify_installed_launch_closure(&home.data, "root")
            .await
            .unwrap();
    }

    let pins = admission.pins.as_deref().unwrap();
    let row = pins.resolve("dep", false).unwrap();
    let archive = crate::release_closure::archive_path(&home.data, &row).unwrap();
    let signed = fs::read(&archive).unwrap();
    let mut other = signed.clone();
    other[0] ^= 1;
    fs::write(&archive, &other).unwrap();
    repair(HashMap::new()).await.unwrap_err();
    assert_eq!(fs::read(&archive).unwrap(), other);
    repair(served).await.unwrap();
    assert_eq!(fs::read(&archive).unwrap(), signed);
    verify_installed_launch_closure(&home.data, "root")
        .await
        .unwrap();
}

/// Setup does not call a capsule installed when its bytes differ from the
/// signed archive. It installs that capsule again.
#[tokio::test]
async fn setup_replaces_a_capsule_whose_installed_bytes_changed() {
    let (home, admission, served) = installed_root_and_dep().await;
    fs::write(home.data.join("capsules/dep/payload.bin"), b"changed").unwrap();
    assert!(installed_bytes_differ(&admission, &home.data, "dep"));
    transport::FILES
        .scope(
            served,
            run_with_data_dir(
                home.data.clone(),
                Some("fixture".into()),
                Vec::new(),
                Vec::new(),
                false,
                false,
                None,
            ),
        )
        .await
        .unwrap();
    assert_eq!(
        fs::read(home.data.join("capsules/dep/payload.bin")).unwrap(),
        b"dep"
    );
    verify_installed_launch_closure(&home.data, "root")
        .await
        .unwrap();
}

/// A model brought the local AI engine, and another release installed it. No profile
/// names it, and this release refuses it. So the install command renews what lies
/// there, and brings nothing that this Home did not have.
#[tokio::test]
async fn setup_renews_a_part_beside_the_profile_that_another_release_installed() {
    let part = |name: &str| {
        let manifest = closure_manifest(name, &[]);
        let archive = pack_manifest(&manifest, &[("payload.bin", b"this release")]);
        (name.to_string(), archive)
    };
    let engine = format!("libexec/llama.cpp/b1/{}", detect_platform());
    let (home, admission, served) = signed_closure_with_paths(
        &[part("root"), part("llama-server"), part("game")],
        &[],
        &["root"],
        None,
        &[("llama-server", &engine)],
        &[],
        ClosureExtras::default(),
    );
    let setup = |without: &[&str]| {
        let without = without.iter().map(|name| name.to_string()).collect();
        transport::FILES.scope(
            served.clone(),
            run_with_data_dir(
                home.data.clone(),
                Some("fixture".into()),
                Vec::new(),
                without,
                false,
                false,
                None,
            ),
        )
    };
    let engine = home.data.join(engine);
    fs::create_dir_all(&engine).unwrap();
    fs::write(engine.join("payload.bin"), b"another release").unwrap();
    write_artifact_sha256_receipt(&engine, &"0".repeat(64)).unwrap();
    // The update in System stopped at the engine before, and left what it had unpacked.
    let stopped = home.data.join(".tmpXN3Yla");
    fs::create_dir_all(stopped.join("bin")).unwrap();
    fs::create_dir_all(stopped.join("libexec/llama.cpp")).unwrap();
    let manifest: ComponentsManifest =
        serde_json::from_slice(&fs::read(home.data.join("components.json")).unwrap()).unwrap();
    let info = resolve_platform_info(&manifest.external["llama-server"], &detect_platform());
    assert!(admission.row("llama-server", info.unwrap()).is_ok());

    setup(&["llama-server"]).await.unwrap();
    let installed = || fs::read(engine.join("payload.bin")).unwrap();
    assert_eq!(installed(), b"another release", "--without was ignored");
    assert!(!stopped.exists());
    setup(&[]).await.unwrap();
    assert_eq!(installed(), b"this release");
    assert!(home.data.join("capsules/root").exists());
    assert!(!home.data.join("capsules/game").exists());
    // It is this release's part now, so a second run leaves it alone.
    fs::write(engine.join("kept"), b"").unwrap();
    setup(&[]).await.unwrap();
    assert!(engine.join("kept").exists());
}

#[tokio::test]
async fn setup_reuses_the_list_from_before_replacement() {
    let archive = pack_manifest(&closure_manifest("root", &[]), &[("payload.bin", b"app")]);
    let (home, _, files) =
        signed_closure_fixture(&[("root".into(), archive.clone())], &[], &["root"]);
    let list = home.data.join("components.json");
    let signed = fs::read(&list).unwrap();
    let release = home.data.join("installation/release.json");
    let sources = home.data.join("sources.json");
    fs::write(&list, b"{}").unwrap();
    let ask = || ask_source_before_replacing(&home.data, &sources, &release);
    let bad = HashMap::from([(catalog_head_cid(&signed).unwrap(), b"wrong".to_vec())]);
    assert!(transport::FILES.scope(bad, ask()).await.is_err());
    let hash = hex::encode(sha2::Sha256::digest(&signed));
    let path = crate::release_closure::digest_path(&home.data, &hash).unwrap();
    assert!(!path.exists());
    transport::FILES.scope(files, ask()).await.unwrap();
    assert_eq!(fs::read(&list).unwrap(), b"{}");
    assert_eq!(fs::read(&path).unwrap(), signed);
    // Only the app is available in setup. A second request for the list fails.
    let parts = HashMap::from([(catalog_head_cid(&archive).unwrap(), archive)]);
    let setup = run_with_data_dir(
        home.data.clone(),
        Some("fixture".into()),
        Vec::new(),
        Vec::new(),
        false,
        false,
        None,
    );
    transport::FILES.scope(parts, setup).await.unwrap();
    assert_eq!(fs::read(list).unwrap(), signed);
    let payload = home.data.join("capsules/root/payload.bin");
    assert_eq!(fs::read(payload).unwrap(), b"app");
}

/// A download can bring every part of a release: the signed lists and the archives,
/// each under its digest. Setup then needs no release source. A list that is not the
/// signed one is no copy: the source is asked, and here it does not answer.
#[tokio::test]
async fn setup_needs_no_source_when_the_download_brought_every_part() {
    use sha2::Digest as _;
    let part = |name: &str, needs: &[&str]| {
        let manifest = closure_manifest(name, needs);
        (
            name.to_string(),
            pack_manifest(&manifest, &[("payload.bin", name.as_bytes())]),
        )
    };
    let (home, _, served) = signed_closure_with_paths(
        &[part("root", &["dep"]), part("dep", &[])],
        &[],
        &["root", "dep"],
        None,
        &[],
        &[],
        ClosureExtras::default(),
    );
    let release = home.data.join("installation/release.json");
    let sources = home.data.join("sources.json");
    let signed = fs::read(home.data.join("components.json")).unwrap();
    let name = |bytes: &[u8]| hex::encode(sha2::Sha256::digest(bytes));
    let offline = || HashMap::from([("offline".to_string(), Vec::new())]);
    let setup = || {
        run_with_data_dir(
            home.data.clone(),
            Some("fixture".into()),
            Vec::new(),
            Vec::new(),
            false,
            false,
            None,
        )
    };
    let parts = home.data.join("capsules/.archives");
    fs::create_dir_all(&parts).unwrap();
    for bytes in served.values().chain([&signed]) {
        fs::write(parts.join(name(bytes)), bytes).unwrap();
    }

    // What the installer asks before it replaces a Home of another release: the
    // list lies beside the release that it brings, and not in the Home yet.
    fs::write(home.data.join("components.json"), b"{}").unwrap();
    let brought = tempfile::tempdir().unwrap();
    fs::copy(&release, brought.path().join("release.json")).unwrap();
    let release = brought.path().join("release.json");
    let ask = || ask_source_before_replacing(&home.data, &sources, &release);
    let asked = transport::FILES.scope(offline(), ask()).await;
    // A source that answers is no matter of the connection, whatever it sends.
    let said = asked.expect_err("a list in the Home is not what this installer brings");
    let said = format!("{said:#}");
    assert!(
        said.contains("this installation was not changed") && said.contains("offline fetch"),
        "{said}"
    );
    assert!(!said.contains("hotspot"), "{said}");
    let beside = brought.path().join("capsules/.archives");
    fs::create_dir_all(&beside).unwrap();
    let list = parts.join(name(&signed));
    let mut other = signed.clone();
    *other.last_mut().unwrap() ^= 1;
    for (bytes, whole) in [(&other, false), (&signed, true)] {
        fs::write(&list, bytes).unwrap();
        fs::write(beside.join(name(&signed)), bytes).unwrap();
        let asked = transport::FILES.scope(offline(), ask()).await;
        assert_eq!(asked.is_ok(), whole, "{asked:?}");
        let ended = transport::FILES.scope(offline(), setup()).await;
        assert_eq!(ended.is_ok(), whole, "{ended:?}");
        if !whole {
            let error = format!("{:#}", ended.unwrap_err());
            assert!(error.contains("offline fetch"), "{error}");
        }
        assert_eq!(home.data.join("capsules/root").exists(), whole);
    }
    assert_eq!(fs::read(home.data.join("components.json")).unwrap(), signed);
    for name in ["root", "dep"] {
        let payload = home.data.join("capsules").join(name).join("payload.bin");
        assert_eq!(fs::read(payload).unwrap(), name.as_bytes());
    }
    verify_installed_launch_closure(&home.data, "root")
        .await
        .unwrap();
}

/// Setup selects only the root. Its dependency is installed, and its payload
/// changes. The root is not called installed while its closure fails the
/// kept-closure check: setup installs it again, and that publishes the
/// dependency from its verified archive.
#[tokio::test]
async fn setup_replaces_a_changed_dependency_it_did_not_select() {
    let root = pack_manifest(
        &closure_manifest("root", &["dep"]),
        &[("payload.bin", b"root")],
    );
    let dep = pack_manifest(&closure_manifest("dep", &[]), &[("payload.bin", b"dep")]);
    let (home, admission, served) = signed_closure_fixture(
        &[("root".into(), root.clone()), ("dep".into(), dep.clone())],
        &[],
        &["root"],
    );
    install_row(&home, &admission, "dep", &dep, true).await;
    install_row(&home, &admission, "root", &root, true).await;
    fs::write(home.data.join("capsules/dep/payload.bin"), b"changed").unwrap();
    assert!(!installed_bytes_differ(&admission, &home.data, "root"));
    // The summary reads the same states, so it counts the root to install.
    let manifest: ComponentsManifest =
        serde_json::from_slice(&fs::read(home.data.join("components.json")).unwrap()).unwrap();
    let (_, _, reinstall) = selected_install_states(
        &manifest,
        &admission,
        &home.data,
        "root",
        &detect_platform(),
    )
    .await;
    assert!(reinstall, "setup's summary counts the root as installed");
    assert_eq!(
        pending_install_summary(
            &manifest,
            &admission,
            &home.data,
            &["root".to_string()],
            &detect_platform(),
        )
        .await,
        (1, root.len() as u64),
        "setup's summary does not count the root and its signed bytes"
    );
    transport::FILES
        .scope(
            served,
            run_with_data_dir(
                home.data.clone(),
                Some("fixture".into()),
                Vec::new(),
                Vec::new(),
                false,
                false,
                None,
            ),
        )
        .await
        .unwrap();
    assert_eq!(
        fs::read(home.data.join("capsules/dep/payload.bin")).unwrap(),
        b"dep"
    );
    verify_installed_launch_closure(&home.data, "root")
        .await
        .unwrap();
}

/// A signed release that has capsule records still has to refuse by name when
/// `resolve` fails. `stranger` is installed from its recorded platform row.
/// Its metadata names a platform this host does not use, so resolve fails.
/// A changed `components.json` never reaches this check: the signed components
/// hash already refuses it.
#[tokio::test]
async fn an_installed_name_resolve_cannot_admit_is_refused_by_name() {
    let root = pack_manifest(&closure_manifest("root", &[]), &[("payload.bin", b"root")]);
    let stranger = pack_manifest(
        &closure_manifest("stranger", &[]),
        &[("payload.bin", b"stranger")],
    );
    let (home, admission, _) = signed_closure_fixture(
        &[("root".into(), root), ("stranger".into(), stranger.clone())],
        &[],
        &[],
    );
    let manifest: ComponentsManifest =
        serde_json::from_slice(&fs::read(home.data.join("components.json")).unwrap()).unwrap();
    let info = resolve_platform_info(
        manifest.external.get("stranger").unwrap(),
        &detect_platform(),
    )
    .unwrap();
    let row = admission.row("stranger", info).unwrap();
    let dest = home.data.join("capsules/stranger");
    extract_release_tarball(&home.data, &home.data, &stranger, &dest, &row, None)
        .await
        .unwrap();
    write_platform_cache_metadata(row.info(), &dest).unwrap();
    let error = ensure_capsule_component_for_home_launch(&home.data, "stranger")
        .await
        .expect_err("a name resolve could not admit was treated as installed")
        .to_string();
    assert!(
        error.contains("stranger") && error.contains("not in the signed release"),
        "{error}"
    );
}

/// The CLI update stages what its in-place writer writes and refuses where
/// that writer refuses. `stranger`'s capsule metadata names only a platform
/// this host does not use, and the next release changes its archive. The
/// writer would replace the archive and then refuse the metadata; the update
/// must refuse before that write, and the data directory stays as it was.
#[tokio::test]
async fn a_cli_update_refuses_metadata_the_writer_refuses_before_it_writes() {
    let root = pack_manifest(&closure_manifest("root", &[]), &[("payload.bin", b"root")]);
    let stranger = pack_manifest(
        &closure_manifest("stranger", &[]),
        &[("payload.bin", b"stranger-v1")],
    );
    let (home, admission, _) = signed_closure_with_seed(
        &[
            ("root".into(), root.clone()),
            ("stranger".into(), stranger.clone()),
        ],
        &[],
        &[],
        None,
    );
    install_row(&home, &admission, "root", &root, true).await;
    let manifest: ComponentsManifest =
        serde_json::from_slice(&fs::read(home.data.join("components.json")).unwrap()).unwrap();
    let info = resolve_platform_info(
        manifest.external.get("stranger").unwrap(),
        &detect_platform(),
    )
    .unwrap();
    let row = admission.row("stranger", info).unwrap();
    let dest = home.data.join("capsules/stranger");
    extract_release_tarball(&home.data, &home.data, &stranger, &dest, &row, None)
        .await
        .unwrap();
    write_platform_cache_metadata(row.info(), &dest).unwrap();
    let seed: [u8; 32] = fs::read(home.data.join("fixture-key.bin"))
        .unwrap()
        .try_into()
        .unwrap();
    let stranger_v2 = pack_manifest(
        &closure_manifest("stranger", &[]),
        &[("payload.bin", b"stranger-v2")],
    );
    let (home_b, admission_b, served_b) = signed_closure_with_seed(
        &[("root".into(), root), ("stranger".into(), stranger_v2)],
        &[],
        &[],
        Some(seed),
    );
    let old_bytes = fs::read(home.data.join("components.json")).unwrap();
    let new_bytes = fs::read(home_b.data.join("components.json")).unwrap();
    let records = crate::capsule_record::UpdateRecords {
        installed: admission.records().cloned(),
        next: admission_b,
    };
    let before = tree_snapshot(&home.data);
    let error = transport::FILES
        .scope(
            served_b,
            refresh_installed_components_for_update(
                &home.data,
                Some(&old_bytes),
                &new_bytes,
                &detect_platform(),
                &records,
            ),
        )
        .await
        .expect_err("the CLI update accepted metadata its writer refuses");
    let text = format!("{error:#}");
    assert!(
        text.contains("provider capsule metadata 'stranger' is not available"),
        "{text}"
    );
    assert_eq!(
        tree_snapshot(&home.data),
        before,
        "the refused CLI update changed the data directory"
    );
}

/// A provider capsule archive whose icon folder holds `sizes`.
fn provider_archive(rootfs: &[u8], sizes: &[u16]) -> Vec<u8> {
    let manifest = serde_json::json!({
        "schema": "elastos.capsule/v1", "name": "object-provider", "version": "0.1.0",
        "description": "Object provider", "author": "elastos", "role": "provider",
        "type": "microvm", "entrypoint": "rootfs.ext4", "icon": "icons",
        "provides": "elastos://object/*",
        "authority": {
            "reason": "Owns object reads for Library.",
            "capabilities": [{
                "resource": "elastos://object/*", "actions": ["read"], "operations": ["read"]
            }],
            "audit_events": ["object.provider.requested"]
        }
    });
    let icons: Vec<String> = sizes
        .iter()
        .map(|size| format!("icons/icon-{size}.png"))
        .collect();
    let mut files: Vec<(&str, &[u8])> = vec![("rootfs.ext4", rootfs)];
    files.extend(icons.iter().map(|path| (path.as_str(), &b"png"[..])));
    pack_manifest(&manifest, &files)
}

/// The next release's provider metadata closes over its release and lacks an
/// icon the in-place writer requires. The CLI update's pre-write stage applies
/// the writer's metadata rule, so it refuses before the data directory changes.
#[tokio::test]
async fn a_cli_update_refuses_metadata_its_writer_rejects_before_it_writes() {
    let provider = provider_archive(b"root", &PROVIDER_ICON_SIZES);
    let (home, admission, _) = signed_closure_fixture(
        &[("object-provider".into(), provider.clone())],
        &["object-provider"],
        &[],
    );
    install_row(&home, &admission, "object-provider", &provider, true).await;
    fs::create_dir_all(home.data.join("bin")).unwrap();
    fs::write(
        home.data.join("bin/object-provider"),
        b"fixture native provider object-provider",
    )
    .unwrap();
    let seed: [u8; 32] = fs::read(home.data.join("fixture-key.bin"))
        .unwrap()
        .try_into()
        .unwrap();
    let sizes: Vec<u16> = PROVIDER_ICON_SIZES
        .into_iter()
        .filter(|size| *size != 256)
        .collect();
    let (home_b, admission_b, served_b) = signed_closure_with_seed(
        &[(
            "object-provider".into(),
            provider_archive(b"root-v2", &sizes),
        )],
        &["object-provider"],
        &[],
        Some(seed),
    );
    let old_bytes = fs::read(home.data.join("components.json")).unwrap();
    let new_bytes = fs::read(home_b.data.join("components.json")).unwrap();
    let records = crate::capsule_record::UpdateRecords {
        installed: admission.records().cloned(),
        next: admission_b,
    };
    let before = tree_snapshot(&home.data);
    let error = transport::FILES
        .scope(
            served_b,
            refresh_installed_components_for_update(
                &home.data,
                Some(&old_bytes),
                &new_bytes,
                &detect_platform(),
                &records,
            ),
        )
        .await
        .expect_err("the CLI update accepted metadata its writer refuses");
    let text = format!("{error:#}");
    assert!(
        text.contains("installed capsule metadata 'object-provider' failed validation")
            && text.contains("icon-256.png"),
        "{text}"
    );
    assert_eq!(
        tree_snapshot(&home.data),
        before,
        "the refused CLI update changed the data directory"
    );
}

/// A kept root pins a dependency by bundle CID. The next release changes that
/// dependency and leaves the root's record alone. Staging must refuse before
/// the installed dependency changes.
#[tokio::test]
async fn a_kept_root_is_refused_when_the_next_release_changes_its_cid_pin() {
    let dep_v1 = pack_manifest(&closure_manifest("dep", &[]), &[("payload.bin", b"dep-v1")]);
    let dep_cid = recorded_member_cid("dep", &dep_v1);
    let root = pack_manifest(
        &explicit_requirement("root", "dep", &dep_cid),
        &[("payload.bin", b"root")],
    );
    let (home, admission, _) = signed_closure_with_seed(
        &[
            ("root".into(), root.clone()),
            ("dep".into(), dep_v1.clone()),
        ],
        &[],
        &[],
        None,
    );
    install_row(&home, &admission, "dep", &dep_v1, true).await;
    install_row(&home, &admission, "root", &root, true).await;
    let seed: [u8; 32] = fs::read(home.data.join("fixture-key.bin"))
        .unwrap()
        .try_into()
        .unwrap();
    let dep_v2 = pack_manifest(&closure_manifest("dep", &[]), &[("payload.bin", b"dep-v2")]);
    let (home_b, admission_b, served_b) = signed_closure_with_seed(
        &[("root".into(), root), ("dep".into(), dep_v2)],
        &[],
        &[],
        Some(seed),
    );
    let old_bytes = fs::read(home.data.join("components.json")).unwrap();
    let new_bytes = fs::read(home_b.data.join("components.json")).unwrap();
    let platform = detect_platform();
    let old_manifest: ComponentsManifest = serde_json::from_slice(&old_bytes).unwrap();
    let new_manifest: ComponentsManifest = serde_json::from_slice(&new_bytes).unwrap();
    let records = crate::capsule_record::UpdateRecords {
        installed: admission.records().cloned(),
        next: admission_b,
    };
    assert!(
        !records.changed(
            "root",
            resolve_platform_info(old_manifest.external.get("root").unwrap(), &platform),
            resolve_platform_info(new_manifest.external.get("root").unwrap(), &platform).unwrap(),
        ),
        "the kept root's record changed, so this row does not prove the gap"
    );
    let installed = fs::read(home.data.join("capsules/dep/payload.bin")).unwrap();
    let error = stage_update_support(
        &home.data,
        &old_bytes,
        &new_bytes,
        &platform,
        &records,
        &fixture_fetch(served_b),
        &mut IdleOwner,
    )
    .await
    .expect_err("a kept root accepted a dependency whose bundle CID changed")
    .to_string();
    assert!(
        error.contains("bundle_requirement_mismatch") && error.contains(&dep_cid),
        "{error}"
    );
    assert_eq!(
        fs::read(home.data.join("capsules/dep/payload.bin")).unwrap(),
        installed
    );
}

/// The CLI update refreshes support in place. A kept root pins a dependency by
/// bundle CID and the next release changes only that dependency. The refresh
/// must run the same kept-closure check the staged update runs, before its
/// first write: the update is refused by the root's name, the data directory
/// is byte for byte as it was, and the root still passes the launch check.
#[tokio::test]
async fn a_cli_update_refuses_a_kept_root_whose_cid_pin_changed() {
    let dep_v1 = pack_manifest(&closure_manifest("dep", &[]), &[("payload.bin", b"dep-v1")]);
    let root = pack_manifest(
        &explicit_requirement("root", "dep", &recorded_member_cid("dep", &dep_v1)),
        &[("payload.bin", b"root")],
    );
    let (home, admission, _) = signed_closure_with_seed(
        &[
            ("root".into(), root.clone()),
            ("dep".into(), dep_v1.clone()),
        ],
        &[],
        &[],
        None,
    );
    install_row(&home, &admission, "dep", &dep_v1, true).await;
    install_row(&home, &admission, "root", &root, true).await;
    let seed: [u8; 32] = fs::read(home.data.join("fixture-key.bin"))
        .unwrap()
        .try_into()
        .unwrap();
    let dep_v2 = pack_manifest(&closure_manifest("dep", &[]), &[("payload.bin", b"dep-v2")]);
    let (home_b, admission_b, served_b) = signed_closure_with_seed(
        &[("root".into(), root), ("dep".into(), dep_v2)],
        &[],
        &[],
        Some(seed),
    );
    let old_bytes = fs::read(home.data.join("components.json")).unwrap();
    let new_bytes = fs::read(home_b.data.join("components.json")).unwrap();
    let records = crate::capsule_record::UpdateRecords {
        installed: admission.records().cloned(),
        next: admission_b,
    };
    let before = tree_snapshot(&home.data);
    let error = transport::FILES
        .scope(
            served_b,
            refresh_installed_components_for_update(
                &home.data,
                Some(&old_bytes),
                &new_bytes,
                &detect_platform(),
                &records,
            ),
        )
        .await
        .expect_err("the CLI update kept a root whose dependency's bundle CID changed");
    let text = format!("{error:#}");
    assert!(
        text.contains("root")
            && text.contains("bundle_requirement_mismatch")
            && text.contains("dep:"),
        "{text}"
    );
    assert_eq!(
        tree_snapshot(&home.data),
        before,
        "the refused CLI update changed the data directory"
    );
    verify_installed_launch_closure(&home.data, "root")
        .await
        .unwrap();
}

/// A signed release moves a planned artifact's `install_path` out of the
/// release support folders: up one folder onto an installed capsule, or to an
/// absolute path. The CLI update stages the plan before it judges kept roots,
/// so it must refuse that destination by the artifact's name before it writes.
/// A kept root whose pinned dependency changed makes the old code refuse after
/// that write instead. Nothing is written in the data directory or outside the
/// stage, and the root still opens.
#[tokio::test]
async fn a_cli_update_refuses_an_artifact_install_path_outside_the_stage() {
    let outside = tempfile::tempdir().unwrap();
    let absolute = fs::canonicalize(outside.path()).unwrap().join("escape");
    for install_path in ["../capsules/dep", absolute.to_str().unwrap()] {
        let dep_v1 = pack_manifest(&closure_manifest("dep", &[]), &[("payload.bin", b"dep-v1")]);
        let root = pack_manifest(
            &explicit_requirement("root", "dep", &recorded_member_cid("dep", &dep_v1)),
            &[("payload.bin", b"root")],
        );
        let tool = pack_manifest(&closure_manifest("tool", &[]), &[("payload.bin", b"tool")]);
        let (home, admission, _) = signed_closure_with_seed(
            &[
                ("root".into(), root.clone()),
                ("dep".into(), dep_v1.clone()),
                ("tool".into(), tool.clone()),
            ],
            &[],
            &[],
            None,
        );
        install_row(&home, &admission, "dep", &dep_v1, true).await;
        install_row(&home, &admission, "root", &root, true).await;
        install_row(&home, &admission, "tool", &tool, true).await;
        let seed: [u8; 32] = fs::read(home.data.join("fixture-key.bin"))
            .unwrap()
            .try_into()
            .unwrap();
        let dep_v2 = pack_manifest(&closure_manifest("dep", &[]), &[("payload.bin", b"dep-v2")]);
        let (home_b, admission_b, served_b) = signed_closure_with_paths(
            &[
                ("root".into(), root),
                ("dep".into(), dep_v2),
                ("tool".into(), tool),
            ],
            &[],
            &[],
            Some(seed),
            &[("tool", install_path)],
            &[],
            ClosureExtras::default(),
        );
        let old_bytes = fs::read(home.data.join("components.json")).unwrap();
        let new_bytes = fs::read(home_b.data.join("components.json")).unwrap();
        let records = crate::capsule_record::UpdateRecords {
            installed: admission.records().cloned(),
            next: admission_b,
        };
        let before = tree_snapshot(&home.data);
        let error = transport::FILES
            .scope(
                served_b,
                refresh_installed_components_for_update(
                    &home.data,
                    Some(&old_bytes),
                    &new_bytes,
                    &detect_platform(),
                    &records,
                ),
            )
            .await
            .expect_err("the CLI update accepted an artifact outside the support folders");
        let text = format!("{error:#}");
        assert!(
            text.contains(&format!("tool install path {install_path} is refused"))
                && text.contains("unsafe release support path"),
            "{text}"
        );
        assert_eq!(
            tree_snapshot(&home.data),
            before,
            "the refused CLI update changed the data directory ({install_path})"
        );
        assert_eq!(
            tree_snapshot(outside.path()),
            Vec::<String>::new(),
            "the refused CLI update wrote outside the stage ({install_path})"
        );
        verify_installed_launch_closure(&home.data, "root")
            .await
            .unwrap();
    }
}

/// A kept root's dependency grows one more link. The dependency's own closure
/// stays within depth 4, so installing that dependency alone would pass. The
/// root's closure is then depth 5 and must be refused before commit.
#[tokio::test]
async fn a_kept_root_is_refused_when_the_next_release_makes_its_closure_too_deep() {
    let c = pack_manifest(&closure_manifest("c", &[]), &[("payload.bin", b"c")]);
    let b = pack_manifest(&closure_manifest("b", &["c"]), &[("payload.bin", b"b")]);
    let a = pack_manifest(&closure_manifest("a", &["b"]), &[("payload.bin", b"a")]);
    let dep = pack_manifest(&closure_manifest("dep", &[]), &[("payload.bin", b"dep")]);
    let root = pack_manifest(
        &closure_manifest("root", &["dep"]),
        &[("payload.bin", b"root")],
    );
    let (home, admission, _) = signed_closure_with_seed(
        &[
            ("c".into(), c.clone()),
            ("b".into(), b.clone()),
            ("a".into(), a.clone()),
            ("dep".into(), dep.clone()),
            ("root".into(), root.clone()),
        ],
        &[],
        &[],
        None,
    );
    install_row(&home, &admission, "c", &c, true).await;
    install_row(&home, &admission, "b", &b, true).await;
    install_row(&home, &admission, "a", &a, true).await;
    install_row(&home, &admission, "dep", &dep, true).await;
    install_row(&home, &admission, "root", &root, true).await;
    let seed: [u8; 32] = fs::read(home.data.join("fixture-key.bin"))
        .unwrap()
        .try_into()
        .unwrap();
    let dep_v2 = pack_manifest(&closure_manifest("dep", &["a"]), &[("payload.bin", b"dep")]);
    let (home_b, admission_b, served_b) = signed_closure_with_seed(
        &[
            ("c".into(), c),
            ("b".into(), b),
            ("a".into(), a),
            ("dep".into(), dep_v2),
            ("root".into(), root),
        ],
        &[],
        &[],
        Some(seed),
    );
    let old_bytes = fs::read(home.data.join("components.json")).unwrap();
    let new_bytes = fs::read(home_b.data.join("components.json")).unwrap();
    let records = crate::capsule_record::UpdateRecords {
        installed: admission.records().cloned(),
        next: admission_b,
    };
    let installed = fs::read(home.data.join("capsules/dep/capsule.json")).unwrap();
    let error = stage_update_support(
        &home.data,
        &old_bytes,
        &new_bytes,
        &detect_platform(),
        &records,
        &fixture_fetch(served_b),
        &mut IdleOwner,
    )
    .await
    .expect_err("a kept root accepted a dependency chain past depth 4")
    .to_string();
    assert!(error.contains("bundle_closure_too_deep"), "{error}");
    assert_eq!(
        fs::read(home.data.join("capsules/dep/capsule.json")).unwrap(),
        installed
    );
}

/// The kept-closure overlay links only the archive cache and the release's own
/// capsule directories. A link elsewhere under `capsules/` is not part of any
/// closure, so it does not stop an update.
#[tokio::test]
async fn a_link_outside_the_release_capsules_does_not_stop_staging() {
    let (home, admission, served) = installed_root_and_dep().await;
    std::os::unix::fs::symlink(
        home.data.join("components.json"),
        home.data.join("capsules/stray"),
    )
    .unwrap();
    let components = fs::read(home.data.join("components.json")).unwrap();
    let records = crate::capsule_record::UpdateRecords {
        installed: admission.records().cloned(),
        next: admission,
    };
    stage_update_support(
        &home.data,
        &components,
        &components,
        &detect_platform(),
        &records,
        &fixture_fetch(served),
        &mut IdleOwner,
    )
    .await
    .unwrap();
}

/// A kept root requires a provider whose capsule directory is gone. The
/// provider binary and the signed archive are still present, so the binary
/// looks installed. The update must put the capsule directory back.
#[tokio::test]
async fn a_kept_root_repairs_a_missing_provider_capsule_directory() {
    let provider_manifest = serde_json::json!({
        "schema": "elastos.capsule/v1",
        "name": "object-provider",
        "version": "0.1.0",
        "description": "Object provider",
        "author": "elastos",
        "role": "provider",
        "type": "microvm",
        "entrypoint": "rootfs.ext4",
        "icon": "icons",
        "provides": "elastos://object/*",
        "authority": {
            "reason": "Owns object reads for Library.",
            "capabilities": [{
                "resource": "elastos://object/*",
                "actions": ["read"],
                "operations": ["read"]
            }],
            "audit_events": ["object.provider.requested"]
        }
    });
    let icon = b"png";
    let provider = pack_manifest(
        &provider_manifest,
        &[
            ("rootfs.ext4", b"root"),
            ("icons/icon-32.png", icon),
            ("icons/icon-64.png", icon),
            ("icons/icon-128.png", icon),
            ("icons/icon-256.png", icon),
        ],
    );
    let library = pack_manifest(
        &closure_manifest("library", &["object-provider"]),
        &[("payload.bin", b"library")],
    );
    let (home, admission, served) = signed_closure_fixture(
        &[
            ("library".into(), library.clone()),
            ("object-provider".into(), provider.clone()),
        ],
        &["object-provider"],
        &[],
    );
    install_row(&home, &admission, "object-provider", &provider, true).await;
    install_row(&home, &admission, "library", &library, true).await;
    let binary = b"fixture native provider object-provider";
    fs::create_dir_all(home.data.join("bin")).unwrap();
    fs::write(home.data.join("bin/object-provider"), binary).unwrap();
    let resolved = admission
        .pins
        .as_ref()
        .unwrap()
        .resolve("object-provider", false)
        .unwrap();
    let row = admission.row("object-provider", resolved.info()).unwrap();
    assert!(crate::release_closure::archive_path(&home.data, &row)
        .unwrap()
        .is_file());
    fs::remove_dir_all(home.data.join("capsules/object-provider")).unwrap();
    let components = fs::read(home.data.join("components.json")).unwrap();
    let records = crate::capsule_record::UpdateRecords {
        installed: admission.records().cloned(),
        next: admission,
    };
    let (_stage, paths) = stage_update_support(
        &home.data,
        &components,
        &components,
        &detect_platform(),
        &records,
        &fixture_fetch(served),
        &mut IdleOwner,
    )
    .await
    .unwrap();
    assert!(
        paths
            .iter()
            .any(|(relative, _)| relative == Path::new("capsules/object-provider")),
        "a kept root's missing provider capsule was left out of the repair: {paths:?}"
    );
}

fn registry_components(capsules: serde_json::Value) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "schema": "elastos.components/v1",
        "external": {},
        "capsules": capsules,
        "profiles": {}
    }))
    .unwrap()
}

/// Records cover external rows only. A mixed registry is refused before fetch.
#[tokio::test]
async fn a_recorded_release_refuses_a_mixed_legacy_registry() {
    let manifest = explicit_requirement("app", "missing", crate::bundle_admission::tests::CID_A);
    let archive = pack_manifest(&manifest, &[("payload.bin", b"app")]);
    let cid = catalog_head_cid(&archive).unwrap();
    let sha = hex::encode(sha2::Sha256::digest(&archive));
    let (home, admission, _) = signed_closure_fixture(&[("app".into(), archive.clone())], &[], &[]);
    let app = home.data.join("capsules/app");
    fs::create_dir_all(&app).unwrap();
    fs::write(app.join("capsule.json"), b"previous").unwrap();
    let old = registry_components(serde_json::json!({}));
    let new = registry_components(serde_json::json!({
        "app": {"cid": cid, "sha256": sha, "size": archive.len()}
    }));
    let mut served = HashMap::new();
    served.insert(cid, archive);
    let error = stage_update_support(
        &home.data,
        &old,
        &new,
        &detect_platform(),
        &crate::capsule_record::UpdateRecords {
            installed: None,
            next: admission,
        },
        &fixture_fetch(served),
        &mut IdleOwner,
    )
    .await
    .unwrap_err();
    let text = format!("{error:#}");
    assert!(text.contains("capsule registry must be empty"), "{text}");
    assert_eq!(fs::read(app.join("capsule.json")).unwrap(), b"previous");
}

#[tokio::test]
async fn an_installed_release_component_starts_with_its_closed_dependencies() {
    let mut manifest: serde_json::Value =
        serde_json::from_str(&crate::runtime::tests::component_manifest_json("root")).unwrap();
    manifest["requires"] = serde_json::json!([{"name":"dep","kind":"capsule"}]);
    let wasm = crate::runtime::tests::quiet_component();
    let root = pack_manifest(
        &manifest,
        &[(manifest["entrypoint"].as_str().unwrap(), &wasm)],
    );
    let dep = pack_manifest(&closure_manifest("dep", &[]), &[("payload.bin", b"dep")]);
    let (home, admission, served) = signed_closure_fixture(
        &[("root".into(), root.clone()), ("dep".into(), dep)],
        &[],
        &[],
    );
    let pins = admission.pins.as_ref().unwrap();
    let resolved = pins.resolve("root", false).unwrap();
    let row = admission.row("root", resolved.info()).unwrap();
    let dest = home.data.join("capsules/root");
    extract_release_tarball(
        &home.data,
        &home.data,
        &root,
        &dest,
        &row,
        Some(&fixture_fetch(served)),
    )
    .await
    .unwrap();
    write_platform_cache_metadata(row.info(), &dest).unwrap();
    record_install_cid(&home.data, &dest, &dest);
    let child = crate::runtime_control::managed_home_child_data_dir(&home.data);
    fs::create_dir_all(&child).unwrap();
    fs::copy(
        home.data.join("components.json"),
        child.join("components.json"),
    )
    .unwrap();
    let source = installed_release_source(&home.data).unwrap().unwrap();
    crate::installed_release::project_verified_release(&home.data, &child, &source).unwrap();
    crate::installed_release::configure_managed_home_capsule_parent(&home.data, &child).unwrap();
    let runtime = crate::runtime::Runtime::with_providers_and_component(
        std::sync::Arc::new(
            elastos_storage::providers::LocalFSProvider::new(child.join("storage"))
                .await
                .unwrap(),
        ),
        Vec::new(),
        Some(std::sync::Arc::new(
            elastos_compute::providers::ComponentProvider::new(),
        )),
    );
    runtime
        .configure_home_capsule_admission(&child, &[], false)
        .await
        .unwrap();
    runtime.run_local(&dest, Vec::new()).await.unwrap();
    let outside = child.join("root");
    fs::rename(&dest, &outside).unwrap();
    let result = crate::runtime::tests::before_load(&runtime, &outside).await;
    fs::rename(&outside, &dest).unwrap();
    assert!(result.contains("bundle_not_release_row"), "{result}");
    fs::write(home.data.join("capsules/dep/payload.bin"), b"changed").unwrap();
    let error = runtime
        .run_local(&dest, Vec::new())
        .await
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("bundle_release_bytes") && error.contains("dep"),
        "{error}"
    );
}

/// Seal finished route fixtures, preserving the other component rows on the
/// Home. Pack before writing receipts because the installer adds them itself.
pub(crate) fn sign_installed_route_capsules(data: &Path, names: &[&str]) {
    let manifest_path = data.join("components.json");
    let mut components: serde_json::Value =
        serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
    let archives = data.join("capsules/.archives");
    fs::create_dir_all(&archives).unwrap();
    for name in names {
        let path = format!("capsules/{name}");
        let folder = data.join(&path);
        let archive = pack_tree(&folder, "pkg");
        let checksum = format!("{:x}", sha2::Sha256::digest(&archive));
        let mut info: PlatformInfo = serde_json::from_value(serde_json::json!({
            "release_path": format!("{name}-capsule.tar.gz"),
            "extract_path": "pkg",
            "install_path": path,
            "checksum": format!("sha256:{checksum}"),
            "size": archive.len(),
            "cid": catalog_head_cid(&archive).unwrap(),
        }))
        .unwrap();
        fs::write(archives.join(&checksum), archive).unwrap();
        write_platform_cache_metadata(&info, &folder).unwrap();
        info.extra.insert(
            "bundle_cid".into(),
            crate::stage_cmd::bundle_cid(&folder).unwrap().into(),
        );
        components["external"][name]["platforms"][detect_platform()] =
            serde_json::to_value(info).unwrap();
    }
    let components = serde_json::to_vec(&components).unwrap();
    fs::write(manifest_path, &components).unwrap();
    let key = ed25519_dalek::SigningKey::from_bytes(&[0x71; 32]);
    let records = crate::capsule_record::records_matching_components(&components, &key);
    crate::installed_release::tests::sign_recorded_test_install(data, Some(records));
}

/// Before the release is signed: the program of this test is the one of the
/// release, so Home may start its app Runtime.
pub(crate) fn install_this_program(data: &Path) {
    let program = data.join("fixture-runtime-bin");
    fs::copy(std::env::current_exe().unwrap(), &program).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(program, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

/// Place a release-signed fixture on disk without a launch decision. The
/// route tests own that decision, including refusal of missing requirements.
pub(crate) fn install_browser_admission_fixture(
    name: &str,
    archive: Vec<u8>,
) -> (
    crate::installed_release::tests::Fixture,
    crate::capsule_record::AdmittedRow,
) {
    let (home, admission, _) =
        signed_closure_fixture(&[(name.to_owned(), archive.clone())], &[], &[]);
    let row = place_signed_route_fixture(&home.data, &admission, name, &archive);
    (home, row)
}

// Use the signed archive and its receipts directly. The normal installer
// checks dependencies itself, before the route under test gets to run.
fn place_signed_route_fixture(
    data: &Path,
    admission: &crate::capsule_record::Admission,
    name: &str,
    archive: &[u8],
) -> crate::capsule_record::AdmittedRow {
    let pins = admission.pins.as_ref().unwrap();
    let row = pins.resolve(name, false).unwrap();
    let (_temp, folder) = crate::release_closure::unpack(archive, &row).unwrap();
    write_recorded_receipts(&row, &folder, Some(pins)).unwrap();
    let destination = data.join(row.info().install_path.as_ref().unwrap());
    atomic_copy_dir(&folder, &destination).unwrap();
    let path = crate::release_closure::archive_path(data, &row).unwrap();
    atomic_write_file(&path, archive).unwrap();
    row
}

async fn cached_browser(data: &Path) {
    wait_until_browser_stamps_are_stable(data);
    let first = admit_browser_capsule_folder(data, "browser").await.unwrap();
    let next = admit_browser_capsule_folder(data, "browser").await.unwrap();
    assert!(std::sync::Arc::ptr_eq(&first.snapshot, &next.snapshot));
}

/// After a clock is set back, a file can be from a later time than now. Home
/// serves its app, and checks it in full each time, until the clock is past it.
#[tokio::test]
async fn browser_admission_serves_an_app_whose_files_are_ahead_of_the_clock() {
    let (home, _) =
        install_browser_admission_fixture("browser", browser_archive(serde_json::json!([])));
    let page = home.data.join("capsules/browser/payload.bin");
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(3600);
    let file = fs::File::open(&page).unwrap();
    file.set_modified(later).unwrap();
    // The write itself leaves the current second. Only the file's date is ahead.
    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    let first = admit_browser_capsule_folder(&home.data, "browser")
        .await
        .unwrap();
    let next = admit_browser_capsule_folder(&home.data, "browser")
        .await
        .unwrap();
    assert!(!std::sync::Arc::ptr_eq(&first.snapshot, &next.snapshot));
    next.read_asset(page).await.unwrap();
    // The wait of the other tests must not last as long as the clock went back.
    cached_browser(&home.data).await;
}

#[tokio::test]
async fn browser_admission_rechecks_a_cached_app_after_revocation() {
    let root = browser_archive(serde_json::json!([]));
    let (home, admission, _) =
        signed_closure_fixture(&[("browser".into(), root.clone())], &[], &[]);
    install_row(&home, &admission, "browser", &root, true).await;
    // Keep the same directory entries so only the file contents prove the change.
    crate::bundle_revocation::record_revocations(&home.data, &[]).unwrap();
    cached_browser(&home.data).await;
    let cid = revoke_release_member(&home.data, &admission, "browser");
    assert!(model_unchanged_coarse_stamp_for_test(&home.data, "browser"));
    let error = admit_browser_capsule_folder(&home.data, "browser")
        .await
        .err()
        .expect("cached app opened after revocation");
    let text = format!("{error:#}");
    assert!(
        text.contains("bundle_revoked") && text.contains(&cid),
        "{text}"
    );
}

/// Home writes these folders while it runs: sign-in state beside the
/// revocations, and wallet, library and publisher files beside the release.
/// That must not refuse a page being served, or check a cached app again.
#[tokio::test]
async fn browser_admission_serves_an_app_while_home_saves_its_own_state() {
    for saved in [
        "ElastOS/System/Auth/auth-state.json",
        "ElastOS/System/device-launch-grant.json",
        "ElastOS/SystemServices/Wallet/store.json",
        "ElastOS/SystemServices/Publisher/objects.json",
        "ElastOS/Documents/note.txt",
    ] {
        let (home, _) =
            install_browser_admission_fixture("browser", browser_archive(serde_json::json!([])));
        for folder in ["ElastOS/System/Auth", "ElastOS/SystemServices/Publisher"] {
            fs::create_dir_all(home.data.join(folder)).unwrap();
        }
        cached_browser(&home.data).await;
        let admitted = admit_browser_capsule_folder(&home.data, "browser")
            .await
            .unwrap();
        let snapshot = std::sync::Arc::clone(&admitted.snapshot);
        // Home saves by writing a temporary file and renaming it.
        let path = home.data.join(saved);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path.with_extension("tmp"), b"{}").unwrap();
        fs::rename(path.with_extension("tmp"), &path).unwrap();
        assert!(
            snapshot.inputs_match(),
            "saving {saved} refused an app that was being checked"
        );
        admitted
            .read_asset(home.data.join("capsules/browser/capsule.json"))
            .await
            .unwrap_or_else(|error| panic!("saving {saved} refused an app page: {error:#}"));
        let next = admit_browser_capsule_folder(&home.data, "browser")
            .await
            .unwrap();
        assert!(std::sync::Arc::ptr_eq(&snapshot, &next.snapshot), "{saved}");
    }
}

#[derive(Clone, Default)]
struct WarningWriter(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for WarningWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub(crate) fn captured_warnings() -> (
    std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    crate::isolated_test_subscriber::IsolatedTestSubscriber,
) {
    let writer = WarningWriter::default();
    let output = std::sync::Arc::clone(&writer.0);
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::WARN)
        .with_ansi(false)
        .without_time()
        .with_writer(move || writer.clone())
        .finish();
    (
        output,
        crate::isolated_test_subscriber::with_isolated_test_subscriber(subscriber),
    )
}

/// A revocation written inside the check, after its inputs were recorded.
#[tokio::test]
async fn browser_admission_refuses_an_app_revoked_inside_its_check() {
    let root = browser_archive(serde_json::json!([]));
    let (home, admission, _) =
        signed_closure_fixture(&[("browser".into(), root.clone())], &[], &[]);
    install_row(&home, &admission, "browser", &root, true).await;
    fs::create_dir_all(home.data.join("ElastOS/System/Auth")).unwrap();
    let data = home.data.clone();
    crate::setup::during_next_browser_check(&home.data, move || {
        revoke_release_member(&data, &admission, "browser");
    });
    let refused = admit_browser_capsule_folder(&home.data, "browser").await;
    assert!(home.data.join(crate::bundle_revocation::FILE).exists());
    assert!(
        refused.is_err(),
        "an app revoked inside its check was admitted"
    );
}

/// A file that changes between the check and the read is a change like any other.
#[tokio::test]
async fn an_app_file_that_changed_after_the_check_makes_the_request_check_again() {
    let (home, _) =
        install_browser_admission_fixture("browser", browser_archive(serde_json::json!([])));
    let file = home.data.join("capsules/browser/capsule.json");
    let admitted = admit_browser_capsule_folder(&home.data, "browser")
        .await
        .unwrap();
    let bytes = fs::read(&file).unwrap();
    fs::remove_file(&file).unwrap();
    fs::write(&file, bytes).unwrap();
    let (log, guard) = captured_warnings();
    let error = admitted.read_asset(file).await.unwrap_err();
    drop(guard);
    assert!(error.is::<InputsChanged>(), "{error:#}");
    let log = String::from_utf8(log.lock().unwrap().clone()).unwrap();
    assert!(
        log.contains("asset changed after browser admission"),
        "{log}"
    );
    assert!(
        log.contains("\"capsules/browser/capsule.json\": asset changed"),
        "the log did not name the file: {log}"
    );
}

/// A request that checks again judges everything anew: the first check fails because a setting
/// changed, the app is revoked meanwhile, and the second check refuses it for that.
#[tokio::test]
async fn a_request_that_checks_again_refuses_an_app_revoked_meanwhile() {
    let root = browser_archive(serde_json::json!([]));
    let (home, admission, _) =
        signed_closure_fixture(&[("browser".into(), root.clone())], &[], &[]);
    install_row(&home, &admission, "browser", &root, true).await;
    fs::create_dir_all(home.data.join("ElastOS/System/Auth")).unwrap();
    let data = home.data.clone();
    crate::setup::during_next_browser_check(&home.data, move || {
        fs::write(data.join("config.toml"), b"# changed\n").unwrap();
        let again = data.clone();
        crate::setup::during_next_browser_check(&data, move || {
            revoke_release_member(&again, &admission, "browser");
        });
    });
    let answer = check_page_until_update_ends(&home.data, || {
        admit_browser_capsule_folder(&home.data, "browser")
    });
    let last = format!("{:#}", answer.await.err().expect("a revoked app opened"));
    assert!(last.contains("bundle_revoked"), "{last}");
}

/// The folder's own time no longer counts, so the revocation file must: the
/// first one ever written, and a later one. Each is written after the check
/// and before the page is read.
#[tokio::test]
async fn browser_admission_refuses_an_app_revoked_before_its_page_is_read() {
    for first in [true, false] {
        let root = browser_archive(serde_json::json!([]));
        let (home, admission, _) =
            signed_closure_fixture(&[("browser".into(), root.clone())], &[], &[]);
        install_row(&home, &admission, "browser", &root, true).await;
        fs::create_dir_all(home.data.join("ElastOS/System/Auth")).unwrap();
        if !first {
            crate::bundle_revocation::record_revocations(&home.data, &[]).unwrap();
        }
        assert_ne!(
            home.data.join(crate::bundle_revocation::FILE).exists(),
            first
        );
        cached_browser(&home.data).await;
        let admitted = admit_browser_capsule_folder(&home.data, "browser")
            .await
            .unwrap();
        let cid = revoke_release_member(&home.data, &admission, "browser");
        assert!(!admitted.snapshot.inputs_match(), "first={first}");
        let (log, guard) = captured_warnings();
        let read = admitted
            .read_asset(home.data.join("capsules/browser/capsule.json"))
            .await;
        drop(guard);
        assert!(read.is_err(), "a revoked app's page was served");
        // One line says why the page failed, and names nothing but the app.
        let log = String::from_utf8(log.lock().unwrap().clone()).unwrap();
        assert_eq!(log.lines().count(), 1, "{log}");
        assert!(log.contains("the inputs of browser changed"), "{log}");
        assert!(!log.contains(home.data.to_str().unwrap()) && !log.contains(&cid));
        let error = admit_browser_capsule_folder(&home.data, "browser")
            .await
            .err()
            .expect("cached app opened after its revocation");
        let text = format!("{error:#}");
        assert!(
            text.contains("bundle_revoked") && text.contains(&cid),
            "{text}"
        );
    }
}

/// An input that changes inside the first check refuses that page only, and one
/// line says why. A name from the address cannot add a line of its own.
#[tokio::test]
async fn browser_admission_names_the_app_whose_inputs_changed_during_the_check() {
    let (home, _) =
        install_browser_admission_fixture("browser", browser_archive(serde_json::json!([])));
    let config = home.data.join("config.toml");
    crate::setup::during_next_browser_check(&home.data, move || {
        fs::write(config, b"# changed\n").unwrap();
    });
    let (log, guard) = captured_warnings();
    let refused = admit_browser_capsule_folder(&home.data, "browser").await;
    drop(guard);
    let error = refused.err().expect("changed inputs were admitted");
    assert!(error.is::<InputsChanged>(), "{error:#}");
    let log = String::from_utf8(log.lock().unwrap().clone()).unwrap();
    assert_eq!(log.lines().count(), 1, "{log}");
    assert!(log.contains("the inputs of browser changed"), "{log}");
    assert!(!log.contains(home.data.to_str().unwrap()), "{log}");
    assert!(admit_browser_capsule_folder(&home.data, "browser")
        .await
        .is_ok());
    let forged = InputsChanged("a\nb".into()).to_string();
    assert_eq!(forged.lines().count(), 1, "{forged}");
}

/// Folder times that the check ignores are never named. The log names the
/// release input that actually made the check refuse.
#[tokio::test]
async fn browser_admission_log_skips_folder_times_the_check_ignores() {
    let (home, _) =
        install_browser_admission_fixture("browser", browser_archive(serde_json::json!([])));
    let auth = home.data.join("ElastOS/System/Auth");
    fs::create_dir_all(&auth).unwrap();
    wait_until_browser_stamps_are_stable(&home.data);
    let admitted = admit_browser_capsule_folder(&home.data, "browser")
        .await
        .unwrap();
    let state = auth.join("auth-state.json");
    fs::write(state.with_extension("tmp"), b"{}").unwrap();
    fs::rename(state.with_extension("tmp"), &state).unwrap();
    let head = elastos_common::localhost::installation_release_head_path(&home.data);
    freshen_mtime(&head);
    assert!(
        !admitted.snapshot.inputs_match(),
        "a changed release head was treated as current"
    );
    let (log, guard) = captured_warnings();
    let read = admitted
        .read_asset(home.data.join("capsules/browser/capsule.json"))
        .await;
    drop(guard);
    assert!(read.is_err(), "a changed release head served a page");
    let log = String::from_utf8(log.lock().unwrap().clone()).unwrap();
    assert_eq!(log.lines().count(), 1, "{log}");
    assert!(
        log.contains("installation/release-head.json"),
        "the log did not name the release head: {log}"
    );
    assert!(
        !log.contains("ElastOS/System/Auth") && !log.contains("\"\":"),
        "the log blamed a folder time the check ignores: {log}"
    );
}

/// Home writes files of its own in each folder above the publisher's release. That changes
/// the folder's time only, so the log names the release input that changed after it.
#[tokio::test]
async fn browser_admission_log_skips_each_folder_above_the_publisher_release() {
    let (home, _) =
        install_browser_admission_fixture("browser", browser_archive(serde_json::json!([])));
    fs::create_dir_all(home.data.join("ElastOS/SystemServices/Publisher")).unwrap();
    wait_until_browser_stamps_are_stable(&home.data);
    let head = elastos_common::localhost::installation_release_head_path(&home.data);
    for folder in [
        "",
        "ElastOS",
        "ElastOS/SystemServices",
        "ElastOS/SystemServices/Publisher",
    ] {
        let admitted = admit_browser_capsule_folder(&home.data, "browser")
            .await
            .unwrap();
        let path = home.data.join(folder);
        let time = || fs::metadata(&path).unwrap().modified().unwrap();
        let before = time();
        fs::write(path.join("saved.json"), b"{}").unwrap();
        assert_ne!(time(), before, "the write left the time of {folder:?}");
        assert!(
            admitted.snapshot.inputs_match(),
            "the check counted the time of {folder:?}"
        );
        freshen_mtime(&head);
        let (log, guard) = captured_warnings();
        let read = admitted
            .read_asset(home.data.join("capsules/browser/capsule.json"))
            .await;
        drop(guard);
        assert!(read.is_err(), "a changed release head served a page");
        let log = String::from_utf8(log.lock().unwrap().clone()).unwrap();
        assert_eq!(log.lines().count(), 1, "{log}");
        assert!(
            log.contains("\"installation/release-head.json\": time"),
            "after a write in {folder:?} the log did not name the release head: {log}"
        );
    }
}

/// Two inputs differ here, but the read refuses for the release head only: a write that kept
/// its file's stamp shows in the contents, which the read of another file does not look at.
#[tokio::test]
async fn browser_admission_log_names_what_the_read_refused_before_other_contents() {
    let (home, _) =
        install_browser_admission_fixture("browser", browser_archive(serde_json::json!([])));
    cached_browser(&home.data).await;
    flip_first_byte(&home.data.join("capsules/browser/payload.bin"));
    assert!(model_unchanged_coarse_stamp_for_test(&home.data, "browser"));
    let data = fs::canonicalize(&home.data).unwrap();
    let key = (data.clone(), "browser".to_owned());
    let snapshot = BROWSER_ADMISSION_CACHE[browser_admission_shard(&key)]
        .lock()
        .unwrap()[&key]
        .clone();
    assert!(snapshot.is_current() && !snapshot.inputs_match());
    let admitted = BrowserCapsuleAdmission {
        data_dir: data.clone(),
        snapshot,
        cutover: None,
    };
    freshen_mtime(&elastos_common::localhost::installation_release_head_path(
        &data,
    ));
    let (log, guard) = captured_warnings();
    let read = admitted
        .read_asset(data.join("capsules/browser/capsule.json"))
        .await;
    drop(guard);
    assert!(read.is_err(), "a changed release head served a page");
    let log = String::from_utf8(log.lock().unwrap().clone()).unwrap();
    assert_eq!(log.lines().count(), 1, "{log}");
    assert!(
        log.contains("\"installation/release-head.json\": time"),
        "the log did not name the release head: {log}"
    );
}

/// A linked input that points somewhere else is named, not reported as changed back.
#[tokio::test]
async fn browser_admission_log_names_a_retargeted_linked_input() {
    use std::os::unix::fs::symlink;
    let (home, _) =
        install_browser_admission_fixture("browser", browser_archive(serde_json::json!([])));
    let first = home.data.join("config-a.toml");
    let second = home.data.join("config-b.toml");
    fs::write(&first, "dev_mode = false\n").unwrap();
    fs::write(&second, "dev_mode = false\n").unwrap();
    let link = home.data.join("config.toml");
    let _ = fs::remove_file(&link);
    symlink(&first, &link).unwrap();
    wait_until_browser_stamps_are_stable(&home.data);
    let admitted = admit_browser_capsule_folder(&home.data, "browser")
        .await
        .unwrap();
    fs::remove_file(&link).unwrap();
    symlink(&second, &link).unwrap();
    assert!(
        !admitted.snapshot.inputs_match(),
        "a retargeted config link was treated as current"
    );
    let (log, guard) = captured_warnings();
    let read = admitted
        .read_asset(home.data.join("capsules/browser/capsule.json"))
        .await;
    drop(guard);
    assert!(read.is_err(), "a retargeted config link served a page");
    let log = String::from_utf8(log.lock().unwrap().clone()).unwrap();
    assert_eq!(log.lines().count(), 1, "{log}");
    assert!(
        log.contains("config.toml"),
        "the log did not name the linked input: {log}"
    );
    assert!(
        !log.contains("it changed back"),
        "the log missed the linked input: {log}"
    );
}

/// A restart archive whose copy is gone is named, not reported as changed back.
#[tokio::test]
async fn browser_admission_log_names_a_dropped_restart_archive() {
    use crate::release_closure::{archive_path, RestartArchives};
    let (home, admission, served) = installed_without_archives().await;
    let archives = transport::FILES
        .scope(served, RestartArchives::prepare(&home.data))
        .await
        .unwrap();
    wait_until_browser_stamps_are_stable(&home.data);
    let admitted = admit_browser_capsule_folder(&home.data, "root")
        .await
        .unwrap();
    drop(archives);
    assert!(
        !admitted.snapshot.inputs_match(),
        "a dropped restart archive was treated as current"
    );
    let (log, guard) = captured_warnings();
    let read = admitted
        .read_asset(home.data.join("capsules/root/payload.bin"))
        .await;
    drop(guard);
    assert!(read.is_err(), "a dropped restart archive served a page");
    let log = String::from_utf8(log.lock().unwrap().clone()).unwrap();
    assert_eq!(log.lines().count(), 1, "{log}");
    let row = admission
        .pins
        .as_ref()
        .unwrap()
        .resolve("root", false)
        .unwrap();
    let archive = archive_path(&home.data, &row).unwrap();
    let name = archive.strip_prefix(&home.data).unwrap();
    assert!(
        log.contains(&name.display().to_string()),
        "the log did not name the restart archive: {log}"
    );
    assert!(
        !log.contains("it changed back"),
        "the log missed the restart archive: {log}"
    );
}

/// The second check is a whole one: an app revoked by then gets the same empty
/// refusal as before.
#[tokio::test]
async fn a_page_checked_again_is_refused_when_its_app_was_revoked_meanwhile() {
    use tower::ServiceExt;

    let root = pack_manifest(
        &serde_json::json!({
            "schema": "elastos.capsule/v1", "name": "browser-fixture", "version": "0.1.0",
            "description": "Page fixture", "author": "elastos", "role": "app",
            "type": "data", "entrypoint": "index.html",
        }),
        &[("index.html", b"<!doctype html>")],
    );
    let (home, admission, _) =
        signed_closure_fixture(&[("browser-fixture".into(), root.clone())], &[], &[]);
    place_signed_route_fixture(&home.data, &admission, "browser-fixture", &root);
    fs::create_dir_all(home.data.join("ElastOS/System/Auth")).unwrap();
    let router = crate::api::gateway::gateway_router(crate::api::gateway::GatewayState {
        provider_registry: None,
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        carrier_endpoint: None,
        collaboration_discovery_service: None,
        browser_internet: Default::default(),
        walletconnect: Default::default(),
        identity_manager: Default::default(),
        cache_dir: home.data.join("cache"),
        data_dir: home.data.clone(),
    });
    let page = || async {
        let request = axum::http::Request::get("/apps/browser-fixture/")
            .header("host", "localhost")
            .body(axum::body::Body::empty())
            .unwrap();
        let page = router.clone().oneshot(request).await.unwrap();
        let status = page.status();
        let body = axum::body::to_bytes(page.into_body(), 1 << 20).await;
        (status, body.unwrap().len())
    };
    assert_eq!(page().await.0, axum::http::StatusCode::OK);
    // The first check sees another input change. The app is revoked in the second.
    let data = home.data.clone();
    let config = data.join("config.toml");
    fs::write(&config, b"# before\n").unwrap();
    crate::setup::during_next_browser_check(&home.data, move || {
        fs::write(config, b"# changed\n").unwrap();
        let home = data.clone();
        crate::setup::during_next_browser_check(&data, move || {
            revoke_release_member(&home, &admission, "browser-fixture");
        });
    });
    assert_eq!(page().await, (axum::http::StatusCode::NOT_FOUND, 0));
    assert!(
        home.data.join(crate::bundle_revocation::FILE).exists(),
        "the page was not checked again"
    );
}

/// Home checks a page again only for changed inputs or an ending update, with a
/// pause before each new check, and not for ever. Without an update it makes
/// three checks at most.
#[tokio::test(start_paused = true)]
async fn home_checks_a_page_again_only_while_an_update_ends() {
    use std::cell::Cell;
    use tokio::time::Instant;

    let (home, _) =
        install_browser_admission_fixture("browser", browser_archive(serde_json::json!([])));
    let source = installed_release_source(&home.data).unwrap().unwrap();
    let journal = crate::install_transaction::InstallTransaction::pending_recovery_path(Path::new(
        &source.install_path,
    ))
    .unwrap();
    fs::write(&journal, b"an update that has not ended").unwrap();

    let checks = Cell::new(0);
    let changed = || anyhow::Error::from(InputsChanged("browser".into()));
    let pause = crate::update_controller::SIGNED_ARCHIVE_REPAIR_POLL;
    let start = Instant::now();
    let result = check_page_until_update_ends(&home.data, || async {
        checks.set(checks.get() + 1);
        if checks.get() < 4 {
            return Err(changed());
        }
        Ok(checks.get())
    })
    .await;
    assert_eq!(result.unwrap(), 4);
    assert_eq!(
        start.elapsed(),
        pause * 3,
        "a new check came without a pause"
    );

    checks.set(0);
    let result: anyhow::Result<()> = check_page_until_update_ends(&home.data, || async {
        checks.set(checks.get() + 1);
        Err(anyhow::anyhow!("bundle_revoked"))
    })
    .await;
    assert_eq!(checks.get(), 1, "another refusal was checked again");
    assert_eq!(result.unwrap_err().to_string(), "bundle_revoked");

    let start = Instant::now();
    let result: anyhow::Result<()> = check_page_until_update_ends(&home.data, || async {
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        Err(changed())
    })
    .await;
    assert!(result.unwrap_err().is::<InputsChanged>());
    // The limit runs from the first change, and a check that has begun ends.
    let limit = crate::update_controller::page_wait_deadline() - Instant::now();
    assert_eq!(start.elapsed().as_secs(), 3 + limit.as_secs());

    // The update ends in the fifth check. What changes afterwards is somebody else's write.
    checks.set(0);
    let result: anyhow::Result<()> = check_page_until_update_ends(&home.data, || async {
        checks.set(checks.get() + 1);
        if checks.get() == 5 {
            fs::remove_file(&journal).unwrap();
        }
        Err(changed())
    })
    .await;
    assert!(result.unwrap_err().is::<InputsChanged>());
    assert_eq!(checks.get(), 4 + PAGE_CHECKS);
}

/// Replacing one of those folders, or opening it to others, still counts.
#[tokio::test]
async fn browser_admission_rechecks_a_replaced_or_opened_state_folder() {
    use std::os::unix::fs::PermissionsExt;
    for folder in ["ElastOS/System/Auth", "ElastOS/SystemServices/Publisher"] {
        for replaced in [true, false] {
            let (home, _) = install_browser_admission_fixture(
                "browser",
                browser_archive(serde_json::json!([])),
            );
            for folder in ["ElastOS/System/Auth", "ElastOS/SystemServices/Publisher"] {
                fs::create_dir_all(home.data.join(folder)).unwrap();
            }
            cached_browser(&home.data).await;
            let admitted = admit_browser_capsule_folder(&home.data, "browser")
                .await
                .unwrap();
            let path = home.data.join(folder);
            if replaced {
                fs::rename(&path, path.with_file_name("previous")).unwrap();
                fs::create_dir(&path).unwrap();
            } else {
                let mode = fs::metadata(&path).unwrap().permissions().mode();
                fs::set_permissions(&path, fs::Permissions::from_mode(mode ^ 0o020)).unwrap();
            }
            assert!(
                !admitted.snapshot.inputs_match(),
                "{folder}, replaced={replaced}"
            );
        }
    }
}

#[tokio::test]
async fn browser_admission_rechecks_the_parent_of_an_absent_revocation_store() {
    let (home, _) =
        install_browser_admission_fixture("browser", browser_archive(serde_json::json!([])));
    let auth = home.data.join("ElastOS/System/Auth");
    fs::create_dir_all(&auth).unwrap();
    assert!(!home.data.join(crate::bundle_revocation::FILE).exists());
    cached_browser(&home.data).await;
    let empty = tempfile::tempdir().unwrap();
    fs::rename(&auth, auth.with_file_name("previous")).unwrap();
    std::os::unix::fs::symlink(empty.path(), &auth).unwrap();
    // A changed stamp on System alone must not be what invalidates this hit.
    assert!(model_unchanged_coarse_stamp_for_test(&home.data, "browser"));
    let error = admit_browser_capsule_folder(&home.data, "browser")
        .await
        .err()
        .expect("cached app opened with a linked Auth directory");
    assert!(
        format!("{error:#}").contains("bundle_store_io"),
        "{error:#}"
    );
}

#[tokio::test]
async fn browser_admission_reuses_a_snapshot_until_dependency_or_archive_changes() {
    let root = browser_archive(serde_json::json!([{"name":"dep","kind":"capsule"}]));
    let dep = pack_manifest(&closure_manifest("dep", &[]), &[("payload.bin", b"dep")]);
    let (home, admission, _) = signed_closure_fixture(
        &[
            ("browser".into(), root.clone()),
            ("dep".into(), dep.clone()),
        ],
        &[],
        &[],
    );
    let row = install_row(&home, &admission, "dep", &dep, true).await;
    install_row(&home, &admission, "browser", &root, true).await;
    // Cache reuse starts once stamps leave the current coarse tick.
    wait_until_browser_stamps_are_stable(&home.data);

    let (first, next) = tokio::join!(
        admit_browser_capsule_folder(&home.data, "browser"),
        admit_browser_capsule_folder(&home.data, "browser"),
    );
    let first = first.unwrap();
    let next = next.unwrap();
    assert!(std::sync::Arc::ptr_eq(&first.snapshot, &next.snapshot));

    let installed = home.data.join("capsules/dep/payload.bin");
    fs::write(&installed, b"Dep").unwrap();
    assert!(admit_browser_capsule_folder(&home.data, "browser")
        .await
        .is_err());
    fs::write(&installed, b"dep").unwrap();
    let repaired = admit_browser_capsule_folder(&home.data, "browser")
        .await
        .unwrap();
    assert!(!std::sync::Arc::ptr_eq(&first.snapshot, &repaired.snapshot));

    let path = crate::release_closure::archive_path(&home.data, &row).unwrap();
    let mut bytes = fs::read(&path).unwrap();
    bytes[0] ^= 1;
    fs::write(path, bytes).unwrap();
    assert!(admit_browser_capsule_folder(&home.data, "browser")
        .await
        .is_err());
}

fn freshen_mtime(path: &Path) {
    let file = fs::OpenOptions::new().write(true).open(path).unwrap();
    file.set_times(std::fs::FileTimes::new().set_modified(std::time::SystemTime::now()))
        .unwrap();
    file.sync_all().unwrap();
}

/// Admit `app` while `stamped` is still in the coarse tick, and do not reuse
/// that snapshot. A rollover retries. Reuse while the stamp is current fails.
async fn admit_racy_without_reuse(data: &Path, app: &str, stamped: &Path) -> String {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        assert!(
            std::time::Instant::now() < deadline,
            "coarse tick rolled over before a racy admission of {app}"
        );
        freshen_mtime(stamped);
        let first = admit_browser_capsule_folder(data, app).await.unwrap();
        let cid = first.snapshot.bundle_cid.clone().expect("signed admission");
        assert!(!cid.is_empty());
        let first_arc = std::sync::Arc::clone(&first.snapshot);
        drop(first);
        let probe = admit_browser_capsule_folder(data, app).await.unwrap();
        let reused = std::sync::Arc::ptr_eq(&first_arc, &probe.snapshot);
        drop(probe);
        drop(first_arc);
        if !browser_stamp_in_current_coarse_tick(stamped) {
            continue;
        }
        assert!(!reused, "same-tick browser admission was reused");
        return cid;
    }
}

fn flip_first_byte(path: &Path) {
    use std::os::unix::fs::FileExt;
    let original = fs::read(path).unwrap();
    let before = fs::metadata(path).unwrap();
    let file = fs::OpenOptions::new().write(true).open(path).unwrap();
    file.write_at(&[original[0] ^ 1], 0).unwrap();
    file.sync_all().unwrap();
    drop(file);
    assert_eq!(fs::metadata(path).unwrap().len(), before.len());
}

/// The signed release manifest is a release-key input, not a capsule file.
#[tokio::test]
async fn browser_admission_does_not_reuse_a_same_tick_release_input() {
    let root = browser_archive(serde_json::json!([]));
    let (home, admission, _) =
        signed_closure_fixture(&[("browser".into(), root.clone())], &[], &[]);
    install_row(&home, &admission, "browser", &root, true).await;
    wait_until_browser_stamps_are_stable(&home.data);
    let release = elastos_common::localhost::installation_release_manifest_path(&home.data);
    admit_racy_without_reuse(&home.data, "browser", &release).await;
    flip_first_byte(&release);
    assert!(admit_browser_capsule_folder(&home.data, "browser")
        .await
        .is_err());
}

/// A same-size edit inside the current coarse tick is admitted again.
/// One second covers a 1s filesystem and a coarse Linux ctime tick.
/// A snapshot from that tick is not stored, so the signed bundle id still
/// refuses the edited page. Restoring the bytes admits that same id.
#[tokio::test]
async fn browser_admission_rereads_when_admitted_bytes_change() {
    let root = browser_archive(serde_json::json!([]));
    let (home, admission, _) =
        signed_closure_fixture(&[("browser".into(), root.clone())], &[], &[]);
    install_row(&home, &admission, "browser", &root, true).await;
    let page = home.data.join("capsules/browser/payload.bin");
    let original = fs::read(&page).unwrap();
    let cid = admit_racy_without_reuse(&home.data, "browser", &page).await;
    flip_first_byte(&page);
    // A stored racy snapshot would now claim the new stat and the old bytes.
    wait_until_browser_stamps_are_stable(&home.data);
    let _ = model_unchanged_coarse_stamp_for_test(&home.data, "browser");
    let error = match admit_browser_capsule_folder(&home.data, "browser").await {
        Ok(_) => panic!("changed bytes were admitted"),
        Err(error) => error,
    };
    let text = format!("{error:#}");
    assert!(
        text.contains("bundle_cid_mismatch") || text.contains("bundle_release_bytes"),
        "{text}"
    );

    fs::write(&page, original).unwrap();
    let repaired = admit_browser_capsule_folder(&home.data, "browser")
        .await
        .unwrap();
    assert_eq!(repaired.snapshot.bundle_cid.as_deref(), Some(cid.as_str()));
}

/// A same-tick edit of a dependency is not a cache hit on the browser page.
/// The asset read hashes only the requested file, so the closure must be
/// admitted again.
#[tokio::test]
async fn browser_admission_refuses_a_same_tick_dependency_edit() {
    let root = browser_archive(serde_json::json!([{"name":"dep","kind":"capsule"}]));
    let dep = pack_manifest(&closure_manifest("dep", &[]), &[("payload.bin", b"dep")]);
    let (home, admission, _) = signed_closure_fixture(
        &[
            ("browser".into(), root.clone()),
            ("dep".into(), dep.clone()),
        ],
        &[],
        &[],
    );
    install_row(&home, &admission, "dep", &dep, true).await;
    install_row(&home, &admission, "browser", &root, true).await;
    let dependency = home.data.join("capsules/dep/payload.bin");
    let _ = admit_racy_without_reuse(&home.data, "browser", &dependency).await;
    flip_first_byte(&dependency);
    wait_until_browser_stamps_are_stable(&home.data);
    let _ = model_unchanged_coarse_stamp_for_test(&home.data, "browser");
    let error = match admit_browser_capsule_folder(&home.data, "browser").await {
        Ok(_) => panic!("changed dependency bytes were admitted"),
        Err(error) => error,
    };
    let text = format!("{error:#}");
    assert!(
        text.contains("bundle_cid_mismatch") || text.contains("bundle_release_bytes"),
        "{text}"
    );
}

/// Exercise the content binding on an otherwise eligible cache hit.
#[tokio::test]
async fn browser_admission_rechecks_closure_bytes_when_metadata_matches() {
    let root = browser_archive(serde_json::json!([{"name":"dep","kind":"capsule"}]));
    let dep = pack_manifest(&closure_manifest("dep", &[]), &[("payload.bin", b"dep")]);
    let (home, admission, _) = signed_closure_fixture(
        &[
            ("browser".into(), root.clone()),
            ("dep".into(), dep.clone()),
        ],
        &[],
        &[],
    );
    install_row(&home, &admission, "dep", &dep, true).await;
    install_row(&home, &admission, "browser", &root, true).await;
    wait_until_browser_stamps_are_stable(&home.data);
    let admitted = admit_browser_capsule_folder(&home.data, "browser")
        .await
        .unwrap();
    assert!(admitted.snapshot.admits_cache_reuse());
    drop(admitted);

    flip_first_byte(&home.data.join("capsules/dep/payload.bin"));
    wait_until_browser_stamps_are_stable(&home.data);
    assert!(model_unchanged_coarse_stamp_for_test(&home.data, "browser"));
    let error = match admit_browser_capsule_folder(&home.data, "browser").await {
        Ok(_) => panic!("cached admission accepted different dependency bytes"),
        Err(error) => error,
    };
    let text = format!("{error:#}");
    assert!(
        text.contains("bundle_cid_mismatch") || text.contains("bundle_release_bytes"),
        "{text}"
    );
}

/// Metadata that matches the cached stamp is not enough to serve changed bytes.
/// An already-issued admission must check the bytes it serves, even if the
/// file changes between admission and the asset read.
#[tokio::test]
async fn browser_admission_refuses_changed_asset_bytes_after_admission() {
    use std::os::unix::fs::FileExt;
    let root = browser_archive(serde_json::json!([]));
    let (home, admission, _) =
        signed_closure_fixture(&[("browser".into(), root.clone())], &[], &[]);
    install_row(&home, &admission, "browser", &root, true).await;
    wait_until_browser_stamps_are_stable(&home.data);
    let admitted = admit_browser_capsule_folder(&home.data, "browser")
        .await
        .unwrap();
    drop(admitted);

    let page = home.data.join("capsules/browser/payload.bin");
    let original = fs::read(&page).unwrap();
    let before = fs::metadata(&page).unwrap();
    let file = fs::OpenOptions::new().write(true).open(&page).unwrap();
    file.write_at(&[original[0] ^ 1], 0).unwrap();
    file.set_times(std::fs::FileTimes::new().set_modified(before.modified().unwrap()))
        .unwrap();
    file.sync_all().unwrap();
    drop(file);
    assert!(model_unchanged_coarse_stamp_for_test(&home.data, "browser"));
    // Retrieve the issued snapshot without going through cache-hit validation.
    let data = fs::canonicalize(&home.data).unwrap();
    let key = (data.clone(), "browser".to_owned());
    let snapshot = BROWSER_ADMISSION_CACHE[browser_admission_shard(&key)]
        .lock()
        .unwrap()[&key]
        .clone();
    let admitted = BrowserCapsuleAdmission {
        data_dir: data,
        snapshot,
        cutover: None,
    };
    let error = admitted
        .read_asset(fs::canonicalize(&page).unwrap())
        .await
        .expect_err("changed asset bytes were served");
    let text = format!("{error:#}");
    assert!(text.contains("asset bytes differ"), "{text}");
}

/// Page files may take the check of another request that waited with them, but never one from
/// before they came: a changed byte is seen by the next request. `one_check` has the order.
#[tokio::test]
async fn a_page_file_sees_a_byte_that_changed_before_it_was_asked_for() {
    use std::os::unix::fs::FileExt;
    let root = browser_archive(serde_json::json!([]));
    let (home, admission, _) =
        signed_closure_fixture(&[("browser".into(), root.clone())], &[], &[]);
    install_row(&home, &admission, "browser", &root, true).await;
    wait_until_browser_stamps_are_stable(&home.data);
    let ask = || admit_browser_capsule_page(&home.data, "browser");
    let (first, second) = tokio::join!(ask(), ask());
    assert!(first.is_ok() && second.is_ok());

    let page = home.data.join("capsules/browser/payload.bin");
    let original = fs::read(&page).unwrap();
    let file = fs::OpenOptions::new().write(true).open(&page).unwrap();
    file.write_at(&[original[0] ^ 1], 0).unwrap();
    let (first, second) = tokio::join!(ask(), ask());
    assert!(first.is_err() && second.is_err());
}

/// Many requests at once: each gets the right bytes, and together they need fewer checks.
#[tokio::test]
async fn page_files_asked_for_at_once_each_get_their_bytes() {
    let root = browser_archive(serde_json::json!([]));
    let (home, admission, _) =
        signed_closure_fixture(&[("browser".into(), root.clone())], &[], &[]);
    install_row(&home, &admission, "browser", &root, true).await;
    wait_until_browser_stamps_are_stable(&home.data);
    let page = home.data.join("capsules/browser/payload.bin");
    let bytes = fs::read(&page).unwrap();
    let page = fs::canonicalize(page).unwrap();
    let mut requests = tokio::task::JoinSet::new();
    for _ in 0..12 {
        let (data, page) = (home.data.clone(), page.clone());
        requests.spawn(async move {
            let admitted = admit_browser_capsule_page(&data, "browser").await;
            admitted.unwrap().read_asset(page).await.unwrap()
        });
    }
    while let Some(answer) = requests.join_next().await {
        assert_eq!(answer.unwrap(), bytes);
    }
}

/// A viewer that saves or reads its storage acts on the admission alone. It never takes the check
/// of another request, not even of one that began after it came.
#[tokio::test]
async fn a_viewers_storage_always_has_a_check_of_its_own() {
    let root = browser_archive(serde_json::json!([]));
    let (home, admission, _) =
        signed_closure_fixture(&[("browser".into(), root.clone())], &[], &[]);
    install_row(&home, &admission, "browser", &root, true).await;
    wait_until_browser_stamps_are_stable(&home.data);
    let admitted = admit_browser_capsule_folder(&home.data, "browser");
    let snapshot = admitted.await.unwrap().snapshot;
    let count = || {
        let checks = &snapshot.content_checks;
        checks.load(std::sync::atomic::Ordering::SeqCst)
    };
    const AT_ONCE: usize = 24;
    let before = count();
    let asked = (0..AT_ONCE).map(|_| admit_browser_capsule_page(&home.data, "browser"));
    let mut asked = std::pin::pin!(futures_util::future::join_all(asked));
    // The first check cannot end before the others have asked. On a busy
    // computer it was over each time before the next one came.
    let key = (home.data.canonicalize().unwrap(), "browser".to_string());
    let (held, holds) = std::sync::mpsc::channel();
    let (go, waits) = std::sync::mpsc::channel::<()>();
    let holder = std::thread::spawn(move || {
        let _held = BROWSER_ADMISSION_CACHE[browser_admission_shard(&key)].lock();
        held.send(()).unwrap();
        let _ = waits.recv();
    });
    holds.recv().unwrap();
    let early = tokio::time::timeout(std::time::Duration::from_secs(1), &mut asked).await;
    assert!(early.is_err(), "nothing was checked");
    go.send(()).unwrap();
    holder.join().unwrap();
    for page in asked.await {
        page.unwrap();
    }
    let shared = count() - before;
    assert!((1..AT_ONCE).contains(&shared), "{shared}");
    let before = count();
    let asked = (0..AT_ONCE).map(|_| admit_browser_capsule_folder(&home.data, "browser"));
    for own in futures_util::future::join_all(asked).await {
        own.unwrap();
    }
    assert_eq!(count() - before, AT_ONCE);
}

/// An archive-named browser capsule is larger than the folder walk, so its
/// bundle id is the archive CID. The detached signature lives at
/// `by-cid/<archive_cid>.sig.json`. After that file is cached, an in-place
/// overwrite must miss the cache and refuse `bundle_signature_not_accepted`.
#[tokio::test]
async fn browser_admission_refuses_an_overwritten_archive_signature() {
    let _heavy = crate::test_support::enter_heavy_test().await;
    let archive = {
        let payload = vec![b'x'; 64 * 1024 * 1024 + 1];
        pack_manifest(
            &closure_manifest("browser", &[]),
            &[("payload.bin", payload.as_slice())],
        )
    };
    let (home, admission, _) = signed_closure_with_seed(
        &[("browser".into(), archive.clone())],
        &[],
        &[],
        Some([93; 32]),
    );
    install_row(&home, &admission, "browser", &archive, true).await;
    let pins = admission.pins.as_ref().unwrap();
    let row = pins.resolve("browser", false).unwrap();
    let archive_cid = pins.record(&row).unwrap().bundle_cid.clone();
    assert!(
        archive_cid
            .parse::<elastos_bundle_identity::LabCid>()
            .is_err(),
        "archive-named browser capsule was given a lab CID {archive_cid}"
    );
    let parsed = cid::Cid::try_from(archive_cid.as_str()).expect("archive cid");
    assert_eq!(parsed.to_string(), archive_cid);
    assert_eq!(parsed.codec(), 0x55);
    assert_eq!(parsed.hash().code(), 0x12);
    assert_eq!(parsed.hash().size(), 32);
    let installed = home.data.join("capsules/browser");
    let walked = crate::bundle_admission::walk_folder(
        &installed,
        crate::bundle_admission::BUNDLE_WALK_BUDGET,
    )
    .expect_err("an oversized browser folder must use its archive identity");
    assert!(
        crate::bundle_admission::archive_walk_limit(&walked),
        "{walked}"
    );

    let store = home.data.join("capsules").join(BUNDLE_STORE);
    fs::create_dir_all(&store).unwrap();
    let signature = store.join(format!("{archive_cid}.sig.json"));
    let publisher = ed25519_dalek::SigningKey::from_bytes(&[93; 32]);
    fs::write(
        &signature,
        crate::bundle_admission::tests::signed(&archive_cid, &publisher),
    )
    .unwrap();
    wait_until_browser_stamps_are_stable(&home.data);

    let first = admit_browser_capsule_folder(&home.data, "browser")
        .await
        .expect("a valid archive signature admits the browser capsule");
    assert!(
        first.snapshot.admits_cache_reuse(),
        "archive signature admission was not cached"
    );
    let cached = std::sync::Arc::clone(&first.snapshot);
    drop(first);
    let second = admit_browser_capsule_folder(&home.data, "browser")
        .await
        .unwrap();
    assert!(
        std::sync::Arc::ptr_eq(&cached, &second.snapshot),
        "the second admission did not reuse the cached snapshot"
    );
    drop(second);
    drop(cached);

    let foreign = ed25519_dalek::SigningKey::from_bytes(&[94; 32]);
    fs::write(
        &signature,
        crate::bundle_admission::tests::signed(&archive_cid, &foreign),
    )
    .unwrap();
    assert!(
        model_unchanged_coarse_stamp_for_test(&home.data, "browser"),
        "the cached snapshot could not take the live stamps"
    );
    let error = match admit_browser_capsule_folder(&home.data, "browser").await {
        Ok(_) => panic!("an overwritten archive signature was served from the browser cache"),
        Err(error) => error,
    };
    let text = format!("{error:#}");
    assert!(text.contains("bundle_signature_not_accepted"), "{text}");

    fs::write(
        &signature,
        crate::bundle_admission::tests::signed(&archive_cid, &publisher),
    )
    .unwrap();
    admit_browser_capsule_folder(&home.data, "browser")
        .await
        .expect("the publisher signature admits the browser capsule again");
}

/// Off Unix, held release admission does not run. An unsigned installed
/// release keeps the platform refusal instead of `bundle_not_release_row`.
#[test]
fn unsigned_release_launch_names_the_platform_on_a_non_unix_host() {
    let source = include_str!("../runtime.rs");
    let start = source.find("async fn run_signer(").expect("run_signer");
    let next = source[start + 1..]
        .find("\n    async fn ")
        .expect("function after run_signer");
    let body = &source[start..start + 1 + next];
    let unix_at = body
        .find("#[cfg(unix)]\n            None =>")
        .expect("unix unsigned release refusal");
    let other_at = body
        .find("#[cfg(not(unix))]\n            None =>")
        .expect("non-unix unsigned release refusal");
    assert!(unix_at < other_at);
    let unix_arm = &body[unix_at..other_at];
    assert!(unix_arm.contains("bundle_not_release_row"), "{unix_arm}");
    let other_arm = &body[other_at..];
    let other_end = other_arm
        .find("\n        };")
        .expect("end of the signer match");
    let other_arm = &other_arm[..other_end];
    assert!(
        other_arm.contains("Signed capsule launch verification is unavailable on this platform"),
        "{other_arm}"
    );
    assert!(!other_arm.contains("bundle_not_release_row"), "{other_arm}");
}

/// Install supervisor capsules in the caller's isolated Home. The native
/// row binds executable bytes separately from its capsule metadata archive.
pub(crate) fn install_supervisor_capsules(
    data: &Path,
    manifests: &[serde_json::Value],
    carrier_binary: Option<&[u8]>,
) -> ComponentsManifest {
    install_supervisor_capsules_with_externals(
        data,
        manifests,
        carrier_binary,
        serde_json::Map::new(),
    )
}

pub(crate) fn install_supervisor_capsules_with_externals(
    data: &Path,
    manifests: &[serde_json::Value],
    carrier_binary: Option<&[u8]>,
    mut external: serde_json::Map<String, serde_json::Value>,
) -> ComponentsManifest {
    assert!(carrier_binary.is_none() || manifests.len() == 1);
    let archive_dir = data.join("capsules/.archives");
    fs::create_dir_all(&archive_dir).unwrap();
    for manifest in manifests {
        let name = manifest["name"].as_str().unwrap();
        let dir = data.join("capsules").join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("capsule.json"),
            serde_json::to_vec(manifest).unwrap(),
        )
        .unwrap();
        if let Some(binary) = carrier_binary {
            let path = dir.join(name);
            crate::test_support::write_from_child(&path, binary, 0o755);
        } else if !dir.join("rootfs.ext4").exists() {
            fs::write(dir.join("rootfs.ext4"), b"fixture rootfs").unwrap();
        }
        let archive = pack_tree(&dir, "pkg");
        let digest = format!("{:x}", sha2::Sha256::digest(&archive));
        let mut row = serde_json::json!({
            "release_path": format!("{name}.tar.gz"),
            "install_path": format!("capsules/{name}"),
            "extract_path": "pkg",
            "cid": catalog_head_cid(&archive).unwrap(),
            "checksum": format!("sha256:{digest}"),
            "size": archive.len(),
        });
        fs::write(archive_dir.join(&digest), archive).unwrap();
        write_platform_cache_metadata(&serde_json::from_value(row.clone()).unwrap(), &dir).unwrap();
        row["bundle_cid"] = match elastos_bundle_identity::folder_cid_within(
            &dir,
            crate::bundle_admission::BUNDLE_WALK_BUDGET,
        ) {
            Ok(cid) => cid.to_string().into(),
            Err(
                elastos_bundle_identity::Refusal::OverBudget {
                    limit: "total bytes",
                    ..
                }
                | elastos_bundle_identity::Refusal::FileOverLeafLimit { .. },
            ) => row["cid"].clone(),
            Err(error) => panic!("cannot sign fixture capsule '{name}': {error}"),
        };

        let platform = detect_platform();
        let component = if let Some(binary) = carrier_binary {
            serde_json::json!({
                "platforms": {(platform): {
                    "release_path": name,
                    "install_path": format!("capsules/{name}/{name}"),
                    "cid": catalog_head_cid(binary).unwrap(),
                    "checksum": format!("sha256:{:x}", sha2::Sha256::digest(binary)),
                    "size": binary.len(),
                }},
                "capsule_metadata": {"platforms": {"*": row}},
            })
        } else {
            serde_json::json!({"platforms": {(platform): row}})
        };
        external.insert(name.to_owned(), component);
    }
    let components = serde_json::to_vec(&serde_json::json!({
        "schema": "elastos.components/v1",
        "external": external,
        "capsules": {},
        "profiles": {},
    }))
    .unwrap();
    fs::write(data.join("components.json"), &components).unwrap();
    let key = ed25519_dalek::SigningKey::from_bytes(&[0x71; 32]);
    let records = crate::capsule_record::records_matching_components(&components, &key);
    crate::installed_release::tests::sign_recorded_test_install(data, Some(records));
    serde_json::from_slice(&components).unwrap()
}

pub(crate) fn supervisor_manifest(name: &str, role: &str) -> serde_json::Value {
    let mut manifest = serde_json::json!({
        "schema": "elastos.capsule/v1",
        "name": name,
        "version": "0.1.0",
        "role": role,
        "type": "microvm",
        "entrypoint": "rootfs.ext4",
    });
    if role == "provider" {
        manifest["provides"] = format!("elastos://{name}/*").into();
        manifest["authority"] = serde_json::json!({
            "reason": "Serves isolated fixture requests.",
            "capabilities": [{
                "resource": format!("elastos://{name}/*"),
                "actions": ["read"],
                "operations": ["read"],
            }],
            "audit_events": ["fixture.read"],
        });
    }
    manifest
}

pub(crate) fn supervisor_carrier_manifest(name: &str) -> serde_json::Value {
    let mut manifest = supervisor_manifest(name, "provider");
    manifest["entrypoint"] = name.into();
    manifest["provides"] = "elastos://tunnel/*".into();
    manifest["permissions"] = serde_json::json!({"host_process": true});
    manifest
}

/// Add one component to an existing Home fixture, keeping its runtime
/// binary and the other entries in its component list.
pub(crate) async fn install_recorded_component(
    home: &mut crate::installed_release::tests::Fixture,
    name: &str,
    archive: Vec<u8>,
) {
    let path = home.data.join("components.json");
    let mut components: serde_json::Value =
        serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let cid = catalog_head_cid(&archive).unwrap();
    let mut row = serde_json::json!({
        "release_path": format!("{name}-capsule.tar.gz"),
        "install_path": format!("capsules/{name}"),
        "extract_path": "pkg",
        "checksum": format!("sha256:{:x}", sha2::Sha256::digest(&archive)),
        "size": archive.len(), "cid": cid,
    });
    let served = HashMap::from([(cid.clone(), archive)]);
    let component = &mut components["external"][name];
    row["bundle_cid"] = fixture_bundle_cid(name, &row, component, &served).into();
    component["platforms"][detect_platform()] = row;
    fs::write(path, serde_json::to_vec(&components).unwrap()).unwrap();
    home.bind_components_with_records(true);
    let release = admit_installed_components(&home.data, FirstPartyCarrierContext::Setup)
        .unwrap()
        .unwrap();
    install_row(home, &release.admission, name, &served[&cid], true).await;
    let folder = home.data.join("capsules").join(name);
    write_install_cid(&home.data, &folder, &folder).unwrap();
}

pub(crate) async fn install_row(
    home: &crate::installed_release::tests::Fixture,
    admission: &crate::capsule_record::Admission,
    name: &str,
    bytes: &[u8],
    receipts: bool,
) -> crate::capsule_record::AdmittedRow {
    let resolved = admission
        .pins
        .as_ref()
        .unwrap()
        .resolve(name, false)
        .unwrap();
    let row = admission.row(name, resolved.info()).unwrap();
    let dest = home.data.join(row.info().install_path.as_ref().unwrap());
    extract_release_tarball(&home.data, &home.data, bytes, &dest, &row, None)
        .await
        .unwrap();
    if receipts {
        write_platform_cache_metadata(row.info(), &dest).unwrap();
    }
    row
}

#[tokio::test]
async fn chain_restart_from_home_checks_the_current_release() {
    check_chain_replacement(crate::binaries::checked_native_provider_with_data_dir).await;
}

#[tokio::test]
async fn chain_restart_from_cli_checks_the_current_release() {
    check_chain_replacement(|data, path| {
        crate::binaries::AdmittedProvider::admit_path(data, "chain-provider", path)
            .unwrap()
            .unwrap()
            .checked_executable(data)
            .unwrap()
    })
    .await;
}

async fn check_chain_replacement(
    make_pin: fn(&Path, &Path) -> elastos_runtime::provider::CheckedExecutable,
) {
    use elastos_runtime::provider::RestartFailure::{Final, Retry};
    let name = "chain-provider";
    let mut manifest: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../capsules/chain-provider/capsule.json"
    ))
    .unwrap();
    manifest["requires"] = serde_json::json!([{"name":"dep","kind":"capsule"}]);
    let chain = pack_manifest(&manifest, &[("rootfs.ext4", b"root")]);
    let dep = pack_manifest(&closure_manifest("dep", &[]), &[("payload.bin", b"dep")]);
    let archives = [(name.into(), chain), ("dep".into(), dep)];
    let (home, admission, _) = signed_closure_fixture(&archives, &[name], &[]);
    for (key, archive) in archives.iter().rev() {
        let row = install_row(&home, &admission, key, archive, true).await;
        assert!(crate::release_closure::archive_path(&home.data, &row)
            .unwrap()
            .is_file());
    }
    let data = &home.data;
    let binary = data.join("bin").join(name);
    fs::create_dir_all(data.join("bin")).unwrap();
    fs::write(&binary, b"fixture native provider chain-provider").unwrap();
    let pin = make_pin(data, &binary);
    // The authority that the first start of the helper takes, with its rights.
    let authority = crate::binaries::AdmittedProvider::admit_path(data, name, &binary)
        .unwrap()
        .unwrap()
        .authority()
        .clone();
    assert!(!authority.rights.is_empty());
    let recheck = || pin.recheck_chain_restart(data, &authority);
    recheck().unwrap();
    let alias = data.join("bin/..");
    make_pin(&alias, &alias.join("bin").join(name))
        .recheck_chain_restart(data, &authority)
        .unwrap();
    let mut different = authority.clone();
    different.audit_events.clear();
    let mut fewer = authority.clone();
    fewer.rights.pop();
    for other in [different, fewer] {
        let refused = pin.recheck_chain_restart(data, &other).unwrap_err();
        assert!(
            matches!(&refused, Final(error) if error.contains("authority differs")),
            "{refused:?}"
        );
    }

    let asset = data.join("capsules/chain-provider/rootfs.ext4");
    fs::write(&asset, b"edit").unwrap();
    let refused = recheck().unwrap_err();
    assert!(
        matches!(&refused, Final(error) if error.contains("bundle_cid_mismatch") && error.contains(name)),
        "{refused:?}"
    );
    fs::write(&asset, b"root").unwrap();
    recheck().unwrap();
    fs::write(&binary, b"another program").unwrap();
    let refused = recheck().unwrap_err();
    assert!(
        matches!(&refused, Final(error) if error.contains("differs from signed release digest")),
        "{refused:?}"
    );
    fs::write(&binary, b"fixture native provider chain-provider").unwrap();
    recheck().unwrap();

    // A file of this check that cannot be read now can be read later.
    for unread in [
        &binary,
        &asset,
        &data.join("sources.json"),
        &data.join("components.json"),
        &elastos_common::localhost::installation_release_manifest_path(data),
    ] {
        let mode = fs::metadata(unread).unwrap().permissions();
        fs::set_permissions(unread, fs::Permissions::from_mode(0o000)).unwrap();
        let failed = recheck();
        fs::set_permissions(unread, mode).unwrap();
        assert!(
            matches!(&failed, Err(Retry(error)) if error.contains("denied")),
            "{}: {failed:?}",
            unread.display()
        );
        recheck().unwrap();
    }

    fs::write(data.join("capsules/dep/payload.bin"), b"bad").unwrap();
    let (Final(error) | Retry(error)) = recheck().unwrap_err();
    assert!(
        error.contains("dep") && error.contains("installed bytes differ"),
        "{error}"
    );
}

/// A signed Home whose content capsule opens through gba-emulator. The
/// emulator requires object-provider. Tests tamper that dependency and launch
/// the content capsule.
#[cfg(unix)]
pub(crate) async fn installed_signed_gba_viewer() -> crate::installed_release::tests::Fixture {
    signed_home_with_games(false, |_| None).await
}

/// The same Home with the viewer of games as a sealed app. It has the manifest
/// that ships and stand-in bytes for its program.
#[cfg(unix)]
pub(crate) async fn signed_sealed_gba_home() -> crate::installed_release::tests::Fixture {
    let viewer = include_bytes!("../../../../../capsules/gba-emulator/capsule.json");
    let told: serde_json::Value = serde_json::from_slice(viewer).unwrap();
    let program = told["entrypoint"].as_str().unwrap().to_owned();
    let viewer = vec![
        ("capsule.json".to_string(), viewer.to_vec()),
        (program, b"\0asm".to_vec()),
    ];
    let content = include_bytes!("../../../../../capsules/gba-nonogram/capsule.json");
    let mut game = vec![
        ("capsule.json".to_string(), content.to_vec()),
        ("nonogram.gba".to_string(), b"rom".to_vec()),
    ];
    for side in [32, 64, 128, 256] {
        game.push((format!("icons/icon-{side}.png"), b"icon".to_vec()));
    }
    signed_home_of(&[("gba-emulator", &viewer), ("gba-nonogram", &game)]).await
}

/// The files of one package, each by its place in it.
#[cfg(unix)]
pub(crate) type PackageFiles = Vec<(String, Vec<u8>)>;

/// A Home whose signed release has these packages, each installed from its
/// archive as a person's Home installs it. `capsule.json` is one of the files.
#[cfg(unix)]
pub(crate) async fn signed_home_of(
    packages: &[(&str, &PackageFiles)],
) -> crate::installed_release::tests::Fixture {
    let packed: Vec<(String, Vec<u8>)> = packages
        .iter()
        .map(|(name, files)| {
            let is_manifest = |file: &&(String, Vec<u8>)| file.0 == "capsule.json";
            let manifest = files.iter().find(is_manifest).unwrap();
            let manifest = serde_json::from_slice(&manifest.1).unwrap();
            let others = files.iter().filter(|file| !is_manifest(file));
            let others: Vec<_> = others
                .map(|(path, bytes)| (path.as_str(), bytes.as_slice()))
                .collect();
            (name.to_string(), pack_manifest(&manifest, &others))
        })
        .collect();
    let (home, admission, _) = signed_closure_fixture(&packed, &[], &[]);
    for (name, archive) in &packed {
        install_row(&home, &admission, name, archive, true).await;
        let dest = home.data.join("capsules").join(name);
        crate::setup::record_install_cid(&home.data, &dest, &dest);
    }
    home
}

#[cfg(unix)]
pub(crate) async fn signed_gba_home(
    viewer_pin: impl FnOnce(String) -> Option<String>,
) -> crate::installed_release::tests::Fixture {
    signed_home_with_games(true, viewer_pin).await
}

/// `sealed`: the viewer as it ships. Else it is a page of an earlier kind.
#[cfg(unix)]
async fn signed_home_with_games(
    sealed: bool,
    viewer_pin: impl FnOnce(String) -> Option<String>,
) -> crate::installed_release::tests::Fixture {
    let provider = pack_manifest(
        &closure_manifest("object-provider", &[]),
        &[("payload.bin", b"object-provider")],
    );
    let mut viewer = serde_json::json!({
        "schema": "elastos.capsule/v1",
        "name": "gba-emulator",
        "version": "0.1.0",
        "description": "Play GBA games",
        "author": "elastos",
        "role": "viewer",
        "type": "data",
        "entrypoint": "index.html",
        "requires": [{"name": "object-provider", "kind": "capsule"}]
    });
    let program = crate::runtime::tests::quiet_component();
    let mut file: (&str, &[u8]) = ("index.html", b"<!doctype html>");
    if sealed {
        let pin = |id: &str| elastos_common::wit_interface_sha256(id);
        viewer["type"] = "wasm".into();
        viewer["runtime_abi"] = "elastos.component/v1".into();
        viewer["execution"] = "component".into();
        viewer["entrypoint"] = "gba-emulator.wasm".into();
        viewer["wit_interfaces"] = serde_json::json!({
            "elastos:core@0.1": pin("elastos:core@0.1"),
            "elastos:ui@0.3": pin("elastos:ui@0.3")
        });
        file = ("gba-emulator.wasm", &program);
    }
    let viewer_archive = pack_manifest(&viewer, &[file]);
    let mut content = serde_json::json!({
        "schema": "elastos.capsule/v1",
        "name": "gba-nonogram",
        "version": "0.1.0",
        "description": "Nonogram Advance",
        "author": "elastos",
        "role": "content",
        "type": "data",
        "projections": ["content"],
        "entrypoint": "nonogram.gba",
        "viewer": "gba-emulator"
    });
    // A real signed release pins the viewer's recorded bundle, not the
    // unpacked folder walk. The matching launch uses that recorded CID.
    if let Some(cid) = viewer_pin(recorded_member_cid("gba-emulator", &viewer_archive)) {
        content["requires"] = serde_json::json!([{
            "name": "gba-emulator", "kind": "capsule", "cid": cid
        }]);
    }
    let content_archive = pack_manifest(&content, &[("nonogram.gba", b"rom")]);
    let (home, admission, _) = signed_closure_fixture(
        &[
            ("gba-emulator".into(), viewer_archive.clone()),
            ("object-provider".into(), provider.clone()),
            ("gba-nonogram".into(), content_archive.clone()),
        ],
        &[],
        &[],
    );
    install_row(&home, &admission, "object-provider", &provider, true).await;
    install_row(&home, &admission, "gba-emulator", &viewer_archive, true).await;
    if content.get("requires").is_some() {
        place_signed_route_fixture(&home.data, &admission, "gba-nonogram", &content_archive);
    } else {
        install_row(&home, &admission, "gba-nonogram", &content_archive, true).await;
    }
    home
}

#[tokio::test]
async fn an_unchanged_component_keeps_its_archive_and_starts_offline() {
    let stay = pack_manifest(&closure_manifest("stay", &[]), &[("payload.bin", b"stay")]);
    let kept = pack_manifest(&closure_manifest("kept", &[]), &[("payload.bin", b"kept")]);
    let (home, admission, served) = signed_closure_fixture(
        &[("stay".into(), stay.clone()), ("kept".into(), kept.clone())],
        &[],
        &[],
    );
    let stay_row = install_row(&home, &admission, "stay", &stay, true).await;
    let kept_row = install_row(&home, &admission, "kept", &kept, true).await;
    let stay_archive = crate::release_closure::archive_path(&home.data, &stay_row).unwrap();
    let kept_archive = crate::release_closure::archive_path(&home.data, &kept_row).unwrap();
    let kept_bytes = fs::read(&kept_archive).unwrap();
    fs::remove_file(&stay_archive).unwrap();
    let components = fs::read(home.data.join("components.json")).unwrap();
    let records = crate::capsule_record::UpdateRecords {
        installed: admission.records().cloned(),
        next: admission,
    };
    transport::FILES
        .scope(
            served,
            refresh_installed_components_for_update(
                &home.data,
                Some(&components),
                &components,
                &detect_platform(),
                &records,
            ),
        )
        .await
        .unwrap();
    assert!(stay_archive.is_file());
    assert_eq!(fs::read(&kept_archive).unwrap(), kept_bytes);
    verify_installed_release_capsule(&home.data, "stay", &home.data.join("capsules/stay")).unwrap();
}

#[tokio::test]
async fn a_start_charges_each_dependency_once() {
    let dep = pack_manifest(
        &closure_manifest("dep", &[]),
        &[("payload.bin", &vec![b'x'; 4096])],
    );
    let (home, admission, _) = signed_closure_fixture(&[("dep".into(), dep.clone())], &[], &[]);
    let row = install_row(&home, &admission, "dep", &dep, false).await;
    let dest = home.data.join(row.info().install_path.as_ref().unwrap());
    let wide = crate::bundle_admission::BUNDLE_WALK_BUDGET;
    let (_temp, folder) = crate::release_closure::unpack(&dep, &row).unwrap();
    let archived =
        crate::bundle_admission::walk_folder(&folder, crate::bundle_admission::BUNDLE_WALK_BUDGET)
            .unwrap();
    let installed =
        crate::bundle_admission::walk_folder(&dest, crate::bundle_admission::BUNDLE_WALK_BUDGET)
            .unwrap();
    let budget = elastos_bundle_identity::Budget {
        max_total_bytes: archived.report.bytes.max(installed.report.bytes),
        max_entries: archived.report.entries.max(installed.report.entries),
        ..wide
    };
    let opened = crate::release_closure::Session::new(&home.data, None)
        .open(&row, budget)
        .await
        .unwrap();
    assert_eq!(opened.report.bytes, archived.report.bytes);
    assert_eq!(opened.report.entries, archived.report.entries);
    assert!(opened.report.bytes.saturating_mul(2) > budget.max_total_bytes);
}

#[tokio::test]
async fn a_start_does_not_keep_the_install_reserve() {
    let dep = pack_manifest(&closure_manifest("dep", &[]), &[("payload.bin", b"dep")]);
    let (home, admission, _) = signed_closure_fixture(&[("dep".into(), dep.clone())], &[], &[]);
    let row = install_row(&home, &admission, "dep", &dep, false).await;
    let dest = home.data.join(row.info().install_path.as_ref().unwrap());
    let _low = crate::install_transaction::tests::hold_available_bytes(&dest, 0);
    crate::release_closure::Session::new(&home.data, None)
        .open(&row, crate::bundle_admission::BUNDLE_WALK_BUDGET)
        .await
        .unwrap();
    let fetch = fixture_fetch(HashMap::new());
    let error = crate::release_closure::Session::new(&home.data, Some(&fetch))
        .open(&row, crate::bundle_admission::BUNDLE_WALK_BUDGET)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("not enough free space"), "{error}");
}

// A Home from before release records still has the Library page and its dependency.
fn pre_records_library_archive() -> Vec<u8> {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../scripts/fixtures/former-pages/library");
    let bytes = fs::read(repo.join("capsule.json")).unwrap();
    let manifest: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(manifest["name"], "library");
    assert_eq!(
        manifest["requires"],
        serde_json::json!([{"name": "object-provider", "kind": "capsule"}])
    );
    let scratch = tempfile::tempdir().unwrap();
    let folder = scratch.path().join("pkg");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("capsule.json"), &bytes).unwrap();
    for directory in ["browser", "icons"] {
        let source = repo.join(directory);
        if source.is_dir() {
            copy_dir_recursive(&source, &folder.join(directory)).unwrap();
        }
    }
    assert!(folder
        .join(manifest["entrypoint"].as_str().unwrap())
        .is_file());
    pack_tree(&folder, "pkg")
}

fn pre_records_home(
    name: &str,
    archive: &[u8],
) -> (
    crate::installed_release::tests::Fixture,
    HashMap<String, Vec<u8>>,
    crate::sources::TrustedSource,
) {
    let mut home = crate::installed_release::tests::Fixture::new();
    let cid = catalog_head_cid(archive).unwrap();
    let components = serde_json::json!({
        "schema": "elastos.components/v1",
        "external": {
            name: {
                "platforms": {
                    (detect_platform()): {
                        "release_path": format!("{name}.tar.gz"),
                        "install_path": format!("capsules/{name}"),
                        "extract_path": "pkg",
                        "checksum": format!("sha256:{:x}", sha2::Sha256::digest(archive)),
                        "size": archive.len(),
                        "cid": cid,
                    }
                }
            }
        },
        "capsules": {},
        "profiles": {"home": {"components": [name]}}
    });
    fs::write(
        home.data.join("components.json"),
        serde_json::to_vec(&components).unwrap(),
    )
    .unwrap();
    home.bind_components();
    let release = fs::read(elastos_common::localhost::publisher_release_manifest_path(
        &home.data,
    ))
    .unwrap();
    let envelope: serde_json::Value = serde_json::from_slice(&release).unwrap();
    assert!(
        envelope["payload"].get("capsule_records").is_none(),
        "a pre-records release listed capsule records"
    );
    let source = crate::sources::load_trusted_sources(&home.data)
        .unwrap()
        .default_source()
        .unwrap()
        .clone();
    let mut served = HashMap::new();
    served.insert(cid, archive.to_vec());
    (home, served, source)
}

/// Update uses the next release's records while the old release remains
/// launch-refused. Corrupt old capsule bytes cannot become an update dependency.
#[tokio::test]
async fn a_pre_records_home_updates_to_v2_records_without_launching_old_capsules() {
    let archive = pack_manifest(&closure_manifest("root", &[]), &[("payload.bin", b"next")]);
    let (next, _, mut served) =
        signed_closure_with_seed(&[("root".into(), archive)], &[], &["root"], Some([71; 32]));
    let release_input = next.data.join("release-input.json");
    let mut input: serde_json::Value =
        serde_json::from_slice(&fs::read(&release_input).unwrap()).unwrap();
    input["payload"]["version"] = "0.7.1".into();
    let runtime = b"#!/bin/sh\nprintf 'elastos 0.7.1\\n'\n";
    input["payload"]["platforms"][crate::update::detect_release_platform()]["binary"] = serde_json::json!({
        "cid":catalog_head_cid(runtime).unwrap(),
        "sha256":hex::encode(sha2::Sha256::digest(runtime)), "size":runtime.len()
    });
    served.insert(catalog_head_cid(runtime).unwrap(), runtime.to_vec());
    fs::write(&release_input, serde_json::to_vec(&input).unwrap()).unwrap();
    sign_fixture_digests_with_seed(&next.data, &[71; 32]);
    let mut home = crate::installed_release::tests::Fixture::new();
    fs::write(
        home.data.join("components.json"),
        fs::read(next.data.join("components.json")).unwrap(),
    )
    .unwrap();
    home.bind_components();
    home.publish_consumed();
    fs::create_dir_all(home.data.join("capsules/root")).unwrap();
    fs::write(
        home.data.join("capsules/root/capsule.json"),
        b"old broken capsule",
    )
    .unwrap();
    let refused = verify_installed_launch_closure(&home.data, "root")
        .await
        .unwrap_err();
    assert!(refused.is::<crate::capsule_record::UpdateRequired>());
    let refused =
        verify_installed_release_capsule(&home.data, "root", &home.data.join("capsules/root"))
            .unwrap_err();
    assert!(refused.is::<crate::capsule_record::UpdateRequired>());
    let release = fs::read(next.data.join("signed-fixture-release.json")).unwrap();
    let head = fs::read(next.data.join("signed-fixture-head.json")).unwrap();
    let head_cid = catalog_head_cid(&head).unwrap();
    let listed_head: serde_json::Value = serde_json::from_slice(&head).unwrap();
    served.insert(
        listed_head["payload"]["latest_release_cid"]
            .as_str()
            .unwrap()
            .to_owned(),
        release,
    );
    served.insert(head_cid.clone(), head);
    let fetch = fixture_fetch(served.clone());
    transport::FILES
        .scope(
            served,
            crate::update::run_update_for_data_dir(
                &home.data,
                &fetch,
                None,
                false,
                Some(head_cid),
                "0.7.0",
                true,
                false,
                false,
            ),
        )
        .await
        .unwrap();
    assert_eq!(
        fs::read(home.data.join("capsules/root/payload.bin")).unwrap(),
        b"next"
    );
    verify_installed_launch_closure(&home.data, "root")
        .await
        .unwrap();
}

#[tokio::test]
async fn a_pre_records_home_repair_requires_an_update() {
    let (home, served, source) = pre_records_home("library", &pre_records_library_archive());
    let before = tree_snapshot(&home.data);
    let error = transport::FILES
        .scope(
            served,
            repair_installed_support(
                &home.data,
                Path::new(&source.install_path),
                &source,
                false,
                CatalogueRepair::Optional,
                FirstPartyCarrierContext::Setup,
            ),
        )
        .await
        .unwrap_err();
    assert!(
        error.is::<crate::capsule_record::UpdateRequired>(),
        "{error:#}"
    );
    assert_eq!(tree_snapshot(&home.data), before);
}

#[tokio::test]
async fn a_pre_records_home_jit_launch_requires_an_update() {
    let (home, served, _) = pre_records_home("library", &pre_records_library_archive());
    // The writer lock is a persistent coordination file, not capsule state.
    drop(crate::install_transaction::InstallationGuard::acquire(&home.data).unwrap());
    let before = tree_snapshot(&home.data);
    let error = transport::FILES
        .scope(
            served,
            ensure_capsule_component_for_home_launch(&home.data, "library"),
        )
        .await
        .unwrap_err();
    assert!(
        error.is::<crate::capsule_record::UpdateRequired>(),
        "{error:#}"
    );
    assert_eq!(
        error.to_string(),
        "update required: this Home's release predates signed capsule records"
    );
    assert_eq!(tree_snapshot(&home.data), before);
}

#[tokio::test]
async fn a_home_with_records_refuses_an_unpinned_requirement() {
    let bytes = pack_manifest(
        &closure_manifest("root", &["loose"]),
        &[("payload.bin", b"root")],
    );
    let (home, admission, served) =
        signed_closure_fixture(&[("root".into(), bytes.clone())], &[], &[]);
    assert!(admission.records().is_some());
    let resolved = admission
        .pins
        .as_ref()
        .unwrap()
        .resolve("root", false)
        .unwrap();
    let row = admission.row("root", resolved.info()).unwrap();
    let dest = home.data.join(row.info().install_path.as_ref().unwrap());
    let before = tree_snapshot(&home.data);
    let error = extract_release_tarball(
        &home.data,
        &home.data,
        &bytes,
        &dest,
        &row,
        Some(&fixture_fetch(served)),
    )
    .await
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("loose")
            && (error.contains("bundle_requirement_unpinned")
                || error.contains("not in the signed release")),
        "{error}"
    );
    assert_eq!(tree_snapshot(&home.data), before);
}

#[tokio::test]
async fn a_relative_path_and_a_symlinked_data_dir_reach_an_installed_release_capsule() {
    let bytes = pack_manifest(&closure_manifest("root", &[]), &[("payload.bin", b"root")]);
    let (home, admission, _) = signed_closure_fixture(&[("root".into(), bytes.clone())], &[], &[]);
    install_row(&home, &admission, "root", &bytes, true).await;
    let dest = home.data.join("capsules/root");
    let relative = home.data.join("capsules/root/../root");
    let pins = installed_release_pins(&home.data).unwrap().unwrap();
    assert!(pins.member(&home.data, &relative));
    verify_installed_release_capsule(&home.data, "root", &relative).unwrap();

    let storage = std::sync::Arc::new(
        elastos_storage::providers::LocalFSProvider::new(home.data.join("storage"))
            .await
            .unwrap(),
    );
    let runtime = crate::runtime::Runtime::with_providers_and_component(storage, vec![], None);
    runtime
        .configure_capsule_admission(&home.data, &[], false)
        .await
        .unwrap();
    let cid = pins
        .record(&pins.resolve("root", false).unwrap())
        .unwrap()
        .bundle_cid
        .parse()
        .unwrap();
    let admitted = runtime.admit_folder(&relative, Some(&cid)).await.unwrap();
    assert_eq!(admitted, fs::read(dest.join("capsule.json")).unwrap());

    let other = crate::stage_cmd::bundle_cid(&dest).unwrap();
    assert_eq!(other, cid.to_string());
    let alternate = tempfile::tempdir().unwrap();
    fs::write(alternate.path().join("capsule.json"), &admitted).unwrap();
    fs::write(alternate.path().join("payload.bin"), b"different").unwrap();
    let wrong = crate::stage_cmd::bundle_cid(alternate.path())
        .unwrap()
        .parse()
        .unwrap();
    let error = runtime
        .admit_folder(&relative, Some(&wrong))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("bundle_cid_mismatch"), "{error}");

    let parent = home.data.parent().unwrap();
    let link_dir = tempfile::tempdir().unwrap();
    let parent_link = link_dir.path().join("parent");
    std::os::unix::fs::symlink(parent, &parent_link).unwrap();
    let via_link = parent_link.join(home.data.file_name().unwrap());
    assert_ne!(via_link, home.data);
    assert!(pins.member(&via_link, &dest));
    verify_installed_release_capsule(&via_link, "root", &dest).unwrap();

    let canonical = home.data.canonicalize().unwrap();
    if let Ok(rest) = canonical.strip_prefix("/private") {
        let via_var = Path::new("/").join(rest);
        assert_ne!(via_var, canonical);
        assert!(pins.member(&via_var, &dest));
        verify_installed_release_capsule(&via_var, "root", &dest).unwrap();
    }

    let outside = tempfile::tempdir().unwrap();
    let error = verify_installed_release_capsule(&home.data, "root", outside.path()).unwrap_err();
    let text = format!("{error:#}");
    assert!(text.contains("outside"), "{text}");
    assert!(!pins.member(&home.data, outside.path()));
}

// Only transport is replaced. All setup metadata, row, archive and closure
// admission remains on the production path, including its byte bounds.
pub(crate) mod transport {
    use crate::sources::TrustedSource;
    use std::{collections::HashMap, net::SocketAddr};
    tokio::task_local! {
        pub(crate) static FILES: HashMap<String, Vec<u8>>;
        /// Fetches under way, and the most of them at one time.
        pub(crate) static AT_ONCE: std::cell::Cell<(usize, usize)>;
    }
    /// Files for a repair task spawned off the test task. Task-locals do not
    /// cross `tokio::spawn`. The map stays inside this process.
    static PROCESS_FILES: std::sync::Mutex<Option<HashMap<String, Vec<u8>>>> =
        std::sync::Mutex::new(None);

    pub(crate) fn set_process_fixture_files(files: HashMap<String, Vec<u8>>) {
        *PROCESS_FILES
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = Some(files);
    }

    pub(crate) fn clear_process_fixture_files() {
        *PROCESS_FILES
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = None;
    }

    fn process_fixture_files() -> Option<HashMap<String, Vec<u8>>> {
        PROCESS_FILES
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    fn fixture_transport_active() -> bool {
        FILES.try_with(|_| ()).is_ok() || process_fixture_files().is_some()
    }

    fn bytes(cid: &str, maximum: usize) -> anyhow::Result<Vec<u8>> {
        let files = if FILES.try_with(|_| ()).is_ok() {
            FILES.with(|files| files.clone())
        } else {
            process_fixture_files()
                .ok_or_else(|| anyhow::anyhow!("fixture transport is not active"))?
        };
        anyhow::ensure!(!files.contains_key("offline"), "offline fetch: {cid}");
        let bytes = files
            .get(cid)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("fixture CID missing: {cid}"))?;
        anyhow::ensure!(
            bytes.len() <= maximum,
            "fixture exceeds the transport bound"
        );
        Ok(bytes)
    }
    pub(crate) enum CarrierClient {
        Fixture,
        Real(crate::carrier::CarrierClient),
    }
    impl CarrierClient {
        pub(crate) async fn connect_trusted_source(
            source: &TrustedSource,
            timeout: u64,
        ) -> anyhow::Result<Self> {
            if fixture_transport_active() {
                return Ok(Self::Fixture);
            }
            Ok(Self::Real(
                crate::carrier::CarrierClient::connect_trusted_source(source, timeout).await?,
            ))
        }
        pub(crate) async fn fetch_content_bounded(
            &self,
            cid: &str,
            maximum: usize,
        ) -> anyhow::Result<Vec<u8>> {
            match self {
                Self::Fixture => bytes(cid, maximum),
                Self::Real(client) => client.fetch_content_bounded(cid, maximum).await,
            }
        }
        pub(crate) async fn close(&self) {
            if let Self::Real(client) = self {
                client.close().await;
            }
        }
    }
    pub(crate) async fn fetch_file_from_trusted_source_bound(
        source: &TrustedSource,
        cid: Option<&str>,
        path: &str,
        timeout: u64,
        bind: Option<SocketAddr>,
        maximum: usize,
    ) -> anyhow::Result<Vec<u8>> {
        if fixture_transport_active() {
            let _ = AT_ONCE.try_with(|at_once| {
                let (now, most) = at_once.get();
                at_once.set((now + 1, most.max(now + 1)));
            });
            tokio::task::yield_now().await;
            let _ = AT_ONCE.try_with(|at_once| {
                let (now, most) = at_once.get();
                at_once.set((now - 1, most));
            });
            return bytes(cid.unwrap_or(path), maximum);
        }
        crate::carrier::fetch_file_from_trusted_source_bound(
            source, cid, path, timeout, bind, maximum,
        )
        .await
    }
}

/// Real release kubo linux-amd64 archive size: 52,978,320 bytes, SHA-256
/// 613ffd6ded6bf466e87cee4ccaea03ccb0eeac4502f626aaddbaf1d471c27ae6.
/// The installed components manifest supplies this fixture's declared size.
/// The payload exceeds 64 MiB, as does the failing source-home kubo binary.
/// The folder walk stops on total bytes. The release-closure check compares
/// the record's bundle CID with the signed archive CID and checks archive bytes.
#[tokio::test]
async fn a_real_size_kubo_artifact_installs_and_reopens_without_a_bundle_walk() {
    let _heavy = crate::test_support::enter_heavy_test().await;
    const KUBO_ARCHIVE_BYTES: usize = 52_978_320;
    let payload = vec![b'k'; 101_000_000];
    let mut archive = pack_manifest(
        &closure_manifest("large-tool", &[]),
        &[("payload.bin", &payload)],
    );
    // Include padding after the gzip member in the signed checksum and
    // declared size, without downloading a platform executable.
    assert!(archive.len() < KUBO_ARCHIVE_BYTES);
    archive.resize(KUBO_ARCHIVE_BYTES, 0);
    let root = pack_manifest(
        &closure_manifest("root", &["large-tool"]),
        &[("payload.bin", b"root")],
    );
    let (home, admission, served) = signed_closure_fixture(
        &[
            ("large-tool".into(), archive.clone()),
            ("root".into(), root.clone()),
        ],
        &[],
        &[],
    );
    let row = admission
        .pins
        .as_ref()
        .unwrap()
        .resolve("large-tool", false)
        .unwrap();
    assert_eq!(row.info().size, Some(KUBO_ARCHIVE_BYTES as u64));
    let mut wrong_size = row.info().clone();
    wrong_size.size = Some(KUBO_ARCHIVE_BYTES as u64 + 1);
    assert!(verify_release_bytes("large-tool", &archive, &wrong_size).is_err());
    // Exercise the large artifact as the root install as well as a dependency.
    let direct = admission.row("large-tool", row.info()).unwrap();
    extract_release_tarball(
        &home.data,
        &home.data,
        &archive,
        &home.data.join("capsules/large-tool"),
        &direct,
        None,
    )
    .await
    .unwrap();
    let root_row = admission
        .pins
        .as_ref()
        .unwrap()
        .resolve("root", false)
        .unwrap();
    let root_row = admission.row("root", root_row.info()).unwrap();
    let fetch = fixture_fetch(served);
    extract_release_tarball(
        &home.data,
        &home.data,
        &root,
        &home.data.join("capsules/root"),
        &root_row,
        Some(&fetch),
    )
    .await
    .unwrap();
    let dest = home.data.join("capsules/large-tool");
    assert_eq!(
        fs::metadata(dest.join("payload.bin")).unwrap().len(),
        payload.len() as u64
    );
    verify_installed_release_capsule(&home.data, "large-tool", &dest).unwrap();
    let archive_cid = row.info().cid.clone().unwrap();
    let pins = admission.pins.as_ref().unwrap();
    assert_eq!(pins.record(&row).unwrap().bundle_cid, archive_cid);
    assert_ne!(archive_cid, crate::bundle_admission::tests::CID_A);
    let wrong = pins.rebind_bundle_cid(
        "large-tool",
        row.info().release_path.as_deref().unwrap(),
        crate::bundle_admission::tests::CID_A,
    );
    let mismatch = judge_installed_closure(&home.data, &home.data, &direct, &wrong)
        .await
        .unwrap_err();
    let mismatch = format!("{mismatch:#}");
    assert!(
        mismatch.contains("signed archive CID")
            && mismatch.contains(crate::bundle_admission::tests::CID_A)
            && mismatch.contains(&archive_cid),
        "{mismatch}"
    );
    verify_installed_launch_closure(&home.data, "root")
        .await
        .unwrap();
    // Receipt names permit regular metadata files, not hidden payload trees.
    let marker = dest.join(".elastos-artifact-sha256");
    if marker.exists() {
        fs::remove_file(&marker).unwrap();
    }
    fs::create_dir(&marker).unwrap();
    fs::write(marker.join("hidden"), b"unexpected payload").unwrap();
    assert!(verify_installed_release_capsule(&home.data, "large-tool", &dest).is_err());
    fs::remove_dir_all(marker).unwrap();
    // Equal-length installed tampering is still detected by the archive check.
    let mut file = fs::OpenOptions::new()
        .write(true)
        .open(dest.join("payload.bin"))
        .unwrap();
    file.write_all(b"x").unwrap();
    assert!(verify_installed_release_capsule(&home.data, "large-tool", &dest).is_err());
}

#[tokio::test]
async fn a_signed_archive_over_the_bundle_budget_uses_its_declared_size() {
    let _heavy = crate::test_support::enter_heavy_test().await;
    let mut archive = pack_manifest(
        &closure_manifest("large-archive", &[]),
        &[("payload.bin", b"tool")],
    );
    archive.resize(
        crate::bundle_admission::BUNDLE_WALK_BUDGET.max_total_bytes as usize + 1,
        0,
    );
    let (home, admission, _) =
        signed_closure_fixture(&[("large-archive".into(), archive.clone())], &[], &[]);
    let row = install_row(&home, &admission, "large-archive", &archive, true).await;
    // An explicit bundle CID still walks the unpacked files. Padding in its
    // signed archive belongs to archive admission, not the file-byte walk.
    let opened = crate::release_closure::Session::new(&home.data, None)
        .open(&row, crate::bundle_admission::BUNDLE_WALK_BUDGET)
        .await
        .unwrap();
    assert!(opened.report.bytes < crate::bundle_admission::BUNDLE_WALK_BUDGET.max_total_bytes);
    verify_installed_release_capsule(
        &home.data,
        "large-archive",
        &home.data.join("capsules/large-archive"),
    )
    .unwrap();
}

/// Signed size admits large payload bytes, while tree shape is checked before
/// the root reaches its installed destination.
async fn root_artifact_install_refuses(symlink: bool) {
    let temp = tempfile::tempdir().unwrap();
    let pkg = temp.path().join("pkg");
    fs::create_dir(&pkg).unwrap();
    fs::write(
        pkg.join("capsule.json"),
        serde_json::to_vec(&closure_manifest("root", &[])).unwrap(),
    )
    .unwrap();
    fs::write(pkg.join("payload.bin"), b"root").unwrap();
    if symlink {
        std::os::unix::fs::symlink("payload.bin", pkg.join("link")).unwrap();
    } else {
        for i in 0..crate::bundle_admission::BUNDLE_WALK_BUDGET.max_entries {
            fs::write(pkg.join(format!("entry-{i}")), b"").unwrap();
        }
    }
    let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut tar = tar::Builder::new(encoder);
    tar.follow_symlinks(false);
    tar.append_dir_all("pkg", &pkg).unwrap();
    let archive = tar.into_inner().unwrap().finish().unwrap();
    let (home, admission, _) =
        signed_closure_fixture(&[("root".into(), archive.clone())], &[], &[]);
    let pinned = admission
        .pins
        .as_ref()
        .unwrap()
        .resolve("root", false)
        .unwrap();
    let row = admission.row("root", pinned.info()).unwrap();
    let dest = home.data.join("capsules/root");
    let error = extract_release_tarball(&home.data, &home.data, &archive, &dest, &row, None)
        .await
        .unwrap_err();
    let text = format!("{error:#}");
    let expected = if symlink {
        // The folder CID walk refuses a symlink before the artifact walk.
        "bundle_walk_not_regular_file"
    } else {
        "bundle_walk_over_budget"
    };
    assert!(text.contains(expected), "{text}");
    assert!(!dest.exists());
}

#[tokio::test]
async fn a_root_artifact_refuses_symlinks_at_install() {
    root_artifact_install_refuses(true).await;
}

#[tokio::test]
async fn a_root_artifact_refuses_over_budget_trees_at_install() {
    root_artifact_install_refuses(false).await;
}

#[tokio::test]
async fn artifact_trees_share_the_entry_budget_with_the_whole_closure() {
    let archives: Vec<_> = ["root", "first", "second"]
        .into_iter()
        .map(|name| {
            let requires: &[&str] = if name == "root" {
                &["first", "second"]
            } else {
                &[]
            };
            (
                name.to_owned(),
                pack_manifest(
                    &closure_manifest(name, requires),
                    &[("payload.bin", b"payload")],
                ),
            )
        })
        .collect();
    let (home, admission, served) = signed_closure_fixture(&archives, &[], &[]);
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join("capsule.json"),
        serde_json::to_vec(&closure_manifest("root", &["first", "second"])).unwrap(),
    )
    .unwrap();
    fs::write(root.join("payload.bin"), b"payload").unwrap();
    let budget = elastos_bundle_identity::Budget {
        max_entries: 5,
        ..crate::bundle_admission::BUNDLE_WALK_BUDGET
    };
    let pins = admission.pins.as_deref().unwrap();
    let fetch = fixture_fetch(served);
    let error = crate::bundle_admission::verify_release_artifact_closure_async(
        &root,
        &pins.trust().unwrap(),
        budget,
        &home.data,
        crate::bundle_admission::RequirementRelease::Pins(pins),
        Some(&fetch),
        Some(&home.data),
    )
    .await
    .unwrap_err();
    assert!(
        error.to_string().contains("bundle_walk_over_budget"),
        "{error}"
    );
    assert!(!home.data.join("capsules/first").exists());
    assert!(!home.data.join("capsules/second").exists());
}

// Reproduce local-carrier-setup-smoke.sh: a source Home admits its local
// manifest, then fetches Kubo by release path without a CID or release pins.
async fn source_home_kubo_row(declared: bool) {
    let _heavy = crate::test_support::enter_heavy_test().await;
    const ARTIFACT_BYTES: usize = 101_000_000;
    let payload = vec![b'k'; ARTIFACT_BYTES];
    let mut manifest = closure_manifest("kubo", &[]);
    manifest["entrypoint"] = "ipfs".into();
    let mut archive = pack_manifest(&manifest, &[("ipfs", &payload)]);
    archive.resize(ARTIFACT_BYTES, 0);
    let home = tempfile::tempdir().unwrap();
    let data = home.path();
    let info: PlatformInfo = serde_json::from_value(serde_json::json!({
        "release_path":"kubo-linux-amd64.tar.gz", "extract_path":"pkg",
        "install_path":"capsules/kubo", "binary_path":"ipfs",
        "size":declared.then_some(ARTIFACT_BYTES),
        "checksum":format!("sha256:{:x}", sha2::Sha256::digest(&archive))
    }))
    .unwrap();
    let components: ComponentsManifest = serde_json::from_value(serde_json::json!({
        "external":{"kubo":{"platforms":{(detect_platform()):info}}},
        "capsules":{}, "profiles":{}
    }))
    .unwrap();
    let admission = crate::capsule_record::Admission::unsigned_home(data, &components).unwrap();
    let row = admission.row("kubo", &info).unwrap();
    assert!(row.info().cid.is_none() && row.pins.is_none());
    let mut sources = crate::sources::TrustedSourcesConfig::empty();
    sources.upsert_source(serde_json::from_value(serde_json::json!({"name":"fixture"})).unwrap());
    crate::sources::save_trusted_sources(data, &sources).unwrap();
    let dest = data.join("capsules/kubo");
    let result = transport::FILES
        .scope(
            HashMap::from([("kubo-linux-amd64.tar.gz".into(), archive.clone())]),
            download_component(data, &row, &dest, FirstPartyCarrierContext::Setup),
        )
        .await;
    if declared {
        result.unwrap();
        assert_eq!(
            fs::metadata(dest.join("ipfs")).unwrap().len(),
            ARTIFACT_BYTES as u64
        );
        assert_eq!(fs::read(data.join("bin/kubo")).unwrap(), payload);
        let mut wrong_size = info.clone();
        wrong_size.size = Some(ARTIFACT_BYTES as u64 + 1);
        let mut wrong_digest = info.clone();
        wrong_digest.checksum = Some(format!("sha256:{}", "0".repeat(64)));
        for (bad, expected) in [
            (wrong_size, "Size mismatch"),
            (wrong_digest, "Checksum mismatch"),
        ] {
            let bad_dest = data.join("refused");
            let error = extract_release_tarball(
                data,
                data,
                &archive,
                &bad_dest,
                &crate::capsule_record::AdmittedRow::for_test("kubo", &bad),
                None,
            )
            .await
            .unwrap_err();
            assert!(error.to_string().contains(expected), "{error:#}");
            assert!(!bad_dest.exists());
        }
    } else {
        let error = format!("{:#}", result.unwrap_err());
        assert!(
            error.contains("bundle_walk_over_budget") && error.contains("ipfs"),
            "{error}"
        );
        assert!(!dest.exists());
    }
}

#[tokio::test]
async fn source_home_carrier_kubo_101_mb_declared_artifact_passes() {
    let _heavy = crate::test_support::enter_heavy_test().await;
    source_home_kubo_row(true).await;
}

#[tokio::test]
async fn source_home_carrier_kubo_oversized_hostile_bundle_is_refused() {
    let _heavy = crate::test_support::enter_heavy_test().await;
    source_home_kubo_row(false).await;
}

const BROWSER_UNPINNED: &str = "bundle_requirement_unpinned: browser-engine-adapter";

/// A Browser archive whose manifest lists `requires` as given.
fn browser_archive(requires: serde_json::Value) -> Vec<u8> {
    let mut manifest = closure_manifest("browser", &[]);
    manifest["requires"] = requires;
    pack_manifest(&manifest, &[("payload.bin", b"browser")])
}

fn browser_row(archive: &[u8], declared: bool) -> PlatformInfo {
    serde_json::from_value(serde_json::json!({
        "release_path":"browser.tar.gz", "extract_path":"pkg",
        "install_path":"capsules/browser", "size":declared.then_some(archive.len()),
        "checksum":format!("sha256:{:x}", sha2::Sha256::digest(archive))
    }))
    .unwrap()
}

/// The Home local-carrier-setup-smoke.sh writes: a trusted source with no
/// install path, no installation, and `dev_mode` only when asked.
fn smoke_source_home(dev_mode: bool) -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let mut sources = crate::sources::TrustedSourcesConfig::empty();
    sources.upsert_source(serde_json::from_value(serde_json::json!({"name":"fixture"})).unwrap());
    crate::sources::save_trusted_sources(home.path(), &sources).unwrap();
    if dev_mode {
        fs::write(home.path().join("config.toml"), "dev_mode = true\n").unwrap();
    }
    assert!(installed_release_source(home.path()).unwrap().is_none());
    home
}

/// `elastos setup` on that Home: the local manifest is admitted unsigned, and
/// Browser is fetched by release path, with no CID and no release pins.
async fn setup_source_browser(
    data: &Path,
    archive: &[u8],
    info: &PlatformInfo,
) -> anyhow::Result<()> {
    let components: ComponentsManifest = serde_json::from_value(serde_json::json!({
        "external":{"browser":{"platforms":{(detect_platform()):info}}},
        "capsules":{}, "profiles":{}
    }))
    .unwrap();
    let admission = crate::capsule_record::Admission::unsigned_home(data, &components)?;
    let row = admission.row("browser", info)?;
    assert!(row.info().cid.is_none() && row.pins.is_none());
    transport::FILES
        .scope(
            HashMap::from([("browser.tar.gz".into(), archive.to_vec())]),
            download_component(
                data,
                &row,
                &data.join("capsules/browser"),
                FirstPartyCarrierContext::Setup,
            ),
        )
        .await
}

// Reproduce local-carrier-setup-smoke.sh [23/31]: Browser names its providers
// without a CID. A source Home with dev_mode = true and no signed release takes
// those names as outside the closure, through every path that publishes a
// folder. Without dev_mode, every path still refuses the name and writes nothing.
#[tokio::test]
async fn source_home_carrier_browser_admits_unpinned_providers_only_in_dev_mode() {
    let archive =
        browser_archive(serde_json::json!([{"name":"browser-engine-adapter","kind":"capsule"}]));
    let unpacked = tempfile::tempdir().unwrap();
    tar::Archive::new(flate2::read::GzDecoder::new(archive.as_slice()))
        .unpack(unpacked.path())
        .unwrap();
    let folder = unpacked.path().join("pkg");
    for dev_mode in [true, false] {
        for declared in [true, false] {
            let info = browser_row(&archive, declared);
            let row = crate::capsule_record::AdmittedRow::for_test("browser", &info);
            let setup = smoke_source_home(dev_mode);
            let direct = smoke_source_home(dev_mode);
            let results = [
                setup_source_browser(setup.path(), &archive, &info).await,
                extract_release_tarball(
                    direct.path(),
                    direct.path(),
                    &archive,
                    &direct.path().join("capsules/browser"),
                    &row,
                    None,
                )
                .await,
            ];
            for (result, home) in results.into_iter().zip([&setup, &direct]) {
                let dest = home.path().join("capsules/browser");
                if dev_mode {
                    result.unwrap();
                    assert_eq!(fs::read(dest.join("payload.bin")).unwrap(), b"browser");
                } else {
                    let error = format!("{:#}", result.unwrap_err());
                    assert!(error.contains(BROWSER_UNPINNED), "{error}");
                    assert!(!dest.exists(), "{}", dest.display());
                }
            }
        }
        let home = smoke_source_home(dev_mode);
        let checked = verify_acquired_capsule_closure(home.path(), &folder);
        if dev_mode {
            checked.unwrap();
        } else {
            let error = format!("{:#}", checked.unwrap_err());
            assert!(error.contains(BROWSER_UNPINNED), "{error}");
        }
    }
}

// The dev_mode exception never reaches a requirement that names a CID, a Home
// with a signed release (recorded or pre-records), or a staged update, whose
// staging folder is not the Home.
#[tokio::test]
async fn dev_mode_keeps_unpinned_providers_refused_on_signed_homes_and_explicit_cids() {
    let by_name =
        browser_archive(serde_json::json!([{"name":"browser-engine-adapter","kind":"capsule"}]));
    // An explicit CID with no store slot is refused on a dev_mode source Home.
    let pinned = tempfile::tempdir().unwrap();
    fs::write(
        pinned.path().join("capsule.json"),
        serde_json::to_vec(&closure_manifest("browser-engine-adapter", &[])).unwrap(),
    )
    .unwrap();
    fs::write(pinned.path().join("payload.bin"), b"adapter").unwrap();
    let cid = crate::stage_cmd::bundle_cid(pinned.path()).unwrap();
    let by_cid = browser_archive(serde_json::json!([
        {"name":"browser-engine-adapter","kind":"capsule","cid":cid}
    ]));
    for declared in [true, false] {
        let home = smoke_source_home(true);
        let dest = home.path().join("capsules/browser");
        let row = crate::capsule_record::AdmittedRow::for_test(
            "browser",
            &browser_row(&by_cid, declared),
        );
        let error = extract_release_tarball(home.path(), home.path(), &by_cid, &dest, &row, None)
            .await
            .unwrap_err();
        let text = format!("{error:#}");
        assert!(text.contains("browser-engine-adapter"), "{text}");
        assert!(!text.contains(BROWSER_UNPINNED), "{text}");
        assert!(!dest.exists(), "{}", dest.display());
    }

    let other = pack_manifest(
        &closure_manifest("other", &[]),
        &[("payload.bin", b"other")],
    );
    let (recorded, _, _) = signed_closure_fixture(&[("other".into(), other)], &[], &[]);
    let pre_records = crate::installed_release::tests::Fixture::new();
    for home in [&recorded, &pre_records] {
        fs::write(home.data.join("config.toml"), "dev_mode = true\n").unwrap();
        assert!(source_home_dev_mode(&home.data));
        assert!(installed_release_source(&home.data).unwrap().is_some());
    }
    // A signed Home cannot be admitted as unsigned, even with dev_mode.
    let components: ComponentsManifest = serde_json::from_value(serde_json::json!({
        "external":{"browser":{"platforms":{(detect_platform()):browser_row(&by_name, true)}}},
        "capsules":{}, "profiles":{}
    }))
    .unwrap();
    assert!(crate::capsule_record::Admission::unsigned_home(&recorded.data, &components).is_err());
    let fetch = fixture_fetch(HashMap::new());
    for declared in [true, false] {
        let row = crate::capsule_record::AdmittedRow::for_test(
            "browser",
            &browser_row(&by_name, declared),
        );
        // The recorded Home: Browser is not a member of its release, with and
        // without a fetch. The pre-records Home: the fetching install path.
        let cases = [
            (&recorded, Some(&fetch)),
            (&recorded, None),
            (&pre_records, Some(&fetch)),
        ];
        for (home, fetch) in cases {
            let dest = home.data.join("capsules/browser");
            let error =
                extract_release_tarball(&home.data, &home.data, &by_name, &dest, &row, fetch)
                    .await
                    .unwrap_err();
            let text = format!("{error:#}");
            assert!(text.contains(BROWSER_UNPINNED), "{text}");
            assert!(!dest.exists(), "{}", dest.display());
        }
        // A staged update: the staging folder looks like a dev_mode source
        // Home, but the question is asked of the signed Home.
        let stage = smoke_source_home(true);
        let dest = stage.path().join("capsules/browser");
        let error = extract_release_tarball(
            stage.path(),
            &recorded.data,
            &by_name,
            &dest,
            &row,
            Some(&fetch),
        )
        .await
        .unwrap_err();
        let text = format!("{error:#}");
        assert!(text.contains(BROWSER_UNPINNED), "{text}");
        assert!(!dest.exists(), "{}", dest.display());
    }
}

#[tokio::test]
async fn source_home_carrier_artifact_keeps_a_hard_archive_bound() {
    let home = tempfile::tempdir().unwrap();
    let info: PlatformInfo = serde_json::from_value(serde_json::json!({
        "release_path":"kubo-linux-amd64.tar.gz", "extract_path":"pkg",
        "size":elastos_common::MAX_WHOLE_CONTENT_BYTES as u64 + 1,
        "checksum":format!("sha256:{:x}", sha2::Sha256::digest(b"hostile"))
    }))
    .unwrap();
    let dest = home.path().join("capsules/kubo");
    let error = extract_release_tarball(
        home.path(),
        home.path(),
        b"hostile",
        &dest,
        &crate::capsule_record::AdmittedRow::for_test("kubo", &info),
        None,
    )
    .await
    .unwrap_err();
    assert!(
        error.to_string().contains("bundle_walk_over_budget"),
        "{error:#}"
    );
    assert!(!dest.exists());
}

/// Native-only providers can own metadata folders without being release capsules.
#[tokio::test]
async fn bin_only_provider_metadata_is_left_out_of_release_closure_checks() {
    let (home, admission, served) = signed_closure_with_paths(
        &[],
        &[],
        &[],
        None,
        &[],
        &[],
        ClosureExtras {
            bin_only_provider: true,
            ..ClosureExtras::default()
        },
    );
    let bytes = fs::read(home.data.join("components.json")).unwrap();
    fs::create_dir_all(home.data.join("bin")).unwrap();
    for name in ["kubo", "did-provider"] {
        fs::write(
            home.data.join("bin").join(name),
            b"fixture external kubo tool",
        )
        .unwrap();
    }
    let folder = home.data.join("capsules/did-provider");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("capsule.json"), b"native provider metadata").unwrap();
    let records = crate::capsule_record::UpdateRecords {
        installed: admission.records().cloned(),
        next: admission,
    };
    transport::FILES
        .scope(
            served.clone(),
            refresh_installed_components_for_update(
                &home.data,
                Some(&bytes),
                &bytes,
                &detect_platform(),
                &records,
            ),
        )
        .await
        .unwrap();
    // Even a symlink in this unrelated tree must stay outside the overlay walk.
    std::os::unix::fs::symlink("capsule.json", folder.join("metadata-link")).unwrap();
    let before = tree_snapshot(&folder);
    transport::FILES
        .scope(
            served.clone(),
            refresh_installed_components_for_update(
                &home.data,
                Some(&bytes),
                &bytes,
                &detect_platform(),
                &records,
            ),
        )
        .await
        .unwrap();
    stage_update_support(
        &home.data,
        &bytes,
        &bytes,
        &detect_platform(),
        &records,
        &fixture_fetch(served.clone()),
        &mut IdleOwner,
    )
    .await
    .unwrap();
    let source = crate::sources::load_trusted_sources(&home.data)
        .unwrap()
        .default_source()
        .unwrap()
        .clone();
    transport::FILES
        .scope(
            served,
            repair_installed_support(
                &home.data,
                Path::new(&source.install_path),
                &source,
                false,
                CatalogueRepair::Optional,
                FirstPartyCarrierContext::Setup,
            ),
        )
        .await
        .unwrap();
    assert_eq!(tree_snapshot(&folder), before);
}

/// The repair before a start, of an installation that has `ipfs-provider` and
/// no Home pages and took kubo from elsewhere until now. It goes on without the
/// signed kubo when that cannot be had, and brings it as soon as it can.
#[tokio::test]
async fn a_storage_home_opens_when_its_repair_cannot_fetch_kubo() {
    let extras = ClosureExtras {
        storage_provider: true,
        ..ClosureExtras::default()
    };
    let (home, _, served) = signed_closure_with_paths(&[], &[], &[], None, &[], &[], extras);
    let tool = b"fixture external kubo tool";
    fs::create_dir_all(home.data.join("bin")).unwrap();
    fs::write(home.data.join("bin/ipfs-provider"), tool).unwrap();
    let source = installed_release_source(&home.data).unwrap().unwrap();
    let kubo = home.data.join("bin/kubo");
    let mut without = served.clone();
    without.remove(&catalog_head_cid(tool).unwrap()).unwrap();
    let offline = HashMap::from([("offline".to_string(), Vec::new())]);
    for (files, arrives) in [(offline, false), (without, false), (served, true)] {
        let repair = repair_installed_support(
            &home.data,
            Path::new(&source.install_path),
            &source,
            false,
            CatalogueRepair::Optional,
            FirstPartyCarrierContext::Setup,
        );
        transport::FILES.scope(files, repair).await.unwrap();
        assert_eq!(kubo.exists(), arrives);
        assert_eq!(fs::read(home.data.join("bin/ipfs-provider")).unwrap(), tool);
    }
    assert_eq!(fs::read(kubo).unwrap(), tool);
}

#[tokio::test]
async fn a_native_only_provider_still_refuses_a_capsule_requirement() {
    let archive = pack_manifest(
        &closure_manifest("root", &["did-provider"]),
        &[("payload.bin", b"root")],
    );
    let (home, admission, served) = signed_closure_with_paths(
        &[("root".into(), archive.clone())],
        &[],
        &[],
        None,
        &[],
        &[],
        ClosureExtras {
            bin_only_provider: true,
            ..ClosureExtras::default()
        },
    );
    let resolved = admission
        .pins
        .as_ref()
        .unwrap()
        .resolve("root", false)
        .unwrap();
    let row = admission.row("root", resolved.info()).unwrap();
    let error = extract_release_tarball(
        &home.data,
        &home.data,
        &archive,
        &home.data.join("capsules/root"),
        &row,
        Some(&fixture_fetch(served)),
    )
    .await
    .unwrap_err();
    let detail = format!("{error:#}");
    assert!(
        detail.contains("did-provider")
            && detail.contains("not in the signed release capsule destinations"),
        "{detail}"
    );
    assert!(!home.data.join("capsules/root").exists());
}

/// Split the padding across two files so only the total byte limit is crossed.
async fn installed_archive_at_walk_size(
    bytes: usize,
    carrier: bool,
) -> (
    crate::installed_release::tests::Fixture,
    crate::runtime::Runtime,
    PathBuf,
) {
    let name = "large-component";
    let mut manifest: serde_json::Value =
        serde_json::from_str(&crate::runtime::tests::component_manifest_json(name)).unwrap();
    if carrier {
        let provider = supervisor_manifest("carrier", "provider");
        for field in ["role", "provides", "authority"] {
            manifest[field] = provider[field].clone();
        }
    }
    let wasm = crate::runtime::tests::quiet_component();
    // The walk includes the raw CID and hex SHA-256 receipts, each with a newline.
    let receipts = catalog_head_cid(&[]).unwrap().len() + 1 + 64 + 1;
    let padding = bytes - receipts - wasm.len() - serde_json::to_vec(&manifest).unwrap().len();
    let pad = vec![b'x'; padding.div_ceil(2)];
    let archive = pack_manifest(
        &manifest,
        &[
            (manifest["entrypoint"].as_str().unwrap(), &wasm),
            ("large-a", &pad),
            ("large-b", &pad[..padding / 2]),
        ],
    );
    let (home, admission, _) = signed_closure_fixture(&[(name.into(), archive.clone())], &[], &[]);
    install_row(&home, &admission, name, &archive, true).await;
    let dest = home.data.join("capsules").join(name);
    let installed: u64 = fs::read_dir(&dest)
        .unwrap()
        .map(|entry| entry.unwrap().metadata().unwrap().len())
        .sum();
    assert_eq!(installed, bytes as u64);
    let runtime = crate::runtime::Runtime::with_providers_and_component(
        std::sync::Arc::new(
            elastos_storage::providers::LocalFSProvider::new(home.data.clone())
                .await
                .unwrap(),
        ),
        Vec::new(),
        Some(std::sync::Arc::new(
            elastos_compute::providers::ComponentProvider::new(),
        )),
    );
    runtime
        .configure_capsule_admission(&home.data, &[], false)
        .await
        .unwrap();
    (home, runtime, dest)
}

#[tokio::test]
async fn serve_launches_release_archives_between_64_and_65_mib() {
    let _heavy = crate::test_support::enter_heavy_test().await;
    use crate::bundle_admission::tests::DECISIONS;
    for bytes in [64 * 1024 * 1024 + 512 * 1024, 65 * 1024 * 1024] {
        let (_home, runtime, dest) = installed_archive_at_walk_size(bytes, false).await;
        DECISIONS.set(0);
        let admission = runtime.admit_folder_with_signer(&dest, None).await.unwrap();
        runtime
            .run_admitted_wasm_folder(&dest, &admission)
            .await
            .unwrap_or_else(|error| panic!("{bytes} bytes: {error}"));
        assert_eq!(DECISIONS.get(), 1);
    }
}

#[tokio::test]
async fn carrier_archive_reports_an_unparsed_record_on_both_paths() {
    let _heavy = crate::test_support::enter_heavy_test().await;
    let (home, runtime, dest) = installed_archive_at_walk_size(65 * 1024 * 1024, true).await;
    let folder = admit_installed_release_capsule(&home.data, "large-component", &dest)
        .await
        .unwrap_err()
        .to_string();
    assert!(folder.starts_with("bundle_record_unparsed:"), "{folder}");
    let held = runtime
        .admit_folder_with_signer(&dest, None)
        .await
        .unwrap_err();
    assert!(held.to_string().contains(&folder), "{held}");
}

#[tokio::test]
async fn archive_launch_verifies_identity_and_charges_the_shared_budget() {
    let _heavy = crate::test_support::enter_heavy_test().await;
    use crate::bundle_admission::{tests::signed, walk_folder, BUNDLE_WALK_BUDGET};
    let mut failures = Vec::new();
    for (sizes, code, unixfs, exhaust_budget) in [
        (
            vec![33 * 1024 * 1024, 33 * 1024 * 1024],
            "bundle_walk_over_budget",
            false,
            false,
        ),
        (
            vec![174 * 262_144 + 1],
            "bundle_walk_file_over_leaf_limit",
            true,
            false,
        ),
        (
            vec![33 * 1024 * 1024, 33 * 1024 * 1024],
            "bundle_walk_over_budget",
            false,
            true,
        ),
    ] {
        let mut manifest: elastos_common::CapsuleManifest = serde_json::from_str(
            &crate::runtime::tests::component_manifest_json("large-component"),
        )
        .unwrap();
        let wasm = crate::runtime::tests::quiet_component();
        let key = elastos_runtime::signature::SigningKey::from_bytes(&[93; 32]);
        if unixfs || exhaust_budget {
            manifest.requires.push(elastos_common::CapsuleRequirement {
                name: "dep".into(),
                kind: elastos_common::RequirementKind::Capsule,
                cid: None,
            });
        } else {
            elastos_runtime::signature::sign_capsule(
                &key,
                &mut manifest,
                &elastos_runtime::signature::hash_content(&wasm),
            )
            .unwrap();
        }
        let payloads: Vec<Vec<u8>> = sizes.iter().map(|size| vec![b'x'; *size]).collect();
        let mut files = vec![(manifest.entrypoint.as_str(), wasm.as_slice())];
        files.push(("large-a", &payloads[0]));
        if payloads.len() > 1 {
            files.push(("large-b", &payloads[1]));
        }
        let mut padding = vec![0; 300_000];
        if unixfs {
            use rand::SeedableRng as _;
            rand::rngs::StdRng::seed_from_u64(1).fill_bytes(&mut padding);
            files.push(("padding.bin", &padding));
        }
        let archive = pack_manifest(&serde_json::to_value(&manifest).unwrap(), &files);
        let archive_cid = if unixfs {
            assert!(archive.len() > 262_144);
            crate::content::file_cid(&archive, cid::Version::V0, false).to_string()
        } else {
            catalog_head_cid(&archive).unwrap()
        };
        let dep = pack_manifest(
            &closure_manifest("dep", &[]),
            &[("payload.bin", b"dependency")],
        );
        let (home, admission, _) = signed_closure_with_paths(
            &[
                ("large-component".into(), archive.clone()),
                ("dep".into(), dep.clone()),
            ],
            &[],
            &[],
            Some([93; 32]),
            &[],
            &[("large-component", &archive_cid)],
            ClosureExtras {
                archive_cids: &[("large-component", &archive_cid)],
                ..ClosureExtras::default()
            },
        );
        install_row(&home, &admission, "dep", &dep, true).await;
        let row = install_row(&home, &admission, "large-component", &archive, true).await;
        assert_eq!(
            admission
                .pins
                .as_ref()
                .unwrap()
                .record(&row)
                .unwrap()
                .bundle_cid,
            row.info().cid.as_ref().unwrap().as_str()
        );
        let dest = home.data.join("capsules/large-component");
        let limit = walk_folder(&dest, BUNDLE_WALK_BUDGET).unwrap_err();
        assert_eq!(limit.code(), code);
        assert_eq!(row.info().cid.as_deref(), Some(archive_cid.as_str()));
        verify_installed_release_capsule(&home.data, "large-component", &dest).unwrap();
        let runtime = std::sync::Arc::new(crate::runtime::Runtime::with_providers_and_component(
            std::sync::Arc::new(
                elastos_storage::providers::LocalFSProvider::new(home.data.clone())
                    .await
                    .unwrap(),
            ),
            Vec::new(),
            Some(std::sync::Arc::new(
                elastos_compute::providers::ComponentProvider::new(),
            )),
        ));
        runtime
            .configure_capsule_admission(
                &home.data,
                &[hex::encode(key.verifying_key().to_bytes())],
                false,
            )
            .await
            .unwrap();
        if exhaust_budget {
            // The same dependency passed installation and fits the fresh budget.
            let error = runtime.run_local(&dest, Vec::new()).await.unwrap_err();
            let detail = error.to_string();
            assert!(
                detail.contains("bundle_release_bytes: dep:")
                    && detail.contains("bundle_walk_over_budget"),
                "{detail}"
            );
            assert!(runtime.list_capsules().await.is_empty());
            continue;
        }
        runtime
            .run_local(&dest, Vec::new())
            .await
            .unwrap_or_else(|error| panic!("{code}: {error}"));

        let store = home.data.join("capsules").join(BUNDLE_STORE);
        fs::create_dir_all(&store).unwrap();
        let file = store.join(format!("{archive_cid}.sig.json"));
        let other_key = elastos_runtime::signature::SigningKey::from_bytes(&[94; 32]);
        fs::write(&file, signed(&archive_cid, &other_key)).unwrap();
        let launch = crate::runtime::tests::before_load(&runtime, &dest).await;
        let check = verify_installed_release_capsule(&home.data, "large-component", &dest);
        let refusal = "bundle_signature_not_accepted";
        let refused = matches!(&check, Err(e) if format!("{e:#}").contains(refusal));
        if !launch.contains(refusal) || !refused {
            failures.push(format!("{code}: launch {launch}, check {check:?}"));
        }
        fs::write(file, signed(&archive_cid, &key)).unwrap();
        verify_installed_release_capsule(&home.data, "large-component", &dest).unwrap();
        runtime.run_local(&dest, vec![]).await.unwrap();

        use axum::{
            body::Body,
            http::{Request, StatusCode},
            routing::post,
            Extension, Router,
        };
        use tower::ServiceExt;
        let api = Router::new()
            .route("/api/capsules", post(crate::api::routes::launch_capsule))
            .layer(Extension(runtime.clone()))
            .layer(Extension(Some(home.data.clone())))
            .layer(Extension(std::sync::Arc::new(
                elastos_runtime::primitives::audit::AuditLog::new(),
            )));
        let request = || {
            Request::post("/api/capsules")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::json!({"path": dest}).to_string()))
                .unwrap()
        };
        let response = api.clone().oneshot(request()).await.unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let id = body["id"].as_str().unwrap();
        let completion = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Some(activation) = runtime
                    .list_capsules()
                    .await
                    .into_iter()
                    .find(|capsule| capsule.id == id && capsule.ended_at.is_some())
                {
                    break activation;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await;
        runtime.stop_capsule_by_id(id).await.unwrap();
        assert_eq!(
            completion
                .expect("API activation completed")
                .cause
                .as_deref(),
            Some("completed")
        );
        let ended = runtime.list_capsules().await;
        assert!(!ended.is_empty() && ended.iter().all(|capsule| capsule.ended_at.is_some()));

        if unixfs {
            let mut other_archive = archive.clone();
            other_archive[0] ^= 1;
            let wrong_cid =
                crate::content::file_cid(&other_archive, cid::Version::V0, false).to_string();
            let mut record = admission
                .pins
                .as_ref()
                .unwrap()
                .record(&row)
                .unwrap()
                .clone();
            record.cid.clone_from(&wrong_cid);
            record.bundle_cid.clone_from(&wrong_cid);
            let mut info = row.info().clone();
            let marker = dest.join(".elastos-cid");
            fs::write(&marker, format!("{wrong_cid}\n")).unwrap();
            info.cid = Some(wrong_cid);
            let wrong_row = crate::capsule_record::AdmittedRow::for_test(row.name(), &info);
            let error = crate::release_closure::verify_installed_archive_component(
                &home.data, &dest, &wrong_row, &record,
            );
            fs::write(marker, format!("{archive_cid}\n")).unwrap();
            let error = error.err().expect("UnixFS archive CID must name the bytes");
            assert!(
                error
                    .to_string()
                    .contains("archive_launch_unixfs_cid_mismatch"),
                "{error}"
            );

            fs::write(home.data.join("capsules/dep/payload.bin"), b"dependency!").unwrap();
            let error = runtime.run_local(&dest, Vec::new()).await.unwrap_err();
            assert!(
                error.to_string().contains("bundle_release_bytes")
                    && error.to_string().contains("dep"),
                "{error}"
            );
            assert_eq!(runtime.list_capsules().await.len(), ended.len());
            fs::write(home.data.join("capsules/dep/payload.bin"), b"dependency").unwrap();
            let cid = revoke_release_member(&home.data, &admission, "large-component");
            assert!(cid.starts_with("Qm"));
            assert_revoked_at_launch(&home.data, "large-component", cid).await;
            continue;
        }

        let mut record = admission
            .pins
            .as_ref()
            .unwrap()
            .record(&row)
            .unwrap()
            .clone();
        let wrong_cid = catalog_head_cid(b"other signed bytes").unwrap();
        for (bundle_cid, expected) in [
            (String::new(), "archive_launch_bundle_cid_missing"),
            (wrong_cid.clone(), "archive_launch_bundle_cid_mismatch"),
        ] {
            record.bundle_cid = bundle_cid;
            let error = crate::release_closure::verify_installed_archive_component(
                &home.data, &dest, &row, &record,
            )
            .err()
            .expect("unbound archive identity is refused");
            assert!(error.to_string().contains(expected), "{error}");
        }
        let mut info = row.info().clone();
        info.cid = Some(wrong_cid.clone());
        record.cid = wrong_cid;
        let wrong_raw = crate::capsule_record::AdmittedRow::for_test(row.name(), &info);
        let error = crate::release_closure::verify_installed_archive_component(
            &home.data, &dest, &wrong_raw, &record,
        )
        .err()
        .expect("raw archive CID must name the bytes");
        assert!(
            error
                .to_string()
                .contains("archive_launch_raw_cid_mismatch"),
            "{error}"
        );

        let unsupported = cid::Cid::new_v1(
            0x71,
            cid::multihash::Multihash::wrap(0x12, &sha2::Sha256::digest(&archive)).unwrap(),
        )
        .to_string();
        let mut info = row.info().clone();
        info.cid = Some(unsupported.clone());
        record.cid.clone_from(&unsupported);
        record.bundle_cid = unsupported;
        let unsupported_row = crate::capsule_record::AdmittedRow::for_test(row.name(), &info);
        let error = crate::release_closure::verify_installed_archive_component(
            &home.data,
            &dest,
            &unsupported_row,
            &record,
        )
        .err()
        .expect("unsupported archive codec must be refused");
        assert!(
            error
                .to_string()
                .contains("archive_launch_unsupported_cid_codec: 0x71"),
            "{error}"
        );

        let foreign = dest.with_file_name("foreign-large-component");
        fs::rename(&dest, &foreign).unwrap();
        let error = runtime.run_local(&foreign, Vec::new()).await.unwrap_err();
        assert!(
            error
                .to_string()
                .contains("archive_launch_not_release_member"),
            "{error}"
        );
        fs::rename(&foreign, &dest).unwrap();

        let archive_file = crate::release_closure::archive_path(&home.data, &row).unwrap();
        let large_file = dest.join("large-a");
        let marker = dest.join(".elastos-cid");
        let saved_archive = archive_file.with_extension("fixture-original");
        fs::rename(&archive_file, &saved_archive).unwrap();
        for (change, expected) in [
            ("missing", "archive_launch_archive_unavailable"),
            ("symlink", "archive_launch_archive_unavailable"),
            ("truncated", "archive_launch_size_invalid"),
            ("archive", "archive_launch_digest_mismatch"),
            ("installed", "archive_launch_installed_tree_mismatch"),
            ("receipt", "archive_launch_installed_tree_invalid"),
            ("extra", "archive_launch_installed_tree_mismatch"),
        ] {
            if fs::symlink_metadata(&archive_file).is_ok() {
                fs::remove_file(&archive_file).unwrap();
            }
            if matches!(change, "installed" | "receipt" | "extra") {
                fs::copy(&saved_archive, &archive_file).unwrap();
            }
            match change {
                "missing" => {}
                "symlink" => std::os::unix::fs::symlink(&saved_archive, &archive_file).unwrap(),
                "truncated" => fs::write(&archive_file, &archive[..archive.len() - 1]).unwrap(),
                "archive" => {
                    let mut changed = archive.clone();
                    changed[4] ^= 1; // A gzip timestamp byte leaves tar content unchanged.
                    fs::write(&archive_file, changed).unwrap();
                }
                "installed" => fs::OpenOptions::new()
                    .write(true)
                    .open(&large_file)
                    .unwrap()
                    .write_all(b"y")
                    .unwrap(),
                "receipt" => fs::write(&marker, b"bad receipt\n").unwrap(),
                "extra" => fs::write(dest.join("extra"), b"unexpected").unwrap(),
                _ => unreachable!(),
            }
            let error = runtime.run_local(&dest, Vec::new()).await.unwrap_err();
            assert!(error.to_string().contains(expected), "{change}: {error}");
            let listed = runtime.list_capsules().await;
            assert_eq!(
                listed.len(),
                ended.len(),
                "{change}: refusal added an activation"
            );
            assert!(listed.iter().all(|capsule| capsule.ended_at.is_some()));
            match change {
                "installed" => fs::OpenOptions::new()
                    .write(true)
                    .open(&large_file)
                    .unwrap()
                    .write_all(b"x")
                    .unwrap(),
                "receipt" => fs::write(&marker, format!("{archive_cid}\n")).unwrap(),
                "extra" => {
                    let response = api.clone().oneshot(request()).await.unwrap();
                    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
                    let body = axum::body::to_bytes(response.into_body(), 4096)
                        .await
                        .unwrap();
                    assert!(String::from_utf8_lossy(&body).contains(expected));
                    fs::remove_file(dest.join("extra")).unwrap();
                }
                _ => {}
            }
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}

/// Serve coverage for the archive budget cases. This test counts
/// `admit_capsule` decisions, so it stays off the slice 2 red.
#[tokio::test]
async fn archive_serve_admits_once_and_charges_the_shared_budget() {
    let _heavy = crate::test_support::enter_heavy_test().await;
    use crate::bundle_admission::{tests::DECISIONS, walk_folder, BUNDLE_WALK_BUDGET};
    for (sizes, code, unixfs, exhaust_budget) in [
        (
            vec![174 * 262_144 + 1],
            "bundle_walk_file_over_leaf_limit",
            true,
            false,
        ),
        (
            vec![33 * 1024 * 1024, 33 * 1024 * 1024],
            "bundle_walk_over_budget",
            false,
            true,
        ),
    ] {
        let mut manifest: elastos_common::CapsuleManifest = serde_json::from_str(
            &crate::runtime::tests::component_manifest_json("large-component"),
        )
        .unwrap();
        let wasm = crate::runtime::tests::quiet_component();
        let key = elastos_runtime::signature::SigningKey::from_bytes(&[93; 32]);
        manifest.requires.push(elastos_common::CapsuleRequirement {
            name: "dep".into(),
            kind: elastos_common::RequirementKind::Capsule,
            cid: None,
        });
        let payloads: Vec<Vec<u8>> = sizes.iter().map(|size| vec![b'x'; *size]).collect();
        let mut files = vec![(manifest.entrypoint.as_str(), wasm.as_slice())];
        files.push(("large-a", &payloads[0]));
        if payloads.len() > 1 {
            files.push(("large-b", &payloads[1]));
        }
        let mut padding = vec![0; 300_000];
        if unixfs {
            use rand::SeedableRng as _;
            rand::rngs::StdRng::seed_from_u64(1).fill_bytes(&mut padding);
            files.push(("padding.bin", &padding));
        }
        let archive = pack_manifest(&serde_json::to_value(&manifest).unwrap(), &files);
        let archive_cid = if unixfs {
            assert!(archive.len() > 262_144);
            crate::content::file_cid(&archive, cid::Version::V0, false).to_string()
        } else {
            catalog_head_cid(&archive).unwrap()
        };
        let dep = pack_manifest(
            &closure_manifest("dep", &[]),
            &[("payload.bin", b"dependency")],
        );
        let (home, admission, _) = signed_closure_with_paths(
            &[
                ("large-component".into(), archive.clone()),
                ("dep".into(), dep.clone()),
            ],
            &[],
            &[],
            Some([93; 32]),
            &[],
            &[("large-component", &archive_cid)],
            ClosureExtras {
                archive_cids: &[("large-component", &archive_cid)],
                ..ClosureExtras::default()
            },
        );
        install_row(&home, &admission, "dep", &dep, true).await;
        let row = install_row(&home, &admission, "large-component", &archive, true).await;
        let dest = home.data.join("capsules/large-component");
        let limit = walk_folder(&dest, BUNDLE_WALK_BUDGET).unwrap_err();
        assert_eq!(limit.code(), code);
        assert_eq!(row.info().cid.as_deref(), Some(archive_cid.as_str()));
        verify_installed_release_capsule(&home.data, "large-component", &dest).unwrap();
        let runtime = std::sync::Arc::new(crate::runtime::Runtime::with_providers_and_component(
            std::sync::Arc::new(
                elastos_storage::providers::LocalFSProvider::new(home.data.clone())
                    .await
                    .unwrap(),
            ),
            Vec::new(),
            Some(std::sync::Arc::new(
                elastos_compute::providers::ComponentProvider::new(),
            )),
        ));
        runtime
            .configure_capsule_admission(
                &home.data,
                &[hex::encode(key.verifying_key().to_bytes())],
                false,
            )
            .await
            .unwrap();
        if exhaust_budget {
            let error = runtime.run_local(&dest, Vec::new()).await.unwrap_err();
            let detail = error.to_string();
            assert!(
                detail.contains("bundle_release_bytes: dep:")
                    && detail.contains("bundle_walk_over_budget"),
                "{detail}"
            );
            assert!(runtime.list_capsules().await.is_empty());

            // Serve admits the folder before dispatch. It must charge the same
            // archive once and refuse the dependency before loading the WASM.
            DECISIONS.set(0);
            let pause = runtime.arm_live_run_await("load");
            let serve = async {
                let admission = runtime.admit_folder_with_signer(&dest, None).await?;
                runtime.run_admitted_wasm_folder(&dest, &admission).await
            };
            let refusal = tokio::select! {
                _ = pause.entered.notified() => panic!("serve reached load with an exhausted budget"),
                result = serve => result.unwrap_err().to_string(),
                _ = tokio::time::sleep(std::time::Duration::from_secs(60)) => panic!("serve timeout"),
            };
            assert_eq!(refusal, detail);
            assert_eq!(DECISIONS.get(), 1);
            assert!(runtime.list_capsules().await.is_empty());
            continue;
        }
        // The leaf limit alone leaves enough bytes for the dependency.
        DECISIONS.set(0);
        let admission = runtime.admit_folder_with_signer(&dest, None).await.unwrap();
        runtime
            .run_admitted_wasm_folder(&dest, &admission)
            .await
            .unwrap();
        assert_eq!(DECISIONS.get(), 1);
    }
}

/// An oversized signed component keeps its pin in the archive bytes. The
/// manifest the launch compares is the ordinary one, with the pin taken off,
/// and a grantless API launch stops before that component starts.
#[tokio::test]
async fn a_pinned_archive_component_strips_the_pin_and_refuses_a_grantless_launch() {
    let _heavy = crate::test_support::enter_heavy_test().await;
    let dep = pack_manifest(
        &closure_manifest("dep", &[]),
        &[("payload.bin", b"dependency")],
    );
    let pin = recorded_member_cid("dep", &dep);
    let mut manifest: elastos_common::CapsuleManifest = serde_json::from_str(
        &crate::runtime::tests::component_manifest_json("large-component"),
    )
    .unwrap();
    manifest.requires.push(elastos_common::CapsuleRequirement {
        name: "dep".into(),
        kind: elastos_common::RequirementKind::Capsule,
        cid: Some(pin),
    });
    let wasm = crate::runtime::tests::quiet_component();
    let key = elastos_runtime::signature::SigningKey::from_bytes(&[93; 32]);
    elastos_runtime::signature::sign_capsule(
        &key,
        &mut manifest,
        &elastos_runtime::signature::hash_content(&wasm),
    )
    .unwrap();
    let sizes = [33 * 1024 * 1024, 33 * 1024 * 1024];
    let payloads: Vec<Vec<u8>> = sizes.iter().map(|size| vec![b'x'; *size]).collect();
    let archive = pack_manifest(
        &serde_json::to_value(&manifest).unwrap(),
        &[
            (manifest.entrypoint.as_str(), wasm.as_slice()),
            ("large-a", payloads[0].as_slice()),
            ("large-b", payloads[1].as_slice()),
        ],
    );
    let archive_cid = catalog_head_cid(&archive).unwrap();
    let (home, admission, _) = signed_closure_with_paths(
        &[
            ("large-component".into(), archive.clone()),
            ("dep".into(), dep.clone()),
        ],
        &[],
        &[],
        Some([93; 32]),
        &[],
        &[("large-component", &archive_cid)],
        ClosureExtras {
            archive_cids: &[("large-component", &archive_cid)],
            ..ClosureExtras::default()
        },
    );
    install_row(&home, &admission, "dep", &dep, true).await;
    let row = install_row(&home, &admission, "large-component", &archive, true).await;
    let dest = home.data.join("capsules/large-component");
    let record = admission
        .pins
        .as_ref()
        .unwrap()
        .record(&row)
        .unwrap()
        .clone();
    let verified = crate::release_closure::verify_installed_archive_component(
        &home.data, &dest, &row, &record,
    )
    .unwrap();
    assert!(
        crate::agent_admission::manifest_has_pins(&verified.manifest_bytes),
        "the archive bytes keep the pin"
    );
    let ordinary = crate::bundle_admission::ordinary_manifest(&verified.manifest_bytes).unwrap();
    assert_eq!(
        serde_json::to_value(&verified.manifest).unwrap(),
        serde_json::to_value(&ordinary).unwrap(),
        "the launch manifest must match the ordinary manifest the signature check parses"
    );
    assert!(verified
        .manifest
        .requires
        .iter()
        .all(|req| req.cid.is_none()));
    assert!(verified.manifest.signature.is_some());

    let runtime = std::sync::Arc::new(crate::runtime::Runtime::with_providers_and_component(
        std::sync::Arc::new(
            elastos_storage::providers::LocalFSProvider::new(home.data.clone())
                .await
                .unwrap(),
        ),
        Vec::new(),
        Some(std::sync::Arc::new(
            elastos_compute::providers::ComponentProvider::new(),
        )),
    ));
    runtime
        .configure_capsule_admission(
            &home.data,
            &[hex::encode(key.verifying_key().to_bytes())],
            false,
        )
        .await
        .unwrap();
    use axum::{
        body::Body,
        http::{Request, StatusCode},
        routing::post,
        Extension, Router,
    };
    use tower::ServiceExt;
    let api = Router::new()
        .route("/api/capsules", post(crate::api::routes::launch_capsule))
        .layer(Extension(runtime))
        .layer(Extension(Some(home.data.clone())))
        .layer(Extension(std::sync::Arc::new(
            elastos_runtime::primitives::audit::AuditLog::new(),
        )));
    let response = api
        .oneshot(
            Request::post("/api/capsules")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::json!({"path": dest}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    let body = String::from_utf8_lossy(&body);
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(
        body.contains("launch_name_not_walked: pinned requirements need a launch grant"),
        "{body}"
    );
}

/// A release app too large for the folder walk starts from its archive. Its
/// parts come out of the same verified archive, and a part that is not the one
/// its publisher pinned is refused by name. Leaving the parts folder out of the
/// archive read ends the first row in "is missing" instead.
#[cfg(unix)]
#[tokio::test]
async fn an_archive_app_runs_its_signed_part_and_refuses_a_wrong_one() {
    use crate::bundle_start_tests::app_parts::{caller, part};
    let _heavy = crate::test_support::enter_heavy_test().await;
    let key = elastos_runtime::signature::SigningKey::from_bytes(&[93; 32]);
    let helper = part("a");
    let wasm = caller(&helper, &key);
    let large = vec![b'x'; 33 * 1024 * 1024];
    let changed = part("b");
    let name = "large-component";
    for (label, brought, sidecar, refusal) in [
        ("signed", Some(&helper), None, None),
        (
            "other record",
            Some(&helper),
            Some(b"{}".as_slice()),
            Some("the app has its signed record inside; remove record.json and sign again"),
        ),
        (
            "changed",
            Some(&changed),
            None,
            Some("the app's part \"helper\" was changed after the app was signed"),
        ),
        (
            "missing",
            None,
            None,
            Some("the app's part \"helper\" is missing"),
        ),
    ] {
        let text = crate::bundle_start_tests::v2_manifest(name, serde_json::Value::Null);
        let mut manifest: elastos_common::CapsuleManifest = serde_json::from_str(&text).unwrap();
        let hash = elastos_runtime::signature::hash_content(&wasm);
        elastos_runtime::signature::sign_capsule(&key, &mut manifest, &hash).unwrap();
        let mut files = vec![
            (manifest.entrypoint.as_str(), wasm.as_slice()),
            ("large-a", large.as_slice()),
            ("large-b", large.as_slice()),
        ];
        // Before the program in the archive, so the read cannot rely on order.
        if let Some(bytes) = brought {
            files.insert(0, ("modules/helper.wasm", bytes.as_slice()));
        }
        if let Some(bytes) = sidecar {
            files.push(("record.json", bytes));
        }
        let archive = pack_manifest(&serde_json::to_value(&manifest).unwrap(), &files);
        let archive_cid = catalog_head_cid(&archive).unwrap();
        let (home, admission, _) = signed_closure_with_paths(
            &[(name.into(), archive.clone())],
            &[],
            &[],
            Some([93; 32]),
            &[],
            &[(name, &archive_cid)],
            ClosureExtras {
                archive_cids: &[(name, &archive_cid)],
                ..ClosureExtras::default()
            },
        );
        install_row(&home, &admission, name, &archive, true).await;
        let storage = elastos_storage::providers::LocalFSProvider::new(home.data.clone());
        let runtime = std::sync::Arc::new(crate::runtime::Runtime::with_providers_and_component(
            std::sync::Arc::new(storage.await.unwrap()),
            Vec::new(),
            Some(std::sync::Arc::new(
                elastos_compute::providers::ComponentProvider::new(),
            )),
        ));
        let trusted = [hex::encode(key.verifying_key().to_bytes())];
        let admitted = runtime.configure_capsule_admission(&home.data, &trusted, false);
        admitted.await.unwrap();
        let dest = home.data.join("capsules").join(name);
        let started = runtime.run_local(&dest, Vec::new()).await;
        if let Some(sentence) = refusal {
            let said = started.unwrap_err().to_string();
            assert!(said.ends_with(sentence), "{label}: {said}");
            assert!(runtime.list_capsules().await.is_empty(), "{label}");
            continue;
        }
        let id = started.unwrap().id.0;
        let ended = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                match runtime.get_capsule(&id).await {
                    Some(app) if app.ended_at.is_some() => break app,
                    _ => tokio::time::sleep(std::time::Duration::from_millis(10)).await,
                }
            }
        });
        let app = ended.await.expect("the app ends after its one call");
        assert_ne!(app.status, "failed", "{label}: {:?}", app.cause);
    }
}

/// The normal apply must finish the same support that the new binary repairs,
/// including when a bootstrap install has no Home document yet.
#[tokio::test]
async fn same_version_repeat_after_records_update_changes_nothing() {
    // Capture the real updater's message in a separate test process so other
    // tests can keep their normal stdout capture and task-local transport.
    if std::env::var_os("ELASTOS_REPEAT_UPDATE_CHILD").is_none() {
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "setup::release_closure_tests::same_version_repeat_after_records_update_changes_nothing",
                "--nocapture",
            ])
            .env("ELASTOS_REPEAT_UPDATE_CHILD", "1")
            .output()
            .unwrap();
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(
            output.status.success(),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            stdout.matches("Installed release is up to date.").count(),
            2,
            "{stdout}"
        );
        return;
    }
    let archive = pack_manifest(&closure_manifest("root", &[]), &[("payload.bin", b"next")]);
    let mut manifest = closure_manifest("home", &[]);
    manifest["role"] = "app".into();
    manifest["entrypoint"] = "index.html".into();
    let home_archive = pack_manifest(&manifest, &[("index.html", b"Home")]);
    let (next, admission, mut served) = signed_closure_with_paths(
        &[
            ("root".into(), archive),
            ("home".into(), home_archive.clone()),
        ],
        &[],
        &["root", "home"],
        Some([71; 32]),
        &[],
        &[],
        ClosureExtras {
            home_profile: true,
            ..ClosureExtras::default()
        },
    );
    let release_input = next.data.join("release-input.json");
    let mut input: serde_json::Value =
        serde_json::from_slice(&fs::read(&release_input).unwrap()).unwrap();
    input["payload"]["version"] = "0.7.1".into();
    let runtime = b"#!/bin/sh\nprintf 'elastos 0.7.1\\n'\n";
    input["payload"]["platforms"][crate::update::detect_release_platform()]["binary"] = serde_json::json!({
        "cid":catalog_head_cid(runtime).unwrap(),
        "sha256":hex::encode(sha2::Sha256::digest(runtime)), "size":runtime.len()
    });
    served.insert(catalog_head_cid(runtime).unwrap(), runtime.to_vec());
    fs::write(&release_input, serde_json::to_vec(&input).unwrap()).unwrap();
    sign_fixture_digests_with_seed(&next.data, &[71; 32]);
    let head = fs::read(next.data.join("signed-fixture-head.json")).unwrap();
    let release = fs::read(next.data.join("signed-fixture-release.json")).unwrap();
    let envelope: serde_json::Value = serde_json::from_slice(&head).unwrap();
    let release_cid = envelope["payload"]["latest_release_cid"]
        .as_str()
        .unwrap()
        .to_owned();
    served.insert(release_cid.clone(), release.clone());
    let head_cid = catalog_head_cid(&head).unwrap();
    served.insert(head_cid.clone(), head.clone());
    let fetch = fixture_fetch(served.clone());
    for has_home in [false, true] {
        let mut home = crate::installed_release::tests::Fixture::new();
        if has_home {
            fs::write(
                home.data.join("components.json"),
                fs::read(next.data.join("components.json")).unwrap(),
            )
            .unwrap();
            home.bind_components();
            install_row(&home, &admission, "home", &home_archive, true).await;
        }
        assert_eq!(
            crate::api::browser_capsules::installed_home_document(&home.data).is_some(),
            has_home
        );
        home.publish_consumed();
        fs::write(home.data.join("user-data"), b"keep user data").unwrap();
        transport::FILES
            .scope(
                served.clone(),
                crate::update::run_update_for_data_dir(
                    &home.data,
                    &fetch,
                    None,
                    false,
                    Some(head_cid.clone()),
                    "0.7.0",
                    true,
                    false,
                    false,
                ),
            )
            .await
            .unwrap();
        let before = tree_snapshot(&home.data);
        // Discovery is available; every support CID is deliberately unavailable.
        let repeat_fetch = fixture_fetch(HashMap::from([
            (head_cid.clone(), head.clone()),
            (release_cid.clone(), release.clone()),
        ]));
        transport::FILES
            .scope(
                HashMap::new(),
                crate::update::run_update_for_data_dir(
                    &home.data,
                    &repeat_fetch,
                    None,
                    false,
                    Some(head_cid.clone()),
                    "0.7.1",
                    true,
                    false,
                    false,
                ),
            )
            .await
            .unwrap();
        assert_eq!(tree_snapshot(&home.data), before);
        assert!(home.data.join("capsules/root/payload.bin").is_file());
        assert!(crate::api::browser_capsules::installed_home_document(&home.data).is_some());
    }
}

/// An old updater installs the new release's folders without archive custody.
/// The first new-binary repeat completes custody; the next is a strict no-op.
#[tokio::test]
async fn same_version_repeat_after_legacy_custody_completion_changes_nothing() {
    let (home, admission, served) = installed_without_archives().await;
    for path in [
        install_cid_ledger(&home.data),
        home.data.join("capsules/.install-cids.lock"),
        install_cid_record(&home.data.join("capsules/root")).unwrap(),
        install_cid_record(&home.data.join("capsules/dep")).unwrap(),
    ] {
        if path.exists() {
            fs::remove_file(path).unwrap();
        }
    }
    fs::write(home.data.join("user-data"), b"keep user data").unwrap();
    // The published updater already left its installation writer lock in place.
    drop(crate::install_transaction::InstallationGuard::acquire(&home.data).unwrap());
    let before = tree_snapshot(&home.data);
    let head = fs::read(home.data.join("signed-fixture-head.json")).unwrap();
    let release = fs::read(home.data.join("signed-fixture-release.json")).unwrap();
    let head_cid = catalog_head_cid(&head).unwrap();
    let head_envelope: serde_json::Value = serde_json::from_slice(&head).unwrap();
    let release_cid = head_envelope["payload"]["latest_release_cid"]
        .as_str()
        .unwrap()
        .to_owned();
    let discovery = HashMap::from([(head_cid.clone(), head), (release_cid, release)]);
    let fetch = fixture_fetch(discovery);
    transport::FILES
        .scope(
            served.clone(),
            crate::update::run_update_for_data_dir(
                &home.data,
                &fetch,
                None,
                false,
                Some(head_cid.clone()),
                "0.7.0",
                true,
                false,
                false,
            ),
        )
        .await
        .unwrap();
    assert_ne!(tree_snapshot(&home.data), before);
    for name in ["root", "dep"] {
        assert!(!installed_support_needs_repair(
            &admission, &home.data, name
        ));
        assert!(recorded_install_cid(&home.data, &home.data.join("capsules").join(name)).is_some());
    }
    let complete = tree_snapshot(&home.data);
    let mut additions = vec![
        "capsules/install-cids.json:".to_string(),
        "capsules/.install-cids.lock:".into(),
    ];
    for name in ["root", "dep"] {
        let row = admission
            .pins
            .as_ref()
            .unwrap()
            .resolve(name, false)
            .unwrap();
        let expected_cid = admission
            .pins
            .as_ref()
            .unwrap()
            .record(&row)
            .unwrap()
            .bundle_cid
            .to_string();
        let folder = home.data.join("capsules").join(name);
        assert_eq!(
            recorded_install_cid(&home.data, &folder),
            Some(expected_cid.clone())
        );
        assert_eq!(
            fs::read_to_string(install_cid_record(&folder).unwrap()).unwrap(),
            format!("{expected_cid}\n")
        );
        let path = crate::release_closure::archive_path(&home.data, &row).unwrap();
        assert_eq!(
            fs::read(&path).unwrap(),
            served[row.info().cid.as_ref().unwrap()]
        );
        additions.push(format!(
            "{}:",
            path.strip_prefix(&home.data).unwrap().display()
        ));
        additions.push(format!("capsules/.{name}.elastos-install-cid:"));
    }
    assert_eq!(read_install_cid_ledger(&home.data).len(), 2);
    assert!(fs::read(home.data.join("capsules/.install-cids.lock"))
        .unwrap()
        .is_empty());
    assert_eq!(
        complete
            .iter()
            .filter(|entry| entry.as_str() != "capsules/.archives/"
                && !additions.iter().any(|prefix| entry.starts_with(prefix)))
            .cloned()
            .collect::<Vec<_>>(),
        before
    );
    transport::FILES
        .scope(
            HashMap::new(),
            crate::update::run_update_for_data_dir(
                &home.data,
                &fetch,
                None,
                false,
                Some(head_cid.clone()),
                "0.7.0",
                true,
                false,
                false,
            ),
        )
        .await
        .unwrap();
    assert_eq!(tree_snapshot(&home.data), complete);
}

/// A signed non-Home install repairs only support it already owns.
#[tokio::test]
async fn repair_non_home_install_keeps_home_profile_absent() {
    let kept = pack_manifest(&closure_manifest("kept", &[]), &[("payload.bin", b"kept")]);
    let home_only = pack_manifest(
        &closure_manifest("home-only", &[]),
        &[("payload.bin", b"Home only")],
    );
    let (home, admission, _) = signed_closure_with_paths(
        &[
            ("kept".into(), kept.clone()),
            ("home-only".into(), home_only),
        ],
        &[],
        &["home-only"],
        Some([71; 32]),
        &[],
        &[],
        ClosureExtras {
            home_profile: true,
            ..ClosureExtras::default()
        },
    );
    install_row(&home, &admission, "kept", &kept, true).await;
    fs::write(home.data.join("user-data"), b"keep user data").unwrap();
    assert!(admission.records().is_some());
    assert!(crate::api::browser_capsules::installed_home_document(&home.data).is_none());
    let source = installed_release_source(&home.data).unwrap().unwrap();
    let before = tree_snapshot(&home.data);
    transport::FILES
        .scope(
            HashMap::new(),
            repair_installed_support(
                &home.data,
                Path::new(&source.install_path),
                &source,
                false,
                CatalogueRepair::Optional,
                FirstPartyCarrierContext::Setup,
            ),
        )
        .await
        .unwrap();
    assert_eq!(tree_snapshot(&home.data), before);
}

struct StoredMember {
    home: crate::installed_release::tests::Fixture,
    source: tempfile::TempDir,
    cid: String,
    signer: String,
}

async fn stored_member() -> StoredMember {
    let dep = pack_manifest(&closure_manifest("dep", &[]), &[("payload.bin", b"dep")]);
    let root = pack_manifest(
        &closure_manifest("root", &["dep"]),
        &[("payload.bin", b"root")],
    );
    let (home, admission, _) = signed_closure_with_seed(
        &[("dep".into(), dep.clone()), ("root".into(), root.clone())],
        &[],
        &[],
        Some([71; 32]),
    );
    install_row(&home, &admission, "dep", &dep, true).await;
    let row = install_row(&home, &admission, "root", &root, true).await;
    let record = admission.pins.as_ref().unwrap().record(&row).unwrap();
    let installed = home.data.join(row.info().install_path.as_ref().unwrap());
    let cid = crate::stage_cmd::bundle_cid(&installed).unwrap();
    assert_eq!(cid, record.bundle_cid);
    let source = tempfile::tempdir().unwrap();
    copy_dir_recursive(&installed, source.path()).unwrap();
    assert_eq!(crate::stage_cmd::bundle_cid(source.path()).unwrap(), cid);
    let parsed: elastos_bundle_identity::LabCid = cid.parse().unwrap();
    assert!(
        fs::symlink_metadata(crate::bundle_admission::bundle_slot(&home.data, &parsed)).is_err()
    );
    assert!(
        fs::symlink_metadata(crate::bundle_admission::bundle_signature_path(
            &home.data, &parsed
        ))
        .is_err()
    );
    StoredMember {
        home,
        source,
        cid,
        signer: record.signer_did.clone(),
    }
}

fn sign_outside(dir: &Path, name: &str, cid: &str, key: &ed25519_dalek::SigningKey) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, crate::bundle_admission::tests::signed(cid, key)).unwrap();
    path
}

async fn runtime_on(
    data: &Path,
    extra: &[&ed25519_dalek::SigningKey],
) -> (crate::runtime::Runtime, tempfile::TempDir) {
    let (runtime, hold) = crate::runtime::tests::test_runtime().await;
    let keys: Vec<String> = extra
        .iter()
        .map(|key| hex::encode(key.verifying_key().to_bytes()))
        .collect();
    runtime
        .configure_capsule_admission(data, &keys, false)
        .await
        .unwrap();
    (runtime, hold)
}

fn store_absent(data: &Path) -> bool {
    !data.join("capsules/by-cid").exists()
}

/// The non-Unix arm of `close_staged_bundle` has to refuse an installed signed
/// release before it can admit the bundle as an ordinary store object.
///
/// This test reads the source only. It compiles on the integration base, where
/// that arm is absent, and fails there by assertion.
#[tokio::test]
async fn non_unix_stage_refuses_an_installed_signed_release() {
    let source = include_str!("../bundle_admission.rs");
    let marker = "pub(crate) async fn close_staged_bundle";
    let start = source.find(marker).expect("close_staged_bundle");
    let tail = &source[start + marker.len()..];
    let next = [
        "\nasync fn ",
        "\nfn ",
        "\npub(crate) fn ",
        "\npub(crate) async fn ",
        "\npub fn ",
        "\npub async fn ",
    ]
    .into_iter()
    .filter_map(|needle| tail.find(needle))
    .min()
    .unwrap_or(tail.len());
    let body = &source[start..start + marker.len() + next];
    let arm_at = body.find("#[cfg(not(unix))]");
    assert!(arm_at.is_some(), "close_staged_bundle has no non-unix arm");
    let arm = &body[arm_at.unwrap()..];
    let gate = arm.find("non_unix_installed_release_blocks_stage(");
    let fallback = arm.find("staged_without_release(");
    assert!(
        gate.is_some() && fallback.is_some() && gate.unwrap() < fallback.unwrap(),
        "non-unix staging admits a bundle before it checks the installed release"
    );
}

/// The helper behind that arm refuses a Home that already has a signed release
/// and accepts a Home that has none.
#[tokio::test]
async fn non_unix_installed_release_stage_error_names_the_platform() {
    let member = stored_member().await;
    let refused =
        crate::bundle_admission::non_unix_installed_release_blocks_stage(&member.home.data)
            .expect_err("an installed release was admitted");
    assert_eq!(refused.code(), "bundle_store_io", "{refused}");
    let text = refused.to_string();
    assert!(
        text.contains("Signed capsule staging is unavailable"),
        "{text}"
    );
    let empty = tempfile::tempdir().unwrap();
    crate::bundle_admission::non_unix_installed_release_blocks_stage(empty.path())
        .expect("a Home with no signed release");
}

/// A signed install path of `""` is not a destination. The refusal names that
/// fact. A requirement mismatch would mean the bundle carries another name.
#[tokio::test]
async fn an_empty_signed_destination_names_that_fact() {
    let archive = pack_manifest(&closure_manifest("dep", &[]), &[("payload.bin", b"dep")]);
    let (home, admission, _) = signed_closure_with_paths(
        &[("dep".into(), archive)],
        &[],
        &[],
        Some([71; 32]),
        &[("dep", "")],
        &[],
        ClosureExtras::default(),
    );
    let pins = admission.pins.as_deref().expect("pins");
    let outcome = crate::bundle_admission::verify_release_child(
        pins,
        "dep",
        crate::bundle_admission::BUNDLE_WALK_BUDGET,
        &home.data,
    )
    .await;
    let Err(refused) = outcome else {
        panic!("an empty destination was walked");
    };
    assert_eq!(refused.code(), "bundle_release_bytes", "{refused}");
    assert_ne!(refused.code(), "bundle_requirement_mismatch");
    let text = refused.to_string();
    assert!(
        text.contains("the signed row names no destination"),
        "{text}"
    );
    let source = include_str!("../bundle_admission.rs");
    let marker = "pub(crate) async fn verify_release_child(";
    let start = source.find(marker).expect("verify_release_child");
    let body = &source[start..];
    let end = body.find("\n/// A release folder").expect("next item");
    let body = &body[..end];
    assert!(!body.contains("RequirementMismatch"), "{body}");
    assert_eq!(body.matches("no_signed_destination(").count(), 2);
}

/// An installed release that predates signed capsule records cannot stage.
#[tokio::test]
async fn stored_stage_refuses_a_release_without_signed_records() {
    let archive = pack_manifest(&closure_manifest("root", &[]), &[("payload.bin", b"root")]);
    let (home, _served, _source) = pre_records_home("root", &archive);
    let folder = tempfile::tempdir().unwrap();
    fs::write(
        folder.path().join("capsule.json"),
        serde_json::to_vec(&closure_manifest("plain", &[])).unwrap(),
    )
    .unwrap();
    fs::write(folder.path().join("payload.bin"), b"plain").unwrap();
    let cid = crate::stage_cmd::bundle_cid(folder.path()).unwrap();
    let key = crate::bundle_admission::tests::key(71);
    let signature = sign_outside(&home.data, "plain.sig.json", &cid, &key);
    let (runtime, _hold) = runtime_on(&home.data, &[&key]).await;
    let error =
        crate::stage_cmd::stage_bundle(&runtime, &home.data, folder.path(), &signature).await;
    assert!(error.is_err(), "a release without signed records staged");
    let error = error.unwrap_err();
    assert_eq!(error.code(), "bundle_release_bytes", "{error}");
    let text = error.to_string();
    assert!(text.contains("signed capsule records"), "{text}");
    let parsed: elastos_bundle_identity::LabCid = cid.parse().unwrap();
    assert!(
        fs::symlink_metadata(crate::bundle_admission::bundle_slot(&home.data, &parsed)).is_err()
    );
    assert!(store_absent(&home.data));
}

#[tokio::test]
async fn stored_stage_admits_a_named_member() {
    let member = stored_member().await;
    let signature = sign_outside(
        &member.home.data,
        "member.sig.json",
        &member.cid,
        &fixture_key(&member.home.data),
    );
    let (runtime, _hold) = runtime_on(&member.home.data, &[]).await;
    let parsed: elastos_bundle_identity::LabCid = member.cid.parse().unwrap();
    let slot_signature = crate::bundle_admission::bundle_signature_path(&member.home.data, &parsed);
    assert_eq!(
        fs::symlink_metadata(&slot_signature).unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
    let staged = crate::stage_cmd::stage_bundle(
        &runtime,
        &member.home.data,
        member.source.path(),
        &signature,
    )
    .await;
    assert!(staged.is_ok(), "{}", staged.as_ref().unwrap_err());
    let staged = staged.unwrap();
    assert!(staged.files_written);
    assert_eq!(staged.cid, member.cid);
    assert_eq!(staged.signer_did, member.signer);
    let slot = crate::bundle_admission::bundle_slot(&member.home.data, &parsed);
    assert_eq!(tree_snapshot(&slot), tree_snapshot(member.source.path()));
    assert_eq!(
        fs::read(&slot_signature).unwrap(),
        fs::read(&signature).unwrap()
    );
    assert!(crate::provider_install::pending(&member.home.data)
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn stored_stage_refuses_a_foreign_root_and_other_signer() {
    let member = stored_member().await;
    let other = crate::bundle_admission::tests::key(144);
    let (runtime, _hold) = runtime_on(&member.home.data, &[&other]).await;
    let pending = crate::provider_install::pending(&member.home.data)
        .unwrap()
        .len();
    let foreign = tempfile::tempdir().unwrap();
    fs::write(
        foreign.path().join("capsule.json"),
        serde_json::to_vec(&closure_manifest("foreign", &[])).unwrap(),
    )
    .unwrap();
    fs::write(foreign.path().join("payload.bin"), b"foreign").unwrap();
    let foreign_cid = crate::stage_cmd::bundle_cid(foreign.path()).unwrap();
    let foreign_sig = sign_outside(
        &member.home.data,
        "foreign.sig.json",
        &foreign_cid,
        &fixture_key(&member.home.data),
    );
    let refusal =
        crate::stage_cmd::stage_bundle(&runtime, &member.home.data, foreign.path(), &foreign_sig)
            .await;
    assert!(refusal.is_err(), "foreign root staged");
    let refusal = refusal.unwrap_err();
    assert_eq!(refusal.code(), "bundle_not_release_row", "{refusal}");
    assert!(store_absent(&member.home.data));
    let other_sig = sign_outside(&member.home.data, "other.sig.json", &member.cid, &other);
    let refusal = crate::stage_cmd::stage_bundle(
        &runtime,
        &member.home.data,
        member.source.path(),
        &other_sig,
    )
    .await;
    assert!(refusal.is_err(), "other signer staged");
    let refusal = refusal.unwrap_err();
    assert_eq!(refusal.code(), "bundle_signature_not_accepted", "{refusal}");
    assert!(store_absent(&member.home.data));
    assert_eq!(
        crate::provider_install::pending(&member.home.data)
            .unwrap()
            .len(),
        pending
    );
}

#[tokio::test]
async fn stored_stage_admits_a_passive_explicit_cid() {
    install_and_stage_explicit_cid(true).await;
}

#[tokio::test]
async fn install_and_stage_refuse_the_unpacked_dependency_cid() {
    install_and_stage_explicit_cid(false).await;
}

async fn install_and_stage_explicit_cid(use_record: bool) {
    let dep = pack_manifest(&closure_manifest("dep", &[]), &[("payload.bin", b"dep")]);
    let unpacked_dep = bundle_cid_of(&dep);
    let signed_record = recorded_member_cid("dep", &dep);
    assert_ne!(signed_record, unpacked_dep);
    let pin = if use_record {
        &signed_record
    } else {
        &unpacked_dep
    };
    let edge = pack_manifest(
        &explicit_requirement("edge", "dep", pin),
        &[("payload.bin", b"page")],
    );
    let (home, admission, _) = signed_closure_with_seed(
        &[("dep".into(), dep.clone()), ("edge".into(), edge.clone())],
        &[],
        &[],
        Some([71; 32]),
    );
    install_row(&home, &admission, "dep", &dep, true).await;
    let pins = admission.pins.as_ref().unwrap();
    let signed_dep = pins
        .record(&pins.resolve("dep", false).unwrap())
        .unwrap()
        .bundle_cid
        .clone();
    assert_eq!(signed_dep, signed_record);
    let resolved = pins.resolve("edge", false).unwrap();
    let row = admission.row("edge", resolved.info()).unwrap();
    let record = pins.record(&row).unwrap();
    let dest = home.data.join("capsules/edge");
    if use_record {
        install_row(&home, &admission, "edge", &edge, true).await;
        verify_installed_launch_closure(&home.data, "edge")
            .await
            .unwrap();
    } else {
        let error = extract_release_tarball(&home.data, &home.data, &edge, &dest, &row, None)
            .await
            .expect_err("installed a pin for the unpacked dependency");
        let text = format!("{error:#}");
        assert!(text.contains("bundle_requirement_mismatch"), "{text}");
        assert!(text.contains(pin) && text.contains(&signed_dep), "{text}");
        assert!(!dest.exists());
    }
    let (_archive, extracted) = crate::release_closure::unpack(&edge, &row).unwrap();
    super::write_recorded_receipts(&row, &extracted, Some(pins)).unwrap();
    let source = tempfile::tempdir().unwrap();
    copy_dir_recursive(&extracted, source.path()).unwrap();
    let cid = crate::stage_cmd::bundle_cid(source.path()).unwrap();
    assert_eq!(cid, record.bundle_cid);
    let signature = sign_outside(&home.data, "edge.sig.json", &cid, &fixture_key(&home.data));
    let (runtime, _hold) = runtime_on(&home.data, &[]).await;
    let staged =
        crate::stage_cmd::stage_bundle(&runtime, &home.data, source.path(), &signature).await;
    if use_record {
        assert_eq!(crate::stage_cmd::bundle_cid(&dest).unwrap(), cid);
        assert_eq!(staged.unwrap().cid, cid);
    } else {
        let error = staged.expect_err("staged a pin for the unpacked dependency");
        assert_eq!(error.code(), "bundle_requirement_mismatch", "{error}");
        let text = error.to_string();
        assert!(text.contains(pin) && text.contains(&signed_dep), "{text}");
        assert!(store_absent(&home.data));
    }
    assert!(crate::provider_install::pending(&home.data)
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn stored_stage_admits_a_provider_explicit_cid() {
    let dep = pack_manifest(&closure_manifest("dep", &[]), &[("payload.bin", b"dep")]);
    let unpacked_dep = bundle_cid_of(&dep);
    let signed_record = recorded_member_cid("dep", &dep);
    assert_ne!(signed_record, unpacked_dep);
    let mut manifest = serde_json::json!({
        "schema": "elastos.capsule/v1",
        "name": "edge",
        "version": "0.1.0",
        "role": "provider",
        "type": "native-provider",
        "execution": "native-provider",
        "runtime_abi": "elastos.provider-stdio/v1",
        "entrypoint": "payload.bin",
        "provides": "elastos://example/*",
        "asks": [{"resource": "elastos://example/probe", "actions": ["read"]}],
        "authority": {
            "reason": "Serve the example fixture",
            "capabilities": [{
                "resource": "elastos://example/*",
                "actions": ["read"],
                "operations": ["get"]
            }],
            "audit_events": ["example.read"]
        }
    });
    manifest["requires"] = serde_json::json!([{
        "name": "dep",
        "kind": "capsule",
        "cid": signed_record
    }]);
    let edge = pack_manifest(&manifest, &[("payload.bin", b"provider")]);
    let (home, admission, _) = signed_closure_with_seed(
        &[("dep".into(), dep.clone()), ("edge".into(), edge.clone())],
        &[],
        &[],
        Some([71; 32]),
    );
    install_row(&home, &admission, "dep", &dep, true).await;
    let pins = admission.pins.as_ref().unwrap();
    let signed_dep = pins
        .record(&pins.resolve("dep", false).unwrap())
        .unwrap()
        .bundle_cid
        .clone();
    assert_eq!(signed_dep, signed_record);
    let resolved = pins.resolve("edge", false).unwrap();
    let row = admission.row("edge", resolved.info()).unwrap();
    let record = pins.record(&row).unwrap();
    let (_archive, extracted) = crate::release_closure::unpack(&edge, &row).unwrap();
    super::write_recorded_receipts(&row, &extracted, Some(pins)).unwrap();
    let source = tempfile::tempdir().unwrap();
    copy_dir_recursive(&extracted, source.path()).unwrap();
    let cid = crate::stage_cmd::bundle_cid(source.path()).unwrap();
    assert_eq!(cid, record.bundle_cid);
    let signature = sign_outside(&home.data, "edge.sig.json", &cid, &fixture_key(&home.data));
    let (runtime, _hold) = runtime_on(&home.data, &[]).await;
    let staged =
        crate::stage_cmd::stage_bundle(&runtime, &home.data, source.path(), &signature).await;
    assert!(staged.is_ok(), "{}", staged.as_ref().unwrap_err());
    let pending = crate::provider_install::pending(&home.data).unwrap();
    assert_eq!(pending.len(), 1, "{pending:?}");
    assert_eq!(pending[0].bundle_cid, cid);
    assert_eq!(pending[0].scheme, "example");
}

#[tokio::test]
async fn stored_stage_refuses_a_different_explicit_cid() {
    let decoy = tempfile::tempdir().unwrap();
    fs::write(
        decoy.path().join("capsule.json"),
        serde_json::to_vec(&closure_manifest("dep", &[])).unwrap(),
    )
    .unwrap();
    fs::write(decoy.path().join("payload.bin"), b"decoy-slot").unwrap();
    let decoy_cid = crate::stage_cmd::bundle_cid(decoy.path()).unwrap();
    let mut manifest = serde_json::json!({
        "schema": "elastos.capsule/v1",
        "name": "edge",
        "version": "0.1.0",
        "role": "provider",
        "type": "native-provider",
        "execution": "native-provider",
        "runtime_abi": "elastos.provider-stdio/v1",
        "entrypoint": "payload.bin",
        "provides": "elastos://example/*",
        "asks": [{"resource": "elastos://example/probe", "actions": ["read"]}],
        "authority": {
            "reason": "Serve the example fixture",
            "capabilities": [{
                "resource": "elastos://example/*",
                "actions": ["read"],
                "operations": ["get"]
            }],
            "audit_events": ["example.read"]
        }
    });
    manifest["requires"] = serde_json::json!([{
        "name": "dep",
        "kind": "capsule",
        "cid": decoy_cid
    }]);
    let dep = pack_manifest(&closure_manifest("dep", &[]), &[("payload.bin", b"dep")]);
    let edge = pack_manifest(&manifest, &[("payload.bin", b"provider")]);
    let (home, admission, _) = signed_closure_with_seed(
        &[("dep".into(), dep.clone()), ("edge".into(), edge.clone())],
        &[],
        &[],
        Some([71; 32]),
    );
    install_row(&home, &admission, "dep", &dep, true).await;
    let pins = admission.pins.as_ref().unwrap();
    let resolved = pins.resolve("edge", false).unwrap();
    let row = admission.row("edge", resolved.info()).unwrap();
    let record = pins.record(&row).unwrap();
    let dep_row = pins.resolve("dep", false).unwrap();
    let signed_dep_cid = pins.record(&dep_row).unwrap().bundle_cid.clone();
    let unpacked_dep = bundle_cid_of(&dep);
    assert_ne!(signed_dep_cid, decoy_cid);
    assert_ne!(signed_dep_cid, unpacked_dep);
    let (_archive, extracted) = crate::release_closure::unpack(&edge, &row).unwrap();
    super::write_recorded_receipts(&row, &extracted, Some(pins)).unwrap();
    let source = tempfile::tempdir().unwrap();
    copy_dir_recursive(&extracted, source.path()).unwrap();
    let cid = crate::stage_cmd::bundle_cid(source.path()).unwrap();
    assert_eq!(cid, record.bundle_cid);
    let parsed: elastos_bundle_identity::LabCid = decoy_cid.parse().unwrap();
    let slot = crate::bundle_admission::bundle_slot(&home.data, &parsed);
    copy_dir_recursive(decoy.path(), &slot).unwrap();
    let before = fs::read(slot.join("payload.bin")).unwrap();
    fs::write(
        crate::bundle_admission::bundle_signature_path(&home.data, &parsed),
        crate::bundle_admission::tests::signed(&decoy_cid, &fixture_key(&home.data)),
    )
    .unwrap();
    let signature = sign_outside(&home.data, "edge.sig.json", &cid, &fixture_key(&home.data));
    let (runtime, _hold) = runtime_on(&home.data, &[]).await;
    let error =
        crate::stage_cmd::stage_bundle(&runtime, &home.data, source.path(), &signature).await;
    assert!(error.is_err(), "explicit cid staged");
    let error = error.unwrap_err();
    assert_eq!(error.code(), "bundle_requirement_mismatch", "{error}");
    let text = error.to_string();
    assert!(!text.contains("holds files"), "{text}");
    assert!(text.contains(&decoy_cid), "{text}");
    assert!(text.contains(&signed_dep_cid), "{text}");
    assert!(!text.contains(&unpacked_dep), "{text}");
    assert!(!text.contains("called"), "{text}");
    assert_eq!(fs::read(slot.join("payload.bin")).unwrap(), before);
    assert!(crate::provider_install::pending(&home.data)
        .unwrap()
        .is_empty());
}

/// A passive content root refuses an explicit dependency CID that is not the
/// signed record, before that dependency is opened.
#[tokio::test]
async fn stored_stage_refuses_a_passive_explicit_cid() {
    let decoy = tempfile::tempdir().unwrap();
    fs::write(
        decoy.path().join("capsule.json"),
        serde_json::to_vec(&closure_manifest("dep", &[])).unwrap(),
    )
    .unwrap();
    fs::write(decoy.path().join("payload.bin"), b"decoy-slot").unwrap();
    let decoy_cid = crate::stage_cmd::bundle_cid(decoy.path()).unwrap();
    let dep = pack_manifest(&closure_manifest("dep", &[]), &[("payload.bin", b"dep")]);
    let edge = pack_manifest(
        &explicit_requirement("edge", "dep", &decoy_cid),
        &[("payload.bin", b"page")],
    );
    let (home, admission, _) = signed_closure_with_seed(
        &[("dep".into(), dep.clone()), ("edge".into(), edge.clone())],
        &[],
        &[],
        Some([71; 32]),
    );
    install_row(&home, &admission, "dep", &dep, true).await;
    let pins = admission.pins.as_ref().unwrap();
    let resolved = pins.resolve("edge", false).unwrap();
    let row = admission.row("edge", resolved.info()).unwrap();
    let record = pins.record(&row).unwrap();
    let signed_dep = pins
        .record(&pins.resolve("dep", false).unwrap())
        .unwrap()
        .bundle_cid
        .clone();
    let unpacked_dep = bundle_cid_of(&dep);
    assert_ne!(signed_dep, decoy_cid);
    assert_ne!(signed_dep, unpacked_dep);
    let (_archive, extracted) = crate::release_closure::unpack(&edge, &row).unwrap();
    super::write_recorded_receipts(&row, &extracted, Some(pins)).unwrap();
    let source = tempfile::tempdir().unwrap();
    copy_dir_recursive(&extracted, source.path()).unwrap();
    let cid = crate::stage_cmd::bundle_cid(source.path()).unwrap();
    assert_eq!(cid, record.bundle_cid);
    let parsed: elastos_bundle_identity::LabCid = decoy_cid.parse().unwrap();
    let slot = crate::bundle_admission::bundle_slot(&home.data, &parsed);
    copy_dir_recursive(decoy.path(), &slot).unwrap();
    let before = fs::read(slot.join("payload.bin")).unwrap();
    fs::write(
        crate::bundle_admission::bundle_signature_path(&home.data, &parsed),
        crate::bundle_admission::tests::signed(&decoy_cid, &fixture_key(&home.data)),
    )
    .unwrap();
    let signature = sign_outside(&home.data, "edge.sig.json", &cid, &fixture_key(&home.data));
    let (runtime, _hold) = runtime_on(&home.data, &[]).await;
    let error =
        crate::stage_cmd::stage_bundle(&runtime, &home.data, source.path(), &signature).await;
    assert!(error.is_err(), "passive explicit cid staged");
    let error = error.unwrap_err();
    assert_eq!(error.code(), "bundle_requirement_mismatch", "{error}");
    let text = error.to_string();
    assert!(!text.contains("holds files"), "{text}");
    assert!(text.contains(&decoy_cid), "{text}");
    assert!(text.contains(&signed_dep), "{text}");
    assert!(!text.contains(&unpacked_dep), "{text}");
    assert!(!text.contains("called"), "{text}");
    assert_eq!(fs::read(slot.join("payload.bin")).unwrap(), before);
}

/// Place a signed member's archive and installed tree without running its
/// closure, so a later stage can open that manifest and refuse a bad pin.
pub(crate) fn plant_release_tree(
    home: &crate::installed_release::tests::Fixture,
    admission: &crate::capsule_record::Admission,
    name: &str,
    archive: &[u8],
) {
    let pins = admission.pins.as_ref().unwrap();
    let resolved = pins.resolve(name, false).unwrap();
    let row = admission.row(name, resolved.info()).unwrap();
    let (_hold, extracted) = crate::release_closure::unpack(archive, &row).unwrap();
    super::write_recorded_receipts(&row, &extracted, Some(pins)).unwrap();
    let dest = home.data.join(row.info().install_path.as_ref().unwrap());
    copy_dir_recursive(&extracted, &dest).unwrap();
    super::atomic_write_file(
        &crate::release_closure::archive_path(&home.data, &row).unwrap(),
        archive,
    )
    .unwrap();
}

/// A program a provider starts is held to the file its signed archive names.
/// Nothing beside the program speaks for it, in this Home or in another folder.
#[tokio::test]
async fn a_host_tool_takes_its_fingerprint_from_the_signed_archive() {
    use std::os::unix::fs::PermissionsExt as _;
    let archive = pack_manifest(
        &archive_tool_manifest(),
        &[("ipfs", b"signed program"), ("notes", b"signed notes")],
    );
    let (home, admission, served) = signed_closure_with_paths(
        &[],
        &[],
        &[],
        Some([71; 32]),
        &[],
        &[],
        ClosureExtras {
            archive_tool: Some(&archive),
            ..ClosureExtras::default()
        },
    );
    let components: ComponentsManifest =
        serde_json::from_slice(&fs::read(home.data.join("components.json")).unwrap()).unwrap();
    transport::FILES
        .scope(
            served,
            ensure_component_capsule_metadata(
                &home.data,
                "archive-tool",
                &components.external["archive-tool"],
                &detect_platform(),
                &admission,
                FirstPartyCarrierContext::Setup,
            ),
        )
        .await
        .unwrap();
    let install = |root: &Path, bytes: &[u8]| {
        let path = root.join("bin/archive-tool");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    };
    let check = |path: &Path| {
        super::checked_host_tool(&home.data, "archive-tool", path)
            .with_home_data_dir(&home.data)
            .verify_at_spawn()
    };
    let installed = install(&home.data, b"signed program");
    check(&installed).unwrap();
    // Another file of the same archive is not the program.
    for bytes in [&b"signed notes"[..], b"other program"] {
        assert!(check(&install(&home.data, bytes)).is_err());
    }
    // A folder elsewhere with receipts that agree with its own program.
    let other = tempfile::tempdir().unwrap();
    let folder = other.path().join("capsules/archive-tool");
    copy_dir_recursive(&home.data.join("capsules/archive-tool"), &folder).unwrap();
    let digest = format!("{:x}\n", sha2::Sha256::digest(b"other program"));
    fs::write(folder.join(".elastos-executable-sha256"), digest).unwrap();
    assert!(check(&install(other.path(), b"other program")).is_err());
    check(&install(other.path(), b"signed program")).unwrap();
}

/// An explicit CID below the first dependency level is refused before that
/// archive is opened, even when the CID is the unpacked bundle.
#[tokio::test]
async fn stored_stage_refuses_a_deeper_explicit_cid() {
    let dep = pack_manifest(&closure_manifest("dep", &[]), &[("payload.bin", b"dep")]);
    let unpacked_dep = bundle_cid_of(&dep);
    let mid = pack_manifest(
        &explicit_requirement("mid", "dep", &unpacked_dep),
        &[("payload.bin", b"mid")],
    );
    let root = pack_manifest(
        &closure_manifest("root", &["mid"]),
        &[("payload.bin", b"root")],
    );
    let (home, admission, _) = signed_closure_with_seed(
        &[
            ("dep".into(), dep.clone()),
            ("mid".into(), mid.clone()),
            ("root".into(), root.clone()),
        ],
        &[],
        &[],
        Some([71; 32]),
    );
    install_row(&home, &admission, "dep", &dep, true).await;
    plant_release_tree(&home, &admission, "mid", &mid);
    let pins = admission.pins.as_ref().unwrap();
    let resolved = pins.resolve("root", false).unwrap();
    let row = admission.row("root", resolved.info()).unwrap();
    let record = pins.record(&row).unwrap();
    let signed_dep = pins
        .record(&pins.resolve("dep", false).unwrap())
        .unwrap()
        .bundle_cid
        .clone();
    assert_ne!(signed_dep, unpacked_dep);
    let (_hold, extracted) = crate::release_closure::unpack(&root, &row).unwrap();
    super::write_recorded_receipts(&row, &extracted, Some(pins)).unwrap();
    let source = tempfile::tempdir().unwrap();
    copy_dir_recursive(&extracted, source.path()).unwrap();
    let cid = crate::stage_cmd::bundle_cid(source.path()).unwrap();
    assert_eq!(cid, record.bundle_cid);
    let dep_payload = home.data.join("capsules/dep/payload.bin");
    let before = fs::read(&dep_payload).unwrap();
    let signature = sign_outside(&home.data, "root.sig.json", &cid, &fixture_key(&home.data));
    let (runtime, _hold) = runtime_on(&home.data, &[]).await;
    let error =
        crate::stage_cmd::stage_bundle(&runtime, &home.data, source.path(), &signature).await;
    assert!(error.is_err(), "deeper explicit cid staged");
    let error = error.unwrap_err();
    assert_eq!(error.code(), "bundle_requirement_mismatch", "{error}");
    let text = error.to_string();
    assert!(
        text.contains("explicit CIDs below the first dependency level are not supported yet"),
        "{text}"
    );
    assert!(!text.contains("holds files"), "{text}");
    assert!(!text.contains(&unpacked_dep), "{text}");
    assert_eq!(fs::read(&dep_payload).unwrap(), before);
    assert!(store_absent(&home.data));
    assert!(crate::provider_install::pending(&home.data)
        .unwrap()
        .is_empty());
}

fn stage_provider_manifest(name: &str, scheme: &str) -> serde_json::Value {
    serde_json::json!({
        "schema": "elastos.capsule/v1",
        "name": name,
        "version": "0.1.0",
        "role": "provider",
        "type": "native-provider",
        "execution": "native-provider",
        "runtime_abi": "elastos.provider-stdio/v1",
        "entrypoint": "payload.bin",
        "provides": format!("elastos://{scheme}/*"),
        "asks": [{"resource": format!("elastos://{scheme}/probe"), "actions": ["read"]}],
        "authority": {
            "reason": "Serve the example fixture",
            "capabilities": [{
                "resource": format!("elastos://{scheme}/*"),
                "actions": ["read"],
                "operations": ["get"]
            }],
            "audit_events": ["example.read"]
        }
    })
}

#[tokio::test]
async fn stored_stage_registers_a_named_provider() {
    let manifest = stage_provider_manifest("edge", "example");
    let edge = pack_manifest(&manifest, &[("payload.bin", b"provider")]);
    let (home, admission, _) =
        signed_closure_with_seed(&[("edge".into(), edge.clone())], &[], &[], Some([71; 32]));
    let pins = admission.pins.as_ref().unwrap();
    let resolved = pins.resolve("edge", false).unwrap();
    let row = admission.row("edge", resolved.info()).unwrap();
    let record = pins.record(&row).unwrap();
    let (_archive, extracted) = crate::release_closure::unpack(&edge, &row).unwrap();
    super::write_recorded_receipts(&row, &extracted, Some(pins)).unwrap();
    let source = tempfile::tempdir().unwrap();
    copy_dir_recursive(&extracted, source.path()).unwrap();
    let cid = crate::stage_cmd::bundle_cid(source.path()).unwrap();
    assert_eq!(cid, record.bundle_cid);
    let parsed: elastos_bundle_identity::LabCid = cid.parse().unwrap();
    assert!(
        fs::symlink_metadata(crate::bundle_admission::bundle_slot(&home.data, &parsed)).is_err()
    );
    let signature = sign_outside(&home.data, "edge.sig.json", &cid, &fixture_key(&home.data));
    let (runtime, _hold) = runtime_on(&home.data, &[]).await;
    let staged =
        crate::stage_cmd::stage_bundle(&runtime, &home.data, source.path(), &signature).await;
    assert!(staged.is_ok(), "{}", staged.as_ref().unwrap_err());
    let staged = staged.unwrap();
    assert!(staged.files_written);
    assert_eq!(staged.cid, cid);
    assert_eq!(staged.signer_did, record.signer_did);
    let slot = crate::bundle_admission::bundle_slot(&home.data, &parsed);
    assert_eq!(tree_snapshot(&slot), tree_snapshot(source.path()));
    assert_eq!(
        fs::read(crate::bundle_admission::bundle_signature_path(
            &home.data, &parsed
        ))
        .unwrap(),
        fs::read(&signature).unwrap()
    );
    let pending = crate::provider_install::pending(&home.data).unwrap();
    assert_eq!(pending.len(), 1, "{pending:?}");
    assert_eq!(pending[0].bundle_cid, cid);
    assert_eq!(pending[0].publisher_did, record.signer_did);
    assert_eq!(pending[0].scheme, "example");
}

#[tokio::test]
async fn stored_stage_accepts_another_provider_when_a_grant_has_no_platform_row() {
    use crate::bundle_admission::{admit_bundle_manifest, walk_folder, BUNDLE_WALK_BUDGET};
    use crate::provider_install as install;

    let prior = stage_provider_manifest("stranger", "prior");
    let edge = stage_provider_manifest("edge", "example");
    let archives = [
        (
            "stranger".into(),
            pack_manifest(&prior, &[("payload.bin", b"old")]),
        ),
        (
            "edge".into(),
            pack_manifest(&edge, &[("payload.bin", b"new")]),
        ),
    ];
    let (home, admission, _) = signed_closure_with_seed(&archives, &[], &[], Some([71; 32]));
    let pins = admission.pins.as_ref().unwrap();
    assert!(pins.component("stranger").is_some());
    assert!(pins.resolve("stranger", false).is_err());

    // The stored grant predates the release that dropped this platform.
    let key = fixture_key(&home.data);
    let publisher = crate::crypto::encode_signing_key_did(&key);
    let old = tempfile::tempdir().unwrap();
    fs::write(old.path().join("capsule.json"), prior.to_string()).unwrap();
    fs::write(old.path().join("payload.bin"), b"old").unwrap();
    let old_cid = sign_slot(&home.data, old.path(), &key);
    let walked = walk_folder(old.path(), BUNDLE_WALK_BUDGET).unwrap();
    let admitted = admit_bundle_manifest(&walked.bundle).unwrap();
    install::record_staged_provider(&home.data, &old_cid, &publisher, &admitted.surface).unwrap();
    crate::api::gateway::approve_bundle_for_start_test(&home.data, &old_cid).await;

    let row = install_row(&home, &admission, "edge", &archives[1].1, true).await;
    let source = home.data.join(row.info().install_path.as_ref().unwrap());
    let cid = &pins.record(&row).unwrap().bundle_cid;
    let signature = sign_outside(&home.data, "edge.sig.json", cid, &key);
    let (runtime, _hold) = runtime_on(&home.data, &[]).await;
    let staged = crate::stage_cmd::stage_bundle(&runtime, &home.data, &source, &signature)
        .await
        .unwrap();
    assert!(staged.files_written);
    assert_eq!(staged.signer_did, publisher);
    install::with_store(&home.data, false, |store| {
        assert_eq!(store.grants[&old_cid].request.publisher_did, publisher);
        assert_eq!(store.pending[cid].publisher_did, publisher);
        assert!(store.replacements.is_empty());
        Ok(((), false))
    })
    .unwrap();
}

#[cfg(target_os = "linux")]
fn stage_probe_source() -> &'static str {
    r#"
#if defined(__x86_64__)
#define READ 0
#define WRITE 1
static long call3(long n, long a, long b, long c) {
    long out;
    __asm__ volatile(
        "syscall"
        : "=a"(out)
        : "a"(n), "D"(a), "S"(b), "d"(c)
        : "rcx", "r11", "memory");
    return out;
}
__attribute__((naked,noreturn)) void _start(void) {
    __asm__ volatile(
        "xor %ebp,%ebp\n"
        "andq $-16,%rsp\n"
        "call main\n"
        "mov %eax,%edi\n"
        "mov $231,%eax\n"
        "syscall");
}
#elif defined(__aarch64__)
#define READ 63
#define WRITE 64
static long call3(long n, long a, long b, long c) {
    register long x0 __asm__("x0") = a;
    register long x1 __asm__("x1") = b;
    register long x2 __asm__("x2") = c;
    register long x8 __asm__("x8") = n;
    __asm__ volatile(
        "svc #0"
        : "+r"(x0)
        : "r"(x1), "r"(x2), "r"(x8)
        : "memory", "cc");
    return x0;
}
__asm__(
    ".text\n"
    ".globl _start\n"
    ".type _start,%function\n"
    "_start:\n"
    "bl main\n"
    "mov x8,#94\n"
    "svc #0\n");
#else
#error unsupported probe architecture
#endif
static int contains(const char *text, const char *needle) {
    for (; *text; ++text) {
        const char *a = text;
        const char *b = needle;
        while (*a && *b && *a == *b) { ++a; ++b; }
        if (!*b) return 1;
    }
    return 0;
}
static void reply(const char *text) {
    long len = 0;
    while (text[len]) ++len;
    while (len > 0) {
        long written = call3(WRITE, 1, (long)text, len);
        if (written <= 0) return;
        text += written;
        len -= written;
    }
}
int main(void) {
    char line[8192];
    for (;;) {
        long size = 0;
        while (size < (long)sizeof(line) - 1) {
            long got = call3(READ, 0, (long)(line + size), 1);
            if (got <= 0) return 0;
            if (line[size++] == '\n') break;
        }
        line[size] = 0;
        reply("{\"status\":\"ok\"}\n");
        if (contains(line, "\"op\":\"shutdown\"")) return 0;
    }
}
"#
}

#[cfg(target_os = "macos")]
fn stage_probe_source() -> &'static str {
    r#"
#include <stdio.h>
#include <string.h>
int main(void) {
    char line[8192];
    setvbuf(stdout, NULL, _IONBF, 0);
    while (fgets(line, sizeof(line), stdin)) {
        fputs("{\"status\":\"ok\"}\n", stdout);
        if (strstr(line, "\"op\":\"shutdown\"")) return 0;
    }
    return 0;
}
"#
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn compile_stdio_probe(dir: &Path) -> Vec<u8> {
    let source = dir.join("probe.c");
    let target = dir.join("probe");
    fs::write(&source, stage_probe_source()).unwrap();
    let compiler = if cfg!(target_os = "macos") {
        "/usr/bin/clang"
    } else {
        "cc"
    };
    let mut command = Command::new(compiler);
    command.args(["-O2", "-Wall", "-Wextra", "-Werror"]);
    #[cfg(target_os = "linux")]
    command.args([
        "-static",
        "-nostdlib",
        "-ffreestanding",
        "-fno-builtin",
        "-fno-stack-protector",
        "-fno-pie",
        "-no-pie",
        "-Wl,-e,_start",
    ]);
    let output = command
        .arg(&source)
        .arg("-o")
        .arg(&target)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    fs::read(target).unwrap()
}

pub(crate) fn recorded_member_cid(name: &str, archive: &[u8]) -> String {
    let (_home, admission, _) = signed_closure_with_seed(
        &[(name.to_owned(), archive.to_vec())],
        &[],
        &[],
        Some([71; 32]),
    );
    let pins = admission.pins.as_ref().unwrap();
    pins.record(&pins.resolve(name, false).unwrap())
        .unwrap()
        .bundle_cid
        .clone()
}
pub(crate) fn sign_slot(data: &Path, dir: &Path, key: &ed25519_dalek::SigningKey) -> String {
    let cid = crate::stage_cmd::bundle_cid(dir).unwrap();
    let parsed: elastos_bundle_identity::LabCid = cid.parse().unwrap();
    copy_dir_recursive(dir, &crate::bundle_admission::bundle_slot(data, &parsed)).unwrap();
    fs::write(
        crate::bundle_admission::bundle_signature_path(data, &parsed),
        crate::bundle_admission::tests::signed(&cid, key),
    )
    .unwrap();
    cid
}
async fn start_text(data: &Path, cid: &str, extra: &[&ed25519_dalek::SigningKey]) -> String {
    if let Some(key) = extra.first() {
        let path = data.join("config.toml");
        let encoded = hex::encode(key.verifying_key().to_bytes());
        let text = fs::read_to_string(&path).unwrap_or_else(|_| "trusted_keys = []\n".into());
        let text = text.replace(
            "trusted_keys = [",
            &format!("trusted_keys = [\"{encoded}\", "),
        );
        fs::write(&path, text).unwrap();
    }
    let (runtime, _hold) = runtime_on(data, extra).await;
    let registry = std::sync::Arc::new(elastos_runtime::provider::ProviderRegistry::new());
    match crate::provider_install::start_approved_provider_bundle(&runtime, &registry, data, cid)
        .await
    {
        Ok(_) => "started".into(),
        Err(error) => format!("{error:#}"),
    }
}
#[cfg(any(target_os = "macos", target_os = "linux"))]
struct RestoreGeneration(Option<std::ffi::OsString>);
#[cfg(any(target_os = "macos", target_os = "linux"))]
impl Drop for RestoreGeneration {
    fn drop(&mut self) {
        match self.0.take() {
            Some(value) => std::env::set_var("ELASTOS_UPDATE_GENERATION", value),
            None => std::env::remove_var("ELASTOS_UPDATE_GENERATION"),
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn claim_installed_restart(data: &Path, binary: &Path) -> String {
    use crate::install_transaction::{InstallTransaction, ReleaseFile, RestartPlan};
    let read = |path: &Path| fs::read(path).unwrap();
    let head = elastos_common::localhost::installation_release_head_path(data);
    let manifest = elastos_common::localhost::installation_release_manifest_path(data);
    let files = [
        (ReleaseFile::RuntimeBinary, read(binary)),
        (ReleaseFile::Components, read(&data.join("components.json"))),
        (ReleaseFile::Sources, read(&data.join("sources.json"))),
        (ReleaseFile::ReleaseHead, read(&head)),
        (ReleaseFile::ReleaseManifest, read(&manifest)),
    ];
    let borrowed: Vec<_> = files
        .iter()
        .map(|(id, bytes)| (*id, bytes.as_slice()))
        .collect();
    let writer = InstallTransaction::acquire(data, binary).unwrap();
    writer.prepare(&borrowed).unwrap();
    writer
        .prepare_restart(RestartPlan {
            request_id: "c".repeat(32),
            controller_sha256: "a".repeat(64),
            launch_plan_sha256: "b".repeat(64),
            support_sha256: "d".repeat(64),
            support_paths: Default::default(),
            previous_version: "0.7.0".into(),
            candidate_version: "0.7.0".into(),
            previous_binary_sha256: hex::encode(sha2::Sha256::digest(&files[0].1)),
        })
        .unwrap();
    writer.commit_checked(|| Ok(())).unwrap();
    writer.claim_start(false).unwrap().generation
}

/// A signed release provider whose dependency is name-only stages, and the
/// pending Inbox card starts. Start resolves that dependency from the release
/// records, the same way staging does.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
async fn stored_stage_starts_a_named_provider_from_the_card() {
    let _permit = crate::test_support::enter_heavy_test().await;
    let probe_dir = tempfile::tempdir().unwrap();
    let binary = compile_stdio_probe(probe_dir.path());
    let dep = pack_manifest(&closure_manifest("dep", &[]), &[("payload.bin", b"dep")]);
    let mut manifest = serde_json::json!({
        "schema": "elastos.capsule/v1",
        "name": "edge",
        "version": "0.1.0",
        "role": "provider",
        "type": "native-provider",
        "execution": "native-provider",
        "runtime_abi": "elastos.provider-stdio/v1",
        "entrypoint": "payload.bin",
        "provides": "elastos://namedrelease/*",
        "asks": [{"resource": "elastos://namedrelease/probe", "actions": ["read"]}],
        "authority": {
            "reason": "Serve the named release fixture",
            "capabilities": [{
                "resource": "elastos://namedrelease/*",
                "actions": ["read"],
                "operations": ["get"]
            }],
            "audit_events": ["namedrelease.read"]
        }
    });
    manifest["authority"]["rights"] = serde_json::json!([{
        "id": "bound-executable",
        "rules": [r#"(allow process-exec (literal (param "PROVIDER_EXECUTABLE")))"#]
    }]);
    manifest["requires"] = serde_json::json!([{
        "name": "dep",
        "kind": "capsule"
    }]);
    let edge = pack_manifest(&manifest, &[("payload.bin", binary.as_slice())]);
    let (home, admission, _) = signed_closure_with_seed(
        &[("dep".into(), dep.clone()), ("edge".into(), edge.clone())],
        &[],
        &[],
        Some([71; 32]),
    );
    install_row(&home, &admission, "dep", &dep, true).await;
    let pins = admission.pins.as_ref().unwrap();
    let resolved = pins.resolve("edge", false).unwrap();
    let row = admission.row("edge", resolved.info()).unwrap();
    let record = pins.record(&row).unwrap();
    let (_archive, extracted) = crate::release_closure::unpack(&edge, &row).unwrap();
    super::write_recorded_receipts(&row, &extracted, Some(pins)).unwrap();
    let source = tempfile::tempdir().unwrap();
    copy_dir_recursive(&extracted, source.path()).unwrap();
    let cid = crate::stage_cmd::bundle_cid(source.path()).unwrap();
    assert_eq!(cid, record.bundle_cid);
    let signature = sign_outside(&home.data, "edge.sig.json", &cid, &fixture_key(&home.data));
    let (runtime, _hold) = runtime_on(&home.data, &[]).await;
    let staged =
        crate::stage_cmd::stage_bundle(&runtime, &home.data, source.path(), &signature).await;
    assert!(staged.is_ok(), "{}", staged.as_ref().unwrap_err());
    let pending = crate::provider_install::pending(&home.data).unwrap();
    assert_eq!(pending.len(), 1, "{pending:?}");
    assert_eq!(pending[0].bundle_cid, cid);
    assert_eq!(pending[0].scheme, "namedrelease");
    crate::api::gateway::approve_bundle_for_start_test(&home.data, &cid).await;
    let _host = crate::host_lock::acquire_host_process_lock(&home.data, "serve", "127.0.0.1:9")
        .expect("host lock");
    let source = installed_release_source(&home.data).unwrap().unwrap();
    let generation = claim_installed_restart(&home.data, Path::new(&source.install_path));
    let _generation_lock = UPDATE_GENERATION_LOCK.lock().await;
    let _restore = RestoreGeneration(std::env::var_os("ELASTOS_UPDATE_GENERATION"));
    std::env::set_var("ELASTOS_UPDATE_GENERATION", &generation);
    assert!(installed_release_pins(&home.data).is_err());
    assert!(installed_launch_release_pins(&home.data).unwrap().is_some());
    crate::provider_install::with_store(&home.data, false, |store| {
        store.replacements.insert(cid.clone(), "predecessor".into());
        Ok(((), true))
    })
    .unwrap();
    let registry = std::sync::Arc::new(elastos_runtime::provider::ProviderRegistry::new());
    crate::test_support::on_provider_runtime(
        crate::provider_install::start_all_approved_providers(&runtime, &registry, &home.data),
    )
    .await;
    let kept = crate::provider_install::with_store(&home.data, false, |store| {
        Ok((store.grants.contains_key(&cid), false))
    })
    .unwrap();
    let running = registry.has_provider("namedrelease").await;
    if running {
        crate::test_support::on_provider_runtime(
            crate::provider_install::stop_approved_provider_bundle(&runtime, &registry, &cid),
        )
        .await
        .expect("stop the named release provider");
    }
    assert!(kept && running, "grant {kept}, provider {running}");
}

#[tokio::test]
async fn stored_start_binds_the_release_record() {
    let archive = pack_manifest(
        &closure_manifest("edge", &[]),
        &[("payload.bin", b"member")],
    );
    let (home, admission, _) = signed_closure_with_seed(
        &[("edge".into(), archive.clone())],
        &[],
        &[],
        Some([71; 32]),
    );
    let pins = admission.pins.as_ref().unwrap();
    let row = admission
        .row("edge", pins.resolve("edge", false).unwrap().info())
        .unwrap();
    let (_hold, extracted) = crate::release_closure::unpack(&archive, &row).unwrap();
    super::write_recorded_receipts(&row, &extracted, Some(pins)).unwrap();
    let changed_dir = tempfile::tempdir().unwrap();
    copy_dir_recursive(&extracted, changed_dir.path()).unwrap();
    fs::write(changed_dir.path().join("payload.bin"), b"changed-record").unwrap();
    let fixture = fixture_key(&home.data);
    let changed = sign_slot(&home.data, changed_dir.path(), &fixture);
    let other = crate::bundle_admission::tests::key(144);
    let matching = sign_slot(&home.data, &extracted, &other);
    let changed_error = start_text(&home.data, &changed, &[]).await;
    let signer_error = start_text(&home.data, &matching, &[&other]).await;
    sign_slot(&home.data, &extracted, &fixture);
    let kind_error = start_text(&home.data, &matching, &[]).await;
    assert!(
        changed_error.contains("bundle_not_release_row")
            && signer_error.contains("bundle_signature_not_accepted")
            && kind_error.contains("provider_bundle_kind_mismatch"),
        "{changed_error}\n{signer_error}\n{kind_error}"
    );
}

fn open_signature_writer(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
}

fn stop_requested(stop: &std::sync::mpsc::Receiver<()>) -> bool {
    matches!(
        stop.try_recv(),
        Ok(()) | Err(std::sync::mpsc::TryRecvError::Disconnected)
    )
}

fn write_signature_to_waiting_reader(
    path: &Path,
    bytes: &[u8],
    stop: &std::sync::mpsc::Receiver<()>,
) -> bool {
    loop {
        if stop_requested(stop) {
            return false;
        }
        match open_signature_writer(path) {
            Ok(mut file) => {
                file.write_all(bytes).unwrap();
                return true;
            }
            Err(error) if error.raw_os_error() == Some(libc::ENXIO) => {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            Err(error) => panic!("open signature fifo: {error}"),
        }
    }
}

/// Wait until a non-blocking write open returns ENXIO (no reader). Opening
/// while a reader is still attached must drop that handle without writing so
/// the first payload stays on one read.
fn wait_until_fifo_has_no_reader(path: &Path, stop: &std::sync::mpsc::Receiver<()>) -> bool {
    loop {
        if stop_requested(stop) {
            return false;
        }
        match open_signature_writer(path) {
            Ok(_file) => {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            Err(error) if error.raw_os_error() == Some(libc::ENXIO) => {
                return true;
            }
            Err(error) => panic!("open signature fifo: {error}"),
        }
    }
}

/// The first payload is what the first read accepts. The second is what a
/// later read of the same path would accept. Wait for the first reader to
/// close (ENXIO) before the next open so the two payloads stay on two reads.
fn deliver_changed_signature(
    path: &Path,
    first: &[u8],
    second: &[u8],
    stop: &std::sync::mpsc::Receiver<()>,
) {
    if !write_signature_to_waiting_reader(path, first, stop) {
        return;
    }
    if !wait_until_fifo_has_no_reader(path, stop) {
        return;
    }
    let _wrote = write_signature_to_waiting_reader(path, second, stop);
}

#[tokio::test]
async fn stored_start_reads_one_signature_when_the_file_changes() {
    let archive = pack_manifest(
        &closure_manifest("edge", &[]),
        &[("payload.bin", b"member")],
    );
    let (home, admission, _) = signed_closure_with_seed(
        &[("edge".into(), archive.clone())],
        &[],
        &[],
        Some([71; 32]),
    );
    let pins = admission.pins.as_ref().unwrap();
    let row = admission
        .row("edge", pins.resolve("edge", false).unwrap().info())
        .unwrap();
    let (_hold, extracted) = crate::release_closure::unpack(&archive, &row).unwrap();
    super::write_recorded_receipts(&row, &extracted, Some(pins)).unwrap();
    let fixture = fixture_key(&home.data);
    let cid = sign_slot(&home.data, &extracted, &fixture);
    let parsed: elastos_bundle_identity::LabCid = cid.parse().unwrap();
    let path = crate::bundle_admission::bundle_signature_path(&home.data, &parsed);
    let other = crate::bundle_admission::tests::key(144);
    let first = crate::bundle_admission::tests::signed(&cid, &other);
    let second = crate::bundle_admission::tests::signed(&cid, &fixture);
    fs::remove_file(&path).unwrap();
    let name = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
    // SAFETY: `name` is a NUL-terminated path in this test's temp directory.
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
    let (stop_tx, stop_rx) = std::sync::mpsc::channel();
    let fifo = path.clone();
    let writer = std::thread::spawn(move || {
        deliver_changed_signature(&fifo, &first, &second, &stop_rx);
    });
    let error = start_text(&home.data, &cid, &[&other]).await;
    let _ = stop_tx.send(());
    writer.join().unwrap();
    assert!(error.contains("bundle_signature_not_accepted"), "{error}");
}
