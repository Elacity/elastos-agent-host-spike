//! One installed component-Home writer, shared by the Runtime tests.

use agent_conformance::build::repository;
use agent_conformance::harness::ThrowawayHome;
use agent_conformance::runtime::localhost_provider_under_test;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::error::Error;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

pub mod operator;
pub mod signed_bundle;

/// Labels `detect_platform` accepts. Linux and macOS both install this fixture.
pub fn operator_platform_for(os: &str, arch: &str) -> Result<&'static str, &'static str> {
    match (os, arch) {
        ("macos", "aarch64") => Ok("darwin-arm64"),
        ("macos", "x86_64") => Ok("darwin-amd64"),
        ("linux", "x86_64") => Ok("linux-amd64"),
        ("linux", "aarch64") => Ok("linux-arm64"),
        _ => Err(agent_conformance::report::DARWIN_ONLY_OPERATOR_FIXTURE),
    }
}

pub fn operator_platform() -> Result<&'static str, &'static str> {
    operator_platform_for(std::env::consts::OS, std::env::consts::ARCH)
}

/// No fixture label for this host. The row is not a pass: Cargo still sees a failure.
pub fn not_applicable(reason: &'static str) -> ! {
    let thread = std::thread::current();
    let name = thread.name().expect("libtest names each test thread");
    println!("NOT_APPLICABLE {name}: {reason}");
    panic!("operator fixture is not applicable on this platform");
}

#[test]
fn not_applicable_refuses_and_names_the_reason() {
    if std::env::var("AC_NOT_APPLICABLE_CHILD").is_ok() {
        not_applicable(agent_conformance::report::DARWIN_ONLY_OPERATOR_FIXTURE);
    }
    let output = Command::new(std::env::current_exe().expect("the test binary"))
        .args([
            "--exact",
            "common::not_applicable_refuses_and_names_the_reason",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("AC_NOT_APPLICABLE_CHILD", "1")
        .output()
        .expect("re-run not_applicable");
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !output.status.success(),
        "not_applicable must refuse; output {combined}"
    );
    let marker = "NOT_APPLICABLE common::not_applicable_refuses_and_names_the_reason: Darwin-only operator fixture";
    assert_eq!(
        combined.matches(marker).count(),
        1,
        "the marker must be the one line Cargo grades; output {combined}"
    );
    assert!(
        combined.contains("operator fixture is not applicable on this platform"),
        "not_applicable must panic; output {combined}"
    );
}

pub fn admit_operator_platform() -> &'static str {
    match operator_platform() {
        Ok(label) => label,
        Err(reason) => not_applicable(reason),
    }
}

/// Prepare a fresh Home only. Exclusive creation refuses existing destinations,
/// including symlinks, before a copy or manifest write can follow them.
pub fn write_operator_home(
    home: &ThrowawayHome,
    runtime: &Path,
) -> Result<PathBuf, Box<dyn Error>> {
    home.guard(home.home(), home.data())?;
    let provider = localhost_provider_under_test()?;
    let bytes = fs::read(&provider.binary)?;
    let installed = home.data().join("bin/localhost-provider");
    write_component_home(
        home,
        "localhost-provider",
        &installed,
        &bytes,
        &format!("{:x}", Sha256::digest(&bytes)),
    )?;
    File::create_new(home.data().join("config.toml"))?
        .write_all(include_bytes!("../../fixtures/operator-config.toml"))?;
    // The fixture signs the final provider and catalogue before serve starts.
    let signing = Command::new("python3")
        .arg(repository().join("scripts/holder-canary-fixture.py"))
        .arg("sign-install")
        .arg(home.home())
        .arg(home.data())
        .arg(runtime)
        .output()?;
    if !signing.status.success() {
        return Err(format!(
            "operator fixture release signing failed: {}",
            String::from_utf8_lossy(&signing.stderr).trim()
        )
        .into());
    }
    Ok(installed)
}

/// Copy one repository entry and stamp the installed bytes and claimed hash.
/// Callers select the destination independently so F-ac1i can move only the copy.
pub fn write_component_home(
    home: &ThrowawayHome,
    component: &str,
    installed: &Path,
    bytes: &[u8],
    checksum: &str,
) -> Result<(), Box<dyn Error>> {
    home.guard(home.home(), home.data())?;
    let platform = admit_operator_platform();
    let source: Value = serde_json::from_slice(&fs::read(repository().join("components.json"))?)?;
    let mut entry = source["external"][component].clone();
    let platforms = entry["platforms"]
        .as_object_mut()
        .ok_or_else(|| format!("repository {component} entry requires platforms"))?;
    let info = platforms.entry(platform).or_insert_with(|| json!({}));
    if !info.is_object() {
        return Err(format!("repository {component} platform must be an object").into());
    }

    fs::create_dir(home.data().join("bin"))?;
    let mut copy = File::create_new(installed)?;
    copy.write_all(bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        copy.set_permissions(fs::Permissions::from_mode(0o755))?;
    }
    info["checksum"] = json!(format!("sha256:{checksum}"));
    info["size"] = json!(copy.metadata()?.len());
    info["install_path"] = json!(format!("bin/{component}"));
    let manifest = json!({"external": {component: entry}, "profiles": {}});
    serde_json::to_writer_pretty(
        File::create_new(home.data().join("components.json"))?,
        &manifest,
    )?;
    Ok(())
}
