use std::{env, fs};

use wit_component::DecodedWasm;

/// The Bus v2 contract that switches on the component-level validation below.
const BUS_V2_CONTRACT: &str = "elastos:bus@2.0.0";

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
    "elastos:bus/credentials@2.0.0",
];

/// The one interface a product-capsule-v2 capsule must export.
const REQUIRED_V2_EXPORT: &str = "elastos:bus/lifecycle@2.0.0";

/// wit-bindgen generated aliases the runtime's admission check also skips.
/// They carry no authority: type aliases and the generated `run` shim.
fn is_generated_alias(name: &str) -> bool {
    name.starts_with("import-type-") || name == "import-func-run"
}

fn main() -> anyhow::Result<()> {
    let (input, output, contract) = parse_args(env::args().skip(1))?;
    let core = fs::read(input)?;
    let component = componentize_core(&core, contract.as_deref())?;
    fs::write(output, component)?;
    Ok(())
}

/// Parses the command line `<input> <output> [contract]`. Anything beyond the
/// optional contract argument is a mistake that must fail loudly instead of
/// being silently ignored, so the refusal names the unexpected argument.
fn parse_args<I: Iterator<Item = String>>(
    args: I,
) -> anyhow::Result<(String, String, Option<String>)> {
    let mut args = args;
    let input = args
        .next()
        .ok_or_else(|| anyhow::anyhow!("missing input core wasm path"))?;
    let output = args
        .next()
        .ok_or_else(|| anyhow::anyhow!("missing output component path"))?;
    let contract = args.next();
    if let Some(extra) = args.next() {
        anyhow::bail!("unexpected argument {extra:?}: usage is <input> <output> [contract]");
    }
    Ok((input, output, contract))
}

/// Encodes a core module into a component and applies the contract-specific
/// validation. Split out from `main` so the pipeline is unit-testable.
fn componentize_core(core: &[u8], contract: Option<&str>) -> anyhow::Result<Vec<u8>> {
    let component = wit_component::ComponentEncoder::default()
        .module(core)?
        .validate(true)
        .encode()?;
    validate_for_contract(contract, &component)?;
    Ok(component)
}

/// Applies the bus-contract validation selected by the optional third
/// argument. `None` keeps the v1 passthrough: v1 components carry no
/// component-level contract, so the runtime admission check stays their only
/// authority.
fn validate_for_contract(contract: Option<&str>, component: &[u8]) -> anyhow::Result<()> {
    match contract {
        None => Ok(()),
        Some(BUS_V2_CONTRACT) => validate_bus_v2(component),
        Some(other) => anyhow::bail!("unsupported component bus contract {other:?}"),
    }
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
        if !ALLOWED_BUS_V2_INTERFACES.contains(&name.as_str()) {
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

    #[test]
    fn parse_args_accepts_the_documented_two_and_three_argument_forms() {
        let (input, output, contract) =
            parse_args(["a.wasm", "b.wasm"].iter().map(|s| s.to_string()))
                .expect("the two-argument form must keep working");
        assert_eq!(
            (input.as_str(), output.as_str(), contract.as_deref()),
            ("a.wasm", "b.wasm", None)
        );

        let (input, output, contract) = parse_args(
            ["a.wasm", "b.wasm", BUS_V2_CONTRACT]
                .iter()
                .map(|s| s.to_string()),
        )
        .expect("the three-argument form must keep working");
        assert_eq!(
            (input.as_str(), output.as_str(), contract),
            ("a.wasm", "b.wasm", Some(BUS_V2_CONTRACT.to_string()))
        );
    }

    #[test]
    fn parse_args_refuses_an_argument_after_the_contract() {
        let err = parse_args(
            ["a.wasm", "b.wasm", BUS_V2_CONTRACT, "extra.txt"]
                .iter()
                .map(|s| s.to_string()),
        )
        .unwrap_err()
        .to_string();
        assert!(
            err.contains("unexpected argument") && err.contains("extra.txt"),
            "the refusal must name the unexpected argument, got: {err}"
        );
    }

    #[test]
    fn parse_args_still_reports_missing_arguments() {
        let err = parse_args(std::iter::empty()).unwrap_err().to_string();
        assert!(err.contains("missing input"), "got: {err}");

        let err = parse_args(["a.wasm"].iter().map(|s| s.to_string()))
            .unwrap_err()
            .to_string();
        assert!(err.contains("missing output"), "got: {err}");
    }
}
