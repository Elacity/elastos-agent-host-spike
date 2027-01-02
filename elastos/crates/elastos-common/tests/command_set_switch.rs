//! The switch of the command set, in a process of its own: it stays on once it
//! is on, so no other test may share this process.

use std::path::Path;

use elastos_common::{
    command_set, earlier_wit_interface_sha256, localhost, pinned_wit_package, wit_interface_sha256,
    CapsuleManifest, PINNED_WIT_PACKAGES,
};
use sha2::{Digest, Sha256};

fn app(digest: &str) -> CapsuleManifest {
    // The command set takes a right and a person as texts, as the earlier core.
    let core = earlier_wit_interface_sha256("elastos:core@0.1").unwrap();
    serde_json::from_value(serde_json::json!({
        "schema": "elastos.capsule/v1", "version": "0.1.0", "name": "talk",
        "role": "app", "type": "wasm", "runtime_abi": "elastos.component/v1",
        "execution": "component", "entrypoint": "talk.component.wasm",
        "capabilities": ["elastos://voicecall:*", "elastos://voicecall:self"],
        "wit_interfaces": { "elastos:core@0.1": core, command_set::PIN: digest }
    }))
    .unwrap()
}

#[test]
fn an_app_that_names_the_package_is_refused_until_the_switch_is_on() {
    let file = include_bytes!("../../../wit/packages/commands-0.1/package.wit");
    let digest = hex::encode(Sha256::digest(file));
    let call = "elastos://voicecall:did:key:z6MkAnn";

    assert!(!command_set::is_on(), "off is the default");
    assert!(pinned_wit_package(command_set::PIN).is_none());
    assert!(wit_interface_sha256(command_set::PIN).is_none());
    assert_eq!(
        app(&digest).validate().unwrap_err(),
        "wit_interfaces names unknown interface \"elastos:commands@0.1\""
    );
    assert!(!localhost::has_own_interface(call));

    command_set::turn_on();
    assert_eq!(wit_interface_sha256(command_set::PIN).unwrap(), digest);
    app(&digest).validate().unwrap();
    let mut handles = app(&digest);
    let core = wit_interface_sha256("elastos:core@0.1").unwrap();
    handles
        .wit_interfaces
        .insert("elastos:core@0.1".into(), core);
    assert!(handles.validate().unwrap_err().contains("does not fit"));
    let other = "0".repeat(64);
    assert!(app(&other)
        .validate()
        .unwrap_err()
        .contains("does not match"));
    assert!(localhost::has_own_interface(call));
    // Nothing hands the package out by itself: a new app's project has the
    // frozen ones only.
    assert!(!PINNED_WIT_PACKAGES
        .iter()
        .any(|package| package.pin_id == command_set::PIN));

    // The example app names the published files and brings them along.
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../examples/people-commands");
    let manifest = std::fs::read(example.join("capsule.json")).unwrap();
    let manifest: CapsuleManifest = serde_json::from_slice(&manifest).unwrap();
    manifest.validate().unwrap();
    assert!(manifest.wit_interfaces.contains_key(command_set::PIN));
    for id in manifest.wit_interfaces.keys() {
        let package = pinned_wit_package(id).unwrap();
        let copy = std::fs::read(example.join(package.project_path())).unwrap();
        let published = package.earlier.map_or(package.wit_bytes, |it| it.wit_bytes);
        assert!(copy == published, "{id}");
    }
}
