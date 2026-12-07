//! Isolate local Cargo source identities beneath one compilation workspace.
use std::path::{Path, PathBuf};

/// A bounded, regular toolchain file selected from the capsule's ancestors.
pub struct ToolchainFile {
    pub path: PathBuf,
    pub channel: String,
    bytes: Vec<u8>,
}

pub fn find_toolchain_file(dir: &Path) -> anyhow::Result<Option<ToolchainFile>> {
    use std::io::Read;
    let dir = dir.canonicalize()?;
    for ancestor in dir.ancestors() {
        for name in ["rust-toolchain.toml", "rust-toolchain"] {
            let path = ancestor.join(name);
            match std::fs::symlink_metadata(&path) {
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                Err(err) => return Err(err.into()),
                Ok(info) => anyhow::ensure!(info.is_file(), "toolchain must be a regular file"),
            }
            let mut options = std::fs::OpenOptions::new();
            options.read(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
            }
            let file = options.open(&path)?;
            anyhow::ensure!(
                file.metadata()?.is_file(),
                "toolchain must be a regular file"
            );
            let mut bytes = Vec::new();
            file.take(65537).read_to_end(&mut bytes)?;
            anyhow::ensure!(bytes.len() <= 65536, "toolchain exceeds 64 KiB");
            let text = std::str::from_utf8(&bytes)?;
            let channel = if name.ends_with(".toml") || text.trim_start().starts_with('[') {
                let value: toml::Value = toml::from_str(text)?;
                let table = value
                    .get("toolchain")
                    .ok_or_else(|| anyhow::anyhow!("missing toolchain"))?;
                anyhow::ensure!(table.get("path").is_none(), "toolchain path is unsupported");
                table
                    .get("channel")
                    .and_then(toml::Value::as_str)
                    .ok_or_else(|| anyhow::anyhow!("missing toolchain channel"))?
                    .to_owned()
            } else {
                text.trim().to_owned()
            };
            let version = channel.split('-').next().unwrap_or_default();
            let parts: Vec<_> = version.split('.').collect();
            anyhow::ensure!(
                parts.len() == 3
                    && parts
                        .iter()
                        .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
                    && !channel.chars().any(char::is_whitespace),
                "toolchain channel must pin an exact release"
            );
            return Ok(Some(ToolchainFile {
                path,
                channel,
                bytes,
            }));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod toolchain_tests {
    use super::*;

    #[test]
    fn exact_pin_and_unsafe_files() {
        let root = tempfile::tempdir().unwrap();
        let app = root.path().join("nested/app");
        std::fs::create_dir_all(&app).unwrap();
        let pin = root.path().join("rust-toolchain.toml");
        for text in [
            "[toolchain]\nchannel='stable'",
            "[toolchain]\nchannel=''",
            "[toolchain]\nchannel='1.95.0'\npath='x'",
            "broken",
            "[toolchain]\nchannel='1.95.0 '",
        ] {
            std::fs::write(&pin, text).unwrap();
            assert!(find_toolchain_file(&app).is_err(), "{text}");
        }
        std::fs::write(&pin, vec![b'x'; 65537]).unwrap();
        assert!(find_toolchain_file(&app).is_err());
        std::fs::write(&pin, "[toolchain]\nchannel='1.95.0'\n").unwrap();
        assert_eq!(
            find_toolchain_file(&app).unwrap().unwrap().channel,
            "1.95.0"
        );
        #[cfg(unix)]
        {
            let alias = app.join("rust-toolchain.toml");
            std::os::unix::fs::symlink(&pin, &alias).unwrap();
            assert!(find_toolchain_file(&app).is_err());
            std::fs::remove_file(&alias).unwrap();
            use std::os::unix::ffi::OsStrExt;
            let name = std::ffi::CString::new(alias.as_os_str().as_bytes()).unwrap();
            assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
            assert!(find_toolchain_file(&app).is_err());
        }
    }
}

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
    let pinned = find_toolchain_file(dir)?;
    let dir = dir.canonicalize()?;
    let workspace = workspace.canonicalize()?;
    let mut canonical = roots
        .iter()
        .map(|p| p.canonicalize())
        .collect::<Result<Vec<_>, _>>()?;
    canonical.push(workspace.clone());
    canonical.push(dir.clone());
    canonical.sort();
    canonical.dedup();
    if canonical.iter().all(|root| root.starts_with(&workspace)) {
        return Ok(dir.to_path_buf());
    }
    let common = common_root(&canonical)?;
    let home = super::home_folder()?;
    let protected = [
        PathBuf::from(&home),
        PathBuf::from(super::cargo_home_for(&home)?),
        std::env::temp_dir(),
    ];
    let destination = destination
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .canonicalize()?
        .join(
            destination
                .file_name()
                .ok_or_else(|| anyhow::anyhow!("missing build directory name"))?,
        );
    if common.parent().is_none()
        || destination.starts_with(&common)
        || protected
            .iter()
            .any(|path| super::is_protected_ancestor(&common, path))
    {
        anyhow::bail!("local dependencies need a bounded source root outside the build directory");
    }
    // The caller owns a private parent. Refuse an existing destination rather
    // than merging source files into another tree.
    std::fs::create_dir(&destination)?;
    let mut budget = CopyBudget::default();
    for package in roots {
        budget.copy(&package.canonicalize()?, &common, &destination)?;
    }
    budget.copy(&workspace.join("Cargo.toml"), &common, &destination)?;
    budget.copy(&workspace.join("Cargo.lock"), &common, &destination)?;
    copy_dependency_workspaces(&canonical, &workspace, &common, &destination, &mut budget)?;
    budget.referenced_sources(&common, &destination)?;
    let staged_dir = destination.join(dir.strip_prefix(&common)?);
    let staged_workspace = destination.join(workspace.strip_prefix(&common)?);
    let manifest_path = staged_workspace.join("Cargo.toml");
    let mut manifest: toml::Value = toml::from_str(&std::fs::read_to_string(&manifest_path)?)?;
    let table = manifest
        .as_table_mut()
        .ok_or_else(|| anyhow::anyhow!("Cargo manifest is not a table"))?;
    let has_package = table.contains_key("package");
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
    // Reachability, rather than workspace globs, selects the staged members.
    config.remove("default-members");
    config.remove("exclude");
    let mut members = roots
        .iter()
        .map(|path| path.canonicalize())
        .collect::<Result<Vec<_>, _>>()?;
    members.retain(|path| path.starts_with(&workspace));
    if table.contains_key("package") {
        members.push(workspace.clone());
    }
    members.sort();
    members.dedup();
    config.insert(
        "members".into(),
        toml::Value::Array(
            members
                .iter()
                .map(|path| {
                    Ok(toml::Value::String(
                        path.strip_prefix(&common)?.to_string_lossy().into_owned(),
                    ))
                })
                .collect::<anyhow::Result<_>>()?,
        ),
    );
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
    if has_package {
        budget.write_generated(
            &manifest_path,
            &destination,
            toml::to_string(&manifest)?.as_bytes(),
        )?;
    } else {
        anyhow::ensure!(table.is_empty(), "unexpected virtual workspace tables");
        std::fs::remove_file(&manifest_path)?;
    }
    budget.write_generated(
        &destination.join("Cargo.toml"),
        &destination,
        toml::to_string(&root)?.as_bytes(),
    )?;
    let lock = std::fs::read(staged_workspace.join("Cargo.lock"))?;
    budget.write_generated(&destination.join("Cargo.lock"), &destination, &lock)?;
    if let Some(pin) = pinned {
        // Put the selected pin beside the capsule, so a farther copied ancestor
        // cannot take precedence over the original nearest pin.
        let name = pin
            .path
            .file_name()
            .ok_or_else(|| anyhow::anyhow!("missing toolchain name"))?;
        let output = staged_dir.join(name);
        if !output.exists() {
            budget.write_generated(&output, &destination, &pin.bytes)?;
        }
    }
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

#[derive(Debug)]
struct CopyBudget {
    files: usize,
    bytes: u64,
    depth: usize,
    copied: std::collections::BTreeSet<PathBuf>,
    rust: Vec<PathBuf>,
}

impl Default for CopyBudget {
    fn default() -> Self {
        Self {
            files: 4096,
            bytes: 64 << 20,
            depth: 32,
            copied: Default::default(),
            rust: Vec::new(),
        }
    }
}

impl CopyBudget {
    fn copy(&mut self, source: &Path, root: &Path, staged: &Path) -> anyhow::Result<()> {
        let relative = source.strip_prefix(root)?;
        anyhow::ensure!(
            relative.components().count() <= self.depth,
            "source depth limit exceeded"
        );
        if self.copied.contains(relative) {
            return Ok(());
        }
        anyhow::ensure!(self.files > 0, "source file limit exceeded");
        self.files -= 1;
        self.copied.insert(relative.to_path_buf());
        let metadata = std::fs::symlink_metadata(source)?;
        // A link can change between inspection and copying. Refuse links in
        // selected inputs; unrelated links are never visited.
        anyhow::ensure!(
            !metadata.file_type().is_symlink(),
            "source symlink is not a regular staging input"
        );
        let destination = staged.join(relative);
        if metadata.is_dir() {
            std::fs::create_dir_all(&destination)?;
            for entry in std::fs::read_dir(source)? {
                let entry = entry?;
                if [
                    ".git",
                    ".cargo",
                    "target",
                    "target-build",
                    "target-capsules",
                    "node_modules",
                ]
                .iter()
                .any(|skip| entry.file_name() == *skip)
                {
                    continue;
                }
                if entry.path().extension().is_some_and(|ext| ext == "wasm") {
                    continue;
                }
                self.copy(&entry.path(), root, staged)?;
            }
        } else {
            anyhow::ensure!(metadata.is_file(), "source contains a special file");
            anyhow::ensure!(metadata.len() <= self.bytes, "source byte limit exceeded");
            let mut options = std::fs::OpenOptions::new();
            options.read(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
            }
            let file = options.open(source)?;
            anyhow::ensure!(file.metadata()?.is_file(), "source contains a special file");
            let bytes = self.read_bounded(file)?;
            std::fs::create_dir_all(
                destination
                    .parent()
                    .ok_or_else(|| anyhow::anyhow!("missing destination parent"))?,
            )?;
            std::fs::write(&destination, bytes)?;
            if source.extension().is_some_and(|ext| ext == "rs") {
                self.rust.push(source.to_path_buf());
            }
        }
        Ok(())
    }

    fn read_bounded(&mut self, reader: impl std::io::Read) -> anyhow::Result<Vec<u8>> {
        use std::io::Read;
        let mut bytes = Vec::new();
        reader.take(self.bytes + 1).read_to_end(&mut bytes)?;
        self.charge_bytes(bytes.len() as u64)?;
        Ok(bytes)
    }

    fn write_generated(&mut self, path: &Path, staged: &Path, bytes: &[u8]) -> anyhow::Result<()> {
        let relative = path.strip_prefix(staged)?;
        if self.copied.insert(relative.to_path_buf()) {
            anyhow::ensure!(self.files > 0, "source file limit exceeded");
            self.files -= 1;
        }
        self.charge_bytes(bytes.len() as u64)?;
        std::fs::write(path, bytes)?;
        Ok(())
    }

    fn charge_bytes(&mut self, count: u64) -> anyhow::Result<()> {
        self.bytes = self
            .bytes
            .checked_sub(count)
            .ok_or_else(|| anyhow::anyhow!("source byte limit exceeded"))?;
        Ok(())
    }

    fn referenced_sources(&mut self, root: &Path, staged: &Path) -> anyhow::Result<()> {
        while let Some(source) = self.rust.pop() {
            let relative = source.strip_prefix(root)?;
            // Read the bounded copy, rather than a potentially growing source.
            let text = std::fs::read_to_string(staged.join(relative))?;
            let tokens = rust_tokens(&text)?;
            let parent = source
                .parent()
                .ok_or_else(|| anyhow::anyhow!("missing Rust source parent"))?;
            for (index, token) in tokens.iter().enumerate() {
                let mut referenced = None;
                if token == "path"
                    && index >= 2
                    && tokens[index - 2..index] == ["#", "["]
                    && tokens.get(index + 1).is_some_and(|s| s == "=")
                {
                    referenced = tokens
                        .get(index + 2)
                        .and_then(|s| s.strip_prefix('"'))
                        .map(PathBuf::from);
                } else if ["include", "include_str", "include_bytes"].contains(&token.as_str())
                    && tokens.get(index + 1).is_some_and(|s| s == "!")
                    && tokens
                        .get(index + 2)
                        .is_some_and(|s| ["(", "[", "{"].contains(&s.as_str()))
                {
                    referenced = tokens
                        .get(index + 3)
                        .and_then(|s| s.strip_prefix('"'))
                        .map(PathBuf::from);
                } else if token == "mod" && tokens.get(index + 2).is_some_and(|s| s == ";") {
                    if let Some(name) = tokens.get(index + 1) {
                        let base = if source.file_name().is_some_and(|s| {
                            ["mod.rs", "lib.rs", "main.rs"]
                                .iter()
                                .any(|name| s == *name)
                        }) {
                            parent.to_path_buf()
                        } else {
                            parent.join(
                                source
                                    .file_stem()
                                    .ok_or_else(|| anyhow::anyhow!("missing Rust source stem"))?,
                            )
                        };
                        for candidate in [
                            base.join(format!("{name}.rs")),
                            base.join(name).join("mod.rs"),
                        ] {
                            if candidate.is_file() {
                                self.copy_reference(&candidate, root, staged)?;
                            }
                        }
                    }
                }
                if let Some(path) = referenced {
                    anyhow::ensure!(path.is_relative(), "Rust source reference must be relative");
                    self.copy_reference(&parent.join(path), root, staged)?;
                }
            }
        }
        Ok(())
    }

    fn copy_reference(&mut self, path: &Path, root: &Path, staged: &Path) -> anyhow::Result<()> {
        let canonical = path.canonicalize()?;
        anyhow::ensure!(
            canonical.starts_with(root),
            "Rust source reference leaves the source root"
        );
        // Keep relative source identities while rejecting symlink aliases.
        let relative = path.strip_prefix(root)?;
        let mut normalized = root.to_path_buf();
        for part in relative.components() {
            match part {
                std::path::Component::ParentDir => {
                    normalized.pop();
                    anyhow::ensure!(
                        normalized.starts_with(root),
                        "Rust source reference leaves the source root"
                    );
                }
                std::path::Component::Normal(part) => {
                    normalized.push(part);
                    anyhow::ensure!(
                        !std::fs::symlink_metadata(&normalized)?
                            .file_type()
                            .is_symlink(),
                        "source reference crosses a symlink"
                    );
                }
                std::path::Component::CurDir => {}
                _ => anyhow::bail!("invalid source reference"),
            }
        }
        self.copy(&canonical, root, staged)
    }
}

/// Tokens needed for literal file references. Comments (including nested block
/// comments) and string contents remain separate from Rust identifiers.
fn rust_tokens(text: &str) -> anyhow::Result<Vec<String>> {
    let bytes = text.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"//") {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if bytes[i..].starts_with(b"/*") {
            i += 2;
            let mut depth = 1;
            while i < bytes.len() && depth > 0 {
                if bytes[i..].starts_with(b"/*") {
                    depth += 1;
                    i += 2;
                } else if bytes[i..].starts_with(b"*/") {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            anyhow::ensure!(depth == 0, "unterminated Rust comment");
        } else if bytes[i] == b'\'' {
            // Distinguish character literals from lifetime punctuation.
            let mut end = i + 1;
            if bytes.get(end) == Some(&b'\\') {
                end += 2;
                if bytes.get(i + 2) == Some(&b'u') && bytes.get(end) == Some(&b'{') {
                    while end < bytes.len() && bytes[end] != b'}' {
                        end += 1;
                    }
                    end += 1;
                } else if bytes.get(i + 2) == Some(&b'x') {
                    end += 2;
                }
            } else if let Some(ch) = text.get(end..).and_then(|s| s.chars().next()) {
                end += ch.len_utf8();
            }
            if bytes.get(end) == Some(&b'\'') {
                tokens.push("char-literal".into());
                i = end + 1;
            } else {
                tokens.push("'".into());
                i += 1;
            }
        } else if bytes[i] == b'"' {
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' {
                    i += 2;
                } else if bytes[i] == b'"' {
                    break;
                } else {
                    i += 1;
                }
            }
            anyhow::ensure!(i < bytes.len(), "unterminated Rust string");
            i += 1;
            // Rust paths use normal JSON-compatible string escapes. Other
            // literals are opaque and cannot be interpreted as file paths.
            let literal = serde_json::from_str::<String>(&text[start..i])
                .unwrap_or_else(|_| text[start + 1..i - 1].to_owned());
            tokens.push(format!("\"{literal}"));
        } else if (bytes[i] == b'r' && bytes.get(i + 1).is_some_and(|b| *b == b'#' || *b == b'"'))
            || (matches!(bytes[i], b'b' | b'c')
                && bytes.get(i + 1) == Some(&b'r')
                && bytes.get(i + 2).is_some_and(|b| *b == b'#' || *b == b'"'))
        {
            let prefixed = bytes[i] != b'r';
            let start = i + if prefixed { 2 } else { 1 };
            let mut quote = start;
            while bytes.get(quote) == Some(&b'#') {
                quote += 1;
            }
            if bytes.get(quote) != Some(&b'"') {
                tokens.push("r".into());
                i += 1;
                continue;
            }
            let end = format!("\"{}", "#".repeat(quote - start));
            let body = quote + 1;
            let offset = text[body..]
                .find(&end)
                .ok_or_else(|| anyhow::anyhow!("unterminated raw Rust string"))?;
            if prefixed {
                tokens.push("opaque-literal".into());
            } else {
                tokens.push(format!("\"{}", &text[body..body + offset]));
            }
            i = body + offset + end.len();
        } else if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            tokens.push(text[start..i].to_owned());
        } else {
            if !bytes[i].is_ascii_whitespace() {
                tokens.push((bytes[i] as char).to_string());
            }
            i += 1;
        }
    }
    Ok(tokens)
}

fn copy_dependency_workspaces(
    roots: &[PathBuf],
    workspace: &Path,
    common: &Path,
    destination: &Path,
    budget: &mut CopyBudget,
) -> anyhow::Result<()> {
    let mut visited = std::collections::BTreeSet::new();
    for package in roots.iter().filter(|p| !p.starts_with(workspace)) {
        let mut ancestor = Some(package.as_path());
        while let Some(path) = ancestor.filter(|p| p.starts_with(common) && *p != common) {
            let manifest_path = path.join("Cargo.toml");
            if manifest_path.is_file() {
                budget.copy(&manifest_path, common, destination)?;
                let staged = destination.join(manifest_path.strip_prefix(common)?);
                let mut manifest: toml::Value = toml::from_str(&std::fs::read_to_string(&staged)?)?;
                if let Some(config) = manifest
                    .get_mut("workspace")
                    .and_then(toml::Value::as_table_mut)
                {
                    if !visited.insert(path.to_path_buf()) {
                        break;
                    }
                    config.remove("default-members");
                    config.remove("exclude");
                    config.insert(
                        "members".into(),
                        toml::Value::Array(
                            roots
                                .iter()
                                .filter(|root| root.starts_with(path) && root.as_path() != path)
                                .map(|root| {
                                    Ok(toml::Value::String(
                                        root.strip_prefix(path)?.to_string_lossy().into_owned(),
                                    ))
                                })
                                .collect::<anyhow::Result<_>>()?,
                        ),
                    );
                    let config = config.clone();
                    if manifest.get("package").is_some() && roots.iter().any(|root| root == path) {
                        let table = manifest.as_table_mut().unwrap();
                        for key in ["profile", "patch", "replace"] {
                            table.remove(key);
                        }
                    } else {
                        let mut pruned = toml::Table::new();
                        pruned.insert("workspace".into(), toml::Value::Table(config));
                        manifest = toml::Value::Table(pruned);
                    }
                    budget.write_generated(
                        &staged,
                        destination,
                        toml::to_string(&manifest)?.as_bytes(),
                    )?;
                    break;
                }
            }
            ancestor = path.parent();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_fixture_home(test_name: &str, body: impl FnOnce()) {
        const CHILD: &str = "ELASTOS_STAGING_FIXTURE_CHILD";
        if std::env::var(CHILD).ok().as_deref() == Some(test_name) {
            body();
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        std::fs::create_dir(&home).unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([test_name, "--exact", "--nocapture"])
            .env(CHILD, test_name)
            .env("HOME", home)
            .env("CARGO_HOME", temp.path().join("external-cargo"))
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stdout}{stderr}");
        assert!(
            stdout.contains("1 passed"),
            "child selected no test: {stdout}"
        );
    }

    fn write_crate(path: &Path, name: &str, extra: &str, source: &str) {
        std::fs::create_dir_all(path.join("src")).unwrap();
        std::fs::write(
            path.join("Cargo.toml"),
            format!("[package]\nname='{name}'\nversion='0.1.0'\nedition='2021'\n{extra}\n"),
        )
        .unwrap();
        std::fs::write(path.join("src/lib.rs"), source).unwrap();
    }

    fn fixture_cargo(dir: &Path, command: &str) -> std::process::Output {
        std::process::Command::new(env!("CARGO"))
            .current_dir(dir)
            .args([command, "--offline", "--manifest-path"])
            .arg(dir.join("Cargo.toml"))
            .args(if command == "build" {
                &["--locked"][..]
            } else {
                &[][..]
            })
            .env("CARGO_TARGET_DIR", dir.join("target"))
            .env("CARGO_BUILD_BUILD_DIR", dir.join("target/build"))
            .env("CARGO_HOME", dir.join("cargo-home"))
            .env("HOME", dir.join("home"))
            .env("RUSTC", Path::new(env!("CARGO")).with_file_name("rustc"))
            .env_remove("RUSTC_WRAPPER")
            .env_remove("RUSTC_WORKSPACE_WRAPPER")
            .env_remove("CARGO_BUILD_RUSTFLAGS")
            .env_remove("RUSTFLAGS")
            .env_remove("CARGO_ENCODED_RUSTFLAGS")
            .output()
            .unwrap()
    }

    fn assert_cargo_ok(output: std::process::Output) {
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn staging_preserves_pin_from_common_and_above_common() {
        with_fixture_home(
            "build_cmd::prepare::tests::staging_preserves_pin_from_common_and_above_common",
            || {
                for above in [false, true] {
                    let temp = tempfile::tempdir().unwrap();
                    let checkout = temp.path().join("checkout");
                    let app = checkout.join("app");
                    let dep = checkout.join("dep");
                    write_crate(&app, "app", "[workspace]", "");
                    write_crate(&dep, "dep", "", "");
                    std::fs::write(app.join("Cargo.lock"), "version=4\n").unwrap();
                    let pin =
                        if above { temp.path() } else { &checkout }.join("rust-toolchain.toml");
                    let bytes = b"[toolchain]\nchannel='1.95.0'\n";
                    std::fs::write(&pin, bytes).unwrap();
                    let destination = temp.path().join("source");
                    let staged = stage(&app, &app, &[app.clone(), dep], &destination).unwrap();
                    let selected = find_toolchain_file(&staged).unwrap().unwrap();
                    assert!(selected
                        .path
                        .starts_with(destination.canonicalize().unwrap()));
                    assert_eq!(selected.channel, "1.95.0");
                    assert_eq!(std::fs::read(selected.path).unwrap(), bytes);
                }
            },
        );
    }

    #[test]
    fn virtual_workspace_external_dependency_builds_offline_locked() {
        with_fixture_home(
            "build_cmd::prepare::tests::virtual_workspace_external_dependency_builds_offline_locked",
            || {
                let temp = tempfile::tempdir().unwrap();
                let checkout = temp.path().join("checkout");
                let workspace = checkout.join("ws");
                let app = workspace.join("app");
                let dep = checkout.join("dep");
                write_crate(
                    &app,
                    "app",
                    "[dependencies]\ndep={path='../../dep'}",
                    "pub fn value() -> u8 { dep::value() }",
                );
                write_crate(&dep, "dep", "", "pub fn value() -> u8 { 7 }");
                std::fs::write(
                    workspace.join("Cargo.toml"),
                    "[workspace]\nmembers=['app']\nresolver='2'\n",
                )
                .unwrap();
                assert_cargo_ok(fixture_cargo(&app, "generate-lockfile"));
                let destination = temp.path().join("source");
                let staged = stage(&app, &workspace, &[app.clone(), dep], &destination).unwrap();
                assert_cargo_ok(fixture_cargo(&staged, "build"));
                assert!(!destination.join("ws/Cargo.toml").exists());
            },
        );
    }

    #[test]
    fn virtual_workspace_refuses_unexpected_top_level_tables() {
        with_fixture_home(
            "build_cmd::prepare::tests::virtual_workspace_refuses_unexpected_top_level_tables",
            || {
                let temp = tempfile::tempdir().unwrap();
                let workspace = temp.path().join("checkout/ws");
                let app = workspace.join("app");
                let dep = temp.path().join("checkout/dep");
                write_crate(&app, "app", "", "");
                write_crate(&dep, "dep", "", "");
                std::fs::write(
                    workspace.join("Cargo.toml"),
                    "[workspace]\nmembers=['app']\n[unexpected]\nflag=true\n",
                )
                .unwrap();
                std::fs::write(workspace.join("Cargo.lock"), "version=4\n").unwrap();
                let error = stage(
                    &app,
                    &workspace,
                    &[app.clone(), dep],
                    &temp.path().join("source"),
                )
                .unwrap_err();
                assert!(
                    error
                        .to_string()
                        .contains("unexpected virtual workspace tables"),
                    "{error}"
                );
            },
        );
    }

    #[test]
    fn dependency_workspace_preserves_root_package_and_selected_members() {
        with_fixture_home(
            "build_cmd::prepare::tests::dependency_workspace_preserves_root_package_and_selected_members",
            || {
                // Exercise a root reached on its own and together with its member.
                for selected_member in [false, true] {
                    let temp = tempfile::tempdir().unwrap();
                    let checkout = temp.path().join("checkout");
                    let app = checkout.join("app");
                    let dep = checkout.join("deps/ws");
                    let member = dep.join("sub");
                    write_crate(&member, "sub", "", "pub fn value() -> u8 { 3 }");
                    write_crate(&dep.join("unused"), "unused", "", "");
                    write_crate(&dep, "dep", "[workspace]\nmembers=['sub','unused']\n[features]\nextra=[]\n[dependencies]\nsub={path='sub'}", "pub fn value() -> u8 { sub::value() }");
                    let extra = if selected_member {
                        "\nsub={path='../deps/ws/sub'}"
                    } else {
                        ""
                    };
                    write_crate(
                        &app,
                        "app",
                        &format!("[workspace]\n[dependencies]\ndep={{path='../deps/ws'}}{extra}"),
                        "pub fn value() -> u8 { dep::value() }",
                    );
                    assert_cargo_ok(fixture_cargo(&app, "generate-lockfile"));
                    let destination = temp.path().join("source");
                    // sub is reachable through dep even when app does not select it directly.
                    let staged = stage(
                        &app,
                        &app,
                        &[app.clone(), dep.clone(), member.clone()],
                        &destination,
                    )
                    .unwrap();
                    assert_cargo_ok(fixture_cargo(&staged, "build"));
                    let manifest: toml::Value = toml::from_str(
                        &std::fs::read_to_string(destination.join("deps/ws/Cargo.toml")).unwrap(),
                    )
                    .unwrap();
                    assert!(manifest.get("package").is_some());
                    assert!(manifest.get("dependencies").is_some());
                    assert!(manifest.get("features").is_some());
                    assert_eq!(
                        manifest["workspace"]["members"].as_array().unwrap(),
                        &vec![toml::Value::String("sub".into())]
                    );
                    // An independent root without reachable members still needs pruning.
                    std::fs::write(dep.join("src/lib.rs"), "pub fn value() -> u8 { 3 }").unwrap();
                    let text = std::fs::read_to_string(dep.join("Cargo.toml"))
                        .unwrap()
                        .replace("[dependencies]\nsub={path='sub'}", "");
                    std::fs::write(dep.join("Cargo.toml"), text).unwrap();
                    if !selected_member {
                        assert_cargo_ok(fixture_cargo(&app, "generate-lockfile"));
                        let only_root = temp.path().join("only-root");
                        let staged = stage(&app, &app, &[app.clone(), dep], &only_root).unwrap();
                        let manifest: toml::Value = toml::from_str(
                            &std::fs::read_to_string(only_root.join("deps/ws/Cargo.toml")).unwrap(),
                        ).unwrap();
                        assert!(manifest["workspace"]["members"].as_array().unwrap().is_empty());
                        assert_cargo_ok(fixture_cargo(&staged, "build"));
                    }
                }
            },
        );
    }

    #[test]
    fn copy_budget_refuses_files_bytes_depth_and_extra_read_byte() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        let staged = temp.path().join("staged");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("a"), b"12345").unwrap();
        let mut bytes = CopyBudget {
            bytes: 4,
            ..Default::default()
        };
        assert!(bytes
            .copy(&root.join("a"), &root, &staged)
            .unwrap_err()
            .to_string()
            .contains("byte limit"));
        assert!(!staged.join("a").exists());
        // The bounded reader can return one byte beyond its remaining budget
        // when a file grows after its metadata was inspected.
        assert!(bytes
            .read_bounded(std::io::repeat(b'x'))
            .unwrap_err()
            .to_string()
            .contains("byte limit"));
        let mut files = CopyBudget {
            files: 1,
            ..Default::default()
        };
        assert!(files
            .copy(&root, &root, &staged)
            .unwrap_err()
            .to_string()
            .contains("file limit"));
        std::fs::create_dir(root.join("deep")).unwrap();
        std::fs::write(root.join("deep/b"), b"b").unwrap();
        let mut depth = CopyBudget {
            depth: 1,
            ..Default::default()
        };
        assert!(depth
            .copy(&root.join("deep/b"), &root, &staged)
            .unwrap_err()
            .to_string()
            .contains("depth limit"));
        let budget = CopyBudget::default();
        assert_eq!(
            (budget.files, budget.bytes, budget.depth),
            (4096, 64 << 20, 32)
        );
    }

    #[test]
    fn selected_package_copy_skips_build_outputs() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("crate");
        let staged = temp.path().join("source");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("lib.rs"), "pub fn value() {}\n").unwrap();
        for name in [
            ".git",
            ".cargo",
            "target",
            "target-build",
            "target-capsules",
            "node_modules",
        ] {
            std::fs::create_dir(root.join(name)).unwrap();
            let large = std::fs::File::create(root.join(name).join("large")).unwrap();
            large.set_len((64 << 20) + 1).unwrap();
        }
        let mut budget = CopyBudget::default();
        budget.copy(&root, &root, &staged).unwrap();
        assert!(staged.join("lib.rs").is_file());
        assert_eq!(std::fs::read_dir(&staged).unwrap().count(), 1);
        assert_eq!(
            budget.bytes,
            (64 << 20) - b"pub fn value() {}\n".len() as u64
        );
    }

    #[test]
    fn literal_scanner_ignores_comments_and_follows_transitive_modules() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        let dest = temp.path().join("source");
        std::fs::create_dir_all(root.join("app")).unwrap();
        std::fs::create_dir_all(root.join("shared")).unwrap();
        std::fs::write(
            root.join("app/lib.rs"),
            r##"
            // #[path = "missing.rs"] mod absent;
            /* nested /* include!("absent"); */ comment */
            const QUOTE: char = '"';
            #[path = r#"../shared/mod.rs"#] mod shared;
            const DATA: &str = include_str!("../data");
        "##,
        )
        .unwrap();
        std::fs::write(
            root.join("shared/mod.rs"),
            "mod markdown;\n#[cfg(test)] mod tests;\n",
        )
        .unwrap();
        std::fs::write(root.join("shared/markdown.rs"), "pub fn markdown() {}\n").unwrap();
        std::fs::write(root.join("shared/tests.rs"), "#[test] fn test() {}\n").unwrap();
        std::fs::write(root.join("data"), "data").unwrap();
        std::fs::write(root.join("unrelated"), "private").unwrap();
        let mut budget = CopyBudget::default();
        let root = root.canonicalize().unwrap();
        budget.copy(&root.join("app"), &root, &dest).unwrap();
        budget.referenced_sources(&root, &dest).unwrap();
        for path in [
            "shared/mod.rs",
            "shared/markdown.rs",
            "shared/tests.rs",
            "data",
        ] {
            assert_eq!(
                std::fs::read(root.join(path)).unwrap(),
                std::fs::read(dest.join(path)).unwrap()
            );
        }
        assert!(!dest.join("unrelated").exists());
    }

    #[test]
    fn raw_byte_and_c_strings_are_opaque() {
        for prefix in ["b", "c", ""] {
            let text = format!("{prefix}r#\"\\\"#; include_str!(\"kept.txt\")");
            let tokens = rust_tokens(&text).unwrap();
            assert_eq!(
                tokens
                    .iter()
                    .filter(|token| *token == "include_str")
                    .count(),
                1
            );
            assert!(tokens.contains(&"\"kept.txt".to_owned()));
        }
    }

    #[test]
    fn bare_relative_staging_destination_uses_caller_directory() {
        with_fixture_home(
            "build_cmd::prepare::tests::bare_relative_staging_destination_uses_caller_directory",
            || {
                let temp = tempfile::tempdir().unwrap();
                let root = temp.path().canonicalize().unwrap().join("checkout");
                let app = root.join("app");
                let dep = root.join("dep");
                write_crate(&app, "app", "[workspace]", "");
                write_crate(&dep, "dep", "[workspace]", "");
                std::fs::write(app.join("Cargo.lock"), "version = 4\n").unwrap();
                std::env::set_current_dir(temp.path()).unwrap();
                assert_eq!(
                    stage(&app, &app, &[app.clone(), dep], Path::new("source")).unwrap(),
                    temp.path().canonicalize().unwrap().join("source/app")
                );
            },
        );
    }

    #[test]
    fn reference_cannot_dip_above_root_then_reenter() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap().join("root");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("data"), "kept").unwrap();
        assert!(CopyBudget::default()
            .copy_reference(
                &root.join("../root/data"),
                &root,
                &temp.path().join("staged")
            )
            .is_err());
    }

    #[test]
    fn referenced_sources_refuse_escapes_and_symlinks() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("root");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(temp.path().join("outside"), "private").unwrap();
        let mut budget = CopyBudget::default();
        assert!(budget
            .copy_reference(&root.join("../outside"), &root, &temp.path().join("staged"))
            .is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(temp.path().join("outside"), root.join("link")).unwrap();
            assert!(budget
                .copy(&root.join("link"), &root, &temp.path().join("staged"))
                .is_err());
        }
    }

    #[test]
    #[cfg(unix)]
    fn stage_refuses_a_destination_alias_inside_the_source_root() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("checkout");
        let app = root.join("app");
        let dep = root.join("dep");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::create_dir(&dep).unwrap();
        let alias = temp.path().join("alias");
        std::os::unix::fs::symlink(&root, &alias).unwrap();
        let error = stage(&app, &app, &[app.clone(), dep], &alias.join("source"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("bounded source root"), "{error}");
        assert!(!root.join("source").exists());
    }

    #[test]
    fn staged_and_unstaged_workspace_wasm_are_byte_identical() {
        let _guard = super::super::tests::build_lock();
        // Zero registry dependencies: this test uses only the installed wasm
        // standard library. Both builds use the same virtual workspace shape.
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("checkout");
        let app = root.join("app");
        let dep = root.join("deps/dep");
        for path in [app.join("src"), dep.join("src"), root.join("shared")] {
            std::fs::create_dir_all(path).unwrap();
        }
        std::fs::write(app.join("Cargo.toml"), "[package]\nname='parity-app'\nversion='0.1.0'\nedition='2021'\n[workspace]\n[lib]\ncrate-type=['cdylib']\n[dependencies]\nparity-dep={path='../deps/dep'}\n[profile.release]\nopt-level='s'\n").unwrap();
        std::fs::write(
            dep.join("Cargo.toml"),
            "[package]\nname='parity-dep'\nversion.workspace=true\nedition='2021'\n",
        )
        .unwrap();
        std::fs::write(
            root.join("deps/Cargo.toml"),
            "[workspace]\nmembers=['dep', 'unrelated']\n[workspace.package]\nversion='0.1.0'\n",
        )
        .unwrap();
        std::fs::write(
            app.join("src/lib.rs"),
            "#[no_mangle]\npub extern \"C\" fn value() -> usize { parity_dep::value() }\n",
        )
        .unwrap();
        std::fs::write(dep.join("src/lib.rs"), "#[path=\"../../../shared/mod.rs\"] mod shared;\npub fn value() -> usize { shared::value() }\n").unwrap();
        std::fs::write(
            root.join("shared/mod.rs"),
            "mod inner;\npub fn value() -> usize { inner::value() }\n",
        )
        .unwrap();
        std::fs::write(
            root.join("shared/inner.rs"),
            "pub fn value() -> usize { file!().len() }\n",
        )
        .unwrap();
        std::fs::write(app.join("Cargo.lock"), "version = 4\n[[package]]\nname = \"parity-app\"\nversion = \"0.1.0\"\ndependencies = [\"parity-dep\"]\n[[package]]\nname = \"parity-dep\"\nversion = \"0.1.0\"\n").unwrap();
        let staged_root = temp.path().join("source");
        let staged_app = stage(&app, &app, &[app.clone(), dep], &staged_root).unwrap();
        assert_ne!(staged_app, app);
        let control = temp.path().join("control");
        // Build an independent root workspace from the original inputs. Its
        // unselected dependency member exists here and is pruned only by stage.
        for path in [
            "app/Cargo.toml",
            "app/src/lib.rs",
            "deps/Cargo.toml",
            "deps/dep/Cargo.toml",
            "deps/dep/src/lib.rs",
            "shared/mod.rs",
            "shared/inner.rs",
        ] {
            let output = control.join(path);
            std::fs::create_dir_all(output.parent().unwrap()).unwrap();
            std::fs::copy(root.join(path), output).unwrap();
        }
        let app_manifest = std::fs::read_to_string(control.join("app/Cargo.toml"))
            .unwrap()
            .replace("[workspace]\n", "");
        std::fs::write(control.join("app/Cargo.toml"), app_manifest).unwrap();
        std::fs::write(control.join("Cargo.toml"), "[workspace]\nmembers=['app']\nexclude=['deps/dep']\nresolver='2'\n[profile.release]\nopt-level='s'\n").unwrap();
        std::fs::copy(app.join("Cargo.lock"), control.join("Cargo.lock")).unwrap();
        std::fs::create_dir_all(control.join("deps/unrelated/src")).unwrap();
        std::fs::write(
            control.join("deps/unrelated/Cargo.toml"),
            "[package]\nname='unrelated'\nversion='0.1.0'\n",
        )
        .unwrap();
        std::fs::write(control.join("deps/unrelated/src/lib.rs"), "").unwrap();
        let mut artifacts = Vec::new();
        for (base, manifest) in [
            (&staged_root, staged_app.join("Cargo.toml")),
            (&control, control.join("app/Cargo.toml")),
        ] {
            let target = tempfile::tempdir().unwrap();
            let (flags, _) = super::super::remap_rustflags().unwrap();
            let mut flags: Vec<_> = flags.split('\u{1f}').map(str::to_owned).collect();
            flags[2] =
                super::super::remap_prefix(base.to_str().unwrap(), super::super::REMAP_SOURCE_ROOT)
                    .unwrap();
            let output = super::super::cargo(base)
                .unwrap()
                .args([
                    "build",
                    "--offline",
                    "--locked",
                    "--release",
                    "--target",
                    super::super::TARGET,
                    "--manifest-path",
                ])
                .arg(manifest)
                .env("CARGO_ENCODED_RUSTFLAGS", flags.join("\u{1f}"))
                .env("CARGO_INCREMENTAL", "0")
                .env("CARGO_TARGET_DIR", target.path())
                .env("CARGO_BUILD_TARGET_DIR", target.path())
                .env("CARGO_BUILD_BUILD_DIR", target.path().join("build"))
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let bytes = std::fs::read(
                target
                    .path()
                    .join(super::super::TARGET)
                    .join("release/parity_app.wasm"),
            )
            .unwrap();
            for path in [base, &root] {
                assert!(memchr::memmem::find(&bytes, path.to_str().unwrap().as_bytes()).is_none());
            }
            artifacts.push(bytes);
        }
        assert_eq!(
            artifacts[0], artifacts[1],
            "staging changed compiled source identities"
        );
    }
}
