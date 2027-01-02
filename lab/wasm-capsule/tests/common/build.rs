//! Host-side helpers the named tests use to build the capsule reproducibly and
//! read back the receipt. Nothing here runs in the capsule; it only drives
//! `tools/build` and inspects its output.

use elastos_common::test_process::TestCommand as _;
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// The lane root: the directory holding `Cargo.toml`, `capsule/`, `audit/` and
/// `tools/`. For an integration test, `CARGO_MANIFEST_DIR` is that package root.
pub fn lane_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Every file git lists in `lane` (tracked, or new and not ignored), relative
/// to `lane`, in git's order. This is the lane tests' one file lister
/// (PRINCIPLES P10). The listing is NUL-separated (`-z`), so git never quotes
/// a path and every name returned is the file's real name. Nothing is left
/// out and nothing is read: each caller decides what a listed file that is
/// gone from the work tree, or a falsifier runner's backup, means for it.
pub fn lane_paths(lane: &Path) -> Vec<String> {
    let output = git_without_inherited_vars()
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        .current_dir(lane)
        .test_output()
        .expect("run git ls-files in the lane");
    assert!(
        output.status.success(),
        "git ls-files failed ({}): {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    let listing = String::from_utf8(output.stdout).expect("git lists UTF-8 paths");
    listing.split_terminator('\0').map(str::to_owned).collect()
}

/// The source entries `tools/build` needs, never a `target/` directory.
/// `audit` is a workspace member: Cargo loads every member's manifest, so the
/// build fails without it even though `tools/build` compiles only `capsule`.
/// `capsule` carries the guest's source and its `capsule.json`.
const LANE_SOURCE_ENTRIES: &[&str] = &[
    "Cargo.toml",
    "Cargo.lock",
    "rust-toolchain.toml",
    "audit",
    "capsule",
    "tools",
];

/// `git` with no inherited `GIT_*` variable. git ignores the working directory
/// when GIT_DIR, GIT_WORK_TREE, GIT_INDEX_FILE, GIT_COMMON_DIR or
/// GIT_OBJECT_DIRECTORY is set, as it is inside hooks and `git rebase --exec`.
pub fn git_without_inherited_vars() -> Command {
    let mut command = Command::new("git");
    for (key, _) in std::env::vars_os() {
        if key.as_encoded_bytes().starts_with(b"GIT_") {
            command.env_remove(key);
        }
    }
    command
}

/// `git` in `root`, a test's temporary directory, for its own fixture
/// repository: no inherited `GIT_*` variable, discovery stops at `root`, and
/// no system or user git config is read (`HOME` is `root`).
pub fn fixture_git(root: &Path) -> Command {
    let mut command = git_without_inherited_vars();
    command
        .current_dir(root)
        .env(
            "GIT_CEILING_DIRECTORIES",
            root.parent().expect("a temp dir has a parent"),
        )
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", root)
        .env_remove("XDG_CONFIG_HOME");
    command
}

/// A temporary directory removed when the handle is dropped, so a test leaves
/// nothing behind.
pub struct TempDir {
    path: PathBuf,
}

impl TempDir {
    /// Make a fresh, uniquely named directory under the system temp dir.
    pub fn new(tag: &str) -> TempDir {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time after the epoch")
            .as_nanos();
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "wc001-{tag}-{pid}-{nanos}-{unique}",
            pid = std::process::id(),
        ));
        fs::create_dir_all(&path).expect("create temp dir");
        TempDir { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// Where the lane sits under the repository root, and so under a copy's root.
const LANE_PATH: &str = "lab/wasm-capsule";

/// The folders outside the lane, relative to the repository root, that hold
/// the workspace's path dependencies: capsule-identity's crate (from
/// `tools/`) and the Runtime's `elastos/` (from that crate and from the root
/// package's dev-dependency; Cargo also reads `elastos/Cargo.toml` for the
/// inherited `version.workspace`). Cargo loads each of their manifests to
/// resolve the one lockfile under `--locked`, even though `tools/build`
/// compiles only `capsule`.
const OUT_OF_LANE_PATH_DEPS: &[&str] = &["lab/capsule-identity", "elastos"];

/// Lay out a copy of the lane under `root`, which must exist, and return the
/// copied lane's folder, `root/lab/wasm-capsule`.
///
/// The lane's source (not its `target/`) is copied. Each folder in
/// [`OUT_OF_LANE_PATH_DEPS`] is reached through a symbolic link at the same
/// place under `root`, pointing at the real folder, so the copy's relative
/// path dependencies resolve. Cargo writes into neither folder: `tools/build`
/// sets its own `CARGO_TARGET_DIR`, and `--locked` writes no lockfile.
pub fn copy_lane_source(src: &Path, root: &Path) -> PathBuf {
    let lane = root.join(LANE_PATH);
    fs::create_dir_all(&lane).expect("create the lane folder in the copy");
    for entry in LANE_SOURCE_ENTRIES {
        let from = src.join(entry);
        if !from.exists() {
            continue;
        }
        let status = Command::new("cp")
            .arg("-R")
            .arg(&from)
            .arg(lane.join(entry))
            .test_status()
            .expect("spawn cp");
        assert!(status.success(), "cp -R {} failed", from.display());
    }
    let repo = src.join("../..");
    for dep in OUT_OF_LANE_PATH_DEPS {
        let link = root.join(dep);
        let parent = link.parent().expect("a path dependency has a parent");
        fs::create_dir_all(parent).expect("create a path dependency's parent in the copy");
        let target = fs::canonicalize(repo.join(dep))
            .unwrap_or_else(|error| panic!("find the path dependency {dep}: {error}"));
        std::os::unix::fs::symlink(&target, &link).unwrap_or_else(|error| {
            panic!("link {} to {}: {error}", link.display(), target.display())
        });
    }
    lane
}

/// Run `tools/build` for `lane`, writing the artifact and receipt into
/// `out_dir`. Panics with the captured output on failure, so a test sees why.
pub fn run_build(lane: &Path, out_dir: &Path) {
    run_build_with_env(lane, out_dir, &[]);
}

/// The bash every build runs under: the first `bash` on PATH.
pub const PATH_BASH: &str = "bash";

/// This Mac's system bash, 3.2.57. There a `set -u` error after the cleanup
/// trap reaches the trap with `$?` 0 (LOG.md, task 035), so task 035's status
/// test runs the script under it; every other build uses [`PATH_BASH`].
pub const SYSTEM_BASH: &str = "/bin/bash";

/// Spawn `lane`'s `tools/build` under `bash` for `out_dir`, with `env` set and
/// `unset` removed from its environment, and return its raw output. This is
/// the one place a test spawns the script (PRINCIPLES P10).
pub fn spawn_build(
    bash: &str,
    lane: &Path,
    out_dir: &Path,
    env: &[(&str, &str)],
    unset: &[&str],
) -> Output {
    let script = lane.join("tools").join("build");
    let mut command = Command::new(bash);
    command.arg(&script).arg(out_dir);
    for (key, value) in env {
        command.env(key, value);
    }
    for key in unset {
        command.env_remove(key);
    }
    command.output().expect("spawn tools/build")
}

/// Like [`run_build`], but with extra environment variables set on the build
/// process, used to pass an explicit `RUSTC` override. There is one build path
/// (PRINCIPLES P10): `run_build` is this with no extra environment.
pub fn run_build_with_env(lane: &Path, out_dir: &Path, env: &[(&str, &str)]) {
    let output = spawn_build(PATH_BASH, lane, out_dir, env, &[]);
    assert!(
        output.status.success(),
        "tools/build failed ({}):\n--- stdout ---\n{}\n--- stderr ---\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}

/// The lowercase hex sha256 of a file, from the system tool: the same one
/// `tools/build` hashes the receipt's files with, so a receipt check compares
/// like with like. (The lab CID uses no system tool: capsule-identity's
/// crate, which the tools crate re-exports, hashes it in-process.)
pub fn sha256_file(path: &Path) -> String {
    for (bin, args) in [("sha256sum", &[][..]), ("shasum", &["-a", "256"][..])] {
        let output = match Command::new(bin).args(args).arg(path).test_output() {
            Ok(output) => output,
            Err(error) if error.kind() == std::io::ErrorKind::TimedOut => panic!("{error}"),
            Err(_) => continue,
        };
        if output.status.success() {
            let text = String::from_utf8_lossy(&output.stdout);
            return text
                .split_whitespace()
                .next()
                .expect("sha256 tool printed a hash")
                .to_string();
        }
    }
    panic!("no sha256 tool (sha256sum or shasum) is available");
}

/// The build receipt, parsed from its `key: value` lines.
pub struct Receipt {
    fields: BTreeMap<String, String>,
}

impl Receipt {
    /// Read `OUT_DIR/receipt.txt`.
    pub fn read(out_dir: &Path) -> Receipt {
        let text = fs::read_to_string(out_dir.join("receipt.txt")).expect("read receipt.txt");
        Receipt::parse(&text)
    }

    pub fn parse(text: &str) -> Receipt {
        let mut fields = BTreeMap::new();
        for line in text.lines() {
            if let Some((key, value)) = line.split_once(':') {
                fields.insert(key.trim().to_string(), value.trim().to_string());
            }
        }
        Receipt { fields }
    }

    /// The value for `key`, or a clear panic naming the missing field.
    pub fn get(&self, key: &str) -> &str {
        self.fields
            .get(key)
            .unwrap_or_else(|| panic!("receipt has no `{key}` field"))
    }
}

/// The exact compiler the lane builds with, as `--version` reports it. Honours
/// `$RUSTC` the way Cargo and `tools/build` do, so an explicit override is read
/// back from the same compiler, not a different `rustc` on PATH. With no
/// override it queries bare `rustc` from the lane root, so the lane's
/// rust-toolchain.toml selects the toolchain `tools/build` records.
pub fn rustc_version(lane: &Path) -> String {
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let output = Command::new(&rustc)
        .arg("--version")
        .current_dir(lane)
        .test_output()
        .expect("spawn rustc --version");
    assert!(output.status.success(), "rustc --version failed");
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// Only the child opens the fixture for writing, so sibling test threads
/// cannot fork with its write fd and cause ETXTBSY when the fixture starts.
/// Wait for the writer to exit before making the fixture executable.
pub fn write_executable(path: &Path, contents: impl AsRef<[u8]>) {
    let mut writer = Command::new("/bin/sh")
        .args(["-c", "cat > \"$1\"", "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("spawn fixture writer for {}: {e}", path.display()));
    let input = contents.as_ref().to_vec();
    let output = elastos_common::test_process::finish(&mut writer, Some(input))
        .unwrap_or_else(|e| panic!("write fixture {}: {e}", path.display()));
    assert!(
        output.status.success(),
        "fixture writer for {} failed ({}): {}",
        path.display(),
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
        .unwrap_or_else(|e| panic!("chmod {}: {e}", path.display()));
}
