//! The lane's foundation claim: two clean builds of the same source, in
//! different paths, are byte-identical on this one Mac (PRINCIPLES P13).

mod common;

use common::build::{
    copy_lane_source, lane_dir, run_build, run_build_with_env, sha256_file, spawn_build, TempDir,
    SYSTEM_BASH,
};
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

#[test]
fn two_clean_builds_in_different_paths_are_byte_identical() {
    let lane = lane_dir();
    let a = TempDir::new("repro-a");
    let b = TempDir::new("repro-b");

    // Two copies of the lane source at two different absolute paths, each under
    // a directory whose name has a space, so the build must not split that path
    // on whitespace when it passes --remap-path-prefix to rustc. Each copy is
    // laid out as `<root>/lab/wasm-capsule`, with the out-of-lane path
    // dependencies reachable from it (`copy_lane_source`).
    let root_a = a.path().join("capsule lab");
    let root_b = b.path().join("capsule lab");
    fs::create_dir_all(&root_a).expect("create root_a");
    fs::create_dir_all(&root_b).expect("create root_b");
    let lane_a = copy_lane_source(&lane, &root_a);
    let lane_b = copy_lane_source(&lane, &root_b);
    assert_ne!(lane_a, lane_b, "the two copies must be at different paths");

    // Build each from its own empty out dir; tools/build uses a fresh target.
    let out_a = a.path().join("out");
    let out_b = b.path().join("out");
    run_build(&lane_a, &out_a);
    run_build(&lane_b, &out_b);

    let wasm_a = out_a.join("capsule.wasm");
    let wasm_b = out_b.join("capsule.wasm");
    let sha_a = sha256_file(&wasm_a);
    let sha_b = sha256_file(&wasm_b);
    assert_eq!(
        sha_a, sha_b,
        "two clean builds in different paths must have the same sha256"
    );
    // Byte equality is the real claim; the sha is only for a readable message.
    assert_eq!(
        fs::read(&wasm_a).expect("read a"),
        fs::read(&wasm_b).expect("read b"),
        "the two artifacts differ in bytes"
    );
}

/// What the status test's planted line prints on stderr before the build's
/// target folder, so the test can see that folder is in its own TMPDIR.
const TARGET_PROBE_PREFIX: &str = "wc-probe target dir: ";

/// The line the status test plants right after the cleanup trap: an expansion
/// of a variable the test removes from the build's environment.
const UNSET_PROBE_LINE: &str = ": \"$WC_UNSET_PROBE\"\n";

/// `script` with `extra` inserted right after the line that arms the cleanup
/// trap: the one line starting with `trap ` before the `cargo build` line.
/// Panics unless that line is found exactly once.
fn insert_after_armed_trap(script: &str, extra: &str) -> String {
    let lines: Vec<&str> = script.split_inclusive('\n').collect();
    let build = lines
        .iter()
        .position(|line| line.starts_with("cargo build"))
        .expect("tools/build has a line starting with `cargo build`");
    let traps: Vec<usize> = (0..build)
        .filter(|&index| lines[index].starts_with("trap "))
        .collect();
    assert_eq!(
        traps.len(),
        1,
        "tools/build has {} lines starting with `trap ` before `cargo build`, not one",
        traps.len()
    );
    let mut planted = String::new();
    for (index, line) in lines.iter().enumerate() {
        planted.push_str(line);
        if index == traps[0] {
            planted.push_str(extra);
        }
    }
    planted
}

/// `script` with a line that prints `$TARGET_DIR` after [`TARGET_PROBE_PREFIX`],
/// then [`UNSET_PROBE_LINE`], inserted right after the armed cleanup trap.
fn with_unset_probe_after_the_trap(script: &str) -> String {
    let mut extra = format!("echo \"{TARGET_PROBE_PREFIX}$TARGET_DIR\" >&2\n");
    extra.push_str(UNSET_PROBE_LINE);
    insert_after_armed_trap(script, &extra)
}

/// Where the exit-0 plant records `$TARGET_DIR`, outside the build's TMPDIR.
const TRAP_WITNESS_ENV: &str = "WC_TRAP_WITNESS";

/// Every bash this machine can run for `tools/build`: [`SYSTEM_BASH`], then
/// any other `bash` on `PATH`. The trap-status check runs on each of them.
fn lab_bashes() -> Vec<PathBuf> {
    lab_bashes_on(std::env::var_os("PATH").as_deref())
}

fn lab_bashes_on(path: Option<&OsStr>) -> Vec<PathBuf> {
    let mut bashes = Vec::new();
    let system = PathBuf::from(SYSTEM_BASH);
    if is_executable_file(&system) {
        bashes.push(system);
    }
    if let Some(path) = path {
        for dir in std::env::split_paths(path) {
            let candidate = dir.join("bash");
            if is_executable_file(&candidate) && !same_bash(&bashes, &candidate) {
                bashes.push(candidate);
            }
        }
    }
    assert!(
        !bashes.is_empty(),
        "the lab has no bash ({SYSTEM_BASH}, or a bash on PATH)"
    );
    bashes
}

#[test]
fn bash_discovery_skips_non_executable_files_and_directories() {
    let tmp = TempDir::new("bash-discovery");
    let dirs = ["non-executable", "directory", "executable"].map(|name| tmp.path().join(name));
    for dir in &dirs {
        fs::create_dir(dir).expect("create PATH directory");
    }
    let [shadow, directory, executable] = dirs.each_ref().map(|dir| dir.join("bash"));
    fs::write(&shadow, b"").expect("write non-executable bash");
    fs::set_permissions(&shadow, fs::Permissions::from_mode(0o644)).expect("chmod shadow");
    fs::create_dir(&directory).expect("create directory named bash");
    fs::write(&executable, b"#!/bin/sh\nexit 0\n").expect("write executable bash stand-in");
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).expect("chmod executable");

    let path = std::env::join_paths(dirs).expect("join test PATH");
    let found = lab_bashes_on(Some(&path));
    assert!(!found.contains(&shadow), "{found:?}");
    assert!(!found.contains(&directory), "{found:?}");
    assert!(found.contains(&executable), "{found:?}");
}

fn is_executable_file(path: &Path) -> bool {
    fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

/// Whether `candidate` is one of `found`, by canonical path when both resolve.
fn same_bash(found: &[PathBuf], candidate: &Path) -> bool {
    let Ok(candidate) = fs::canonicalize(candidate) else {
        return found.iter().any(|path| path.as_path() == candidate);
    };
    found
        .iter()
        .any(|path| fs::canonicalize(path).is_ok_and(|canonical| canonical == candidate))
}

/// Run a copy of `script` under `bash` that exits 0 immediately after the
/// armed trap, and require that trap to turn that 0 into a failed exit and
/// to delete the target directory it just made. The witness file is written
/// before `exit 0`, so a failure earlier in the script is not mistaken for
/// the trap. A plain `rm -rf` trap leaves the exit status at 0.
fn assert_exit_zero_hits_the_armed_trap(script: &str, bash: &Path) {
    let tmp = TempDir::new("trap-zero");
    let lane = tmp.path().join("lane");
    fs::create_dir_all(lane.join("tools")).expect("create the copy's tools/");
    let plant = format!("printf '%s\\n' \"$TARGET_DIR\" > \"${TRAP_WITNESS_ENV}\"\nexit 0\n");
    fs::write(
        lane.join("tools").join("build"),
        insert_after_armed_trap(script, &plant),
    )
    .expect("write the exit 0 tools/build");
    let tmpdir = tmp.path().join("tmpdir");
    let out = tmp.path().join("out");
    let witness = tmp.path().join("witness");
    fs::create_dir_all(&tmpdir).expect("create the build's TMPDIR");
    fs::create_dir_all(&out).expect("create OUT_DIR");
    let bash_text = bash.to_str().expect("a UTF-8 bash path");
    let tmpdir_env = tmpdir.to_str().expect("a UTF-8 temp path");
    let witness_env = witness.to_str().expect("a UTF-8 witness path");
    let output = spawn_build(
        bash_text,
        &lane,
        &out,
        &[("TMPDIR", tmpdir_env), (TRAP_WITNESS_ENV, witness_env)],
        &[],
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    let recorded = fs::read_to_string(&witness).unwrap_or_else(|error| {
        panic!(
            "{bash_text}: exit 0 after the armed trap did not run ({error}), so the trap was not \
             exercised:\n{stderr}"
        )
    });
    let target = recorded.trim_end_matches(['\n', '\r']);
    assert!(
        !target.is_empty(),
        "{bash_text}: exit 0 after the armed trap recorded no target dir"
    );
    let target_path = Path::new(target);
    assert_eq!(
        target_path.parent(),
        Some(tmpdir.as_path()),
        "{bash_text}: tools/build made its target dir {target} outside the TMPDIR it was given"
    );
    assert!(
        !output.status.success(),
        "{bash_text}: tools/build's cleanup trap kept status 0 after exit 0 ({});\n{stderr}",
        output.status
    );
    assert!(
        !target_path.exists(),
        "{bash_text}: the cleanup trap left the target dir {target}"
    );
    let left = entries(&tmpdir);
    assert!(
        left.is_empty(),
        "{bash_text}: the cleanup trap left {left:?} in the build's TMPDIR after exit 0"
    );
}

/// The names left in `dir`.
fn entries(dir: &Path) -> Vec<std::ffi::OsString> {
    fs::read_dir(dir)
        .unwrap_or_else(|error| panic!("read {}: {error}", dir.display()))
        .map(|entry| entry.expect("a directory entry").file_name())
        .collect()
}

/// Task 035 (P11): a `set -u` error after the cleanup trap must still fail the
/// build and name the variable. A copy of `tools/build` with one unbound
/// expansion right after the trap runs under `/bin/bash`, with its own empty
/// TMPDIR and OUT_DIR. On Bash 3.2 that error reaches the EXIT trap with `$?`
/// 0, so a plain `rm -rf` trap exits 0 and this test fails. A later bash
/// already exits non-zero after `set -u`; the same assertions still require
/// that failed exit and the variable's name. Task 036: the build makes its
/// target folder in that TMPDIR (the planted line prints it), so the empty
/// check at the end watches the folder the trap deletes.
///
/// The same test then exercises that armed trap directly, on every bash this
/// machine has ([`lab_bashes`]). A second copy exits 0 immediately after the
/// trap, before the script's last line re-arms a plain one. Status 0 reaches
/// the trap on Bash 3.2 and on a later bash, so the trap must turn it into a
/// failed exit and remove the target folder. A plain `rm -rf` trap keeps
/// status 0, and this test fails. That is F-WC1-TRAP-STATUS.
#[test]
fn build_script_fails_closed_after_an_unbound_variable() {
    let real =
        fs::read_to_string(lane_dir().join("tools").join("build")).expect("read tools/build");
    let tmp = TempDir::new("trap-status");
    let lane = tmp.path().join("lane");
    fs::create_dir_all(lane.join("tools")).expect("create the copy's tools/");
    fs::write(
        lane.join("tools").join("build"),
        with_unset_probe_after_the_trap(&real),
    )
    .expect("write the planted tools/build");
    let tmpdir = tmp.path().join("tmpdir");
    let out = tmp.path().join("out");
    fs::create_dir_all(&tmpdir).expect("create the build's TMPDIR");
    fs::create_dir_all(&out).expect("create OUT_DIR");

    let tmpdir_env = tmpdir.to_str().expect("a UTF-8 temp path");
    let output = spawn_build(
        SYSTEM_BASH,
        &lane,
        &out,
        &[("TMPDIR", tmpdir_env)],
        &["WC_UNSET_PROBE"],
    );
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(
        !output.status.success(),
        "tools/build exited {} after an unbound variable past its cleanup trap:\n{stderr}",
        output.status
    );
    assert!(
        stderr.contains("WC_UNSET_PROBE: unbound variable"),
        "tools/build failed for another reason:\n{stderr}"
    );
    for name in ["capsule.wasm", "receipt.txt"] {
        assert!(
            !out.join(name).exists(),
            "a failed build left OUT_DIR/{name}"
        );
    }
    let target = stderr
        .lines()
        .find_map(|line| line.strip_prefix(TARGET_PROBE_PREFIX))
        .unwrap_or_else(|| panic!("the planted line printed no target dir:\n{stderr}"));
    assert_eq!(
        Path::new(target).parent(),
        Some(tmpdir.as_path()),
        "tools/build made its target dir {target} outside the TMPDIR it was given"
    );
    let left = entries(&tmpdir);
    assert!(
        left.is_empty(),
        "the cleanup trap left {left:?} in the build's TMPDIR"
    );

    for bash in lab_bashes() {
        assert_exit_zero_hits_the_armed_trap(&real, &bash);
    }
}

/// Task 036 (P11): a finished build removes its target folder too. One real
/// build, with TMPDIR set to a new empty folder, must leave that folder empty
/// after it succeeds (the trap the script's last line re-arms).
#[test]
fn finished_build_leaves_its_tmpdir_empty() {
    let tmp = TempDir::new("cleanup-on-success");
    let tmpdir = tmp.path().join("tmpdir");
    let out = tmp.path().join("out");
    fs::create_dir_all(&tmpdir).expect("create the build's TMPDIR");

    let tmpdir_env = tmpdir.to_str().expect("a UTF-8 temp path");
    run_build_with_env(&lane_dir(), &out, &[("TMPDIR", tmpdir_env)]);

    assert!(
        out.join("capsule.wasm").is_file(),
        "the finished build wrote no capsule.wasm"
    );
    let left = entries(&tmpdir);
    assert!(
        left.is_empty(),
        "a finished build left {left:?} in its TMPDIR"
    );
}
