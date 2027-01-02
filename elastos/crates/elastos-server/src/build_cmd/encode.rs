use wit_component::DecodedWasm;

/// What every app exports. Home calls it to run the app.
const LIFECYCLE: &str = "elastos:core/lifecycle@0.1.0";

/// Encodes a core module into a component and applies the contract-specific
/// validation.
pub(crate) fn componentize_core(core: &[u8], contract: Option<&str>) -> anyhow::Result<Vec<u8>> {
    let component = wit_component::ComponentEncoder::default()
        .module(core)?
        .validate(true)
        .encode()?;
    validate_for_contract(contract, &component)?;
    Ok(component)
}

/// `pins` are the packages the app names, joined by `+`. `None` is Bus v1: its
/// components say nothing about it, so only the Runtime's admission checks them.
fn validate_for_contract(pins: Option<&str>, component: &[u8]) -> anyhow::Result<()> {
    match pins {
        None => Ok(()),
        Some(pins) if pins.split('+').any(|pin| pin == "elastos:core@0.1") => {
            validate_packages(component, pins)
        }
        Some(other) => anyhow::bail!("unsupported component bus contract {other:?}"),
    }
}

/// The interfaces each manifest pin allows. Mirrors
/// `elastos_common::PINNED_WIT_PACKAGES`, which the standalone builder does
/// not link; `encoder_pins_match_the_registry` in `build_cmd.rs` keeps the
/// two equal. Runtime admission stays the authority.
pub(crate) const PINNED_INTERFACES: &[(&str, &[&str])] = &[
    (
        "elastos:core@0.1",
        &[
            "elastos:core/types@0.1.0",
            "elastos:core/runtime@0.1.0",
            "elastos:core/identity@0.1.0",
            "elastos:core/handles@0.1.0",
            // Only in the earlier form of core. Home tells the forms apart by
            // the digest, and refuses an app that mixes them.
            "elastos:core/capabilities@0.1.0",
            "elastos:core/providers@0.1.0",
            "elastos:core/clock@0.1.0",
            "elastos:core/random@0.1.0",
        ],
    ),
    ("elastos:ui@0.2", &["elastos:ui/ui@0.2.0"]),
    (
        "elastos:ui@0.3",
        &[
            "elastos:ui/types@0.3.0",
            "elastos:ui/elements@0.3.0",
            "elastos:ui/screen@0.3.0",
            "elastos:ui/texts@0.3.0",
            "elastos:ui/pictures@0.3.0",
            "elastos:ui/files@0.3.0",
            "elastos:ui/tasks@0.3.0",
            "elastos:ui/home@0.3.0",
            "elastos:ui/desk@0.3.0",
            "elastos:ui/media@0.3.0",
        ],
    ),
    ("elastos:modules@0.1", &["elastos:modules/modules@0.1.0"]),
    (
        "elastos:messaging@0.1",
        &[
            "elastos:messaging/types@0.1.0",
            "elastos:messaging/inbox@0.1.0",
            "elastos:messaging/people@0.1.0",
        ],
    ),
    ("elastos:webspace@0.1", &["elastos:webspace/files@0.1.0"]),
    ("elastos:carrier@0.1", &["elastos:carrier/call@0.1.0"]),
    ("elastos:access@0.1", &["elastos:access/proof@0.1.0"]),
    ("elastos:home-view@0.1", &["elastos:home-view/desk@0.1.0"]),
];

/// The command set for people, a first version. The build takes the name only
/// while it is on: see `elastos_common::command_set`.
pub(crate) const COMMAND_SET: (&str, &[&str]) = (
    "elastos:commands@0.1",
    &[
        "elastos:commands/types@0.1.0",
        "elastos:commands/messaging@0.1.0",
        "elastos:commands/email@0.1.0",
        "elastos:commands/voicecall@0.1.0",
        "elastos:commands/videocall@0.1.0",
        "elastos:commands/streaming@0.1.0",
        "elastos:commands/events@0.1.0",
        "elastos:commands/media@0.1.0",
    ],
);

/// A component may import what the packages allow and nothing else, and must
/// export the lifecycle.
fn validate_packages(bytes: &[u8], pins: &str) -> anyhow::Result<()> {
    let mut allowed = Vec::new();
    for pin in pins.split('+') {
        let mut known = PINNED_INTERFACES.iter().chain([&COMMAND_SET]);
        let Some((_, names)) = known.find(|(id, _)| *id == pin) else {
            anyhow::bail!("unsupported component bus contract {pins:?}");
        };
        allowed.extend(*names);
    }
    let decoded = wit_component::decode(bytes)
        .map_err(|err| anyhow::anyhow!("the built component does not decode: {err}"))?;
    let DecodedWasm::Component(resolve, id) = decoded else {
        anyhow::bail!("expected a component");
    };
    let world = &resolve.worlds[id];
    for key in world.imports.keys() {
        let name = resolve.name_world_key(key);
        if !allowed.contains(&name.as_str()) {
            anyhow::bail!("component import {name} is not pinned");
        }
    }
    let mut exports = world.exports.keys().map(|key| resolve.name_world_key(key));
    if !exports.any(|name| name == LIFECYCLE) {
        anyhow::bail!("component must export {LIFECYCLE}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    /// The tests read the committed conformance fixtures directly: they are
    /// the real builder outputs the runtime admits, so the validator is
    /// exercised against genuine component bytes rather than synthetic ones.
    fn fixture_bytes(fixture: &str, artifact: &str) -> Vec<u8> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/components")
            .join(fixture)
            .join(artifact);
        fs::read(path).expect("committed fixture artifact must be readable")
    }

    fn bus_v1_fixture() -> Vec<u8> {
        fixture_bytes("bus-v1", "bus-v1-conformance.component.wasm")
    }

    fn bus_v2_fixture() -> Vec<u8> {
        fixture_bytes("bus-v2", "bus-v2-conformance.component.wasm")
    }

    /// A minimal valid core wasm module (bare header). The component encoder
    /// wraps it into a component whose decoded world imports and exports
    /// nothing, which is the smallest input that reaches the validator's
    /// export check through the real encode-and-validate pipeline.
    const TRIVIAL_CORE_MODULE: &[u8] = b"\0asm\x01\0\0\0";

    const BOTH: &str = "elastos:core@0.1+elastos:ui@0.2";

    #[test]
    fn the_committed_test_app_uses_what_it_names_and_no_less() {
        validate_packages(&bus_v2_fixture(), BOTH).expect("the committed app must validate");
        let error = validate_packages(&bus_v2_fixture(), "elastos:core@0.1").unwrap_err();
        let expected = "component import elastos:ui/ui@0.2.0 is not pinned";
        assert_eq!(error.to_string(), expected);
    }

    // This test runs in both the server and the standalone componentizer.
    // Admission checks instance names. The committed fixture exercises run.
    fn component_with_export(name: &str, lifecycle_export: &str) -> Vec<u8> {
        use wasm_encoder::{ComponentBuilder, ComponentExportKind, ComponentTypeRef, InstanceType};

        let mut component = ComponentBuilder::default();
        let ty = component.type_instance(None, &InstanceType::new());
        let instance = component.import(name, ComponentTypeRef::Instance(ty));
        component.export(
            lifecycle_export,
            ComponentExportKind::Instance,
            instance,
            None,
        );
        component.finish()
    }

    #[test]
    fn modular_encoder_requires_the_ui_pin() {
        let ui = component_with_export("elastos:ui/ui@0.2.0", "elastos:core/lifecycle@0.1.0");
        let err = validate_for_contract(Some("elastos:core@0.1"), &ui).unwrap_err();
        let expected = "component import elastos:ui/ui@0.2.0 is not pinned";
        assert_eq!(err.to_string(), expected);
        validate_for_contract(Some("elastos:core@0.1+elastos:ui@0.2"), &ui).unwrap();
    }

    #[test]
    fn modular_encoder_allows_only_what_the_pins_name() {
        let lifecycle = LIFECYCLE;
        let check = |pins: &str, bytes: &[u8]| {
            validate_for_contract(Some(pins), bytes).map_err(|err| err.to_string())
        };
        let core = "elastos:core@0.1";
        for (pin, names) in PINNED_INTERFACES {
            for name in *names {
                let bytes = component_with_export(name, lifecycle);
                assert_eq!(check(&format!("{core}+{pin}"), &bytes), Ok(()), "{name}");
                if *pin != core {
                    let expected = format!("component import {name} is not pinned");
                    assert_eq!(check(core, &bytes), Err(expected));
                }
            }
        }
        let runtime = "elastos:core/runtime@0.1.0";
        let other_export = component_with_export(runtime, "elastos:bus/lifecycle@1.0.0");
        let expected = format!("component must export {lifecycle}");
        assert_eq!(check(core, &other_export), Err(expected));
        let good = component_with_export(runtime, lifecycle);
        for pins in ["elastos:core@0.1+elastos:unknown@0.1", "elastos:ui@0.2"] {
            let expected = format!("unsupported component bus contract {pins:?}");
            assert_eq!(check(pins, &good), Err(expected));
        }
    }

    /// The access package holds one interface, and only this version of it.
    #[test]
    fn a_name_that_no_package_holds_is_refused_whatever_is_pinned() {
        let every: Vec<_> = PINNED_INTERFACES.iter().map(|(pin, _)| *pin).collect();
        for name in [
            "elastos:access/proofs@0.1.0",
            "elastos:access/proof@0.1.1",
            "elastos:messaging/outbox@0.1.0",
            "elastos:bus/ui@2.0.0",
            "elastos:bus/runtime@1.0.0",
        ] {
            let app = component_with_export(name, LIFECYCLE);
            let error = validate_packages(&app, &every.join("+")).unwrap_err();
            let expected = format!("component import {name} is not pinned");
            assert_eq!(error.to_string(), expected);
        }
    }

    #[test]
    fn a_missing_lifecycle_a_foreign_interface_and_no_component_are_refused() {
        let refusal = |bytes: &[u8]| validate_packages(bytes, BOTH).unwrap_err().to_string();
        let error = refusal(b"not wasm");
        assert!(error.contains("does not decode"), "got: {error}");
        // A real app of ElastOS 2.0.2: its interface is another one.
        let error = refusal(&bus_v1_fixture());
        assert!(error.contains("elastos:bus/"), "got: {error}");
        assert!(error.ends_with("is not pinned"), "got: {error}");
    }

    #[test]
    fn validate_for_contract_skips_validation_without_a_contract() {
        // v1 passthrough: no contract argument means no component-level
        // validation, by design.
        validate_for_contract(None, b"not wasm").expect("no contract must skip validation");
    }

    #[test]
    fn validate_for_contract_refuses_a_whole_interface_file() {
        for contract in ["elastos:bus@1.0.0", "elastos:bus@2.0.0"] {
            let error = validate_for_contract(Some(contract), &bus_v2_fixture()).unwrap_err();
            let expected = format!("unsupported component bus contract {contract:?}");
            assert_eq!(error.to_string(), expected);
        }
    }

    #[test]
    fn componentize_core_checks_what_it_encoded() {
        componentize_core(TRIVIAL_CORE_MODULE, None)
            .expect("the v1 passthrough must still encode a component");
        let error = componentize_core(TRIVIAL_CORE_MODULE, Some(BOTH)).unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("component must export {LIFECYCLE}")
        );
    }
}
