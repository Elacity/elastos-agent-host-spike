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
    if read_wit(&dir.join(WIT_FILE)).unwrap_or_default().as_slice() != BUS_V2_WIT {
        anyhow::bail!("{WIT_FILE} does not match the embedded Bus v2 WIT");
    }
    let cdylib = one_cdylib(&dir)?;
    let scratch = tempfile::tempdir()?;
    let target_dir = scratch.path().canonicalize()?;
    if target_dir.starts_with(&dir) {
        anyhow::bail!("the build directory must stay outside the capsule");
    }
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
    let out = write_component(&dir, &entry, &component)?;
    println!(
        "{}  {}",
        hex::encode(Sha256::digest(&component)),
        out.display()
    );
    Ok(())
}

/// Reads at most one byte past the embedded Bus v2 WIT.
fn read_wit(path: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take((BUS_V2_WIT.len() + 1) as u64)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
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
    #[cfg(unix)]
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
    /// module into the scratch target directory `run` chooses, and it refuses
    /// a cargo invocation that drops an argument or the temporary target
    /// directory.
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
import json, os, sys
from pathlib import Path

def fail(message):
    sys.exit(message)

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
if "CARGO_ENCODED_RUSTFLAGS" in os.environ:
    fail("CARGO_ENCODED_RUSTFLAGS must be unset")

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
    name = os.environ["ELASTOS_TEST_CDYLIB"]
    artifact = name.replace("-", "_") + ".wasm"
    dest = target_dir / "wasm32-unknown-unknown" / "release" / artifact
    dest.parent.mkdir(parents=True, exist_ok=True)
    dest.write_bytes(Path(os.environ["ELASTOS_TEST_CORE_WASM"]).read_bytes())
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

    #[test]
    #[cfg(unix)]
    fn build_capsule_refuses_invalid_component_exports_by_name() {
        with_fake_cargo(b"\0asm\x01\0\0\0", |project| {
            let err = run(project.to_path_buf()).unwrap_err().to_string();
            assert!(err.contains("elastos:bus/lifecycle@2.0.0"), "{err}");
            assert!(!project.join("hello.component.wasm").is_file());
        });
    }

    #[test]
    #[cfg(unix)]
    fn build_capsule_on_a_generated_fixture_succeeds_without_elastos_source() {
        const CHILD: &str = "ELASTOS_BUILD_CAPSULE_FIXTURE_CHILD";
        if std::env::var_os(CHILD).is_some() {
            assert!(std::env::var_os("ELASTOS_SOURCE").is_none());
            // Ambient values that `run` must replace. Dropping an override
            // leaves one of these and the stand-in cargo fails.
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
