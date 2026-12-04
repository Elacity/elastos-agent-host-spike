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
    if std::fs::read(dir.join(WIT_FILE))
        .unwrap_or_default()
        .as_slice()
        != BUS_V2_WIT
    {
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
    let out = dir.join(entry);
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&out, &component)?;
    println!(
        "{}  {}",
        hex::encode(Sha256::digest(&component)),
        out.display()
    );
    Ok(())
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
    use std::process::Command;

    use super::{run, WIT_FILE};

    struct RestoreCwd(PathBuf);

    impl Drop for RestoreCwd {
        fn drop(&mut self) {
            let _ = std::env::set_current_dir(&self.0);
        }
    }

    fn generated() -> (tempfile::TempDir, PathBuf) {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _lock = LOCK.lock().unwrap_or_else(|error| error.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let restore = RestoreCwd(std::env::current_dir().unwrap());
        std::env::set_current_dir(dir.path()).unwrap();
        elastos_server::init::init_bus2_capsule("hello").unwrap();
        drop(restore);
        let project = dir.path().join("hello");
        (dir, project)
    }

    fn refuses(edit: impl FnOnce(&Path), needles: &[&str]) {
        let (_dir, project) = generated();
        edit(&project);
        let err = run(project).unwrap_err().to_string();
        assert!(needles.iter().all(|needle| err.contains(needle)), "{err}");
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

    #[test]
    fn build_capsule_refuses_invalid_component_exports_by_name() {
        let err = super::encode::componentize_core(
            b"\0asm\x01\0\0\0",
            Some(super::ELASTOS_BUS_V2_CONTRACT),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("elastos:bus/lifecycle@2.0.0"), "{err}");
    }

    #[test]
    fn build_capsule_on_a_generated_fixture_succeeds_without_elastos_source() {
        const CHILD: &str = "ELASTOS_BUILD_CAPSULE_FIXTURE_CHILD";
        if std::env::var_os(CHILD).is_some() {
            assert!(std::env::var_os("ELASTOS_SOURCE").is_none());
            elastos_server::init::init_bus2_capsule("hello").unwrap();
            let lock = Command::new("cargo")
                .args(["generate-lockfile", "--manifest-path", "hello/Cargo.toml"])
                .env("RUSTUP_AUTO_INSTALL", "0")
                .env_remove("CARGO_ENCODED_RUSTFLAGS")
                .env_remove("ELASTOS_SOURCE")
                .output()
                .unwrap();
            assert!(
                lock.status.success(),
                "{}",
                String::from_utf8_lossy(&lock.stderr)
            );
            run(PathBuf::from("hello")).unwrap();
            let wasm = std::fs::read("hello/hello.component.wasm").unwrap();
            assert!(wasm.starts_with(b"\0asm") && wasm.len() > 8);
            assert!(!Path::new("hello/target").exists());
            return;
        }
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
            .env_remove("ELASTOS_SOURCE")
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).lines().any(|line| {
            let hash = line.split_whitespace().next().unwrap_or("");
            hash.len() == 64 && hash.chars().all(|char| char.is_ascii_hexdigit())
        }));
        assert!(dir.path().join("hello/hello.component.wasm").is_file());
        assert!(!dir.path().join("hello/target").exists());
    }
}
