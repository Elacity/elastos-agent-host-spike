//! A lab bundle is named only by capsule-identity's lab CID (PRINCIPLES P10,
//! P13, P15). The lane reaches it through one export,
//! `wasm_capsule_tools::bundle_identity`, and keeps no naming rule of its own.
//! The bundle's `capsule.json` is this capsule's own `elastos.capsule/v1`
//! manifest, read here only with the Runtime's `CapsuleManifest`.
//!
//! The tests live in the root package because the lane gate tests only that
//! package. They share one process, so none changes process-wide state.

mod common;

use common::build::{fixture_git, git_without_inherited_vars, lane_dir, lane_paths, TempDir};
use common::MODULE_BUNDLE_LAB_CID;
use elastos_common::test_process::TestCommand as _;
use elastos_common::{CapsuleManifest, CapsuleType};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use wasm_capsule_tools::{bundle_identity, CAPSULE_MANIFEST};

/// The smallest core Wasm module: the magic and version 1, no sections.
const MODULE: &[u8] = b"\0asm\x01\0\0\0";

/// A bundle folder holding this capsule's manifest and [`MODULE`].
fn this_capsule_bundle(tmp: &TempDir) -> PathBuf {
    let bundle = tmp.path().join("bundle");
    fs::create_dir_all(&bundle).expect("create the bundle folder");
    fs::write(bundle.join("capsule.json"), CAPSULE_MANIFEST).expect("write capsule.json");
    fs::write(bundle.join("capsule.wasm"), MODULE).expect("write capsule.wasm");
    bundle
}

#[test]
fn lab_manifest_passes_runtime_validate() {
    let tmp = TempDir::new("lab-cid-manifest");
    let bundle = this_capsule_bundle(&tmp);
    if let Err(refusal) = bundle_identity(&bundle) {
        panic!("bundle_identity refused this capsule's bundle: {refusal}");
    }

    let manifest: CapsuleManifest = serde_json::from_slice(CAPSULE_MANIFEST)
        .unwrap_or_else(|error| panic!("CapsuleManifest refused capsule.json: {error}"));
    if let Err(error) = manifest.validate() {
        panic!("CapsuleManifest::validate() refused capsule.json: {error}");
    }
    assert_eq!(manifest.schema, "elastos.capsule/v1");
    assert_eq!(manifest.entrypoint, "capsule.wasm");
    assert!(
        matches!(manifest.capsule_type, CapsuleType::Wasm),
        "type is {:?}, not wasm",
        manifest.capsule_type
    );
    assert_eq!(manifest.role.as_str(), "app");
    assert_eq!(
        manifest.name,
        env!("CARGO_PKG_NAME"),
        "the manifest's name is not the root package's"
    );
    assert_eq!(
        manifest.version,
        env!("CARGO_PKG_VERSION"),
        "the manifest's version is not the root package's"
    );
}

#[test]
fn this_capsule_bundle_has_the_pinned_lab_cid() {
    let tmp = TempDir::new("lab-cid-pin");
    let bundle = this_capsule_bundle(&tmp);
    let named = bundle_identity(&bundle).unwrap_or_else(|refusal| {
        panic!("bundle_identity refused this capsule's bundle: {refusal}")
    });
    // The pin was recomputed outside the lab code, so it is also this lane's
    // guard that the shared rule did not change under it.
    assert_eq!(named.to_string(), MODULE_BUNDLE_LAB_CID);
}

/// The lane's own files with their text, from the one lister, [`lane_paths`]
/// (which lists NUL-separated, so every name is the file's real name). A
/// listed file that is gone from the work tree is left out: it holds nothing.
/// So is the falsifier runner's backup (`<file>.falsify-original`): a
/// transient copy of a file that is already listed under its own name.
fn lane_files(lane: &Path) -> Vec<(String, String)> {
    let mut files = Vec::new();
    for path in lane_paths(lane) {
        if path.ends_with(".falsify-original") {
            continue;
        }
        match fs::read(lane.join(&path)) {
            Ok(bytes) => files.push((path, String::from_utf8_lossy(&bytes).into())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => panic!("read {path}: {error}"),
        }
    }
    files
}

#[test]
fn lane_files_reads_names_git_would_quote() {
    // Git quotes a name holding `"` unless the listing is NUL-separated, and a
    // quoted name is not a file, so the guard below would skip it silently.
    let tmp = TempDir::new("lane-files-quoted");
    let init = fixture_git(tmp.path())
        .args(["init", "-q"])
        .test_output()
        .expect("run git init in the temp folder");
    assert!(
        init.status.success(),
        "git init failed ({}): {}",
        init.status,
        String::from_utf8_lossy(&init.stderr)
    );
    let written = [
        ("plain.md", "plain text\n"),
        ("review\"note.md", "quoted text\n"),
    ];
    for (name, text) in written {
        fs::write(tmp.path().join(name), text).expect("write a listed file");
    }

    let mut listed = lane_files(tmp.path());
    listed.sort();
    let expected: Vec<(String, String)> = written
        .iter()
        .map(|(name, text)| (name.to_string(), text.to_string()))
        .collect();
    assert_eq!(
        listed, expected,
        "lane_files did not list every file under its real name"
    );
}

/// HEAD, the index's bytes and the two files of the victim repo below.
fn victim_state(tmp: &TempDir, victim: &Path) -> (Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>) {
    let head = fixture_git(tmp.path())
        .current_dir(victim)
        .args(["rev-parse", "HEAD"])
        .test_output();
    let read = |name: &str| fs::read(victim.join(name)).expect("read a victim file");
    let head = head.expect("run git rev-parse in the victim").stdout;
    (
        head,
        read(".git/index"),
        read("tracked.txt"),
        read("plain.md"),
    )
}

/// The bytes of the common config of the real repository holding this lane.
fn shared_config() -> Vec<u8> {
    let common = git_without_inherited_vars()
        .current_dir(lane_dir())
        .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .test_output()
        .expect("run git in the lane")
        .stdout;
    let common = String::from_utf8(common).expect("a UTF-8 common dir");
    fs::read(Path::new(common.trim()).join("config")).expect("read the shared git config")
}

#[test]
fn fixture_git_ignores_the_callers_git_dir() {
    // A hook or `git rebase --exec` exports GIT_DIR and GIT_WORK_TREE. The
    // fixture test runs as a child with both naming a victim repo that holds
    // an untracked `plain.md`, the name the fixture writes.
    let tmp = TempDir::new("git-dir-victim");
    let victim = tmp.path().join("victim");
    fs::create_dir_all(&victim).expect("create the victim folder");
    fs::write(victim.join("tracked.txt"), "victim\n").expect("write the victim file");
    let identity = [
        "-c",
        "user.name=victim",
        "-c",
        "user.email=victim@example.invalid",
    ];
    for args in [
        &["init", "-q", "-b", "victim"][..],
        &["add", "tracked.txt"],
        &["commit", "-q", "-m", "victim"],
    ] {
        let made = fixture_git(tmp.path())
            .current_dir(&victim)
            .args(identity)
            .args(args)
            .test_output();
        assert!(
            made.expect("run git in the victim").status.success(),
            "git {args:?} failed in the victim"
        );
    }
    fs::write(victim.join("plain.md"), "victim untracked\n").expect("write the untracked file");
    let before = victim_state(&tmp, &victim);
    let config = shared_config();
    let child = Command::new(std::env::current_exe().expect("the test binary path"))
        .args(["--exact", "lane_files_reads_names_git_would_quote"])
        .env("GIT_DIR", victim.join(".git"))
        .env("GIT_WORK_TREE", &victim)
        .test_output()
        .expect("run the child test");
    assert_eq!(
        victim_state(&tmp, &victim),
        before,
        "a fixture git command wrote to GIT_DIR's repo"
    );
    assert!(
        child.status.success(),
        "the fixture test failed while GIT_DIR named another repo:\n{}\n{}",
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr)
    );
    assert_eq!(
        shared_config(),
        config,
        "the checkout's shared git config changed"
    );
}

#[test]
fn the_lane_tests_list_files_in_one_place() {
    // Built at run time, so this file does not match itself. `audit/` is the
    // wasm-audit lane's crate, so only this lane's `tests/` and `tools/`
    // are read.
    let quoted = format!("\"{}\"", ["ls", "-files"].concat());
    let mut found = Vec::new();
    for (path, text) in lane_files(&lane_dir()) {
        let ours = path.starts_with("tests/") || path.starts_with("tools/");
        if !ours || !path.ends_with(".rs") {
            continue;
        }
        for (number, line) in text.lines().enumerate() {
            found.extend(
                line.matches(quoted.as_str())
                    .map(|_| format!("{path}:{}", number + 1)),
            );
        }
    }
    let places: Vec<&str> = found
        .iter()
        .map(|place| place.split(':').next().unwrap_or(place))
        .collect();
    assert_eq!(
        places,
        ["tests/common/build.rs"],
        "the lane tests must run {quoted} in one place, lane_paths; found at: {found:?}"
    );
}

#[test]
fn the_lane_keeps_no_bundle_name_rule_of_its_own() {
    // Built at run time, so this file does not match itself. The retired label
    // is checked in every listed file, docs included; the code names only
    // outside the files that may hold them as history.
    let retired_label = ["lab", "-sha", "256"].concat();
    let retired = [
        ["wc-003", ".lab-closure"].concat(),
        ["name", "_bundle"].concat(),
        ["lab", "_name"].concat(),
        ["canonical", "_closure"].concat(),
        ["read", "_bundle"].concat(),
        ["open", "_regular"].concat(),
    ];
    // The shared crate's naming functions, and the one line in the lane that
    // names one of them. wc-004's verifier and its tests import the shared
    // crate's checked bundle and name signature too; those name a bundle only
    // through `checked_bundle`, the same walk, never through these.
    let naming = [
        ["lab", "_cid"].concat(),
        ["lab", "_cid_observed"].concat(),
        ["checked_bundle", "_observed"].concat(),
        ["encode", "_entries"].concat(),
    ];
    let shared_crate = ["capsule", "_identity"].concat();
    let the_one_export = format!("pub use {shared_crate}::{} as bundle_identity;", naming[0]);

    let files = lane_files(&lane_dir());
    let mut found = Vec::new();
    let mut imports = Vec::new();
    for (path, text) in &files {
        let history = holds_history(path);
        for (number, line) in text.lines().enumerate() {
            if line.contains(retired_label.as_str()) {
                found.push(format!("{path}:{}: {retired_label}", number + 1));
            }
            if history {
                continue;
            }
            for needle in &retired {
                if line.contains(needle.as_str()) {
                    found.push(format!("{path}:{}: {needle}", number + 1));
                }
            }
            if naming.iter().any(|name| names_word(line, name)) {
                imports.push((path.as_str(), line.trim()));
            }
        }
    }
    assert!(
        found.is_empty(),
        "the lane still holds a retired bundle name rule: {found:?}"
    );
    assert_eq!(
        imports,
        [("tools/src/lib.rs", the_one_export.as_str())],
        "the shared naming function must be imported only by the one export"
    );
}

/// Whether `path` may name retired code as history, so only the retired label
/// is checked in it: `audit/` (the wasm-audit lane's), the docs and
/// `falsifiers.json`.
fn holds_history(path: &str) -> bool {
    path.starts_with("audit/") || path.ends_with(".md") || path == "falsifiers.json"
}

/// Whether `line` holds `word` as a whole identifier: no identifier character
/// just before or just after it.
fn names_word(line: &str, word: &str) -> bool {
    let is_ident = |c: char| c.is_alphanumeric() || c == '_';
    line.match_indices(word).any(|(at, _)| {
        let before = line[..at].chars().next_back();
        let after = line[at + word.len()..].chars().next();
        !before.is_some_and(is_ident) && !after.is_some_and(is_ident)
    })
}
