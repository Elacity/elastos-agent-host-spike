use super::*;
use crate::provider::{macos_profile, rights, rights_table::RuntimeProviderId};
use sha2::{Digest, Sha256};
use std::os::unix::fs::{symlink, PermissionsExt};

fn authority() -> ProviderAuthority {
    let manifest: elastos_common::CapsuleManifest = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../capsules/model-provider/capsule.json"
    )))
    .unwrap();
    manifest.authority.unwrap()
}

fn fixture() -> (tempfile::TempDir, EngineInputs) {
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let lib_dir = root.join("checked-libs");
    fs::create_dir(&lib_dir).unwrap();
    let copy = lib_dir.join("engine");
    fs::write(&copy, b"checked engine fixture").unwrap();
    fs::write(lib_dir.join("libengine.so"), b"checked library fixture").unwrap();
    let weight = root.join("offer-a.gguf");
    fs::write(&weight, b"weight A").unwrap();
    let bind_dir = root.join("bind-a");
    (
        temp,
        EngineInputs {
            copy,
            lib_dir,
            weight,
            bind_dir,
        },
    )
}

fn provider_profile(authority: &ProviderAuthority) -> String {
    let admitted = rights::check_rights_against_runtime_templates(
        RuntimeProviderId::Model,
        authority,
        crate::provider::rights_table::RIGHTS,
    )
    .unwrap();
    macos_profile::render_macos_profile(RuntimeProviderId::Model, &admitted)
}

#[test]
fn try_first_extra_engine_rule_refuses_engine_and_keeps_provider_hash() {
    let (_temp, inputs) = fixture();
    let mut authority = authority();
    let golden = include_str!("model-provider-slice1.sb");
    let before = Sha256::digest(provider_profile(&authority).as_bytes());
    assert_eq!(before, Sha256::digest(golden.as_bytes()));
    render_macos(&authority, &inputs, &inputs.weight).unwrap();
    authority.engine_rights[0]
        .rules
        .push("(allow network*)".into());
    for result in [
        render_macos(&authority, &inputs, &inputs.weight).map(|_| ()),
        build_landlock(&authority, &inputs, &inputs.weight).map(|_| ()),
    ] {
        let error = result.unwrap_err();
        assert!(
            error.contains("engine") && error.contains("rule text"),
            "{error}"
        );
    }
    assert_eq!(
        before,
        Sha256::digest(provider_profile(&authority).as_bytes())
    );
    eprintln!("try-first: engine rule refused; provider SHA-256 {before:x} unchanged");
}

#[test]
fn one_authority_owns_distinct_provider_and_engine_plans() {
    let (_temp, inputs) = fixture();
    let authority = authority();
    let provider = provider_profile(&authority);
    let engine = render_macos(&authority, &inputs, &inputs.weight).unwrap();
    let linux = build_landlock(&authority, &inputs, &inputs.weight).unwrap();
    assert_ne!(provider, engine);
    assert_eq!(provider, include_str!("model-provider-slice1.sb"));
    for name in [
        "STORAGE_ROOT",
        "ENGINE_BUNDLE",
        "\"ENGINE\"",
        "BROKER_SOCKET_63",
        "ENGINE_SOCKET_63",
    ] {
        assert!(provider.contains(name), "provider lost {name}");
        assert!(!engine.contains(name), "engine gained {name}");
    }
    assert_eq!(provider.matches("BROKER_SOCKET_").count(), 64);
    assert_eq!(provider.matches("ENGINE_SOCKET_").count(), 64 * 3);
    let expected = [
        ("ENGINE_COPY", &inputs.copy, 1),
        ("ENGINE_LIB_DIR", &inputs.lib_dir, 12),
        ("ENGINE_WEIGHT", &inputs.weight, 4),
        ("ENGINE_BIND", &inputs.bind_dir, 518),
    ];
    assert_eq!(linux.len(), expected.len());
    for (rule, (name, path, access)) in linux.iter().zip(expected) {
        assert_eq!((rule.name, &rule.path, rule.access), (name, path, access));
        assert!(engine.contains(path.to_str().unwrap()));
        assert!(!provider.contains(path.to_str().unwrap()));
    }
    for rule in [
        "(deny default)",
        "(deny network*)",
        "(allow sysctl-read)",
        "(allow process-fork)",
        "(subpath \"/usr/lib\")",
        "(subpath \"/System/Library\")",
        "(literal \"/dev/urandom\")",
        "file-write-data (literal \"/dev/null\")",
        "file-read-metadata",
    ] {
        assert!(engine.contains(rule), "missing baseline: {rule}");
    }
    assert!(!engine.contains("signal"));
}

#[test]
fn deleted_engine_row_removes_all_engine_grants_and_keeps_provider() {
    let (_temp, inputs) = fixture();
    let mut authority = authority();
    authority.engine_rights.clear();
    for result in [
        render_macos(&authority, &inputs, &inputs.weight).map(|_| ()),
        build_landlock(&authority, &inputs, &inputs.weight).map(|_| ()),
    ] {
        assert_eq!(
            result.unwrap_err(),
            "engine start refused: signed engine right is missing"
        );
    }
    assert!(
        !inputs.bind_dir.exists(),
        "admission must precede filesystem effects"
    );
    assert_eq!(
        provider_profile(&authority),
        include_str!("model-provider-slice1.sb")
    );
}

#[test]
fn offer_b_weight_is_refused_in_offer_a_plan() {
    let (temp, mut inputs) = fixture();
    let expected = inputs.weight.clone();
    inputs.weight = fs::canonicalize(temp.path()).unwrap().join("offer-b.gguf");
    fs::write(&inputs.weight, b"weight B").unwrap();
    let authority = authority();
    for result in [
        render_macos(&authority, &inputs, &expected).map(|_| ()),
        build_landlock(&authority, &inputs, &expected).map(|_| ()),
    ] {
        assert!(result
            .unwrap_err()
            .contains("ENGINE_WEIGHT differs from the selected offer"));
    }
    inputs.weight = expected;
    render_macos(&authority, &inputs, &inputs.weight).unwrap();
}

#[test]
fn bind_directory_is_created_0700_and_0755_is_refused() {
    let (_temp, inputs) = fixture();
    let authority = authority();
    build_landlock(&authority, &inputs, &inputs.weight).unwrap();
    assert_eq!(
        fs::metadata(&inputs.bind_dir).unwrap().mode() & 0o7777,
        0o700
    );
    fs::set_permissions(&inputs.bind_dir, fs::Permissions::from_mode(0o755)).unwrap();
    for result in [
        render_macos(&authority, &inputs, &inputs.weight).map(|_| ()),
        build_landlock(&authority, &inputs, &inputs.weight).map(|_| ()),
    ] {
        assert!(result
            .unwrap_err()
            .contains("ENGINE_BIND requires owner mode 0700"));
    }
}

#[test]
fn symlinked_library_copy_and_bind_directory_are_refused() {
    let (temp, inputs) = fixture();
    let authority = authority();
    let library = inputs.lib_dir.join("libengine.so");
    fs::remove_file(&library).unwrap();
    symlink(&inputs.weight, &library).unwrap();
    for result in [
        render_macos(&authority, &inputs, &inputs.weight).map(|_| ()),
        build_landlock(&authority, &inputs, &inputs.weight).map(|_| ()),
    ] {
        assert!(result.unwrap_err().contains("ENGINE_LIB_DIR copy"));
    }
    fs::remove_file(&library).unwrap();
    fs::write(&library, b"checked library").unwrap();
    let outside = fs::canonicalize(temp.path()).unwrap().join("outside");
    fs::create_dir(&outside).unwrap();
    symlink(&outside, &inputs.bind_dir).unwrap();
    assert!(build_landlock(&authority, &inputs, &inputs.weight)
        .unwrap_err()
        .contains("ENGINE_BIND"));
}

#[test]
fn symlinked_engine_copy_and_weight_are_refused() {
    let (_temp, inputs) = fixture();
    let authority = authority();
    fs::remove_file(&inputs.copy).unwrap();
    symlink(&inputs.weight, &inputs.copy).unwrap();
    assert!(render_macos(&authority, &inputs, &inputs.weight)
        .unwrap_err()
        .contains("ENGINE_COPY"));
    fs::remove_file(&inputs.copy).unwrap();
    fs::write(&inputs.copy, b"checked engine").unwrap();
    fs::remove_file(&inputs.weight).unwrap();
    symlink(&inputs.copy, &inputs.weight).unwrap();
    assert!(build_landlock(&authority, &inputs, &inputs.weight)
        .unwrap_err()
        .contains("ENGINE_WEIGHT"));
}
