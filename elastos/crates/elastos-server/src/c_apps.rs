//! Apps and parts written in C: the switch, the C library that a project gets,
//! and the two tools that a build needs.
//!
//! This is a first version and switched off by default. Home itself has no part
//! in it: an app in C is an app like any other, so nothing here changes what
//! Home admits or runs.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{bail, ensure, Context, Result};

/// The one switch, a setting in `config.toml`.
pub const SWITCH: &str = "c_apps";

/// Refuse while the switch is off, and say how to turn it on.
pub fn ensure_on() -> Result<()> {
    ensure_on_in(&crate::sources::default_data_dir())
}

fn ensure_on_in(data_dir: &Path) -> Result<()> {
    let settings = crate::config_file::read(data_dir)?;
    ensure!(
        settings.get(SWITCH).and_then(|value| value.as_bool()) == Some(true),
        "Apps in C are a first version and switched off. To switch them on:\n  \
         elastos config set {SWITCH} true"
    );
    Ok(())
}

/// Where a project keeps the C library.
pub const LIBRARY: &str = "lib/elastos-c";

/// Path in the project, and text.
pub(crate) const FILES: [(&str, &str); 19] = [
    (
        "lib/elastos-c/include/assert.h",
        include_str!("../../../capsule-c/include/assert.h"),
    ),
    (
        "lib/elastos-c/include/ctype.h",
        include_str!("../../../capsule-c/include/ctype.h"),
    ),
    (
        "lib/elastos-c/include/elastos.h",
        include_str!("../../../capsule-c/include/elastos.h"),
    ),
    (
        "lib/elastos-c/include/elastos_part.h",
        include_str!("../../../capsule-c/include/elastos_part.h"),
    ),
    (
        "lib/elastos-c/include/limits.h",
        include_str!("../../../capsule-c/include/limits.h"),
    ),
    (
        "lib/elastos-c/include/math.h",
        include_str!("../../../capsule-c/include/math.h"),
    ),
    (
        "lib/elastos-c/include/stdarg.h",
        include_str!("../../../capsule-c/include/stdarg.h"),
    ),
    (
        "lib/elastos-c/include/stdbool.h",
        include_str!("../../../capsule-c/include/stdbool.h"),
    ),
    (
        "lib/elastos-c/include/stddef.h",
        include_str!("../../../capsule-c/include/stddef.h"),
    ),
    (
        "lib/elastos-c/include/stdint.h",
        include_str!("../../../capsule-c/include/stdint.h"),
    ),
    (
        "lib/elastos-c/include/stdio.h",
        include_str!("../../../capsule-c/include/stdio.h"),
    ),
    (
        "lib/elastos-c/include/stdlib.h",
        include_str!("../../../capsule-c/include/stdlib.h"),
    ),
    (
        "lib/elastos-c/include/string.h",
        include_str!("../../../capsule-c/include/string.h"),
    ),
    (
        "lib/elastos-c/src/check.c",
        include_str!("../../../capsule-c/src/check.c"),
    ),
    (
        "lib/elastos-c/src/check.h",
        include_str!("../../../capsule-c/src/check.h"),
    ),
    (
        "lib/elastos-c/src/ed25519.c",
        include_str!("../../../capsule-c/src/ed25519.c"),
    ),
    (
        "lib/elastos-c/src/home.c",
        include_str!("../../../capsule-c/src/home.c"),
    ),
    (
        "lib/elastos-c/src/libc.c",
        include_str!("../../../capsule-c/src/libc.c"),
    ),
    (
        "lib/elastos-c/src/part.c",
        include_str!("../../../capsule-c/src/part.c"),
    ),
];

/// Whether the program in this folder is written in C: it has C files in `src/`
/// and no `Cargo.toml`. A folder with a `Cargo.toml` is a Rust crate, as before.
pub fn is_c(program: &Path) -> Result<bool> {
    if std::fs::symlink_metadata(program.join("Cargo.toml")).is_ok() {
        return Ok(false);
    }
    let entries = match std::fs::read_dir(program.join("src")) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        entries => entries?,
    };
    for entry in entries {
        if entry?.path().extension().is_some_and(|kind| kind == "c") {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The Rust release whose linker turns C into WebAssembly, by the lines that
/// `rustc -vV` prints. The compiler of this computer only reads the C. This one
/// linker does the rest, so the program is the same one on every computer.
const RUST: &str = "1.95.0";
const RUST_LINES: [&str; 3] = [
    "release: 1.95.0",
    "commit-hash: 59807616e1fa2540724bfbac14d7976d7e4a3860",
    "LLVM version: 22.1.2",
];

/// What a build of a C program runs.
#[derive(Debug)]
pub struct Tools {
    pub clang: PathBuf,
    /// The first line of `clang --version`.
    pub clang_version: String,
    /// `rust-lld` of the pinned Rust release.
    pub linker: PathBuf,
}

pub fn tools(dir: &Path) -> Result<Tools> {
    let (clang, clang_version) = find_clang(dir)?;
    let linker = find_linker(dir)?;
    Ok(Tools {
        clang,
        clang_version,
        linker,
    })
}

/// A program with an environment that cannot change what it writes.
pub fn plain_command(program: &Path, dir: &Path) -> Command {
    let mut command = Command::new(program);
    command.current_dir(dir).stdin(Stdio::null()).env_clear();
    for key in ["PATH", "HOME", "TMPDIR", "DEVELOPER_DIR", "RUSTUP_HOME"] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    command.envs([
        ("LC_ALL", "C"),
        ("TZ", "UTC"),
        ("RUSTUP_TOOLCHAIN", RUST),
        ("RUSTUP_AUTO_INSTALL", "0"),
    ]);
    command
}

fn answer(program: &Path, dir: &Path, args: &[&str]) -> Option<String> {
    let output = plain_command(program, dir).args(args).output().ok()?;
    let text = output.status.success().then_some(output.stdout)?;
    String::from_utf8(text).ok()
}

/// The first clang here that can write WebAssembly.
fn find_clang(dir: &Path) -> Result<(PathBuf, String)> {
    for place in [
        "clang",
        "/opt/homebrew/opt/llvm/bin/clang",
        "/usr/local/opt/llvm/bin/clang",
    ] {
        let place = Path::new(place);
        let targets = answer(place, dir, &["--print-targets"]).unwrap_or_default();
        if !targets
            .lines()
            .any(|line| line.trim().starts_with("wasm32 "))
        {
            continue;
        }
        let version = answer(place, dir, &["--version"]).unwrap_or_default();
        let version = version.lines().next().unwrap_or("clang").trim().to_owned();
        return Ok((place.to_owned(), version));
    }
    bail!(
        "A program in C needs the compiler clang with its WebAssembly part, and this computer \
         has none. On Ubuntu or Debian: sudo apt install clang. On a Mac: update Apple's \
         command line tools, or run: brew install llvm"
    )
}

fn find_linker(dir: &Path) -> Result<PathBuf> {
    let rustc = Path::new("rustc");
    let missing = || {
        format!(
            "A program in C needs the linker of Rust {RUST}. To install it:\n  \
             rustup toolchain install {RUST}"
        )
    };
    let version = answer(rustc, dir, &["-vV"]).with_context(missing)?;
    let has = |wanted: &&str| version.lines().any(|line| line == *wanted);
    ensure!(RUST_LINES.iter().all(has), missing());
    let host = version
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .with_context(missing)?;
    let root = answer(rustc, dir, &["--print", "sysroot"]).with_context(missing)?;
    let linker = Path::new(root.trim())
        .join("lib/rustlib")
        .join(host)
        .join("bin")
        .join(format!("rust-lld{}", std::env::consts::EXE_SUFFIX));
    ensure!(linker.is_file(), missing());
    Ok(linker)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn the_switch_is_off_until_the_setting_says_true() {
        let home = tempfile::tempdir().unwrap();
        let said = |home: &Path| ensure_on_in(home).map_err(|error| error.to_string());
        for text in [
            None,
            Some(""),
            Some("c_apps = false\n"),
            Some("c_apps = \"true\"\n"),
            Some("dev_mode = true\n"),
        ] {
            if let Some(text) = text {
                fs::write(home.path().join("config.toml"), text).unwrap();
            }
            let refusal = said(home.path()).unwrap_err();
            assert!(
                refusal.contains("elastos config set c_apps true"),
                "{text:?}: {refusal}"
            );
        }
        fs::write(home.path().join("config.toml"), "c_apps = true\n").unwrap();
        said(home.path()).unwrap();
    }

    #[test]
    fn embedded_files_are_in_order_and_are_the_whole_library() {
        assert!(FILES.windows(2).all(|pair| pair[0].0 < pair[1].0));
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../capsule-c");
        let mut found = Vec::new();
        for folder in ["include", "src"] {
            for entry in fs::read_dir(source.join(folder)).unwrap() {
                let name = entry.unwrap().file_name().into_string().unwrap();
                found.push(format!("{LIBRARY}/{folder}/{name}"));
            }
        }
        found.sort();
        let known: Vec<_> = FILES.iter().map(|(path, _)| path.to_string()).collect();
        assert_eq!(known, found);
    }

    #[test]
    fn a_folder_with_a_cargo_file_stays_a_rust_crate() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        assert!(!is_c(root).unwrap());
        fs::create_dir(root.join("src")).unwrap();
        fs::write(root.join("src/app.h"), "").unwrap();
        assert!(!is_c(root).unwrap());
        fs::write(root.join("src/app.c"), "").unwrap();
        assert!(is_c(root).unwrap());
        fs::write(root.join("Cargo.toml"), "").unwrap();
        assert!(!is_c(root).unwrap());
    }

    /// The same Rust release as the builder of Rust apps.
    #[test]
    fn the_linker_is_the_one_of_the_pinned_builder() {
        let pin: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../tools/capsule-builder/builder-pin.json"
        ))
        .unwrap();
        assert_eq!(pin["rust_channel"], RUST);
        assert_eq!(RUST_LINES[0], format!("release: {RUST}"));
    }

    /// No name in the library is one that Home only still accepts, and no text
    /// that a person sees uses a word that Home does not use.
    #[test]
    fn the_c_library_speaks_as_home_does() {
        for (path, text) in FILES {
            assert!(!text.contains("elastos://"), "{path} teaches an old name");
            let lower = text.to_lowercase();
            for word in ["internet", "network", "carrier"] {
                assert!(!lower.contains(word), "{path} says {word}");
            }
        }
    }
}
