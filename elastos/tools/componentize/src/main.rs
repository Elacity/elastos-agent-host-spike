mod sign;

use std::path::Path;
use std::{env, fs};

use elastos_module_record::ModuleDependency;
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
];

/// The one interface a product-capsule-v2 capsule must export.
const REQUIRED_V2_EXPORT: &str = "elastos:bus/lifecycle@2.0.0";

/// wit-bindgen generated aliases the runtime's admission check also skips.
/// They carry no authority: type aliases and the generated `run` shim.
fn is_generated_alias(name: &str) -> bool {
    name.starts_with("import-type-") || name == "import-func-run"
}

fn main() -> anyhow::Result<()> {
    run(&parse_command(env::args().skip(1))?)
}

#[derive(Debug)]
struct Command {
    input: String,
    output: String,
    contract: Option<String>,
    sign: Option<SignOptions>,
}

#[derive(Debug)]
struct SignOptions {
    key_file: String,
    module_name: String,
    dependencies: Vec<(String, String)>,
    record_out: Option<String>,
}

fn run(command: &Command) -> anyhow::Result<()> {
    let core = fs::read(&command.input)?;
    let mut component = componentize_core(&core, command.contract.as_deref())?;
    if let Some(sign) = &command.sign {
        let signed = {
            let seed = sign::read_seed_file(Path::new(&sign.key_file))?;
            let loaded = load_dependencies(&sign.dependencies)?;
            let dependencies: Vec<ModuleDependency<'_>> = loaded
                .iter()
                .map(|(name, bytes)| ModuleDependency { name, bytes })
                .collect();
            let signed = sign::sign_validated_wasm(
                seed.bytes(),
                &sign.module_name,
                &component,
                &dependencies,
            )
            .map_err(|error| anyhow::anyhow!("{error}"))?;
            drop(seed);
            signed
        };
        if let Some(path) = &sign.record_out {
            fs::write(path, &signed.record)?;
        }
        component = signed.wasm;
    }
    fs::write(&command.output, component)?;
    Ok(())
}

fn load_dependencies(specs: &[(String, String)]) -> anyhow::Result<Vec<(String, Vec<u8>)>> {
    let mut loaded = Vec::with_capacity(specs.len());
    for (name, path) in specs {
        loaded.push((name.clone(), fs::read(path)?));
    }
    Ok(loaded)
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

fn parse_command<I: Iterator<Item = String>>(args: I) -> anyhow::Result<Command> {
    let args: Vec<String> = args.collect();
    if args.iter().all(|arg| !arg.starts_with('-')) {
        let (input, output, contract) = parse_args(args.into_iter())?;
        return Ok(Command {
            input,
            output,
            contract,
            sign: None,
        });
    }

    let mut input = None;
    let mut output = None;
    let mut contract = None;
    let mut positionals = 0u8;
    let mut key_file = None;
    let mut module_name = None;
    let mut dependencies = Vec::new();
    let mut record_out = None;
    let mut signing = false;
    let mut index = 0usize;
    while index < args.len() {
        let arg = args[index].as_str();
        if is_inline_signing_key(arg) {
            anyhow::bail!(
                "the signing key must be a file passed with --sign-key-file; a key on the command line is refused"
            );
        } else if is_flag(arg, "--sign-key-file") {
            signing = true;
            let value = flag_value(&args, &mut index, "--sign-key-file")?;
            if key_file.is_some() {
                anyhow::bail!("duplicate --sign-key-file");
            }
            key_file = Some(value);
        } else if is_flag(arg, "--module-name") {
            signing = true;
            let value = flag_value(&args, &mut index, "--module-name")?;
            if module_name.is_some() {
                anyhow::bail!("duplicate --module-name");
            }
            module_name = Some(value);
        } else if is_flag(arg, "--module-dep") {
            signing = true;
            let value = flag_value(&args, &mut index, "--module-dep")?;
            dependencies.push(split_module_dep(&value)?);
        } else if is_flag(arg, "--record-out") {
            signing = true;
            let value = flag_value(&args, &mut index, "--record-out")?;
            if record_out.is_some() {
                anyhow::bail!("duplicate --record-out");
            }
            record_out = Some(value);
        } else if arg.starts_with('-') {
            anyhow::bail!("unexpected argument {arg:?}");
        } else {
            match positionals {
                0 => input = Some(arg.to_owned()),
                1 => output = Some(arg.to_owned()),
                2 => contract = Some(arg.to_owned()),
                _ => {
                    anyhow::bail!(
                        "unexpected argument {arg:?}: usage is <input> <output> [contract]"
                    );
                }
            }
            positionals += 1;
        }
        index += 1;
    }

    let input = input.ok_or_else(|| anyhow::anyhow!("missing input core wasm path"))?;
    let output = output.ok_or_else(|| anyhow::anyhow!("missing output component path"))?;
    let sign = if signing {
        Some(SignOptions {
            key_file: key_file
                .ok_or_else(|| anyhow::anyhow!("--sign-key-file is required to sign"))?,
            module_name: module_name
                .ok_or_else(|| anyhow::anyhow!("--module-name is required to sign"))?,
            dependencies,
            record_out,
        })
    } else {
        None
    };
    Ok(Command {
        input,
        output,
        contract,
        sign,
    })
}

fn is_inline_signing_key(arg: &str) -> bool {
    const FLAGS: [&str; 4] = ["--sign-key", "--key", "--private-key", "--signing-key"];
    FLAGS
        .iter()
        .any(|flag| arg == *flag || arg.starts_with(&format!("{flag}=")))
}

fn is_flag(arg: &str, flag: &str) -> bool {
    arg == flag || arg.starts_with(&format!("{flag}="))
}

fn flag_value(args: &[String], index: &mut usize, flag: &str) -> anyhow::Result<String> {
    let current = args[*index].as_str();
    let prefix = format!("{flag}=");
    if let Some(value) = current.strip_prefix(&prefix) {
        if value.is_empty() {
            anyhow::bail!("missing value for {flag}");
        }
        return Ok(value.to_owned());
    }
    *index += 1;
    let Some(value) = args.get(*index) else {
        anyhow::bail!("missing value for {flag}");
    };
    if value.starts_with('-') {
        anyhow::bail!("missing value for {flag}");
    }
    Ok(value.clone())
}

fn split_module_dep(value: &str) -> anyhow::Result<(String, String)> {
    let Some((name, path)) = value.split_once('=') else {
        anyhow::bail!("--module-dep must be name=path");
    };
    if name.is_empty() || path.is_empty() {
        anyhow::bail!("--module-dep must be name=path");
    }
    Ok((name.to_owned(), path.to_owned()))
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

    #[test]
    fn parse_command_keeps_the_two_and_three_argument_forms() {
        let command = parse_command(["a.wasm", "b.wasm"].iter().map(|item| item.to_string()))
            .expect("the two-argument form must keep working");
        assert_eq!(command.input, "a.wasm");
        assert_eq!(command.output, "b.wasm");
        assert!(command.contract.is_none());
        assert!(command.sign.is_none());

        let command = parse_command(
            ["a.wasm", "b.wasm", BUS_V2_CONTRACT]
                .iter()
                .map(|item| item.to_string()),
        )
        .expect("the three-argument form must keep working");
        assert_eq!(command.contract.as_deref(), Some(BUS_V2_CONTRACT));
        assert!(command.sign.is_none());
    }

    #[test]
    fn parse_command_refuses_a_signing_key_on_the_command_line() {
        let forms = [
            vec!["in.wasm", "out.wasm", "--sign-key", "supersecret"],
            vec!["in.wasm", "out.wasm", "--private-key=supersecret"],
            vec!["in.wasm", "out.wasm", "--key", "supersecret"],
            vec!["in.wasm", "out.wasm", "--signing-key=supersecret"],
        ];
        for args in forms {
            let err = parse_command(args.into_iter().map(|item| item.to_string()))
                .unwrap_err()
                .to_string();
            assert!(
                err.contains("--sign-key-file"),
                "the refusal must name the key file, got: {err}"
            );
            assert!(
                !err.contains("supersecret"),
                "the refusal must not repeat the key, got: {err}"
            );
        }
    }

    #[test]
    fn parse_command_requires_the_key_file_and_the_module_name_together() {
        let err = parse_command(
            ["in.wasm", "out.wasm", "--sign-key-file", "key.bin"]
                .iter()
                .map(|item| item.to_string()),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("--module-name"), "got: {err}");

        let err = parse_command(
            ["in.wasm", "out.wasm", "--module-name", "demo"]
                .iter()
                .map(|item| item.to_string()),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("--sign-key-file"), "got: {err}");

        let err = parse_command(
            [
                "in.wasm",
                "out.wasm",
                "--sign-key-file",
                "a.bin",
                "--sign-key-file",
                "b.bin",
                "--module-name",
                "demo",
            ]
            .iter()
            .map(|item| item.to_string()),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("duplicate --sign-key-file"), "got: {err}");
    }

    #[test]
    fn run_signs_the_emitted_component_and_a_changed_byte_is_refused() {
        let dir =
            std::env::temp_dir().join(format!("elastos-componentize-sign-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let input = dir.join("in.wasm");
        let output = dir.join("out.wasm");
        let record_path = dir.join("record.json");
        let key_path = dir.join("key.bin");
        let dep_path = dir.join("dep.bin");
        std::fs::write(&input, b"\0asm\x01\0\0\0").unwrap();
        std::fs::write(&key_path, [7u8; 32]).unwrap();
        std::fs::write(&dep_path, b"left-bytes").unwrap();
        let dep_spec = format!("left={}", dep_path.display());
        let failed = parse_command(
            [
                input.to_str().unwrap(),
                output.to_str().unwrap(),
                "--sign-key-file",
                key_path.to_str().unwrap(),
                "--module-name",
                "..",
                "--record-out",
                record_path.to_str().unwrap(),
            ]
            .into_iter()
            .map(|item| item.to_string()),
        )
        .unwrap();
        assert!(run(&failed).is_err());
        assert!(!output.exists());
        assert!(!record_path.exists());

        let command = parse_command(
            [
                input.to_str().unwrap(),
                output.to_str().unwrap(),
                "--module-dep",
                dep_spec.as_str(),
                "--record-out",
                record_path.to_str().unwrap(),
                "--module-name",
                "demo",
                "--sign-key-file",
                key_path.to_str().unwrap(),
            ]
            .into_iter()
            .map(|item| item.to_string()),
        )
        .unwrap();
        assert_eq!(command.sign.as_ref().unwrap().dependencies.len(), 1);
        run(&command).unwrap();

        let wasm = std::fs::read(&output).unwrap();
        let record = std::fs::read(&record_path).unwrap();
        let (module, embedded) = elastos_module_record::split_module_record(&wasm).unwrap();
        assert_eq!(embedded, record.as_slice());
        let dep = std::fs::read(&dep_path).unwrap();
        let dependencies = [elastos_module_record::ModuleDependency {
            name: "left",
            bytes: dep.as_slice(),
        }];
        let did = elastos_module_record::encode_ed25519_did_key(
            ed25519_dalek::SigningKey::from_bytes(&[7u8; 32])
                .verifying_key()
                .as_bytes(),
        )
        .unwrap();
        elastos_module_record::verify_module_record(&record, &module, &dependencies, &[&did])
            .unwrap();
        let mut flipped = module.clone();
        flipped[8] ^= 0x01;
        let err =
            elastos_module_record::verify_module_record(&record, &flipped, &dependencies, &[&did])
                .unwrap_err();
        assert_eq!(err.to_string(), "module hash mismatch");
        let mut metadata = record.clone();
        let name_at = metadata
            .windows(6)
            .position(|window| window == b"\"demo\"")
            .unwrap();
        metadata[name_at + 4] = b'p';
        let err =
            elastos_module_record::verify_module_record(&metadata, &module, &dependencies, &[&did])
                .unwrap_err();
        assert_eq!(err.to_string(), "bad signature");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
