//! Construct Cargo's directory source from the locked archives only.

use std::fs::{self, File, Permissions};
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path};

use anyhow::{ensure, Context, Result};
use elastos_bundle_identity::Budget;
use elastos_server::bundle_admission::BUNDLE_WALK_BUDGET;
use flate2::bufread::GzDecoder;
use nix::errno::Errno;
use nix::fcntl::{open, openat, OFlag};
use nix::sys::stat::Mode;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::platform::{visit, READ};

#[derive(Deserialize)]
struct Lockfile {
    package: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    version: String,
    source: Option<String>,
    checksum: Option<String>,
}

#[derive(Debug)]
enum CacheError {
    Missing(String),
    Checksum(String),
}

impl std::fmt::Display for CacheError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing(id) => write!(f, "missing {id}.crate in the Cargo cache"),
            Self::Checksum(id) => write!(f, "{id}.crate checksum does not match Cargo.lock"),
        }?;
        f.write_str(". Run cargo fetch --locked or pass --vendor <dir>")
    }
}

impl std::error::Error for CacheError {}

// Cargo omits the source of path packages in Cargo.lock. Check the staged
// manifests, where paths are relative to each declaring package.
pub(super) fn check_path_dependencies(workspace: &Path) -> Result<()> {
    fn check(dir: &Path, depth: usize) -> Result<()> {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                check(&entry.path(), depth + 1)?;
            } else if entry.file_name() == "Cargo.toml" {
                let manifest: toml::Table = toml::from_str(&fs::read_to_string(entry.path())?)?;
                check_tables(&manifest, depth)?;
            }
        }
        Ok(())
    }

    fn check_tables(table: &toml::Table, depth: usize) -> Result<()> {
        for (key, value) in table {
            let Some(section) = value.as_table() else {
                continue;
            };
            match key.as_str() {
                "workspace" => check_tables(section, depth)?,
                "target" => {
                    for target in section.values().filter_map(toml::Value::as_table) {
                        check_tables(target, depth)?;
                    }
                }
                "patch" => {
                    for registry in section.values().filter_map(toml::Value::as_table) {
                        check_deps(registry, depth)?;
                    }
                }
                "dependencies" | "dev-dependencies" | "build-dependencies" | "dev_dependencies"
                | "build_dependencies" | "replace" => check_deps(section, depth)?,
                _ => {}
            }
        }
        Ok(())
    }

    fn check_deps(deps: &toml::Table, depth: usize) -> Result<()> {
        for (name, dep) in deps {
            ensure!(
                dep.get("git").is_none(),
                say!("cli.git_dependency_name_requires_vendor"),
                name = name
            );
            if let Some(path) = dep.get("path").and_then(toml::Value::as_str) {
                let path = Path::new(path);
                let (mut level, relative) = match path.strip_prefix("/workspace") {
                    Ok(relative) => (0, relative),
                    Err(_) => (depth, path),
                };
                for part in relative.components() {
                    match part {
                        Component::Normal(_) => level += 1,
                        Component::CurDir => {}
                        Component::ParentDir if level > 0 => level -= 1,
                        _ => anyhow::bail!(
                            say!("cli.dependency_name_is_outside_workspace_pass"),
                            name = name
                        ),
                    }
                }
            }
        }
        Ok(())
    }
    check(workspace, 0)
}

fn registries(home: &Path) -> Result<Vec<OwnedFd>> {
    let flags = READ | OFlag::O_DIRECTORY;
    let cache = open(home, flags, Mode::empty())
        .and_then(|home| openat(&home, "registry", flags, Mode::empty()))
        .and_then(|registry| openat(&registry, "cache", flags, Mode::empty()));
    let cache = match cache {
        Ok(cache) => cache,
        Err(Errno::ENOENT) => return Ok(Vec::new()),
        Err(err) => return Err(err.into()),
    };
    let mut names = Vec::new();
    visit(&cache, |name| {
        names.push(name.to_owned());
        Ok(())
    })?;
    names.sort();
    let mut dirs = Vec::new();
    for name in names {
        match openat(&cache, name.as_str(), flags, Mode::empty()) {
            Ok(dir) => dirs.push(dir),
            Err(Errno::ENOTDIR) => continue,
            Err(err) => return Err(err.into()),
        }
    }
    Ok(dirs)
}

fn verified_archive(dirs: &[OwnedFd], id: &str, checksum: &str) -> Result<Vec<u8>> {
    let name = format!("{id}.crate");
    let mut saw_mismatch = false;
    for dir in dirs {
        let file = match openat(dir, name.as_str(), READ, Mode::empty()) {
            Ok(fd) => File::from(fd),
            Err(Errno::ENOENT) => continue,
            Err(err) => return Err(anyhow::Error::from(err).context(format!("cannot open {name}"))),
        };
        let limit = BUNDLE_WALK_BUDGET.max_total_bytes;
        let meta = file.metadata()?;
        ensure!(
            meta.is_file() && meta.len() <= limit,
            "expected regular {name} within byte limit"
        );
        let mut bytes = Vec::new();
        file.take(limit + 1).read_to_end(&mut bytes)?;
        ensure!(bytes.len() as u64 <= limit, "{name} exceeds byte limit");
        if hex::encode(Sha256::digest(&bytes)) == checksum {
            return Ok(bytes);
        }
        saw_mismatch = true;
    }
    if saw_mismatch {
        Err(CacheError::Checksum(id.to_owned()).into())
    } else {
        Err(CacheError::Missing(id.to_owned()).into())
    }
}

fn directory(path: &Path) -> Result<()> {
    fs::create_dir(path)?;
    fs::set_permissions(path, Permissions::from_mode(0o755))?;
    Ok(())
}

fn new_file(path: &Path) -> Result<File> {
    let file = File::create_new(path)?;
    file.set_permissions(Permissions::from_mode(0o644))?;
    Ok(file)
}

fn count_entry(budget: &mut Budget) -> Result<()> {
    budget.max_entries = budget
        .max_entries
        .checked_sub(1)
        .context("too many vendor entries")?;
    Ok(())
}

fn extract(bytes: &[u8], dest: &Path, id: &str, budget: &mut Budget) -> Result<()> {
    // Bound the full decoded stream, including tar extensions and padding.
    let mut archive = tar::Archive::new(GzDecoder::new(bytes).take(budget.max_total_bytes + 1));
    archive.set_ignore_zeros(true);
    for item in archive.entries()? {
        let mut item = item?;
        let kind = item.header().entry_type();
        ensure!(
            kind.is_file() || (kind.is_dir() && item.size() == 0),
            "unsupported tar entry"
        );
        ensure!(
            item.size() <= budget.max_total_bytes,
            "vendor byte limit exceeded"
        );
        let path = item.path()?;
        let relative = path.strip_prefix(id).context("invalid crate path")?;
        ensure!(
            path.as_os_str().len() <= budget.max_path_bytes
                && path.components().count() <= budget.max_depth
                && relative
                    .components()
                    .all(|c| matches!(c, Component::Normal(_))),
            "invalid crate path"
        );
        let parents = if kind.is_file() {
            relative.parent().context("invalid file path")?
        } else {
            relative
        };
        let mut output = dest.to_owned();
        for part in parents {
            output.push(part);
            if !output.is_dir() {
                count_entry(budget)?;
                directory(&output)?;
            }
        }
        count_entry(budget)?;
        if kind.is_file() {
            let mut file = new_file(&dest.join(relative))?;
            let copied = io::copy(&mut item, &mut file)?;
            ensure!(copied == item.size(), "truncated tar entry");
        }
    }
    let stream = archive.into_inner();
    budget.max_total_bytes = stream
        .limit()
        .checked_sub(1)
        .context("vendor byte limit exceeded")?;
    ensure!(
        stream.into_inner().into_inner().is_empty(),
        "trailing bytes after gzip stream"
    );
    ensure!(dest.join("Cargo.toml").is_file(), "missing Cargo.toml");
    Ok(())
}

pub(super) fn materialize_vendor_from_cargo_cache(
    lockfile_bytes: &[u8],
    cargo_home: &Path,
    dest_vendor: &Path,
) -> Result<()> {
    let lock: Lockfile = toml::from_str(std::str::from_utf8(lockfile_bytes)?)
        .context("cannot read Cargo.lock for offline vendor")?;
    let mut budget = BUNDLE_WALK_BUDGET;
    directory(dest_vendor)?;
    let dirs = registries(cargo_home)?;
    for pkg in lock.package {
        let id = format!("{}-{}", pkg.name, pkg.version);
        let Some(source) = pkg.source else {
            ensure!(
                pkg.checksum.is_none(),
                "missing source for {id} in Cargo.lock"
            );
            continue;
        };
        ensure!(
            matches!(
                source.as_str(),
                "registry+https://github.com/rust-lang/crates.io-index"
                    | "sparse+https://index.crates.io/"
            ),
            say!("cli.unsupported_source_for_id_pass_vendor"),
            id = id
        );
        ensure!(
            !pkg.name.is_empty()
                && pkg
                    .name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
                && semver::Version::parse(&pkg.version).is_ok(),
            "invalid Cargo.lock package {id}"
        );
        let checksum = pkg
            .checksum
            .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .with_context(|| format!("missing or invalid Cargo.lock checksum for {id}"))?
            .to_ascii_lowercase();
        // The decoder receives the same bytes we hashed, even if the cache changes.
        let bytes = verified_archive(&dirs, &id, &checksum)?;
        let dest = dest_vendor.join(&id);
        count_entry(&mut budget)?;
        directory(&dest)?;
        extract(&bytes, &dest, &id, &mut budget)
            .with_context(|| format!("cannot extract {id}.crate"))?;
        count_entry(&mut budget)?;
        write!(
            new_file(&dest.join(".cargo-checksum.json"))?,
            r#"{{"files":{{}},"package":"{checksum}"}}"#
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::process::Command;

    use flate2::{write::GzEncoder, Compression};
    use sha2::{Digest, Sha256};

    use super::{
        check_path_dependencies, extract, materialize_vendor_from_cargo_cache, CacheError,
        BUNDLE_WALK_BUDGET,
    };
    use crate::build_cmd::{run_with_options, BuildOptions};

    fn archive(path: &str, kind: tar::EntryType) -> Vec<u8> {
        let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
        let manifest = b"[package]\nname='demo'\nversion='1.0.0'\n";
        for (name, data, ty) in [
            (
                "demo-1.0.0/Cargo.toml",
                manifest.as_slice(),
                tar::EntryType::Regular,
            ),
            (path, b"".as_slice(), kind),
        ] {
            let mut header = tar::Header::new_gnu();
            // Build raw names so the fixture can include invalid paths.
            header.as_mut_bytes()[..name.len()].copy_from_slice(name.as_bytes());
            header.set_mode(0o666);
            header.set_entry_type(ty);
            header.set_size(data.len() as u64);
            header.set_cksum();
            tar.append(&header, data).unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn vendor_limits_span_archives_and_include_implicit_directories() {
        let bytes = archive("demo-1.0.0/src/lib.rs", tar::EntryType::Regular);
        let decoded = std::io::copy(
            &mut flate2::read::GzDecoder::new(&bytes[..]),
            &mut std::io::sink(),
        )
        .unwrap();
        // Each extraction needs two files and one implicit directory.
        for (entries, total_bytes, reason) in [
            (5, 2 * decoded, "entries"),
            (6, 2 * decoded - 1, "byte limit"),
        ] {
            let mut budget = super::Budget {
                max_entries: entries,
                max_total_bytes: total_bytes,
                ..BUNDLE_WALK_BUDGET
            };
            let first = tempfile::tempdir().unwrap();
            let second = tempfile::tempdir().unwrap();
            extract(&bytes, first.path(), "demo-1.0.0", &mut budget).unwrap();
            let err = extract(&bytes, second.path(), "demo-1.0.0", &mut budget).unwrap_err();
            assert!(err.to_string().contains(reason), "{err}");
        }
    }

    #[test]
    fn vendor_checks_staged_path_dependencies_relative_to_each_manifest() {
        let root = tempfile::tempdir().unwrap();
        let child = root.path().join("member");
        fs::create_dir(&child).unwrap();
        let file = child.join("Cargo.toml");
        fs::write(&file, "[dependencies]\nlocal={path='../sibling'}").unwrap();
        check_path_dependencies(root.path()).unwrap();
        for path in ["../../outside", "/outside"] {
            fs::write(
                &file,
                format!("[target.'cfg(unix)'.build-dependencies]\nexternal={{path='{path}'}}"),
            )
            .unwrap();
            let err = check_path_dependencies(root.path())
                .unwrap_err()
                .to_string();
            assert!(
                err.contains("external") && err.contains("--vendor"),
                "{err}"
            );
        }
    }

    #[test]
    fn vendor_refuses_unsupported_sources_and_unverified_registry_packages() {
        for (source, reason) in [
            ("git+https://example.org/demo", "--vendor"),
            ("path+file:///outside", "--vendor"),
            ("registry+https://example.org/index", "--vendor"),
            (
                "registry+https://github.com/rust-lang/crates.io-index",
                "checksum",
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let lock = format!("[[package]]\nname='demo'\nversion='1.0.0'\nsource='{source}'");
            let err = materialize_vendor_from_cargo_cache(
                lock.as_bytes(),
                dir.path(),
                &dir.path().join("vendor"),
            )
            .unwrap_err();
            assert!(err.to_string().contains(reason), "{err}");
        }
    }

    #[test]
    fn vendor_uses_matching_archive_after_a_registry_checksum_mismatch() {
        let home = tempfile::tempdir().unwrap();
        let cache = home.path().join("registry/cache");
        let bytes = archive("demo-1.0.0/src/lib.rs", tar::EntryType::Regular);
        let checksum = hex::encode(Sha256::digest(&bytes));
        for (registry, contents) in [("a-mirror", b"wrong".as_slice()), ("b-index", &bytes)] {
            let dir = cache.join(registry);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("demo-1.0.0.crate"), contents).unwrap();
        }

        let dirs = super::registries(home.path()).unwrap();
        assert_eq!(
            super::verified_archive(&dirs, "demo-1.0.0", &checksum).unwrap(),
            bytes
        );
    }

    #[test]
    fn hermetic_build_materializes_verified_vendor_from_cargo_cache_and_refuses_tampered_crate() {
        use elastos_common::test_process::TestCommand as _;
        const CHILD: &str = "ELASTOS_TEST_CACHE_VENDOR";
        if std::env::var_os(CHILD).is_none() {
            let temp = tempfile::tempdir().unwrap();
            let result = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "build_cmd::hermetic::hermetic_vendor::tests::hermetic_build_materializes_verified_vendor_from_cargo_cache_and_refuses_tampered_crate",
                    "--nocapture",
                ])
                .current_dir(temp.path())
                .env(CHILD, "1")
                .env("PATH", temp.path())
                .env("CARGO_HOME", temp.path().join("cargo"))
                .test_output()
                .unwrap();
            assert!(result.status.success(), "{result:?}");
            let stdout = String::from_utf8_lossy(&result.stdout);
            assert!(
                stdout.contains("1 passed"),
                "child selected no test: {stdout}"
            );
            assert!(temp.path().join("out/hello.component.wasm").is_file());
            return;
        }

        elastos_server::init::init_bus2_capsule("hello").unwrap();
        fs::write(
            "hello/Cargo.toml",
            r#"[package]
name = "hello"
version = "0.1.0"
[lib]
crate-type = ["cdylib"]
[dependencies]
demo = "1"
"#,
        )
        .unwrap();
        fs::write(
            "core.wasm",
            include_bytes!("../../../../tests/fixtures/components/starter/starter-core.wasm"),
        )
        .unwrap();
        fs::write(
            "docker",
            r#"#!/usr/bin/python3
import json, stat, sys
from pathlib import Path
Path('called').touch()
args = sys.argv[1:]
if args[:2] == ['image', 'inspect']:
    print(json.dumps([{'RepoDigests': [args[2]]}]))
    sys.exit()
assert args[0] == 'run' and '--network=none' in args
vendor, = [Path(a.split(':')[0]) for a in args if a.endswith(':/vendor:ro')]
assert list(vendor.iterdir()) == [vendor/'demo-1.0.0']
pkg = vendor/'demo-1.0.0'
assert (pkg/'.cargo-checksum.json').read_bytes() == Path('checksum').read_bytes()
assert (pkg/'Cargo.toml').is_file() and (pkg/'src/lib.rs').is_file()
for p in [vendor, *vendor.rglob('*')]:
    assert stat.S_IMODE(p.stat().st_mode) == (0o755 if p.is_dir() else 0o644), p
target, = [Path(a.split(':')[0]) for a in args if a.endswith(':/target:rw')]
out = target/'wasm32-unknown-unknown/release'
out.mkdir(parents=True)
(out/'hello.wasm').write_bytes(Path('core.wasm').read_bytes())
"#,
        )
        .unwrap();
        fs::set_permissions("docker", fs::Permissions::from_mode(0o755)).unwrap();
        let cache = Path::new("cargo/registry/cache/index.crates.io-test/demo-1.0.0.crate");
        fs::create_dir_all(cache.parent().unwrap()).unwrap();
        let seed = |bytes: &[u8]| {
            fs::write(cache, bytes).unwrap();
            let hash = hex::encode(Sha256::digest(bytes));
            fs::write(
                "checksum",
                format!(r#"{{"files":{{}},"package":"{hash}"}}"#),
            )
            .unwrap();
            fs::write(
                "hello/Cargo.lock",
                format!(
                    r#"version = 4
[[package]]
name = "hello"
version = "0.1.0"
dependencies = ["demo"]
[[package]]
name = "demo"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "{hash}"
"#
                ),
            )
            .unwrap();
        };
        let build = |out: &str| {
            run_with_options(BuildOptions {
                dir: "hello".into(),
                out: Some(out.into()),
                hermetic: true,
                builder_image: Some(
                    format!("builder@sha256:{}", "a".repeat(64))
                        .parse()
                        .unwrap(),
                ),
                ..Default::default()
            })
        };
        let mut bytes = archive("demo-1.0.0/src/lib.rs", tar::EntryType::Regular);
        seed(&bytes);
        nix::sys::stat::umask(nix::sys::stat::Mode::S_IRWXG | nix::sys::stat::Mode::S_IRWXO);
        let result = build("out");
        assert!(result.is_ok(), "{result:?}");
        fs::remove_file("called").unwrap();
        let refuse = |reason: &str| {
            let err = build("refused").unwrap_err();
            assert!(!Path::new("refused").exists(), "bundle left for {reason}");
            assert!(
                !Path::new("called").exists(),
                "runtime started for {reason}"
            );
            let message = format!("{err:#}");
            assert!(
                message.contains("demo-1.0.0") && message.contains(reason),
                "{message}"
            );
            err
        };
        bytes[0] ^= 1;
        fs::write(cache, bytes).unwrap();
        assert!(matches!(
            refuse("checksum").downcast_ref::<CacheError>(),
            Some(CacheError::Checksum(_))
        ));
        fs::remove_file(cache).unwrap();
        assert!(matches!(
            refuse("cargo fetch --locked").downcast_ref::<CacheError>(),
            Some(CacheError::Missing(_))
        ));
        for path in ["demo-1.0.0/../outside", "/absolute", "other/file"] {
            seed(&archive(path, tar::EntryType::Regular));
            refuse("path");
        }
        for ty in [
            tar::EntryType::Symlink,
            tar::EntryType::Link,
            tar::EntryType::Fifo,
        ] {
            seed(&archive("demo-1.0.0/link", ty));
            refuse("entry");
        }
    }
}
