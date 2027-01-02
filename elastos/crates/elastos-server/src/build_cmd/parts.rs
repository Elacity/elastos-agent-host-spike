//! An app's own parts. Each folder `parts/<name>` is a program; its build becomes
//! `modules/<name>.wasm` in the bundle. The part itself carries the signature of
//! its maker over its name and its content, and the app's signed record pins the
//! part together with that signature. A part that comes ready-made in `modules/`
//! keeps the bytes that its maker gave out.

use super::{modules, sign, Core, Modules};
use anyhow::{ensure, Context, Result};
use std::path::Path;

/// The parts this project builds, in name order.
pub(super) fn names(dir: &Path) -> Result<Vec<String>> {
    let root = dir.join("parts");
    match std::fs::symlink_metadata(&root) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
        Ok(meta) => ensure!(meta.is_dir(), "parts must be a directory without links"),
    }
    let mut names = Vec::new();
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        if name.to_str().is_some_and(|name| name.starts_with('.')) {
            continue;
        }
        let mut leaf = name;
        leaf.push(".wasm");
        let name = modules::module_name(&leaf)?.to_owned();
        ensure!(
            entry.file_type()?.is_dir(),
            "parts/{name} must be a folder with a crate"
        );
        // A part in C has its files in src/ and needs no other.
        if elastos_server::c_apps::is_c(&entry.path())? {
            names.push(name);
            continue;
        }
        for file in ["Cargo.toml", "Cargo.lock"] {
            let meta = std::fs::symlink_metadata(entry.path().join(file));
            ensure!(
                meta.is_ok_and(|meta| meta.is_file()),
                "parts/{name} needs its own {file}"
            );
        }
        names.push(name);
    }
    names.sort();
    Ok(names)
}

/// The compiled part, by the rule Home applies when it runs one.
pub(super) fn check(core: Core) -> Result<Vec<u8>> {
    check_module(&core.wasm)?;
    modules::scan_forbidden_host_paths(&core.wasm, &core.forbidden_paths)?;
    Ok(core.wasm)
}

/// The rule Home applies when it runs a part.
pub(super) fn check_module(wasm: &[u8]) -> Result<()> {
    elastos_compute::providers::check_part(wasm).map_err(anyhow::Error::msg)
}

/// The part with the maker's own record inside: its name, its content, who made
/// it, and their signature.
pub(super) fn sign_own(seed: &sign::SecretSeed, name: &str, part: &[u8]) -> Result<Vec<u8>> {
    let signed = sign::sign_validated_wasm(seed.bytes(), name, part, &[]);
    let signed = signed.map_err(|error| anyhow::anyhow!("the part {name}: {error}"))?;
    Ok(signed.wasm)
}

/// The rule that Home applies at the install, told to the author at the build.
/// A signature inside a part has to be this maker's, or that of the maker whom
/// `makers` names for the part, and for this name. A part that came ready-made
/// without one may be somebody else's, so nobody signs it here: it stays under
/// the app's own signature, and the build says so.
pub(super) fn check_signatures(
    seed: &sign::SecretSeed,
    modules: &Modules,
    makers: &std::collections::BTreeMap<String, String>,
) -> Result<()> {
    use elastos_module_record as record;
    let key = ed25519_dalek::SigningKey::from_bytes(seed.bytes()).verifying_key();
    let own = record::encode_ed25519_did_key(key.as_bytes())?;
    for (name, part) in modules {
        let other = makers.get(name);
        if other.is_none() && record::module_record_sections(part)? == 0 {
            tell_error!("cli.the_part_name_came_ready_made", name = name);
            continue;
        }
        let maker = other.unwrap_or(&own);
        let signed = record::verify_signed_part(part, name, &[maker]).is_ok();
        if other.is_some() {
            ensure!(
                signed,
                say!("cli.the_part_name_does_not_carry_the_signature_of"),
                name = name
            );
        }
        ensure!(
            signed,
            say!("cli.the_part_name_has_a_signature_already_and_it_is"),
            name = name
        );
    }
    Ok(())
}

/// This person's publisher key, made at first use, for the app's record.
pub(super) fn own_seed() -> Result<sign::SecretSeed> {
    use elastos_server::publisher_key::{open_publisher_key, publisher_key_data_dir};
    crate::security_cmd::ask_for_signing_keys_here();
    let key = publisher_key_data_dir()
        .and_then(|dir| open_publisher_key(&dir))
        .context(say!("cli.this_app_has_parts_so_its_build_needs_your"))?;
    Ok(sign::SecretSeed::new(key.signing_key().to_bytes()))
}

/// The key that `--sign-key-file` names. This Home's own one can be under its
/// lock, and its file is not the key itself then.
pub(super) fn seed_in(file: &Path) -> Result<sign::SecretSeed> {
    if crate::trust_cmd::own_publisher_key(file) {
        return own_seed();
    }
    sign::read_seed_file(file)
}
