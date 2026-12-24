use wit_component::DecodedWasm;

/// The Bus v2 contract that switches on the component-level validation below.
pub(crate) const BUS_V2_CONTRACT: &str = "elastos:bus@2.0.0";

/// The Bus v2 host interfaces a product-capsule-v2 capsule may import.
/// Mirrors the runtime's admission table in
/// `crates/elastos-server/src/component.rs` (`ALLOWED_BUS_V2_IMPORTS`); that
/// runtime check stays the authority, this one catches drift at build time.
const ALLOWED_BUS_V2_INTERFACES: &[&str] = &[
    "elastos:bus/types@2.0.0",
    "elastos:bus/runtime@2.0.0",
    "elastos:bus/identity@2.0.0",
    "elastos:bus/capabilities@2.0.0",
    "elastos:bus/providers@2.0.0",
    "elastos:bus/clock@2.0.0",
    "elastos:bus/random@2.0.0",
    "elastos:bus/ui@2.0.0",
    "elastos:bus/modules@2.0.0",
];

// The encoder checks the interface name. Runtime checks the access policy
// on the admitted manifest before compilation.
const ELASTOS_ACCESS_IMPORT: &str = "elastos:access/proof@0.1.0";

/// The one interface a product-capsule-v2 capsule must export.
const REQUIRED_V2_EXPORT: &str = "elastos:bus/lifecycle@2.0.0";

/// wit-bindgen generated aliases the runtime's admission check also skips.
/// They carry no authority: type aliases and the generated `run` shim.
fn is_generated_alias(name: &str) -> bool {
    name.starts_with("import-type-") || name == "import-func-run"
}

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

/// Applies the bus-contract validation selected by the optional contract
/// argument. `None` keeps the v1 passthrough: v1 components carry no
/// component-level contract, so the runtime admission check stays their only
/// authority.
fn validate_for_contract(contract: Option<&str>, component: &[u8]) -> anyhow::Result<()> {
    match contract {
        None => Ok(()),
        Some(BUS_V2_CONTRACT) => validate_bus_v2(component),
        Some(pins) if pins.split('+').any(|pin| pin == "elastos:core@0.1") => {
            validate_modular(component, pins)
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
            "elastos:core/capabilities@0.1.0",
            "elastos:core/providers@0.1.0",
            "elastos:core/clock@0.1.0",
            "elastos:core/random@0.1.0",
        ],
    ),
    ("elastos:ui@0.2", &["elastos:ui/ui@0.2.0"]),
    ("elastos:modules@0.1", &["elastos:modules/modules@0.1.0"]),
    (
        "elastos:messaging@0.1",
        &[
            "elastos:messaging/types@0.1.0",
            "elastos:messaging/inbox@0.1.0",
        ],
    ),
];

/// `pins` is the manifest's pins joined by `+`. A component may import what
/// they allow and nothing else, and must export the lifecycle.
fn validate_modular(bytes: &[u8], pins: &str) -> anyhow::Result<()> {
    let mut allowed = Vec::new();
    for pin in pins.split('+') {
        let Some((_, names)) = PINNED_INTERFACES.iter().find(|(id, _)| *id == pin) else {
            anyhow::bail!("unsupported component bus contract {pins:?}");
        };
        allowed.extend(*names);
    }
    let DecodedWasm::Component(resolve, id) = wit_component::decode(bytes)? else {
        anyhow::bail!("expected a component");
    };
    let world = &resolve.worlds[id];
    for key in world.imports.keys() {
        let name = resolve.name_world_key(key);
        if !allowed.contains(&name.as_str()) {
            anyhow::bail!("component import {name} is not pinned");
        }
    }
    let lifecycle = "elastos:core/lifecycle@0.1.0";
    let mut exports = world.exports.keys().map(|key| resolve.name_world_key(key));
    if !exports.any(|name| name == lifecycle) {
        anyhow::bail!("component must export {lifecycle}");
    }
    Ok(())
}

/// Decodes the emitted component and checks it against the Bus v2 host
/// interface table: it may import only listed interfaces and must export the
/// lifecycle interface. The decoded world reflects the component's real
/// component-level import and export sections.
fn validate_bus_v2(component: &[u8]) -> anyhow::Result<()> {
    let decoded = wit_component::decode(component)
        .map_err(|err| anyhow::anyhow!("emitted component does not decode: {err}"))?;
    let (resolve, world) = match decoded {
        DecodedWasm::Component(resolve, world) => (resolve, world),
        DecodedWasm::WitPackage(..) => {
            anyhow::bail!("the builder emitted a WIT package instead of a component");
        }
    };
    let world = &resolve.worlds[world];
    for key in world.imports.keys() {
        let name = resolve.name_world_key(key);
        if is_generated_alias(&name) {
            continue;
        }
        if name != ELASTOS_ACCESS_IMPORT && !ALLOWED_BUS_V2_INTERFACES.contains(&name.as_str()) {
            anyhow::bail!(
                "emitted component imports {name:?}, which is not a Bus v2 host interface"
            );
        }
    }
    let exports: Vec<String> = world
        .exports
        .keys()
        .map(|key| resolve.name_world_key(key))
        .collect();
    if !exports.iter().any(|name| name == REQUIRED_V2_EXPORT) {
        anyhow::bail!(
            "emitted component must export {REQUIRED_V2_EXPORT}; it exports: {}",
            exports.join(", ")
        );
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

    #[test]
    fn validate_bus_v2_accepts_the_committed_bus_v2_fixture() {
        validate_bus_v2(&bus_v2_fixture()).expect("the committed v2 fixture must validate");
    }

    // This test runs in both the server and the standalone componentizer.
    // Admission checks instance names. The committed fixture exercises run.
    fn component_importing(name: &str) -> Vec<u8> {
        component_with_export(name, REQUIRED_V2_EXPORT)
    }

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
        let lifecycle = "elastos:core/lifecycle@0.1.0";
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
        let other_export = component_with_export(runtime, REQUIRED_V2_EXPORT);
        let expected = format!("component must export {lifecycle}");
        assert_eq!(check(core, &other_export), Err(expected));
        let good = component_with_export(runtime, lifecycle);
        for pins in ["elastos:core@0.1+elastos:unknown@0.1", "elastos:ui@0.2"] {
            let expected = format!("unsupported component bus contract {pins:?}");
            assert_eq!(check(pins, &good), Err(expected));
        }
    }

    #[test]
    fn validate_bus_v2_refuses_what_it_does_not_pin() {
        for name in [
            "elastos:messaging/types@0.1.0",
            "elastos:messaging/inbox@0.1.0",
            "elastos:carrier/call@0.1.0",
        ] {
            let err = validate_bus_v2(&component_importing(name)).unwrap_err();
            assert_eq!(
                err.to_string(),
                format!("emitted component imports {name:?}, which is not a Bus v2 host interface")
            );
        }
    }

    #[test]
    fn validate_bus_v2_accepts_only_the_versioned_access_interface() {
        validate_bus_v2(&component_importing("elastos:access/proof@0.1.0")).unwrap();
        for name in ["elastos:access/proofs@0.1.0", "elastos:access/proof@0.1.1"] {
            assert_eq!(
                validate_bus_v2(&component_importing(name))
                    .unwrap_err()
                    .to_string(),
                format!("emitted component imports {name:?}, which is not a Bus v2 host interface")
            );
        }
    }

    #[test]
    fn validate_bus_v2_refuses_a_missing_lifecycle_export_by_name() {
        let err = validate_bus_v2(TRIVIAL_CORE_MODULE)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains(REQUIRED_V2_EXPORT),
            "refusal must name the required export, got: {err}"
        );
    }

    #[test]
    fn validate_bus_v2_refuses_undecodable_input() {
        let err = validate_bus_v2(b"not wasm").unwrap_err().to_string();
        assert!(err.contains("does not decode"), "got: {err}");
    }

    #[test]
    fn validate_bus_v2_refuses_the_v1_fixture_interfaces() {
        // The v1 fixture is a real component whose imports carry v1 names, so
        // this proves a foreign interface cannot slip past the table.
        let err = validate_bus_v2(&bus_v1_fixture()).unwrap_err().to_string();
        assert!(err.contains("not a Bus v2 host interface"), "got: {err}");
    }

    #[test]
    fn validate_for_contract_skips_validation_without_a_contract() {
        // v1 passthrough: no contract argument means no component-level
        // validation, by design.
        validate_for_contract(None, b"not wasm").expect("no contract must skip validation");
    }

    #[test]
    fn validate_for_contract_refuses_unsupported_contracts() {
        let err = validate_for_contract(Some("elastos:bus@1.0.0"), &bus_v2_fixture())
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("unsupported component bus contract"),
            "got: {err}"
        );
    }

    #[test]
    fn validate_for_contract_routes_the_v2_contract_through_the_validator() {
        validate_for_contract(Some(BUS_V2_CONTRACT), &bus_v2_fixture())
            .expect("the v2 contract must validate the committed v2 fixture");
        let err = validate_for_contract(Some(BUS_V2_CONTRACT), TRIVIAL_CORE_MODULE)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains(REQUIRED_V2_EXPORT),
            "the v2 contract must run the validator, got: {err}"
        );
    }

    #[test]
    fn componentize_core_applies_the_contract_after_encoding() {
        componentize_core(TRIVIAL_CORE_MODULE, None)
            .expect("the v1 passthrough must still encode a component");
        let err = componentize_core(TRIVIAL_CORE_MODULE, Some(BUS_V2_CONTRACT))
            .unwrap_err()
            .to_string();
        assert!(
            err.contains(REQUIRED_V2_EXPORT),
            "the pipeline must validate under the v2 contract, got: {err}"
        );
    }
}
