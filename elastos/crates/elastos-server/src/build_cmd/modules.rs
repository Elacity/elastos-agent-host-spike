//! Capsule build policy shared with the standalone componentizer.
//! Only the platform-specific, no-follow file open is supplied by the caller.

use elastos_module_record::MAX_DEPENDENCIES;
use std::path::{Path, PathBuf};

pub(super) const MAX_BYTES: u64 = 64 * 1024 * 1024;

pub(super) type Modules = std::collections::BTreeMap<String, Vec<u8>>;

pub(super) fn module_name(leaf: &std::ffi::OsStr) -> anyhow::Result<&str> {
    use anyhow::Context;
    let leaf = leaf.to_str().context("module file name must be UTF-8")?;
    let name = leaf.strip_suffix(".wasm").unwrap_or_default();
    anyhow::ensure!(
        (1..=128).contains(&name.len())
            && !name.starts_with('.')
            && !name.ends_with('.')
            && !name.contains("..")
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
        "invalid module file name: {leaf}"
    );
    Ok(name)
}

pub(super) fn collect(
    dir: &Path,
    open: impl Fn(&Path) -> anyhow::Result<std::fs::File>,
) -> anyhow::Result<Modules> {
    use anyhow::Context;
    use std::io::Read;

    let root = dir.join("modules");
    let mut modules = Modules::new();
    match std::fs::symlink_metadata(&root) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(modules),
        Err(e) => return Err(e.into()),
        Ok(meta) => anyhow::ensure!(meta.is_dir(), "modules must be a directory without links"),
    }
    let mut left = MAX_BYTES;
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        let leaf = entry.file_name();
        let name = module_name(&leaf)?;
        anyhow::ensure!(
            modules.len() < MAX_DEPENDENCIES,
            "too many module dependencies"
        );
        let path = Path::new("modules").join(&leaf);
        let regular = || format!("modules/{name}.wasm must be a regular file");
        anyhow::ensure!(entry.file_type()?.is_file(), regular());
        let file = open(&path)?;
        let meta = file.metadata()?;
        anyhow::ensure!(meta.is_file(), regular());
        left = left
            .checked_sub(meta.len())
            .context("bundle exceeds byte budget")?;
        let mut bytes = Vec::new();
        file.take(meta.len() + 1).read_to_end(&mut bytes)?;
        anyhow::ensure!(
            bytes.len() as u64 == meta.len(),
            "modules/{name}.wasm changed during build"
        );
        anyhow::ensure!(
            modules.insert(name.to_owned(), bytes).is_none(),
            "duplicate module: {name}"
        );
    }
    Ok(modules)
}

/// The Runtime's limits, told to the author at build time.
pub(super) fn check_sizes(modules: &Modules) -> anyhow::Result<()> {
    use elastos_module_record::{MAX_DEPENDENCIES_BYTES, MAX_DEPENDENCY_BYTES};
    for (name, bytes) in modules {
        anyhow::ensure!(
            (1..=MAX_DEPENDENCY_BYTES).contains(&bytes.len()),
            "modules/{name}.wasm must have 1 to {MAX_DEPENDENCY_BYTES} bytes"
        );
    }
    anyhow::ensure!(
        modules.values().map(Vec::len).sum::<usize>() <= MAX_DEPENDENCIES_BYTES,
        "the files in modules pass {MAX_DEPENDENCIES_BYTES} bytes together"
    );
    Ok(())
}

pub(super) fn check_paths(modules: &Modules, forbidden_paths: &[String]) -> anyhow::Result<()> {
    for (name, bytes) in modules {
        scan_forbidden_host_paths(bytes, forbidden_paths)
            .map_err(|_| anyhow::anyhow!("module {name} contains an unremapped host path"))?;
    }
    Ok(())
}

pub(super) fn scan_forbidden_host_paths(
    component: &[u8],
    forbidden_paths: &[String],
) -> anyhow::Result<()> {
    for path in forbidden_paths {
        if memchr::memmem::find(component, path.as_bytes()).is_some() {
            anyhow::bail!("emitted component contains an unremapped host path");
        }
    }
    Ok(())
}

pub(super) fn path_text(path: &Path) -> anyhow::Result<String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| anyhow::anyhow!("cannot remap a non-UTF-8 build path"))
}

/// Use the compiler's working directory to resolve relative environment paths.
/// The script can put the guest target outside its private scratch directory.
pub(super) fn remaps(
    home: PathBuf,
    base: &Path,
    [dir, source, sysroot, target_dir, scratch]: [&Path; 5],
) -> anyhow::Result<(String, Vec<String>)> {
    let host_dir = |key, default| {
        std::env::var_os(key)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or(default)
    };
    // rustc uses the last matching prefix. Put the specific build paths last.
    let mut flags = Vec::new();
    // Even a partially remapped path such as /scratch/.tmpXYZ retains this name.
    let scratch_name = scratch
        .file_name()
        .ok_or_else(|| anyhow::anyhow!("missing scratch directory name"))?;
    let mut forbidden_paths = vec![path_text(Path::new(scratch_name))?];
    for (path, to) in [
        (home.clone(), "/home/builder"),
        (host_dir("TMPDIR", std::env::temp_dir()), "/scratch"),
        (host_dir("RUSTUP_HOME", home.join(".rustup")), "/rustup"),
        (host_dir("CARGO_HOME", home.join(".cargo")), "/cargo"),
        (source.to_owned(), "/src/elastos-runtime"),
        (sysroot.to_owned(), "/rust"),
        (dir.to_owned(), "/workspace"),
        (scratch.to_owned(), "/target"),
        // Cargo also puts dependency OUT_DIRs under this directory.
        (target_dir.to_owned(), "/target"),
    ] {
        // A lexical prefix can still be embedded when the directory is absent.
        let canonical = base.join(&path).canonicalize().ok();
        for alias in std::iter::once(&path).chain(canonical.as_ref()) {
            let text = path_text(alias)?;
            let from = text.trim_end_matches(std::path::is_separator);
            let flag = remap_prefix(from, to)?;
            if flags.last() != Some(&flag) {
                flags.push(flag);
                forbidden_paths.push(from.to_owned());
            }
        }
    }
    flags.extend(["-Cdebuginfo=0".into(), "-Cstrip=symbols".into()]);
    Ok((flags.join("\u{1f}"), forbidden_paths))
}

fn remap_prefix(from: &str, to: &str) -> anyhow::Result<String> {
    if from.is_empty()
        || to.is_empty()
        || from.contains(['=', '\u{1f}'])
        || to.contains(['=', '\u{1f}'])
    {
        anyhow::bail!("remap path for {to} cannot be encoded");
    }
    Ok(format!("--remap-path-prefix={from}={to}"))
}
