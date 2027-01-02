//! Build only from staged files and a locally verified builder image.

use std::path::Path;

use anyhow::Result;

const PIN: &str = include_str!("../../../../../tools/capsule-builder/builder-pin.json");

#[derive(Debug, Clone)]
pub struct BuilderImage {
    reference: String,
    /// The pinned official image has no wasm32 library. It comes from the
    /// local Rust install, checked against the pin. An image the caller names
    /// must bring its own.
    wasm_std: Option<WasmStd>,
}

#[derive(Debug, Clone)]
struct WasmStd {
    channel: String,
    tree_sha256: String,
}

impl BuilderImage {
    /// The image and, for the embedded pin, the library digest.
    pub(super) fn receipt(&self) -> (String, Option<String>) {
        let library = self.wasm_std.as_ref().map(|pin| pin.tree_sha256.clone());
        (self.reference.clone(), library)
    }
}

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
        Ok(Self {
            reference: format!("{name}@sha256:{}", digest.to_ascii_lowercase()),
            wasm_std: None,
        })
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
    match image {
        Some(image) => Ok(image),
        None => pinned_image(PIN),
    }
}

fn pinned_image(pin: &str) -> Result<BuilderImage> {
    let pin: serde_json::Value = serde_json::from_str(pin)?;
    let field = |name: &str| pin[name].as_str().ok_or(MissingBuilderDigest);
    let mut image: BuilderImage = field("builder_image")?
        .parse()
        .map_err(anyhow::Error::msg)?;
    image.wasm_std = Some(WasmStd {
        channel: field("rust_channel")?.to_owned(),
        tree_sha256: field("wasm_std_tree_sha256")?.to_owned(),
    });
    Ok(image)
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
    image: &BuilderImage,
    _: &Path,
) -> Result<super::Core> {
    let library = image.wasm_std.as_ref().map_or_else(String::new, |pin| {
        format!(" and the Rust {} library {}", pin.channel, pin.tree_sha256)
    });
    anyhow::bail!(
        "building with {}{library} requires docker or podman on Linux or macOS",
        image.reference
    )
}

/// Cargo ends with 101 when the app does not compile: that is not the
/// computer's fault. Any other failure on a computer that is not x86-64 may
/// mean that it cannot run the builder at all.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn amd64_hint(code: Option<i32>, arch: &str) -> &'static str {
    if code == Some(101) || arch == "x86_64" {
        return "";
    }
    ". The builder is an amd64 image, so this computer must be able to run amd64 programs: \
     Rosetta in a virtual machine on a Mac, or QEMU"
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
    use sha2::{Digest, Sha256};

    use super::super::{self as build, BUILD_ENV, TARGET};
    use super::{hermetic_vendor, BuilderImage, Path, WasmStd};

    // The wasm32 library is about 90 MB, more than one capsule may hold.
    const WASM_STD_MAX_BYTES: u64 = 256 * 1024 * 1024;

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

    fn stage(dir: &Path, dest: &Path, entry: Option<&Path>, bytes: u64) -> Result<()> {
        let dir = build::directory_for_nofollow(dir);
        let root = open(dir, READ | OFlag::O_DIRECTORY, Mode::empty())?;
        Staging {
            dest,
            entry: entry.map(build::lexical_normal),
            entries: BUNDLE_WALK_BUDGET.max_entries,
            bytes,
        }
        .copy_dir(root, Path::new(""))
    }

    pub(in crate::build_cmd) fn stage_hermetic_source(
        dir: &Path,
        dest_workspace: &Path,
        entry: &Path,
    ) -> Result<()> {
        let limit = BUNDLE_WALK_BUDGET.max_total_bytes;
        stage(dir, dest_workspace, Some(entry), limit)?;
        ensure!(
            dest_workspace.join("Cargo.lock").is_file(),
            "hermetic builds require a regular Cargo.lock file"
        );
        Ok(())
    }

    /// SHA-256 over each file in path order: relative path, NUL, content digest.
    fn tree_sha256(root: &Path) -> Result<String> {
        fn files(dir: &Path, found: &mut Vec<PathBuf>) -> Result<()> {
            for item in fs::read_dir(dir)? {
                let item = item?;
                if item.file_type()?.is_dir() {
                    files(&item.path(), found)?;
                } else {
                    found.push(item.path());
                }
            }
            Ok(())
        }
        let mut found = Vec::new();
        files(root, &mut found)?;
        let mut names = found
            .iter()
            .map(|path| Ok((build::modules::path_text(path.strip_prefix(root)?)?, path)))
            .collect::<Result<Vec<_>>>()?;
        names.sort();
        let mut tree = Sha256::new();
        for (name, path) in names {
            let mut content = Sha256::new();
            std::io::copy(&mut File::open(path)?, &mut content)?;
            tree.update(name.as_bytes());
            tree.update([0]);
            tree.update(content.finalize());
        }
        Ok(hex::encode(tree.finalize()))
    }

    /// Copy the wasm32 library out of the local Rust install, then check the
    /// copy, so the container sees exactly the bytes that were checked.
    pub(super) fn stage_wasm_std(rustup: &Path, pin: &WasmStd, dest: &Path) -> Result<()> {
        let fix = format!(
            say!("cli.run_rustup_toolchain_install_channel_target"),
            channel = pin.channel,
            TARGET = TARGET
        );
        let prefix = format!("{}-", pin.channel);
        let mut installed = Vec::new();
        for item in fs::read_dir(rustup.join("toolchains"))
            .with_context(|| format!("no Rust {} install found. {fix}", pin.channel))?
        {
            let item = item?;
            let library = item.path().join("lib/rustlib").join(TARGET);
            if item.file_name().to_string_lossy().starts_with(&prefix) && library.is_dir() {
                installed.push(library);
            }
        }
        installed.sort();
        let library = installed.first().with_context(|| {
            format!(
                say!("cli.rust_channel_has_no_target_library_fix"),
                channel = pin.channel,
                TARGET = TARGET,
                fix = fix
            )
        })?;
        stage(library, dest, None, WASM_STD_MAX_BYTES)
            .with_context(|| format!("cannot copy the {TARGET} library"))?;
        ensure!(
            tree_sha256(dest)? == pin.tree_sha256,
            say!("cli.the_target_library_of_rust_channel_does_not"),
            TARGET = TARGET,
            channel = pin.channel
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
        let engine = runtime.file_name().unwrap_or_default().to_string_lossy();
        ensure!(
            output.status.success(),
            say!("cli.cannot_inspect_the_local_builder_image_digest"),
            image = image,
            engine = engine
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
        image: &BuilderImage,
        krate: &Path,
    ) -> Result<build::Core> {
        let workspace = root.join("workspace");
        let source = workspace.join(krate);
        let name = cdylib(&source)?;
        let manifest = format!(
            "{}/Cargo.toml",
            build::path_text(&Path::new("/workspace").join(krate))?.trim_end_matches('/')
        );
        let mut forbidden = vec![
            build::modules::path_text(dir)?,
            build::modules::path_text(root)?,
            build::source_root()?,
            build::home_folder()?,
        ];
        for key in ["CARGO_HOME", "RUSTUP_HOME", "TMPDIR"] {
            if let Some(path) = std::env::var_os(key).filter(|p| !p.is_empty()) {
                let resolved = canonical_host_path(Path::new(&path))?;
                forbidden.push(build::modules::path_text(&resolved)?);
            }
        }
        // Each crate of the project has its own build folders.
        let work = tempfile::tempdir_in(root)?;
        let work = work.path();
        let vendor = match vendor {
            Some(source) => {
                let dest = work.join("vendor");
                let path = source
                    .canonicalize()
                    .context(say!("cli.cannot_find_vendor_directory"))?;
                ensure!(
                    !root.starts_with(&path),
                    "vendor directory contains the build directory"
                );
                forbidden.push(build::modules::path_text(&path)?);
                stage(source, &dest, None, BUNDLE_WALK_BUDGET.max_total_bytes)
                    .context(say!("cli.cannot_stage_vendor_directory"))?;
                dest
            }
            None if workspace.join("vendor").try_exists()? => workspace.join("vendor"),
            None => {
                let dest = work.join("vendor");
                let home = std::env::var_os("CARGO_HOME")
                    .filter(|p| !p.is_empty())
                    .map(PathBuf::from)
                    .unwrap_or(PathBuf::from(build::home_folder()?).join(".cargo"));
                hermetic_vendor::check_path_dependencies(&workspace)?;
                hermetic_vendor::materialize_vendor_from_cargo_cache(
                    &fs::read(source.join("Cargo.lock"))?,
                    &home,
                    &dest,
                )?;
                dest
            }
        };
        ensure!(
            vendor.is_dir(),
            say!("cli.hermetic_builds_require_vendor_or_a_vendor")
        );
        let runtime = resolve_container_runtime()?;
        inspect(&runtime, &image.reference)?;
        let mut wasm_std = None;
        if let Some(pin) = &image.wasm_std {
            let rustup = std::env::var_os("RUSTUP_HOME")
                .filter(|p| !p.is_empty())
                .map(PathBuf::from)
                .unwrap_or(PathBuf::from(build::home_folder()?).join(".rustup"));
            let dest = work.join("wasm-std");
            stage_wasm_std(&rustup, pin, &dest)?;
            wasm_std = Some((
                dest,
                format!(
                    "/usr/local/rustup/toolchains/{}-x86_64-unknown-linux-gnu/lib/rustlib/{TARGET}:ro",
                    pin.channel
                ),
            ));
        }
        let config = work.join("config");
        let target = work.join("target");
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
            (workspace, "/workspace:ro".to_owned()),
            (vendor, "/vendor:ro".to_owned()),
            (config, "/cargo-config:ro".to_owned()),
            (target.clone(), "/target:rw".to_owned()),
        ]
        .into_iter()
        .chain(wasm_std)
        {
            let path = build::modules::path_text(&path)?;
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
            .arg(&image.reference)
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
                &manifest,
                "--config",
                "/cargo-config/config.toml",
            ])
            .stdout(Stdio::null())
            .status()?;
        ensure!(
            status.success(),
            "hermetic cargo build failed ({status}){}",
            super::amd64_hint(status.code(), std::env::consts::ARCH)
        );
        Ok(build::Core {
            wasm: read_core(&target, &name)?,
            forbidden_paths: forbidden,
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn hermetic_missing_digest_is_a_typed_error() {
        let mut pin: serde_json::Value = serde_json::from_str(super::PIN).unwrap();
        pin["builder_image"] = serde_json::Value::Null;
        let err = super::pinned_image(&pin.to_string()).unwrap_err();
        assert!(err.is::<super::MissingBuilderDigest>());
        assert!(err.to_string().contains("--builder-image REF@sha256:"));
    }

    #[test]
    fn hermetic_default_is_the_embedded_pin_and_a_named_image_brings_its_own_library() {
        let pin: serde_json::Value = serde_json::from_str(super::PIN).unwrap();
        let image = super::builder_image(None).unwrap();
        assert_eq!(pin["builder_image"].as_str(), Some(&*image.reference));
        let (reference, library) = image.receipt();
        assert_eq!(pin["builder_image"], *reference);
        assert_eq!(pin["wasm_std_tree_sha256"].as_str(), library.as_deref());
        let wasm_std = image.wasm_std.unwrap();
        assert_eq!(pin["rust_channel"].as_str(), Some(&*wasm_std.channel));
        assert_eq!(
            pin["wasm_std_tree_sha256"].as_str(),
            Some(&*wasm_std.tree_sha256)
        );
        let named = format!("builder@sha256:{}", "a".repeat(64));
        let named = super::builder_image(Some(named.parse().unwrap())).unwrap();
        assert!(named.wasm_std.is_none());
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn hermetic_failure_names_amd64_only_when_the_computer_may_be_the_cause() {
        // Exec format error (1, 126 or 255), a crash of the emulator (139) or a signal.
        for code in [Some(1), Some(126), Some(139), Some(255), None] {
            assert!(super::amd64_hint(code, "aarch64").contains("run amd64 programs"));
            assert_eq!(super::amd64_hint(code, "x86_64"), "");
        }
        // The app itself does not compile.
        assert_eq!(super::amd64_hint(Some(101), "aarch64"), "");
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn hermetic_wasm_library_must_match_the_pin() {
        use std::fs;

        let root = tempfile::tempdir().unwrap();
        // The digest of a.rlib = "a" and lib/b.rlib = "b", computed outside this code.
        let pin = super::WasmStd {
            channel: "1.95.0".into(),
            tree_sha256: "d4b70da4e863f8ec36cb22d65dfa9f7d98cc49e6ad63d463f4f94668001efa29".into(),
        };
        let attempt = |name: &str| {
            let dest = root.path().join(name);
            super::platform::stage_wasm_std(root.path(), &pin, &dest)
                .map_err(|err| format!("{err:#}"))
        };
        assert!(attempt("absent")
            .unwrap_err()
            .contains("rustup toolchain install 1.95.0 --target"));
        let toolchains = root.path().join("toolchains");
        fs::create_dir_all(toolchains.join("1.95.0-host/lib/rustlib")).unwrap();
        assert!(attempt("no-target")
            .unwrap_err()
            .contains("rustup toolchain install 1.95.0 --target"));
        let library = toolchains.join("1.95.0-host/lib/rustlib/wasm32-unknown-unknown");
        fs::create_dir_all(library.join("lib")).unwrap();
        fs::write(library.join("a.rlib"), "a").unwrap();
        fs::write(library.join("lib/b.rlib"), "b").unwrap();
        attempt("good").unwrap();
        assert_eq!(fs::read(root.path().join("good/lib/b.rlib")).unwrap(), b"b");
        let refused = |name: &str| {
            let err = attempt(name).unwrap_err();
            assert!(err.contains("does not match builder-pin.json"), "{err}");
        };
        fs::write(library.join("lib/b.rlib"), "c").unwrap();
        refused("changed");
        fs::write(library.join("lib/b.rlib"), "b").unwrap();
        fs::write(library.join("lib/extra.rlib"), "").unwrap();
        refused("extra");
        fs::remove_file(library.join("lib/extra.rlib")).unwrap();
        fs::remove_file(library.join("a.rlib")).unwrap();
        refused("missing-file");
        std::os::unix::fs::symlink("lib/b.rlib", library.join("a.rlib")).unwrap();
        assert!(attempt("link").unwrap_err().contains("symlink"));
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
