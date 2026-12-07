//! Isolate local Cargo source identities beneath one compilation workspace.
use std::path::{Path, PathBuf};

/// Canonical paths alone determine the shared ancestor. Raw aliases remain
/// the caller's responsibility for the final host-path byte check.
pub fn common_root(roots: &[PathBuf]) -> anyhow::Result<PathBuf> {
    let roots = roots
        .iter()
        .map(|root| root.canonicalize())
        .collect::<Result<Vec<_>, _>>()?;
    common_ancestor(&roots)
}

pub fn common_ancestor(roots: &[PathBuf]) -> anyhow::Result<PathBuf> {
    let mut common = roots
        .first()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("missing local package roots"))?;
    for root in roots {
        while !root.starts_with(&common) {
            if !common.pop() {
                anyhow::bail!("local package roots have no common filesystem root");
            }
        }
    }
    Ok(common)
}

/// Preserve source-relative includes and dependency workspace inheritance.
/// Only the compilation workspace moves; package sources and the input lock
/// remain byte-for-byte copies. All writes belong to the caller's private tempdir.
pub fn stage(
    dir: &Path,
    workspace: &Path,
    roots: &[PathBuf],
    destination: &Path,
) -> anyhow::Result<PathBuf> {
    let dir = dir.canonicalize()?;
    let workspace = workspace.canonicalize()?;
    let mut canonical = roots
        .iter()
        .map(|p| p.canonicalize())
        .collect::<Result<Vec<_>, _>>()?;
    canonical.push(workspace.clone());
    canonical.push(dir.canonicalize()?);
    if canonical.iter().all(|root| root.starts_with(&workspace)) {
        return Ok(dir.to_path_buf());
    }
    let common = common_root(&canonical)?;
    let protected = [
        std::env::var_os("HOME").map(PathBuf::from),
        std::env::var_os("CARGO_HOME").map(PathBuf::from),
        Some(std::env::temp_dir()),
    ];
    if common.parent().is_none()
        || destination.starts_with(&common)
        || protected
            .iter()
            .flatten()
            .any(|path| path.canonicalize().ok().as_ref() == Some(&common))
    {
        anyhow::bail!("local dependencies need a bounded source root outside the build directory");
    }
    // The caller owns a private parent. Refuse an existing destination rather
    // than merging source files into another tree.
    std::fs::create_dir(destination)?;
    copy_tree(&common, destination, &common, destination)?;
    let staged_dir = destination.join(dir.strip_prefix(&common)?);
    let staged_workspace = destination.join(workspace.strip_prefix(&common)?);
    let manifest_path = staged_workspace.join("Cargo.toml");
    let mut manifest: toml::Value = toml::from_str(&std::fs::read_to_string(&manifest_path)?)?;
    let table = manifest
        .as_table_mut()
        .ok_or_else(|| anyhow::anyhow!("Cargo manifest is not a table"))?;
    let mut root = toml::Table::new();
    let mut config = table
        .remove("workspace")
        .unwrap_or_else(|| toml::Value::Table(toml::Table::new()));
    let config = config
        .as_table_mut()
        .ok_or_else(|| anyhow::anyhow!("workspace is not a table"))?;
    // Moving a package workspace to a virtual workspace must preserve Cargo's
    // edition-based resolver default (virtual workspaces otherwise choose 1).
    if !config.contains_key("resolver") {
        let package = table.get("package");
        let edition = package.and_then(|p| p.get("edition"));
        let edition = edition.and_then(toml::Value::as_str).or_else(|| {
            edition
                .and_then(|value| value.get("workspace"))
                .and_then(toml::Value::as_bool)
                .filter(|inherited| *inherited)
                .and_then(|_| config.get("package")?.get("edition")?.as_str())
        });
        let resolver = package
            .and_then(|p| p.get("resolver"))
            .and_then(toml::Value::as_str)
            .unwrap_or(match edition {
                Some("2024") => "3",
                Some("2021") => "2",
                _ => "1",
            });
        config.insert("resolver".into(), toml::Value::String(resolver.to_owned()));
    }
    let relative = workspace.strip_prefix(&common)?;
    // Cargo metadata identifies the original workspace. Preserve its member
    // selection and defaults while rebasing them to the synthetic ancestor.
    for key in ["members", "default-members", "exclude"] {
        if let Some(items) = config.get_mut(key).and_then(toml::Value::as_array_mut) {
            for item in items {
                if let Some(path) = item.as_str() {
                    *item = toml::Value::String(relative.join(path).to_string_lossy().into_owned());
                }
            }
        }
    }
    if table.contains_key("package") {
        config
            .entry("members")
            .or_insert_with(|| toml::Value::Array(Vec::new()))
            .as_array_mut()
            .ok_or_else(|| anyhow::anyhow!("workspace members is not an array"))?
            .push(toml::Value::String(relative.to_string_lossy().into_owned()));
    }
    let excludes = config
        .entry("exclude")
        .or_insert_with(|| toml::Value::Array(Vec::new()))
        .as_array_mut()
        .ok_or_else(|| anyhow::anyhow!("workspace exclude is not an array"))?;
    for package in &canonical {
        if !package.starts_with(&workspace) {
            excludes.push(toml::Value::String(
                package
                    .strip_prefix(&common)?
                    .to_string_lossy()
                    .into_owned(),
            ));
        }
    }
    // Relative dependency paths in workspace-level tables use the workspace
    // directory rather than the member directory.
    if let Some(dependencies) = config.get_mut("dependencies") {
        rebase_paths(dependencies, relative);
    }
    if let Some(package) = config
        .get_mut("package")
        .and_then(toml::Value::as_table_mut)
    {
        for key in ["readme", "license-file"] {
            if let Some(value) = package.get_mut(key) {
                if let Some(path) = value.as_str() {
                    *value =
                        toml::Value::String(relative.join(path).to_string_lossy().into_owned());
                }
            }
        }
    }
    root.insert("workspace".into(), toml::Value::Table(config.clone()));
    for key in ["profile", "patch", "replace"] {
        if let Some(mut value) = table.remove(key) {
            if key != "profile" {
                rebase_paths(&mut value, relative);
            }
            root.insert(key.into(), value);
        }
    }
    std::fs::write(manifest_path, toml::to_string(&manifest)?)?;
    std::fs::write(destination.join("Cargo.toml"), toml::to_string(&root)?)?;
    std::fs::copy(workspace.join("Cargo.lock"), destination.join("Cargo.lock"))?;
    Ok(staged_dir)
}

fn rebase_paths(value: &mut toml::Value, base: &Path) {
    if let Some(table) = value.as_table_mut() {
        for (key, value) in table {
            if key == "path" {
                if let Some(path) = value.as_str() {
                    *value = toml::Value::String(base.join(path).to_string_lossy().into_owned());
                }
            } else {
                rebase_paths(value, base);
            }
        }
    }
}

fn copy_tree(source: &Path, destination: &Path, root: &Path, staged: &Path) -> anyhow::Result<()> {
    let metadata = std::fs::symlink_metadata(source)?;
    if metadata.file_type().is_symlink() {
        let resolved = source.canonicalize()?;
        if !resolved.starts_with(root) {
            anyhow::bail!(
                "source symlink leaves the reproducible source root: {}",
                source.display()
            );
        }
        // Preserve internal links without retaining an absolute host alias.
        #[cfg(unix)]
        std::os::unix::fs::symlink(staged.join(resolved.strip_prefix(root)?), destination)?;
        #[cfg(not(unix))]
        {
            let _ = staged;
            anyhow::bail!("source symlinks require Unix staging");
        }
    } else if metadata.is_dir() {
        std::fs::create_dir_all(destination)?;
        for entry in std::fs::read_dir(source)? {
            let entry = entry?;
            if [".git", ".cargo", "target", "target-build"]
                .iter()
                .any(|skip| entry.file_name() == *skip)
            {
                continue;
            }
            copy_tree(
                &entry.path(),
                &destination.join(entry.file_name()),
                root,
                staged,
            )?;
        }
    } else if metadata.is_file() {
        std::fs::copy(source, destination)?;
    } else {
        anyhow::bail!("source contains a special file: {}", source.display());
    }
    Ok(())
}
