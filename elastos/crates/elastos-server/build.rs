use base64::{engine::general_purpose::STANDARD, Engine};
use sha2::{Digest, Sha256};
use std::env;
use std::path::PathBuf;
use std::process::Command;

fn loader_digest(name: &str, path: &str) {
    println!("cargo:rerun-if-changed={path}");
    let bytes = std::fs::read(path).unwrap_or_else(|err| panic!("Cannot read {path}: {err}"));
    let digest = Sha256::digest(bytes);
    println!("cargo:rustc-env=ELASTOS_EMBEDDED_{name}_SHA256={digest:x}");
    println!(
        "cargo:rustc-env=ELASTOS_EMBEDDED_{name}_SRI=sha256-{}",
        STANDARD.encode(digest)
    );
}

/// Debug tests and programs on ARM64 Linux link with rust-lld from the pinned
/// toolchain: gcc takes `-B.../gcc-ld` and `-fuse-ld=lld`. If that toolchain has
/// no rust-lld, GNU ld still gets `--stub-group-size=33554432` so they link.
fn let_arm_linux_debug_programs_link() {
    let is = |key: &str, want: &str| env::var(key).as_deref() == Ok(want);
    if !(is("CARGO_CFG_TARGET_ARCH", "aarch64")
        && is("CARGO_CFG_TARGET_OS", "linux")
        && is("CARGO_CFG_TARGET_ENV", "gnu")
        && is("PROFILE", "debug"))
    {
        return;
    }
    println!("cargo:rerun-if-env-changed=RUSTC");
    println!("cargo:rerun-if-env-changed=RUSTUP_TOOLCHAIN");
    println!("cargo:rerun-if-env-changed=RUSTUP_HOME");
    if let Some(gcc_ld) = toolchain_gcc_ld() {
        println!("cargo:rustc-link-arg=-B{}", gcc_ld.display());
        println!("cargo:rustc-link-arg=-fuse-ld=lld");
        return;
    }
    println!("cargo:rustc-link-arg=-Wl,--stub-group-size=33554432");
}

fn toolchain_gcc_ld() -> Option<PathBuf> {
    let rustc = env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let output = Command::new(rustc)
        .args(["--print", "sysroot"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let sysroot = String::from_utf8(output.stdout).ok()?;
    let sysroot = sysroot.trim_end_matches(['\r', '\n']);
    if sysroot.contains([':', '\n', '\r']) {
        return None;
    }
    let sysroot = PathBuf::from(sysroot);
    let host = env::var("HOST").ok()?;
    let bin = sysroot.join("lib/rustlib").join(host).join("bin");
    if bin.is_dir() {
        println!("cargo:rerun-if-changed={}", bin.display());
    }
    let rust_lld = bin.join("rust-lld");
    let gcc_ld = bin.join("gcc-ld");
    if rust_lld.is_file() && gcc_ld.join("ld.lld").is_file() {
        Some(gcc_ld)
    } else {
        None
    }
}

fn main() {
    let_arm_linux_debug_programs_link();
    loader_digest("HOME_FRAME", "../../../capsules/home/browser/home-frame.js");
    loader_digest("DEV_SHELL", "src/dev_loader/dev-shell.js");
    println!("cargo:rerun-if-env-changed=ELASTOS_RELEASE_RELAY_URL");
    let manifest_dir = env::var_os("CARGO_MANIFEST_DIR").expect("Cargo manifest directory");
    let pin_file =
        std::path::Path::new(&manifest_dir).join("../../../carrier-relay-spki-sha256.txt");
    println!("cargo:rerun-if-changed={}", pin_file.display());
    let pins = std::fs::read_to_string(pin_file).expect("repository meeting point pins");
    let pins: Vec<_> = pins
        .lines()
        .map(|line| line.split('#').next().unwrap().trim())
        .filter(|line| !line.is_empty())
        .collect();
    assert!(
        pins.len() <= 2
            && pins
                .iter()
                .all(|pin| pin.len() == 64 && pin.bytes().all(|b| b.is_ascii_hexdigit())),
        "meeting point accepts one primary and at most one backup SPKI SHA-256 pin"
    );
    if let Ok(raw) = env::var("ELASTOS_RELEASE_RELAY_URL") {
        let relay = url::Url::parse(&raw).expect("invalid release meeting point origin");
        assert!(
            !raw.chars().any(char::is_whitespace)
                && relay.scheme() == "https"
                && relay.host().is_some()
                && relay.username().is_empty()
                && relay.password().is_none()
                && relay.path() == "/"
                && relay.query().is_none()
                && relay.fragment().is_none(),
            "release meeting point must be an HTTPS origin"
        );
        assert!(
            !pins.is_empty(),
            "release meeting point requires a repository SPKI pin"
        );
        println!("cargo:rustc-env=ELASTOS_RELEASE_RELAY_URL={raw}");
        println!(
            "cargo:rustc-env=ELASTOS_RELEASE_RELAY_SPKI_SHA256={}",
            pins.join(",")
        );
    }
    println!("cargo:rerun-if-env-changed=ELASTOS_RELEASE_VERSION");

    let version = env::var("ELASTOS_RELEASE_VERSION").unwrap_or_else(|_| {
        let pkg = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.1.0".to_string());
        format!("{pkg}-dev")
    });

    println!("cargo:rustc-env=ELASTOS_VERSION={version}");
}
