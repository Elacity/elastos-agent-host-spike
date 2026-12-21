//! Build only from staged files and a locally verified builder image.

use std::path::Path;

use anyhow::Result;

const PIN: &str = include_str!("../../../../../tools/capsule-builder/builder-pin.json");

#[derive(Debug, Clone)]
pub struct BuilderImage(String);

impl std::str::FromStr for BuilderImage {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        const INVALID: &str = "expected a builder image REF@sha256:<64 hex digits>";
        let (name, digest) = value.split_once("@sha256:").ok_or(INVALID)?;
        if !name.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '[')
            || name.contains(['@', '\0'])
            || name.contains(char::is_whitespace)
            || digest.len() != 64
            || !digest.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(INVALID);
        }
        Ok(Self(format!(
            "{name}@sha256:{}",
            digest.to_ascii_lowercase()
        )))
    }
}

#[derive(Debug)]
struct MissingBuilderDigest;

impl std::fmt::Display for MissingBuilderDigest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("builder-pin.json has no builder image digest. Supply --builder-image REF@sha256:<64 hex digits>")
    }
}

impl std::error::Error for MissingBuilderDigest {}

pub(super) fn builder_image(image: Option<BuilderImage>) -> Result<BuilderImage> {
    if let Some(image) = image {
        return Ok(image);
    }
    let pin: serde_json::Value = serde_json::from_str(PIN)?;
    pin["builder_image"]
        .as_str()
        .ok_or(MissingBuilderDigest)?
        .parse()
        .map_err(anyhow::Error::msg)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(super) fn stage_hermetic_source(_: &Path, _: &Path, _: &Path) -> Result<()> {
    anyhow::bail!("hermetic builds require docker or podman on Linux or macOS")
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(super) fn run_hermetic_cargo(
    _: &Path,
    _: &Path,
    _: Option<&Path>,
    image: BuilderImage,
) -> Result<Vec<u8>> {
    anyhow::bail!(
        "building with {} requires docker or podman on Linux or macOS",
        image.0
    )
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) use platform::{run_hermetic_cargo, stage_hermetic_source};

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[path = "hermetic_vendor.rs"]
mod hermetic_vendor;

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod platform {
    use std::ffi::CStr;
    use std::fs::{self, File, Permissions};
    use std::io::Read;
    use std::os::fd::{AsRawFd, OwnedFd};
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::process::{Command, Stdio};

    use anyhow::{ensure, Context, Result};
    use elastos_server::bundle_admission::BUNDLE_WALK_BUDGET;
    use nix::errno::Errno;
    use nix::fcntl::{open, openat, AtFlags, OFlag};
    use nix::sys::stat::{fstatat, Mode, SFlag};

    use super::super::{self as build, BUILD_ENV, TARGET};
    use super::{hermetic_vendor, BuilderImage, Path};

    const CONFIG: &str = r#"[net]
offline = true
[source.crates-io]
replace-with = "vendored-sources"
[source.vendored-sources]
directory = "/vendor"
"#;

    // Keep the directory open while listing its children. Each openat below
    // uses the same handle even if the original path is renamed.
    pub(super) fn visit(dir: &OwnedFd, mut child: impl FnMut(&str) -> Result<()>) -> Result<()> {
        let copy = nix::unistd::dup(dir)?;
        // SAFETY: fdopendir takes ownership of the duplicate only on success.
        let stream = unsafe { libc::fdopendir(copy.as_raw_fd()) };
        if stream.is_null() {
            return Err(std::io::Error::last_os_error().into());
        }
        std::mem::forget(copy);
        let result = (|| loop {
            Errno::clear();
            // SAFETY: stream is live and only this loop reads it.
            let item = unsafe { libc::readdir(stream) };
            if item.is_null() {
                ensure!(Errno::last_raw() == 0, "cannot list capsule directory");
                return Ok(());
            }
            // SAFETY: d_name is NUL terminated and borrowed until the next read.
            let name = unsafe { CStr::from_ptr((*item).d_name.as_ptr()) }
                .to_str()
                .context("non-UTF-8 source name")?;
            if !matches!(name, "." | "..") {
                child(name)?;
            }
        })();
        // SAFETY: the stream and its duplicate are released together.
        unsafe { libc::closedir(stream) };
        result
    }

    struct Staging<'a> {
        dest: &'a Path,
        entry: Option<PathBuf>,
        entries: usize,
        bytes: u64,
    }

    pub(super) const READ: OFlag = OFlag::O_RDONLY
        .union(OFlag::O_NOFOLLOW)
        .union(OFlag::O_NONBLOCK)
        .union(OFlag::O_CLOEXEC);

    fn source_kind(mode: libc::mode_t, path: &Path) -> Result<SFlag> {
        match SFlag::from_bits_truncate(mode) & SFlag::S_IFMT {
            kind @ (SFlag::S_IFREG | SFlag::S_IFDIR) => Ok(kind),
            SFlag::S_IFLNK => anyhow::bail!("source symlink at {}", path.display()),
            _ => anyhow::bail!("expected regular file or directory at {}", path.display()),
        }
    }

    #[test]
    fn hermetic_staging_rejects_socket_and_device_modes() {
        for kind in [SFlag::S_IFSOCK, SFlag::S_IFBLK, SFlag::S_IFCHR] {
            assert!(source_kind(kind.bits() | 0o644, Path::new("special")).is_err());
        }
    }

    impl Staging<'_> {
        fn copy_dir(&mut self, dir: OwnedFd, relative: &Path) -> Result<()> {
            let dest = self.dest.join(relative);
            fs::create_dir(&dest)?;
            fs::set_permissions(&dest, Permissions::from_mode(0o755))?;
            visit(&dir, |name| {
                self.entries = self
                    .entries
                    .checked_sub(1)
                    .context("too many source entries")?;
                let path = relative.join(name);
                ensure!(
                    path.components().count() <= BUNDLE_WALK_BUDGET.max_depth,
                    "source tree too deep"
                );
                let stat = fstatat(&dir, name, AtFlags::AT_SYMLINK_NOFOLLOW)?;
                let kind = source_kind(stat.st_mode, &path)?;
                let root_build_dir =
                    relative.as_os_str().is_empty() && matches!(name, "target" | "dist");
                if name == ".git"
                    || (self.entry.is_some() && (name == ".DS_Store" || root_build_dir))
                {
                    return Ok(());
                }
                if self.entry.as_deref() == Some(&path) {
                    ensure!(kind == SFlag::S_IFREG, "expected a regular entrypoint file");
                    return Ok(());
                }
                if kind == SFlag::S_IFDIR {
                    let child = openat(&dir, name, READ | OFlag::O_DIRECTORY, Mode::empty())?;
                    return self.copy_dir(child, &path);
                }
                let input = File::from(openat(&dir, name, READ, Mode::empty())?);
                let meta = input.metadata()?;
                ensure!(meta.is_file(), "expected regular source file");
                self.bytes = self
                    .bytes
                    .checked_sub(meta.len())
                    .context("source exceeds byte limit")?;
                let mut output = File::create_new(dest.join(name))?;
                output.set_permissions(Permissions::from_mode(0o644))?;
                let copied = std::io::copy(&mut input.take(meta.len() + 1), &mut output)?;
                ensure!(copied == meta.len(), "source changed during staging");
                Ok(())
            })
        }
    }

    fn stage(dir: &Path, dest: &Path, entry: Option<&Path>) -> Result<()> {
        let dir = build::directory_for_nofollow(dir);
        let root = open(dir, READ | OFlag::O_DIRECTORY, Mode::empty())?;
        Staging {
            dest,
            entry: entry.map(build::lexical_normal),
            entries: BUNDLE_WALK_BUDGET.max_entries,
            bytes: BUNDLE_WALK_BUDGET.max_total_bytes,
        }
        .copy_dir(root, Path::new(""))
    }

    pub(in crate::build_cmd) fn stage_hermetic_source(
        dir: &Path,
        dest_workspace: &Path,
        entry: &Path,
    ) -> Result<()> {
        stage(dir, dest_workspace, Some(entry))?;
        ensure!(
            dest_workspace.join("Cargo.lock").is_file(),
            "hermetic builds require a regular Cargo.lock file"
        );
        Ok(())
    }

    fn resolve_container_runtime() -> Result<PathBuf> {
        let path = std::env::var_os("PATH").unwrap_or_default();
        for name in ["docker", "podman"] {
            for dir in std::env::split_paths(&path).filter(|dir| !dir.as_os_str().is_empty()) {
                let candidate = dir.join(name);
                if candidate
                    .metadata()
                    .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
                {
                    return Ok(std::path::absolute(candidate)?);
                }
            }
        }
        anyhow::bail!("hermetic builds require docker or podman on PATH")
    }

    fn rootless_podman(runtime: &Path) -> bool {
        runtime.file_name().is_some_and(|name| name == "podman") && !nix::unistd::getuid().is_root()
    }

    fn inspect(runtime: &Path, image: &str) -> Result<()> {
        let output = Command::new(runtime)
            .args(["image", "inspect", image])
            .stdin(Stdio::null())
            .output()?;
        ensure!(
            output.status.success(),
            "cannot inspect the local builder image digest for {image}"
        );
        let data: Vec<serde_json::Value> =
            serde_json::from_slice(&output.stdout).context("cannot verify builder image digest")?;
        let (_, digest) = image.split_once('@').context("missing image digest")?;
        ensure!(
            data.len() == 1
                && (data[0]["Digest"].as_str() == Some(digest)
                    || data[0]["RepoDigests"]
                        .as_array()
                        .is_some_and(|refs| refs.iter().any(|r| {
                            r.as_str()
                                .and_then(|s| s.split_once('@'))
                                .is_some_and(|(_, d)| d == digest)
                        }))),
            "local builder image digest does not match {image}"
        );
        Ok(())
    }

    // Host Cargo metadata would run outside the pinned environment.
    fn cdylib(workspace: &Path) -> Result<String> {
        let manifest: toml::Value =
            toml::from_str(&fs::read_to_string(workspace.join("Cargo.toml"))?)?;
        let lib = manifest.get("lib").context("missing cdylib target")?;
        ensure!(
            lib.get("crate-type")
                .and_then(|v| v.as_array())
                .is_some_and(|types| types.iter().any(|t| t.as_str() == Some("cdylib"))),
            "component crate must expose a cdylib target"
        );
        let name = lib
            .get("name")
            .or_else(|| manifest.get("package")?.get("name"))
            .and_then(|v| v.as_str())
            .context("missing cdylib name")?;
        ensure!(
            !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-')),
            "invalid cdylib name"
        );
        Ok(name.replace('-', "_"))
    }

    fn read_core(target: &Path, name: &str) -> Result<Vec<u8>> {
        let path = Path::new(TARGET)
            .join("release")
            .join(format!("{name}.wasm"));
        let file =
            build::bundle_file(target, &path, false).context("cannot open built core module")?;
        let meta = file.metadata()?;
        let limit = BUNDLE_WALK_BUDGET.max_total_bytes;
        ensure!(
            meta.is_file() && meta.len() <= limit,
            "expected regular core module within size limit"
        );
        let mut core = Vec::new();
        file.take(meta.len() + 1).read_to_end(&mut core)?;
        ensure!(
            core.len() as u64 == meta.len(),
            "core module changed during read"
        );
        Ok(core)
    }

    // "." is a byte in ordinary component text, including the Bus v2 export.
    // Scan the absolute canonical directory of a relative host path instead.
    fn canonical_host_path(path: &Path) -> Result<PathBuf> {
        if path.is_absolute() {
            return Ok(path.to_path_buf());
        }
        let absolute = std::path::absolute(path)
            .with_context(|| format!("cannot resolve relative host path {}", path.display()))?;
        absolute
            .canonicalize()
            .with_context(|| format!("cannot resolve relative host path {}", path.display()))
    }

    pub(in crate::build_cmd) fn run_hermetic_cargo(
        dir: &Path,
        root: &Path,
        vendor: Option<&Path>,
        image: BuilderImage,
    ) -> Result<Vec<u8>> {
        let workspace = root.join("workspace");
        let name = cdylib(&workspace)?;
        let mut forbidden = vec![
            build::path_text(dir)?,
            build::path_text(root)?,
            build::source_root()?,
            build::home_folder()?,
        ];
        for key in ["CARGO_HOME", "RUSTUP_HOME", "TMPDIR"] {
            if let Some(path) = std::env::var_os(key).filter(|p| !p.is_empty()) {
                let resolved = canonical_host_path(Path::new(&path))?;
                forbidden.push(build::path_text(&resolved)?);
            }
        }
        let vendor = match vendor {
            Some(source) => {
                let dest = root.join("vendor");
                let path = source
                    .canonicalize()
                    .context("cannot find --vendor directory")?;
                ensure!(
                    !root.starts_with(&path),
                    "vendor directory contains the build directory"
                );
                forbidden.push(build::path_text(&path)?);
                stage(source, &dest, None).context("cannot stage --vendor directory")?;
                dest
            }
            None if workspace.join("vendor").try_exists()? => workspace.join("vendor"),
            None => {
                let dest = root.join("vendor");
                let home = std::env::var_os("CARGO_HOME")
                    .filter(|p| !p.is_empty())
                    .map(PathBuf::from)
                    .unwrap_or(PathBuf::from(build::home_folder()?).join(".cargo"));
                hermetic_vendor::check_path_dependencies(&workspace)?;
                hermetic_vendor::materialize_vendor_from_cargo_cache(
                    &fs::read(workspace.join("Cargo.lock"))?,
                    &home,
                    &dest,
                )?;
                dest
            }
        };
        ensure!(
            vendor.is_dir(),
            "hermetic builds require --vendor <DIR> or a vendor directory in the capsule"
        );
        let runtime = resolve_container_runtime()?;
        inspect(&runtime, &image.0)?;
        let config = root.join("config");
        let target = root.join("target");
        let config_file = config.join("config.toml");
        fs::create_dir(&config)?;
        fs::set_permissions(&config, Permissions::from_mode(0o755))?;
        fs::write(&config_file, CONFIG)?;
        fs::set_permissions(&config_file, Permissions::from_mode(0o644))?;
        fs::create_dir(&target)?;

        let mut command = Command::new(&runtime);
        command.stdin(Stdio::null()).args([
            "run",
            "--rm",
            "--pull=never",
            "--platform=linux/amd64",
            "--network=none",
            "--read-only",
            "--cap-drop=ALL",
            "--security-opt=no-new-privileges",
        ]);
        if rootless_podman(&runtime) {
            command.arg("--userns=keep-id");
        }
        command
            .arg("--user")
            .arg(format!(
                "{}:{}",
                nix::unistd::getuid(),
                nix::unistd::getgid()
            ))
            .args(["--tmpfs", "/tmp:rw,nosuid", "-w", "/workspace"]);
        for (path, mount) in [
            (workspace, "/workspace:ro"),
            (vendor, "/vendor:ro"),
            (config, "/cargo-config:ro"),
            (target.clone(), "/target:rw"),
        ] {
            let path = build::path_text(&path)?;
            ensure!(!path.contains(':'), "container mount path contains a colon");
            command.arg("-v").arg(format!("{path}:{mount}"));
        }
        for (key, value) in BUILD_ENV.iter().copied().chain([
            ("CARGO_HOME", "/tmp/cargo-home"),
            ("HOME", "/tmp/home"),
            ("USER", "builder"),
            ("CARGO_TARGET_DIR", "/target"),
        ]) {
            command.arg("-e").arg(format!("{key}={value}"));
        }
        let flags = [
            "--remap-path-prefix=/workspace=/src",
            "--remap-path-prefix=/vendor=/deps",
            "--remap-path-prefix=/target=/build",
            "--remap-path-prefix=/usr/local/rustup=/rustup",
            "--remap-path-prefix=/usr/local/cargo=/cargo",
            "-Cdebuginfo=0",
            "-Cstrip=symbols",
        ]
        .join("\u{1f}");
        let status = command
            .arg("-e")
            .arg(format!("CARGO_ENCODED_RUSTFLAGS={flags}"))
            .arg(image.0)
            .args([
                "cargo",
                "build",
                "--locked",
                "--offline",
                "--lib",
                "--target",
                TARGET,
                "--release",
                "--manifest-path",
                "/workspace/Cargo.toml",
                "--config",
                "/cargo-config/config.toml",
            ])
            .stdout(Stdio::null())
            .status()?;
        ensure!(status.success(), "hermetic cargo build failed ({status})");
        build::encode_and_scan(&read_core(&target, &name)?, &forbidden)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn hermetic_missing_digest_is_a_typed_error() {
        let err = super::builder_image(None).unwrap_err();
        assert!(err.is::<super::MissingBuilderDigest>());
        assert!(err.to_string().contains("--builder-image REF@sha256:"));
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn hermetic_staging_refuses_special_files_invalid_names_and_oversized_trees() {
        use std::fs;
        use std::path::Path;

        use elastos_server::bundle_admission::BUNDLE_WALK_BUDGET;

        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("source");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("Cargo.lock"), "").unwrap();
        let refuse = |reason: &str| {
            let temp = tempfile::tempdir().unwrap();
            let err = super::stage_hermetic_source(
                &dir,
                &temp.path().join("workspace"),
                Path::new("hello.component.wasm"),
            )
            .unwrap_err();
            assert!(err.to_string().contains(reason), "{err}");
        };
        let path = dir.join("special");
        nix::unistd::mkfifo(&path, nix::sys::stat::Mode::S_IRWXU).unwrap();
        refuse("regular file");
        fs::remove_file(&path).unwrap();
        // APFS requires valid UTF-8 names. Linux also permits arbitrary bytes.
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::ffi::OsStrExt;
            let invalid = dir.join(std::ffi::OsStr::from_bytes(b"\xff"));
            fs::write(&invalid, "").unwrap();
            refuse("non-UTF-8");
            fs::remove_file(invalid).unwrap();
        }
        fs::File::create(&path)
            .unwrap()
            .set_len(BUNDLE_WALK_BUDGET.max_total_bytes + 1)
            .unwrap();
        refuse("byte limit");
        fs::remove_file(path).unwrap();
        fs::create_dir_all(dir.join("d/".repeat(BUNDLE_WALK_BUDGET.max_depth + 1))).unwrap();
        refuse("too deep");
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn hermetic_staging_keeps_nested_module_dist_and_vendor_crate_target() {
        use std::fs;
        use std::path::Path;

        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("source");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("Cargo.lock"), "lock").unwrap();
        fs::create_dir_all(dir.join("src/widget/dist")).unwrap();
        fs::write(dir.join("src/widget/mod.rs"), "mod dist;\n").unwrap();
        fs::write(
            dir.join("src/widget/dist/generated.rs"),
            "pub fn generated() {}\n",
        )
        .unwrap();
        fs::create_dir_all(dir.join("vendor/cc/src/target")).unwrap();
        fs::write(dir.join("vendor/cc/src/target/keep.rs"), "kept\n").unwrap();
        fs::write(dir.join("vendor/cc/.cargo-checksum.json"), "{}\n").unwrap();
        fs::write(dir.join("src/widget/dist/.git"), "drop\n").unwrap();
        fs::create_dir_all(dir.join("vendor/cc/.git")).unwrap();
        fs::write(dir.join("vendor/cc/.git/HEAD"), "drop\n").unwrap();
        fs::create_dir_all(dir.join("src/widget/.git")).unwrap();
        fs::write(dir.join("src/widget/.git/config"), "drop\n").unwrap();
        for name in ["target", "dist", ".git"] {
            let path = dir.join(name);
            fs::create_dir(&path).unwrap();
            fs::write(path.join("drop.txt"), "drop\n").unwrap();
        }
        fs::write(dir.join(".DS_Store"), "drop\n").unwrap();
        fs::write(dir.join("src/.DS_Store"), "drop\n").unwrap();
        fs::write(dir.join("vendor/cc/.DS_Store"), "drop\n").unwrap();
        let dest = root.path().join("workspace");
        super::stage_hermetic_source(&dir, &dest, Path::new("hello.component.wasm")).unwrap();
        assert_eq!(
            fs::read_to_string(dest.join("src/widget/dist/generated.rs")).unwrap(),
            "pub fn generated() {}\n"
        );
        assert_eq!(
            fs::read_to_string(dest.join("src/widget/mod.rs")).unwrap(),
            "mod dist;\n"
        );
        assert_eq!(
            fs::read_to_string(dest.join("vendor/cc/src/target/keep.rs")).unwrap(),
            "kept\n"
        );
        assert_eq!(
            fs::read_to_string(dest.join("vendor/cc/.cargo-checksum.json")).unwrap(),
            "{}\n"
        );
        assert!(!dest.join("src/widget/.git").exists());
        assert!(!dest.join("src/widget/dist/.git").exists());
        assert!(!dest.join("vendor/cc/.git").exists());
        assert!(dest.join("src/widget/dist").is_dir());
        assert!(dest.join("vendor/cc/src/target").is_dir());
        for name in ["target", "dist", ".git", ".DS_Store"] {
            assert!(!dest.join(name).exists(), "{name} was staged");
        }
        assert!(!dest.join("src/.DS_Store").exists());
        assert!(!dest.join("vendor/cc/.DS_Store").exists());
    }
}
