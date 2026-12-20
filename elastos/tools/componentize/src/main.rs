mod sign;

use std::path::Path;
use std::{env, fs};

use elastos_module_record::{module_record_sections, ModuleDependency, ModuleRecordError};

#[path = "../../../crates/elastos-server/src/build_cmd/encode.rs"]
mod encode;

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
    // The encoder nests the core module, so check for an existing record first.
    if module_record_sections(&core)? != 0 {
        return Err(ModuleRecordError::DuplicateRecordSection.into());
    }
    let mut component = encode::componentize_core(&core, command.contract.as_deref())?;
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

#[cfg(test)]
mod tests {
    use super::*;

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
            ["a.wasm", "b.wasm", encode::BUS_V2_CONTRACT]
                .iter()
                .map(|s| s.to_string()),
        )
        .expect("the three-argument form must keep working");
        assert_eq!(
            (input.as_str(), output.as_str(), contract),
            (
                "a.wasm",
                "b.wasm",
                Some(encode::BUS_V2_CONTRACT.to_string())
            )
        );
    }

    #[test]
    fn parse_args_refuses_an_argument_after_the_contract() {
        let err = parse_args(
            ["a.wasm", "b.wasm", encode::BUS_V2_CONTRACT, "extra.txt"]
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
            ["a.wasm", "b.wasm", encode::BUS_V2_CONTRACT]
                .iter()
                .map(|item| item.to_string()),
        )
        .expect("the three-argument form must keep working");
        assert_eq!(command.contract.as_deref(), Some(encode::BUS_V2_CONTRACT));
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

    #[cfg(all(any(unix, windows), not(elastos_unsupported_os_check)))]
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
        std::fs::remove_file(&output).unwrap();
        std::fs::remove_file(&record_path).unwrap();
        let signed_core =
            sign::sign_validated_wasm(&[7; 32], "demo", b"\0asm\x01\0\0\0", &[]).unwrap();
        std::fs::write(&input, signed_core.wasm).unwrap();
        let result = run(&command);
        let wrote_output = output.exists() || record_path.exists();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            result.unwrap_err().to_string(),
            "duplicate elastos.module.v1 custom section"
        );
        assert!(!wrote_output);
    }
}
