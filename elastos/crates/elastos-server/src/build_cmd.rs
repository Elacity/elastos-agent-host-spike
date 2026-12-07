//! `elastos build-capsule`: build a Bus v2 capsule without a Runtime checkout.

use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

use elastos_common::{
    CapsuleExecution, CapsuleManifest, CapsuleRuntimeAbi, ELASTOS_BUS_V2_CONTRACT,
};
use sha2::{Digest, Sha256};

mod encode;

const WIT_FILE: &str = "wit/elastos-bus-v2.wit";
const BUS_V2_WIT: &[u8] = include_bytes!("../../../wit-bus-v2/elastos-bus-v2.wit");
const TARGET: &str = "wasm32-unknown-unknown";

pub fn run(dir: PathBuf) -> anyhow::Result<()> {
    let dir = dir.canonicalize()?;
    let entry = checked_entry(&dir)?;
    contained_output(&dir, &entry)?;
    // One byte past the embedded contract is enough to tell a longer file
    // from a match, and the read stops there.
    // A missing file is a contract mismatch. Permission errors and other I/O
    // failures stay visible; masking them would hide a file the build could
    // not read.
    match read_capsule_wit(&dir) {
        Ok(bytes) if bytes.as_slice() == BUS_V2_WIT => {}
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(err.into()),
        Ok(_) | Err(_) => {
            anyhow::bail!("{WIT_FILE} does not match the embedded Bus v2 WIT");
        }
    }
    let cdylib = one_cdylib(&dir)?;
    let scratch = tempfile::tempdir()?;
    let target_dir = scratch.path().canonicalize()?;
    if target_dir.starts_with(&dir) {
        anyhow::bail!("the build directory must stay outside the capsule");
    }
    let (rustflags, paths) = remap_rustflags()?;
    let built = cargo(&dir)
        .args([
            "build",
            "--locked",
            "--lib",
            "--target",
            TARGET,
            "--release",
            "--manifest-path",
        ])
        .arg(dir.join("Cargo.toml"))
        .env("CARGO_ENCODED_RUSTFLAGS", rustflags)
        .env("CARGO_TARGET_DIR", &target_dir)
        .env("CARGO_INCREMENTAL", "0")
        .env("SOURCE_DATE_EPOCH", "0")
        .output()?;
    if !built.status.success() {
        return Err(cargo_failed("build", &built));
    }
    let core_path = target_dir
        .join(TARGET)
        .join("release")
        .join(format!("{cdylib}.wasm"));
    let core = std::fs::read(&core_path)
        .map_err(|_| anyhow::anyhow!("missing built core module {}", core_path.display()))?;
    let component = encode::componentize_core(&core, Some(ELASTOS_BUS_V2_CONTRACT))?;
    check_no_host_paths(&component, &dir, &paths)?;
    let out = write_component(&dir, &entry, &component)?;
    println!(
        "{}  {}",
        hex::encode(Sha256::digest(&component)),
        out.display()
    );
    Ok(())
}

/// Require a real capsule-local directory and pin it while opening the WIT.
fn read_capsule_wit(dir: &Path) -> std::io::Result<Vec<u8>> {
    let wit_dir = dir.join("wit");
    if !std::fs::symlink_metadata(&wit_dir)?.file_type().is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "wit is not a directory",
        ));
    }
    // Keep the regular-file gate before opening the final entry.
    if !std::fs::symlink_metadata(dir.join(WIT_FILE))?
        .file_type()
        .is_file()
    {
        return Err(wit_not_file());
    }
    #[cfg(unix)]
    {
        use std::os::fd::{AsRawFd, FromRawFd};
        use std::os::unix::fs::OpenOptionsExt;
        let directory = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(&wit_dir)?;
        // SAFETY: the directory descriptor stays open and the filename is a
        // NUL-terminated constant. openat returns an owned descriptor.
        let fd = unsafe {
            libc::openat(
                directory.as_raw_fd(),
                c"elastos-bus-v2.wit".as_ptr(),
                libc::O_RDONLY | libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            let err = std::io::Error::last_os_error();
            return Err(if err.raw_os_error() == Some(libc::ELOOP) {
                wit_not_file()
            } else {
                err
            });
        }
        // SAFETY: fd is a newly opened descriptor; this File owns it once.
        read_wit_file(unsafe { std::fs::File::from_raw_fd(fd) })
    }
    #[cfg(not(unix))]
    read_wit(&dir.join(WIT_FILE))
}

/// Read a bare WIT file for non-Unix builds and the bounded-read test.
#[cfg(any(not(unix), test))]
fn read_wit(path: &Path) -> std::io::Result<Vec<u8>> {
    if !std::fs::symlink_metadata(path)?.file_type().is_file() {
        return Err(wit_not_file());
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    read_wit_file(options.open(path)?)
}

/// Reads at most one byte past the embedded contract; FIFOs cannot block.
fn read_wit_file(file: std::fs::File) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    if !file.metadata()?.is_file() {
        return Err(wit_not_file());
    }
    let mut bytes = Vec::new();
    file.take((BUS_V2_WIT.len() + 1) as u64)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn wit_not_file() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        format!("{WIT_FILE} is not a regular file"),
    )
}

fn checked_entry(dir: &Path) -> anyhow::Result<PathBuf> {
    let bytes = elastos_common::capsule_manifest_file::read(&dir.join("capsule.json"))?;
    let manifest: CapsuleManifest = serde_json::from_slice(&bytes)?;
    if manifest.runtime_abi != Some(CapsuleRuntimeAbi::ElastosComponentV1) {
        anyhow::bail!("manifest runtime_abi must be elastos.component/v1");
    }
    if manifest.execution != Some(CapsuleExecution::Component) {
        anyhow::bail!("manifest execution must be component");
    }
    if manifest.bus_contract.as_deref() != Some(ELASTOS_BUS_V2_CONTRACT) {
        anyhow::bail!("manifest bus_contract must be {ELASTOS_BUS_V2_CONTRACT}");
    }
    let entry = Path::new(&manifest.entrypoint);
    let outside = !manifest.entrypoint.ends_with(".component.wasm")
        || entry.is_absolute()
        || entry
            .components()
            .any(|part| !matches!(part, Component::Normal(_) | Component::CurDir));
    if outside {
        anyhow::bail!(
            "entrypoint {} must stay within the capsule directory",
            manifest.entrypoint
        );
    }
    manifest.validate().map_err(anyhow::Error::msg)?;
    Ok(entry.to_path_buf())
}

/// The entrypoint resolved under `dir`. A symlink on that path can point
/// outside the capsule, so this refuses one before any byte is written.
fn contained_output(dir: &Path, entry: &Path) -> anyhow::Result<PathBuf> {
    let dir = dir.canonicalize()?;
    let parts = entry_parts(entry)?;
    let mut cursor = dir.clone();
    for (index, name) in parts.iter().enumerate() {
        cursor.push(name);
        let last = index + 1 == parts.len();
        match std::fs::symlink_metadata(&cursor) {
            Ok(meta) if meta.file_type().is_symlink() => {
                anyhow::bail!(
                    "entrypoint {} is a symlink; refusing to write outside the capsule directory",
                    entry.display()
                );
            }
            Ok(meta) if meta.is_dir() => {
                if last {
                    anyhow::bail!(
                        "entrypoint {} must stay within the capsule directory",
                        entry.display()
                    );
                }
            }
            Ok(meta) if meta.is_file() => {
                if !last {
                    anyhow::bail!(
                        "entrypoint {} must stay within the capsule directory",
                        entry.display()
                    );
                }
            }
            Ok(_) => anyhow::bail!(
                "entrypoint {} must stay within the capsule directory",
                entry.display()
            ),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                let out = if last {
                    cursor.clone()
                } else {
                    dir.join(entry)
                };
                return parent_stays_inside(&dir, entry, &out);
            }
            Err(err) => return Err(err.into()),
        }
    }
    parent_stays_inside(&dir, entry, &cursor)
}

fn entry_parts(entry: &Path) -> anyhow::Result<Vec<std::ffi::OsString>> {
    let mut parts = Vec::new();
    for part in entry.components() {
        match part {
            Component::CurDir => {}
            Component::Normal(name) => parts.push(name.to_os_string()),
            _ => anyhow::bail!(
                "entrypoint {} must stay within the capsule directory",
                entry.display()
            ),
        }
    }
    if parts.is_empty() {
        anyhow::bail!(
            "entrypoint {} must stay within the capsule directory",
            entry.display()
        );
    }
    Ok(parts)
}

fn parent_stays_inside(dir: &Path, entry: &Path, out: &Path) -> anyhow::Result<PathBuf> {
    if !out.starts_with(dir) {
        anyhow::bail!(
            "entrypoint {} must stay within the capsule directory",
            entry.display()
        );
    }
    let Some(parent) = out.parent() else {
        anyhow::bail!(
            "entrypoint {} must stay within the capsule directory",
            entry.display()
        );
    };
    match std::fs::symlink_metadata(parent) {
        Ok(meta) if meta.file_type().is_symlink() => anyhow::bail!(
            "entrypoint {} is a symlink; refusing to write outside the capsule directory",
            entry.display()
        ),
        Ok(meta) if meta.is_dir() => {
            let canonical_parent = parent.canonicalize()?;
            if canonical_parent != *dir && !canonical_parent.starts_with(dir) {
                anyhow::bail!(
                    "entrypoint {} must stay within the capsule directory",
                    entry.display()
                );
            }
        }
        Ok(_) => anyhow::bail!(
            "entrypoint {} must stay within the capsule directory",
            entry.display()
        ),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err.into()),
    }
    Ok(out.to_path_buf())
}

fn create_missing_parents(dir: &Path, entry: &Path) -> anyhow::Result<()> {
    let parts = entry_parts(entry)?;
    let mut cursor = dir.to_path_buf();
    for name in parts.iter().take(parts.len().saturating_sub(1)) {
        cursor.push(name);
        match std::fs::symlink_metadata(&cursor) {
            Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
                anyhow::bail!(
                    "entrypoint {} is a symlink; refusing to write outside the capsule directory",
                    entry.display()
                );
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                if let Err(create_err) = std::fs::create_dir(&cursor) {
                    match std::fs::symlink_metadata(&cursor) {
                        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {}
                        _ => return Err(create_err.into()),
                    }
                }
            }
            Err(err) => return Err(err.into()),
        }
    }
    Ok(())
}

fn write_component(dir: &Path, entry: &Path, bytes: &[u8]) -> anyhow::Result<PathBuf> {
    contained_output(dir, entry)?;
    create_missing_parents(dir, entry)?;
    let out = contained_output(dir, entry)?;
    write_without_following(&out, bytes)?;
    Ok(out)
}

fn write_without_following(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    if is_symlink(path)? {
        anyhow::bail!(
            "entrypoint {} is a symlink; refusing to write outside the capsule directory",
            path.display()
        );
    }
    let parent = path.parent().ok_or_else(|| {
        anyhow::anyhow!(
            "entrypoint {} must stay within the capsule directory",
            path.display()
        )
    })?;
    let tmp_path = entry_temp_path(parent);
    let mut remove_tmp = RemoveFile {
        path: &tmp_path,
        keep: false,
    };
    {
        use std::io::Write;
        let mut file = open_created(&tmp_path)?;
        file.write_all(bytes)?;
    }
    if is_symlink(path)? {
        anyhow::bail!(
            "entrypoint {} is a symlink; refusing to write outside the capsule directory",
            path.display()
        );
    }
    std::fs::rename(&tmp_path, path)?;
    remove_tmp.keep = true;
    Ok(())
}

fn is_symlink(path: &Path) -> std::io::Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => Ok(meta.file_type().is_symlink()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

fn entry_temp_path(parent: &Path) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static TICK: AtomicU64 = AtomicU64::new(0);
    let tick = TICK.fetch_add(1, Ordering::Relaxed);
    parent.join(format!(
        ".capsule-entrypoint-{}-{tick}.tmp",
        std::process::id()
    ))
}

fn open_created(path: &Path) -> std::io::Result<std::fs::File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
    }
    #[cfg(not(unix))]
    {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
    }
}

struct RemoveFile<'a> {
    path: &'a Path,
    keep: bool,
}

impl Drop for RemoveFile<'_> {
    fn drop(&mut self) {
        if !self.keep {
            let _ = std::fs::remove_file(self.path);
        }
    }
}

fn one_cdylib(dir: &Path) -> anyhow::Result<String> {
    let manifest = dir.join("Cargo.toml").canonicalize()?;
    let output = cargo(dir)
        .args([
            "metadata",
            "--no-deps",
            "--format-version",
            "1",
            "--manifest-path",
        ])
        .arg(&manifest)
        .output()?;
    if !output.status.success() {
        return Err(cargo_failed("metadata", &output));
    }
    let meta: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    let package = meta["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|package| {
            package["manifest_path"].as_str().is_some_and(|path| {
                let recorded = Path::new(path);
                recorded == manifest || recorded.canonicalize().ok().as_deref() == Some(&manifest)
            })
        })
        .ok_or_else(|| anyhow::anyhow!("component Cargo package not found in metadata"))?;
    let mut names = package["targets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|target| {
            target["crate_types"]
                .as_array()
                .is_some_and(|types| types.iter().any(|kind| kind == "cdylib"))
        });
    let Some(name) = names.next().and_then(|target| target["name"].as_str()) else {
        anyhow::bail!("component crate must expose exactly one cdylib target");
    };
    if names.next().is_some() {
        anyhow::bail!("component crate must expose exactly one cdylib target");
    }
    Ok(name.replace('-', "_"))
}

fn cargo(dir: &Path) -> Command {
    let mut command = Command::new("cargo");
    command
        .current_dir(dir)
        .stdin(Stdio::null())
        .env("RUSTUP_AUTO_INSTALL", "0")
        .env_remove("CARGO_ENCODED_RUSTFLAGS");
    command
}

/// The four `--remap-path-prefix` flags from `scripts/build-component-capsule.sh`,
/// joined the way Cargo reads `CARGO_ENCODED_RUSTFLAGS`.
fn remap_rustflags() -> anyhow::Result<(String, RemapPaths)> {
    remap_rustflags_with(home_folder)
}

const REMAP_HOME: &str = "/home/builder";
const REMAP_CARGO: &str = "/cargo";
const REMAP_SOURCE_ROOT: &str = "/src/elastos-runtime";
const REMAP_SYSROOT: &str = "/rust";
const REMAP_DESTINATIONS: [&str; 4] = [REMAP_HOME, REMAP_CARGO, REMAP_SOURCE_ROOT, REMAP_SYSROOT];

fn remap_rustflags_with(
    resolve_home: impl FnOnce() -> anyhow::Result<String>,
) -> anyhow::Result<(String, RemapPaths)> {
    let home = resolve_home()?;
    let cargo_home = env_text("CARGO_HOME").unwrap_or_else(|| {
        let mut path = PathBuf::from(&home);
        path.push(".cargo");
        path.into_os_string().into_string().unwrap_or_default()
    });
    let paths = RemapPaths {
        home,
        cargo_home,
        source_root: source_root()?,
        sysroot: rustc_sysroot()?,
    };
    let flags = [
        remap_prefix(&paths.home, REMAP_HOME)?,
        remap_prefix(&paths.cargo_home, REMAP_CARGO)?,
        remap_prefix(&paths.source_root, REMAP_SOURCE_ROOT)?,
        remap_prefix(&paths.sysroot, REMAP_SYSROOT)?,
    ];
    Ok((flags.join("\u{1f}"), paths))
}

#[derive(Debug)]
struct RemapPaths {
    home: String,
    cargo_home: String,
    source_root: String,
    sysroot: String,
}

/// All callers share this final byte check before the output is written.
fn check_no_host_paths(component: &[u8], dir: &Path, paths: &RemapPaths) -> anyhow::Result<()> {
    let capsule = dir.canonicalize()?;
    let capsule = capsule
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("capsule path is not UTF-8"))?;
    check_no_host_paths_for_capsule(component, capsule, paths)
}

fn under_remap_destination(path: &str) -> bool {
    REMAP_DESTINATIONS.iter().any(|dest| {
        path == *dest
            || path
                .strip_prefix(dest)
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

fn check_no_host_paths_for_capsule(
    component: &[u8],
    capsule: &str,
    paths: &RemapPaths,
) -> anyhow::Result<()> {
    let capsule_prefix = if under_remap_destination(capsule) {
        ""
    } else {
        capsule
    };
    for (label, prefix, destination) in [
        ("source root", paths.source_root.as_str(), REMAP_SOURCE_ROOT),
        ("home", paths.home.as_str(), REMAP_HOME),
        ("cargo home", paths.cargo_home.as_str(), REMAP_CARGO),
        ("sysroot", paths.sysroot.as_str(), REMAP_SYSROOT),
        ("capsule directory", capsule_prefix, ""),
    ] {
        if !prefix.is_empty()
            && prefix != "/"
            && prefix != destination
            && memchr::memmem::find(component, prefix.as_bytes()).is_some()
        {
            anyhow::bail!("component contains an unremapped host path: {label}");
        }
    }
    Ok(())
}

fn env_text(key: &str) -> Option<String> {
    std::env::var(key).ok().filter(|value| !value.is_empty())
}

/// Folder the path remap starts from.
///
/// `HOME` is that folder when a caller set it. The account home is only the
/// fallback, and it is the same fallback the build test uses.
fn home_folder() -> anyhow::Result<String> {
    let home = match std::env::var("HOME") {
        Ok(value) => Some(value).filter(|value| !value.is_empty()),
        Err(std::env::VarError::NotPresent) => None,
        Err(std::env::VarError::NotUnicode(_)) => {
            anyhow::bail!(
                "HOME is not UTF-8; refusing to build a capsule that could embed a home path"
            )
        }
    };
    home_folder_with(home, account_home)
}

fn home_folder_with(
    env_home: Option<String>,
    fallback: impl FnOnce() -> Option<String>,
) -> anyhow::Result<String> {
    env_home.or_else(fallback).ok_or_else(|| {
        anyhow::anyhow!("HOME is unset; refusing to build a capsule that could embed a home path")
    })
}

fn account_home() -> Option<String> {
    // Unix falls back to passwd when HOME is unset/empty; Windows uses the profile folder.
    let path = dirs::home_dir()?;
    let text = path.into_os_string().into_string().ok()?;
    (!text.is_empty()).then_some(text)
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

/// Lexical repository root of this binary. The path does not have to exist:
/// `build-capsule` remaps it as a string prefix, the same way the shell
/// builder remaps its checkout.
fn source_root() -> anyhow::Result<String> {
    let root = lexical_normal(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.."));
    if !root.is_absolute() {
        anyhow::bail!("runtime source root cannot be remapped");
    }
    root.into_os_string()
        .into_string()
        .map_err(|_| anyhow::anyhow!("runtime source root cannot be remapped"))
}

fn lexical_normal(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// The compiler sysroot at capsule-build time.
fn rustc_sysroot() -> anyhow::Result<String> {
    let output = std::process::Command::new("rustc")
        .args(["--print", "sysroot"])
        .env("RUSTUP_AUTO_INSTALL", "0")
        .stdin(Stdio::null())
        .output()
        .map_err(|err| anyhow::anyhow!("rustc --print sysroot failed to start: {err}"))?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr);
        let detail = detail.trim();
        anyhow::bail!("rustc --print sysroot failed: {detail}");
    }
    let sysroot = String::from_utf8(output.stdout)
        .map_err(|_| anyhow::anyhow!("rustc sysroot is not utf-8"))?;
    let sysroot = sysroot.trim();
    if sysroot.is_empty() || sysroot.contains(['\n', '\r']) {
        anyhow::bail!("rustc sysroot cannot be remapped");
    }
    Ok(sysroot.to_string())
}

fn cargo_failed(verb: &str, output: &std::process::Output) -> anyhow::Error {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let detail = if stderr.trim().is_empty() {
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    } else {
        stderr.trim().to_string()
    };
    anyhow::anyhow!("cargo {verb} failed: {detail}")
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use super::{run, WIT_FILE};

    struct RestoreCwd(PathBuf);

    impl Drop for RestoreCwd {
        fn drop(&mut self) {
            let _ = std::env::set_current_dir(&self.0);
        }
    }

    fn build_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn generated() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let restore = RestoreCwd(std::env::current_dir().unwrap());
        std::env::set_current_dir(dir.path()).unwrap();
        elastos_server::init::init_bus2_capsule("hello").unwrap();
        drop(restore);
        let project = dir.path().join("hello");
        (dir, project)
    }

    fn refuses(edit: impl FnOnce(&Path), needles: &[&str]) {
        let _guard = build_lock();
        let (_dir, project) = generated();
        edit(&project);
        let err = run(project).unwrap_err().to_string();
        assert!(needles.iter().all(|needle| err.contains(needle)), "{err}");
    }

    #[test]
    fn build_capsule_cli_parses_a_directory() {
        use clap::Parser;
        let cli =
            crate::Cli::try_parse_from(["elastos", "build-capsule", "capsules/hello"]).unwrap();
        match cli.command {
            Some(crate::Commands::BuildCapsule { dir }) => {
                assert_eq!(dir, PathBuf::from("capsules/hello"));
            }
            _ => panic!("build-capsule did not parse the directory"),
        }
        assert!(crate::Cli::try_parse_from(["elastos", "build-capsule"]).is_err());
    }

    #[test]
    fn wit_read_stops_one_byte_past_the_embedded_contract() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("elastos-bus-v2.wit");
        let mut bytes = super::BUS_V2_WIT.to_vec();
        bytes.extend_from_slice(&[b'x'; 64]);
        std::fs::write(&path, &bytes).unwrap();
        let read = super::read_wit(&path).unwrap();
        assert_eq!(read.len(), super::BUS_V2_WIT.len() + 1);
        assert_eq!(&read[..super::BUS_V2_WIT.len()], super::BUS_V2_WIT);
        assert_eq!(read.last().copied(), Some(b'x'));
    }

    #[test]
    fn build_capsule_refuses_an_edited_wit_by_name() {
        refuses(
            |project| {
                let wit = project.join(WIT_FILE);
                let mut bytes = std::fs::read(&wit).unwrap();
                bytes.push(b'x');
                std::fs::write(wit, bytes).unwrap();
            },
            &["elastos-bus-v2.wit"],
        );
    }

    #[test]
    #[cfg(unix)]
    fn build_capsule_refuses_a_symlinked_wit_by_name() {
        refuses(
            |project| {
                let wit = project.join(WIT_FILE);
                let real = project.join("wit/real.wit");
                std::fs::rename(&wit, &real).unwrap();
                std::os::unix::fs::symlink(&real, &wit).unwrap();
            },
            &["elastos-bus-v2.wit", "not a regular file"],
        );
    }

    #[test]
    #[cfg(unix)]
    fn build_capsule_refuses_a_symlinked_wit_directory() {
        refuses(
            |project| {
                let wit = project.join("wit");
                let real = project.join("real-wit");
                std::fs::rename(&wit, &real).unwrap();
                std::os::unix::fs::symlink(&real, &wit).unwrap();
            },
            &["wit", "not a directory"],
        );
    }

    #[test]
    fn host_path_check_accepts_only_remap_destination_boundaries() {
        let paths = super::RemapPaths {
            home: "/host/home".into(),
            cargo_home: "/host/cargo".into(),
            source_root: "/host/source".into(),
            sysroot: "/host/rust".into(),
        };
        for destination in ["/home/builder", "/src/elastos-runtime", "/cargo", "/rust"] {
            for capsule in [destination.to_string(), format!("{destination}/app")] {
                super::check_no_host_paths_for_capsule(capsule.as_bytes(), &capsule, &paths)
                    .unwrap();
            }
        }
        for capsule in [
            "/home/builder2/app",
            "/src/elastos-runtime-2/app",
            "/cargo-cache/app",
            "/rustup/app",
        ] {
            let err = super::check_no_host_paths_for_capsule(capsule.as_bytes(), capsule, &paths)
                .unwrap_err()
                .to_string();
            assert!(err.contains("capsule directory"), "{err}");
        }
        for (label, host) in [
            ("home", &paths.home),
            ("cargo home", &paths.cargo_home),
            ("source root", &paths.source_root),
            ("sysroot", &paths.sysroot),
        ] {
            let err = super::check_no_host_paths_for_capsule(
                host.as_bytes(),
                "/home/builder/app",
                &paths,
            )
            .unwrap_err()
            .to_string();
            assert!(err.contains(label), "{err}");
        }
    }

    #[test]
    #[cfg(unix)]
    fn build_capsule_refuses_host_paths_before_writing() {
        with_set_home(
            "ELASTOS_BUILD_CAPSULE_HOST_PATHS_CHILD",
            "build_cmd::tests::build_capsule_refuses_host_paths_before_writing",
            || {
                for (label, path) in [
                    ("source root", super::source_root().unwrap()),
                    ("home", super::home_folder().unwrap()),
                ] {
                    let mut core = bus_v2_core();
                    let mut payload = vec![4];
                    payload.extend_from_slice(b"leak");
                    payload.extend_from_slice(path.as_bytes());
                    core.push(0);
                    let mut len = payload.len();
                    loop {
                        let byte = (len & 0x7f) as u8;
                        len >>= 7;
                        core.push(byte | if len > 0 { 0x80 } else { 0 });
                        if len == 0 {
                            break;
                        }
                    }
                    core.extend_from_slice(&payload);
                    let encoded = super::encode::componentize_core(
                        &core,
                        Some(elastos_common::ELASTOS_BUS_V2_CONTRACT),
                    )
                    .unwrap();
                    assert!(memchr::memmem::find(&encoded, path.as_bytes()).is_some());
                    with_fake_cargo(&core, |project| {
                        let err = run(project.to_path_buf()).unwrap_err().to_string();
                        assert!(err.contains("unremapped host path"), "{err}");
                        assert!(err.contains(label), "{err}");
                        assert!(!project.join("hello.component.wasm").exists());
                    });
                }
            },
        );
    }

    #[test]
    #[cfg(unix)]
    fn build_capsule_refuses_a_fifo_wit_without_blocking() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        use std::sync::mpsc;
        use std::time::Duration;

        let _guard = build_lock();
        let (_dir, project) = generated();
        let wit = project.join(WIT_FILE);
        std::fs::remove_file(&wit).unwrap();
        let c_path = CString::new(wit.as_os_str().as_bytes()).unwrap();
        // SAFETY: `c_path` is a NUL-terminated path this test owns, and mkfifo
        // only creates a FIFO there.
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(run(project));
        });
        let result = receiver.recv_timeout(Duration::from_secs(2));
        let err = result
            .expect("wit fifo read blocked")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("elastos-bus-v2.wit") && err.contains("not a regular file"),
            "{err}"
        );
    }

    #[test]
    #[cfg(unix)]
    fn build_capsule_reports_a_wit_permission_error() {
        use std::os::unix::fs::PermissionsExt;

        let _guard = build_lock();
        let (_dir, project) = generated();
        let wit_dir = project.join("wit");
        let mode = std::fs::symlink_metadata(&wit_dir)
            .unwrap()
            .permissions()
            .mode();
        let _restore = RestoreMode {
            path: wit_dir.clone(),
            mode,
        };
        let mut permissions = std::fs::symlink_metadata(&wit_dir).unwrap().permissions();
        permissions.set_mode(0o0);
        std::fs::set_permissions(&wit_dir, permissions).unwrap();
        let err = run(project).unwrap_err().to_string();
        assert!(
            err.contains("Permission denied") || err.contains("os error 13"),
            "{err}"
        );
        assert!(
            !err.contains("does not match"),
            "permission error was masked: {err}"
        );
    }

    #[test]
    fn build_capsule_refuses_an_entrypoint_that_escapes_the_folder() {
        refuses(
            |project| {
                let manifest_path = project.join("capsule.json");
                let mut manifest: serde_json::Value =
                    serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap())
                        .unwrap();
                manifest["entrypoint"] = "../hello.component.wasm".into();
                std::fs::write(manifest_path, serde_json::to_vec_pretty(&manifest).unwrap())
                    .unwrap();
            },
            &[
                "must stay within the capsule directory",
                "../hello.component.wasm",
            ],
        );
    }

    #[test]
    fn build_capsule_refuses_a_failing_cargo_build() {
        refuses(|_| {}, &["cargo build failed", "Cargo.lock"]);
    }

    #[cfg(unix)]
    fn bus_v2_core() -> Vec<u8> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/components/bus-v2/bus-v2-core.wasm");
        std::fs::read(&path)
            .unwrap_or_else(|err| panic!("checked-in Bus v2 core {}: {err}", path.display()))
    }

    /// `build-capsule` runs `cargo` from `PATH`. These tests put a stand-in
    /// first so the contract check and the entrypoint write run without
    /// crates.io or a wasm32 toolchain. The stand-in copies a checked-in core
    /// module into the scratch target directory `run` chooses. It refuses a
    /// cargo invocation that drops an argument, the temporary target
    /// directory, or the path-remap flags. When asked, it plants a symlink
    /// during `build`, after the pre-build path check has already passed.
    #[cfg(unix)]
    fn with_fake_cargo(core: &[u8], body: impl FnOnce(&Path)) {
        let _guard = build_lock();
        let _cargo = install_fake_cargo(core);
        let (_dir, project) = generated();
        body(&project);
    }

    #[cfg(unix)]
    fn install_fake_cargo(core: &[u8]) -> FakeCargo {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("cargo");
        std::fs::write(&script, FAKE_CARGO).unwrap();
        let mut permissions = std::fs::metadata(&script).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o755);
        std::fs::set_permissions(&script, permissions).unwrap();
        let core_path = dir.path().join("core.wasm");
        std::fs::write(&core_path, core).unwrap();
        let mut path = std::ffi::OsString::from(dir.path());
        path.push(":");
        if let Some(current) = std::env::var_os("PATH") {
            path.push(current);
        }
        FakeCargo {
            _path: RestoreEnv::set("PATH", path),
            _name: RestoreEnv::set("ELASTOS_TEST_CDYLIB", "hello"),
            _core: RestoreEnv::set("ELASTOS_TEST_CORE_WASM", core_path),
            _dir: dir,
        }
    }

    #[cfg(unix)]
    struct RestoreMode {
        path: PathBuf,
        mode: u32,
    }

    #[cfg(unix)]
    impl Drop for RestoreMode {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            let Ok(meta) = std::fs::symlink_metadata(&self.path) else {
                return;
            };
            let mut permissions = meta.permissions();
            permissions.set_mode(self.mode);
            let _ = std::fs::set_permissions(&self.path, permissions);
        }
    }

    #[cfg(unix)]
    struct RestoreEnv {
        key: &'static str,
        value: Option<std::ffi::OsString>,
    }

    #[cfg(unix)]
    impl RestoreEnv {
        fn set(key: &'static str, value: impl AsRef<std::ffi::OsStr>) -> Self {
            let previous = std::env::var_os(key);
            std::env::set_var(key, value);
            Self {
                key,
                value: previous,
            }
        }
    }

    #[cfg(unix)]
    impl Drop for RestoreEnv {
        fn drop(&mut self) {
            match self.value.take() {
                Some(value) => std::env::set_var(self.key, value),
                None => std::env::remove_var(self.key),
            }
        }
    }

    #[cfg(unix)]
    struct FakeCargo {
        _path: RestoreEnv,
        _name: RestoreEnv,
        _core: RestoreEnv,
        _dir: tempfile::TempDir,
    }

    #[cfg(unix)]
    const FAKE_CARGO: &str = r#"#!/usr/bin/env python3
import json, os, subprocess, sys
from pathlib import Path

def fail(message):
    sys.exit(message)

def split_remap(flag):
    prefix = "--remap-path-prefix="
    if not flag.startswith(prefix):
        fail("not a remap flag: %r" % (flag,))
    body = flag[len(prefix) :]
    destinations = ("/home/builder", "/cargo", "/src/elastos-runtime", "/rust")
    for dest in destinations:
        suffix = "=" + dest
        if body.endswith(suffix):
            return body[: -len(suffix)], dest
    fail("remap destination is not one of the builder flags: %r" % (flag,))

def home_folder():
    home = os.environ.get("HOME") or ""
    if home:
        return home
    import pwd

    try:
        account = pwd.getpwuid(os.getuid()).pw_dir or ""
    except KeyError:
        account = ""
    if not account:
        fail("HOME is unset and the account home is unknown")
    return account

def require_build_rustflags():
    raw = os.environ.get("CARGO_ENCODED_RUSTFLAGS")
    if raw is None:
        fail("CARGO_ENCODED_RUSTFLAGS missing")
    if "must-not-reach-cargo" in raw:
        fail("ambient CARGO_ENCODED_RUSTFLAGS reached cargo: %r" % (raw,))
    if raw.startswith("\x1f") or raw.endswith("\x1f") or "\x1f\x1f" in raw:
        fail("remap flags have an empty entry: %r" % (raw,))
    parts = raw.split("\x1f")
    if len(parts) != 4:
        fail("want 4 remap flags, got %r" % (parts,))
    parsed = [split_remap(part) for part in parts]
    home = home_folder()
    set_home = os.environ.get("ELASTOS_TEST_REMAP_HOME") or ""
    if set_home and home != set_home:
        fail(
            "home folder %r is not the directory the test set %r" % (home, set_home)
        )
    if set_home:
        home = set_home
    cargo_home = os.environ.get("CARGO_HOME") or os.path.join(home, ".cargo")
    sysroot = subprocess.check_output(
        ["rustc", "--print", "sysroot"], text=True
    ).strip()
    expected = [
        (home, "/home/builder"),
        (cargo_home, "/cargo"),
        (None, "/src/elastos-runtime"),
        (sysroot, "/rust"),
    ]
    for (got_from, got_to), (want_from, want_to) in zip(parsed, expected):
        if got_to != want_to:
            fail("remap to %r want %r in %r" % (got_to, want_to, parts))
        if want_from is not None and got_from != want_from:
            fail("remap from %r want %r" % (got_from, want_from))
    root = parsed[2][0]
    if not os.path.isabs(root) or ".." in Path(root).parts:
        fail("repo root remap is not a normalized absolute path: %r" % (root,))
    marker = os.path.join(root, "scripts", "build-component-capsule.sh")
    if not os.path.isfile(marker):
        fail("repo root %s is not the runtime checkout" % (root,))

def plant_during_build(capsule):
    plant = os.environ.get("ELASTOS_TEST_PLANT", "")
    if not plant:
        return
    entry = os.environ.get("ELASTOS_TEST_ENTRY", "")
    entry_path = Path(entry)
    if not entry or entry_path.is_absolute() or ".." in entry_path.parts:
        fail("refusing to plant an unsafe entry: %r" % (entry,))
    if plant == "entrypoint":
        victim = os.environ.get("ELASTOS_TEST_VICTIM", "")
        if not victim:
            fail("ELASTOS_TEST_VICTIM missing")
        link = capsule / entry_path
        link.parent.mkdir(parents=True, exist_ok=True)
        os.symlink(victim, link)
        return
    if plant == "parent":
        outside = os.environ.get("ELASTOS_TEST_OUTSIDE", "")
        if not outside:
            fail("ELASTOS_TEST_OUTSIDE missing")
        parent_rel = entry_path.parent
        if parent_rel in (Path("."), Path("")):
            fail("refusing to replace the capsule directory")
        os.symlink(outside, capsule / parent_rel)
        return
    fail("unknown ELASTOS_TEST_PLANT %r" % (plant,))

args = sys.argv[1:]
if not args:
    fail("missing cargo command")

def require(key, value):
    got = os.environ.get(key)
    if got != value:
        fail("%s=%r want %r" % (key, got, value))

def manifest_arg(argv):
    if argv.count("--manifest-path") != 1:
        fail("cargo args need one --manifest-path: %r" % (argv,))
    index = argv.index("--manifest-path")
    if index + 1 >= len(argv):
        fail("missing --manifest-path value")
    return argv[index + 1]

def args_match(actual, expected):
    if len(actual) != len(expected):
        return False
    for index, (got, want) in enumerate(zip(actual, expected)):
        if got == want:
            continue
        previous = actual[index - 1] if index else ""
        if previous == "--manifest-path" and Path(got).resolve() == Path(want).resolve():
            continue
        return False
    return True

require("RUSTUP_AUTO_INSTALL", "0")
ambient_flags = os.environ.get("CARGO_ENCODED_RUSTFLAGS")
if ambient_flags is not None and "must-not-reach-cargo" in ambient_flags:
    fail("ambient CARGO_ENCODED_RUSTFLAGS reached cargo: %r" % (ambient_flags,))

manifest = manifest_arg(args)
capsule = Path(manifest).resolve().parent
if Path.cwd().resolve() != capsule:
    fail("cwd %s is not the capsule %s" % (Path.cwd(), capsule))

resolved_manifest = str(Path(manifest).resolve())
command = args[0]
if command == "metadata":
    expected = [
        "metadata",
        "--no-deps",
        "--format-version",
        "1",
        "--manifest-path",
        resolved_manifest,
    ]
    if not args_match(args, expected):
        fail("cargo metadata args %r want %r" % (args, expected))
    name = os.environ["ELASTOS_TEST_CDYLIB"]
    json.dump(
        {
            "packages": [
                {
                    "manifest_path": resolved_manifest,
                    "targets": [{"name": name, "crate_types": ["cdylib"]}],
                }
            ]
        },
        sys.stdout,
    )
    sys.exit(0)

if command == "build":
    expected = [
        "build",
        "--locked",
        "--lib",
        "--target",
        "wasm32-unknown-unknown",
        "--release",
        "--manifest-path",
        resolved_manifest,
    ]
    if not args_match(args, expected):
        fail("cargo build args %r want %r" % (args, expected))
    require("CARGO_INCREMENTAL", "0")
    require("SOURCE_DATE_EPOCH", "0")
    target = os.environ.get("CARGO_TARGET_DIR")
    if not target:
        fail("CARGO_TARGET_DIR missing")
    target_dir = Path(target).resolve()
    if not target_dir.is_dir():
        fail("CARGO_TARGET_DIR is not a directory: %s" % target)
    if target_dir == capsule or capsule in target_dir.parents:
        fail("build directory is inside the capsule")
    temporary = os.environ.get("TMPDIR") or "/tmp"
    temporary_root = Path(temporary).resolve()
    if temporary_root not in target_dir.parents:
        fail(
            "CARGO_TARGET_DIR %s is not under the temporary directory %s"
            % (target_dir, temporary_root)
        )
    require_build_rustflags()
    name = os.environ["ELASTOS_TEST_CDYLIB"]
    artifact = name.replace("-", "_") + ".wasm"
    dest = target_dir / "wasm32-unknown-unknown" / "release" / artifact
    dest.parent.mkdir(parents=True, exist_ok=True)
    dest.write_bytes(Path(os.environ["ELASTOS_TEST_CORE_WASM"]).read_bytes())
    plant_during_build(capsule)
    sys.exit(0)

fail("unexpected cargo command " + command)
"#;

    #[cfg(unix)]
    fn set_entrypoint(project: &Path, entrypoint: &str) {
        let manifest_path = project.join("capsule.json");
        let mut manifest: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&manifest_path).unwrap()).unwrap();
        manifest["entrypoint"] = entrypoint.into();
        std::fs::write(manifest_path, serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn build_capsule_refuses_a_symlinked_entrypoint_outside_the_folder() {
        let outside = tempfile::tempdir().unwrap();
        let victim = outside.path().join("victim.wasm");
        std::fs::write(&victim, b"keep these exact bytes").unwrap();
        with_fake_cargo(&bus_v2_core(), |project| {
            std::os::unix::fs::symlink(&victim, project.join("hello.component.wasm")).unwrap();
            let err = run(project.to_path_buf()).unwrap_err().to_string();
            assert!(
                err.contains("symlink") && err.contains("hello.component.wasm"),
                "{err}"
            );
        });
        assert_eq!(std::fs::read(&victim).unwrap(), b"keep these exact bytes");
    }

    #[test]
    #[cfg(unix)]
    fn build_capsule_refuses_a_symlinked_parent_outside_the_folder() {
        let outside = tempfile::tempdir().unwrap();
        let victim = outside.path().join("app.component.wasm");
        std::fs::write(&victim, b"keep these exact bytes").unwrap();
        with_fake_cargo(&bus_v2_core(), |project| {
            std::os::unix::fs::symlink(outside.path(), project.join("out")).unwrap();
            set_entrypoint(project, "out/app.component.wasm");
            let err = run(project.to_path_buf()).unwrap_err().to_string();
            assert!(
                err.contains("symlink") && err.contains("out/app.component.wasm"),
                "{err}"
            );
        });
        assert_eq!(std::fs::read(&victim).unwrap(), b"keep these exact bytes");
    }

    /// Isolate HOME changes from the other tests in this executable.
    fn with_home_env(test_name: &str, home: Option<&std::ffi::OsStr>, body: impl FnOnce()) {
        const CHILD: &str = "ELASTOS_BUILD_CAPSULE_HOME_CHILD";
        if std::env::var_os(CHILD).as_deref() == Some(std::ffi::OsStr::new(test_name)) {
            assert_eq!(std::env::var_os("HOME").as_deref(), home);
            assert!(std::env::var_os("ELASTOS_TEST_REMAP_HOME").is_none());
            body();
            return;
        }
        let _guard = build_lock();
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args([test_name, "--exact", "--nocapture"])
            .env(CHILD, test_name)
            .env_remove("HOME")
            .env_remove("ELASTOS_TEST_REMAP_HOME")
            .env("CARGO_NET_OFFLINE", "true");
        if let Some(home) = home {
            command.env("HOME", home);
        }
        let output = command.output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stdout}{stderr}");
        assert!(
            stdout.contains("1 passed"),
            "child selected no test: {stdout}"
        );
    }

    fn assert_account_home_remap() {
        let expected = dirs::home_dir().expect("account home");
        assert!(expected.is_absolute(), "{expected:?}");
        let home = super::home_folder().expect("home folder");
        assert!(!home.is_empty());
        assert_eq!(Path::new(&home), expected);
        let (flags, _) = super::remap_rustflags().expect("account home remap");
        assert_eq!(
            flags.split('\u{1f}').next().unwrap(),
            format!("--remap-path-prefix={home}=/home/builder")
        );
        #[cfg(unix)]
        with_fake_cargo(&bus_v2_core(), |project| {
            run(project.to_path_buf()).unwrap()
        });
    }

    #[test]
    fn home_folder_and_remap_use_account_home_when_home_is_unset() {
        with_home_env(
            "build_cmd::tests::home_folder_and_remap_use_account_home_when_home_is_unset",
            None,
            assert_account_home_remap,
        );
    }

    #[test]
    #[cfg(unix)]
    fn home_folder_uses_account_home_when_home_is_empty() {
        with_home_env(
            "build_cmd::tests::home_folder_uses_account_home_when_home_is_empty",
            Some(std::ffi::OsStr::new("")),
            assert_account_home_remap,
        );
    }

    #[test]
    fn home_folder_prefers_set_home_without_calling_fallback() {
        assert_eq!(
            super::home_folder_with(Some("/set".into()), || panic!("unexpected fallback")).unwrap(),
            "/set"
        );
    }

    #[test]
    fn remap_rustflags_refuses_by_name_when_home_and_account_home_are_missing() {
        let err = super::remap_rustflags_with(|| super::home_folder_with(None, || None))
            .unwrap_err()
            .to_string();
        assert_eq!(
            err,
            "HOME is unset; refusing to build a capsule that could embed a home path"
        );
    }

    #[test]
    #[cfg(unix)]
    fn home_folder_refuses_non_utf8_home() {
        use std::os::unix::ffi::OsStrExt;
        with_home_env(
            "build_cmd::tests::home_folder_refuses_non_utf8_home",
            Some(std::ffi::OsStr::from_bytes(b"/home/invalid-\xff")),
            || {
                let err = super::remap_rustflags().unwrap_err().to_string();
                assert!(err.contains("HOME is not UTF-8"), "{err}");
                assert!(err.contains("refusing to build a capsule"), "{err}");
            },
        );
    }

    /// Runs `body` in a child whose `HOME` is a directory this test created.
    ///
    /// Other tests in the full suite replace `HOME` in this process. The child
    /// keeps the directory set here, and both the build and the stand-in cargo
    /// read that directory.
    #[cfg(unix)]
    fn with_set_home(child_key: &str, test_name: &str, body: impl FnOnce()) {
        if std::env::var_os(child_key).is_some() {
            let set = std::env::var("HOME").expect("HOME");
            let resolved = super::home_folder().expect("home folder");
            assert_eq!(
                resolved, set,
                "build home {resolved} is not the folder this test set {set}"
            );
            let pinned = std::env::var("ELASTOS_TEST_REMAP_HOME").expect("set home");
            assert_eq!(pinned, set);
            body();
            return;
        }
        let _guard = build_lock();
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        std::fs::create_dir(&home).unwrap();
        let home = home.into_os_string().into_string().unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args([test_name, "--exact", "--nocapture"])
            .env(child_key, "1")
            .env("HOME", &home)
            .env("ELASTOS_TEST_REMAP_HOME", &home)
            .env("CARGO_NET_OFFLINE", "true")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "HOME {home} was the remap folder\n{stdout}{stderr}"
        );
        assert!(
            stdout.contains("1 passed"),
            "child selected no test: {stdout}"
        );
    }

    /// The symlink appears while `cargo build` is running, after the pre-build
    /// path check. Each of these tests fails if the post-build checks in
    /// `write_component` and `write_without_following` are removed.
    #[test]
    #[cfg(unix)]
    fn build_capsule_refuses_a_symlink_planted_at_the_entrypoint_during_build() {
        const CHILD: &str = "ELASTOS_BUILD_CAPSULE_PLANT_ENTRY_CHILD";
        with_set_home(
            CHILD,
            concat!(
                "build_cmd::tests::",
                "build_capsule_refuses_a_symlink_planted_at_the_entrypoint_during_build"
            ),
            || {
                let outside = tempfile::tempdir().unwrap();
                let victim = outside.path().join("victim.wasm");
                std::fs::write(&victim, b"keep these exact bytes").unwrap();
                with_fake_cargo(&bus_v2_core(), |project| {
                    let _plant = RestoreEnv::set("ELASTOS_TEST_PLANT", "entrypoint");
                    let _entry = RestoreEnv::set("ELASTOS_TEST_ENTRY", "hello.component.wasm");
                    let _victim = RestoreEnv::set("ELASTOS_TEST_VICTIM", &victim);
                    let err = run(project.to_path_buf()).unwrap_err().to_string();
                    assert!(
                        err.contains("symlink")
                            && err.contains("hello.component.wasm")
                            && err.contains("refusing to write outside the capsule directory"),
                        "{err}"
                    );
                    let link = project.join("hello.component.wasm");
                    assert!(
                        std::fs::symlink_metadata(&link)
                            .unwrap()
                            .file_type()
                            .is_symlink(),
                        "entrypoint symlink was replaced"
                    );
                });
                assert_eq!(std::fs::read(&victim).unwrap(), b"keep these exact bytes");
            },
        );
    }

    #[test]
    #[cfg(unix)]
    fn build_capsule_refuses_a_symlink_planted_at_the_parent_during_build() {
        const CHILD: &str = "ELASTOS_BUILD_CAPSULE_PLANT_PARENT_CHILD";
        with_set_home(
            CHILD,
            concat!(
                "build_cmd::tests::",
                "build_capsule_refuses_a_symlink_planted_at_the_parent_during_build"
            ),
            || {
                let outside = tempfile::tempdir().unwrap();
                let victim = outside.path().join("app.component.wasm");
                std::fs::write(&victim, b"keep these exact bytes").unwrap();
                with_fake_cargo(&bus_v2_core(), |project| {
                    set_entrypoint(project, "out/app.component.wasm");
                    let _plant = RestoreEnv::set("ELASTOS_TEST_PLANT", "parent");
                    let _entry = RestoreEnv::set("ELASTOS_TEST_ENTRY", "out/app.component.wasm");
                    let _outside = RestoreEnv::set("ELASTOS_TEST_OUTSIDE", outside.path());
                    let err = run(project.to_path_buf()).unwrap_err().to_string();
                    assert!(
                        err.contains("symlink")
                            && err.contains("out/app.component.wasm")
                            && err.contains("refusing to write outside the capsule directory"),
                        "{err}"
                    );
                    assert!(
                        std::fs::symlink_metadata(project.join("out"))
                            .unwrap()
                            .file_type()
                            .is_symlink(),
                        "parent symlink was replaced"
                    );
                });
                assert_eq!(std::fs::read(&victim).unwrap(), b"keep these exact bytes");
            },
        );
    }

    #[test]
    #[cfg(unix)]
    fn build_capsule_writes_an_entrypoint_in_a_missing_subfolder() {
        const CHILD: &str = "ELASTOS_BUILD_CAPSULE_SUBFOLDER_CHILD";
        with_set_home(
            CHILD,
            concat!(
                "build_cmd::tests::",
                "build_capsule_writes_an_entrypoint_in_a_missing_subfolder"
            ),
            || {
                with_fake_cargo(&bus_v2_core(), |project| {
                    assert!(!project.join("nested").exists());
                    set_entrypoint(project, "nested/app.component.wasm");
                    run(project.to_path_buf()).unwrap();
                    let output = project.join("nested/app.component.wasm");
                    let meta = std::fs::symlink_metadata(&output).unwrap();
                    assert!(meta.is_file());
                    assert!(!meta.file_type().is_symlink());
                    let bytes = std::fs::read(&output).unwrap();
                    assert_eq!(&bytes[..8], b"\0asm\x0d\x00\x01\x00");
                    let parent = std::fs::symlink_metadata(output.parent().unwrap()).unwrap();
                    assert!(parent.is_dir());
                    assert!(!parent.file_type().is_symlink());
                });
            },
        );
    }

    #[test]
    #[cfg(unix)]
    fn build_capsule_refuses_invalid_component_exports_by_name() {
        const CHILD: &str = "ELASTOS_BUILD_CAPSULE_EXPORTS_CHILD";
        with_set_home(
            CHILD,
            concat!(
                "build_cmd::tests::",
                "build_capsule_refuses_invalid_component_exports_by_name"
            ),
            || {
                with_fake_cargo(b"\0asm\x01\0\0\0", |project| {
                    let err = run(project.to_path_buf()).unwrap_err().to_string();
                    assert!(err.contains("elastos:bus/lifecycle@2.0.0"), "{err}");
                    assert!(!project.join("hello.component.wasm").is_file());
                });
            },
        );
    }

    #[test]
    #[cfg(unix)]
    fn build_capsule_on_a_generated_fixture_succeeds_without_elastos_source() {
        const CHILD: &str = "ELASTOS_BUILD_CAPSULE_FIXTURE_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let set = std::env::var("ELASTOS_TEST_REMAP_HOME").expect("set home");
            assert_eq!(super::home_folder().expect("home folder"), set);
            assert!(std::env::var_os("ELASTOS_SOURCE").is_none());
            // Ambient values that `run` must replace. Dropping an override
            // leaves one of these and the stand-in cargo fails. The encoded
            // rustflags that reach the build must be the four path remaps,
            // not this ambient value.
            std::env::set_var("RUSTUP_AUTO_INSTALL", "1");
            std::env::set_var("CARGO_ENCODED_RUSTFLAGS", "must-not-reach-cargo");
            std::env::set_var("CARGO_INCREMENTAL", "1");
            std::env::set_var("SOURCE_DATE_EPOCH", "1");
            std::env::set_var("CARGO_TARGET_DIR", "not-a-temporary-target");
            let _cargo = install_fake_cargo(&bus_v2_core());
            elastos_server::init::init_bus2_capsule("hello").unwrap();
            run(PathBuf::from("hello")).unwrap();
            let wasm = std::fs::read("hello/hello.component.wasm").unwrap();
            assert_eq!(&wasm[..8], b"\0asm\x0d\x00\x01\x00");
            assert!(!Path::new("hello/target").exists());
            return;
        }
        let _guard = build_lock();
        let dir = tempfile::tempdir().unwrap();
        let home_root = tempfile::tempdir().unwrap();
        let home = home_root.path().join("home");
        std::fs::create_dir(&home).unwrap();
        let home = home.into_os_string().into_string().unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                concat!(
                    "build_cmd::tests::",
                    "build_capsule_on_a_generated_fixture_succeeds_without_elastos_source"
                ),
                "--exact",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("HOME", &home)
            .env("ELASTOS_TEST_REMAP_HOME", &home)
            .env("CARGO_NET_OFFLINE", "true")
            .env_remove("ELASTOS_SOURCE")
            .current_dir(dir.path())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stdout}{stderr}");
        let wasm = std::fs::read(dir.path().join("hello/hello.component.wasm")).unwrap();
        assert_eq!(&wasm[..8], b"\0asm\x0d\x00\x01\x00");
        use sha2::Digest;
        let digest = hex::encode(sha2::Sha256::digest(&wasm));
        assert!(stdout.contains(&digest), "{stdout}");
        assert!(!dir.path().join("hello/target").exists());
    }

    #[test]
    #[cfg(unix)]
    fn build_capsule_refuses_a_tmpdir_inside_the_capsule() {
        const CHILD: &str = "ELASTOS_BUILD_CAPSULE_TMPDIR_CHILD";
        if std::env::var_os(CHILD).is_some() {
            let _cargo = install_fake_cargo(&bus_v2_core());
            elastos_server::init::init_bus2_capsule("hello").unwrap();
            let project = std::fs::canonicalize("hello").unwrap();
            let scratch = project.join("scratch");
            std::fs::create_dir(&scratch).unwrap();
            std::env::set_var("TMPDIR", &scratch);
            let err = run(project).unwrap_err().to_string();
            assert!(
                err.contains("the build directory must stay outside the capsule"),
                "{err}"
            );
            assert!(!Path::new("hello/hello.component.wasm").is_file());
            return;
        }
        let _guard = build_lock();
        let dir = tempfile::tempdir().unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                concat!(
                    "build_cmd::tests::",
                    "build_capsule_refuses_a_tmpdir_inside_the_capsule"
                ),
                "--exact",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("CARGO_NET_OFFLINE", "true")
            .current_dir(dir.path())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stdout}{stderr}");
        assert!(!dir.path().join("hello/hello.component.wasm").exists());
    }
}
