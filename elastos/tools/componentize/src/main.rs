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
    let mut args = env::args().skip(1);
    let input = args
        .next()
        .ok_or_else(|| anyhow::anyhow!("missing input core wasm path"))?;
    let output = args
        .next()
        .ok_or_else(|| anyhow::anyhow!("missing output component path"))?;
    let contract = args.next();
    let core = fs::read(input)?;
    let component = wit_component::ComponentEncoder::default()
        .module(&core)?
        .validate(true)
        .encode()?;
    match contract.as_deref() {
        None => {}
        Some(BUS_V2_CONTRACT) => validate_bus_v2(&component)?,
        Some(other) => anyhow::bail!("unsupported component bus contract {other:?}"),
    }
    fs::write(output, component)?;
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
