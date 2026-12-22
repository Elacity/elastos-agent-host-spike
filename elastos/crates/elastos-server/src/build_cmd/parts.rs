//! An app's own parts. Each folder `parts/<name>` is a crate; its build becomes
//! `modules/<name>.wasm` in the bundle, pinned by the app's signed record.

use super::{modules, sign, Core};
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

/// This person's publisher key, made at first use, for the app's record.
pub(super) fn own_seed() -> Result<sign::SecretSeed> {
    use elastos_server::publisher_key::{open_publisher_key, publisher_key_data_dir};
    let key = publisher_key_data_dir()
        .and_then(|dir| open_publisher_key(&dir))
        .context("this app has parts, so its build needs your key; or pass --sign-key-file")?;
    sign::read_seed_file(key.path())
}
