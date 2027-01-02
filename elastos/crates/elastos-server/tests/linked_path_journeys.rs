//! Locate Cargo's candidate test binaries, then run the native journeys directly.

#![cfg(unix)]

use std::{ffi::OsStr, path::PathBuf, process::Command};

const BUILD_ENV: &[&str] = &[
    "CARGO_TARGET_DIR",
    "CARGO_BUILD_TARGET_DIR",
    "CARGO_BUILD_BUILD_DIR",
    "RUSTFLAGS",
    "CARGO_ENCODED_RUSTFLAGS",
    "CARGO_INCREMENTAL",
    "RUSTC_WRAPPER",
];

fn cargo_journeys(workspace: bool, profile: &OsStr) -> Command {
    let mut command = Command::new(env!("CARGO"));
    command
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args(["test", "--manifest-path"])
        .arg(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(if workspace {
                "../../Cargo.toml"
            } else {
                "Cargo.toml"
            }),
        )
        .args(["--no-run", "--message-format=json", "--locked", "--offline"])
        .env_remove("CARGO_MAKEFLAGS");
    // Cargo's package/build-script context describes this test, not the next
    // build. ring tracks these variables and otherwise flips its fingerprint
    // between outer and nested Cargo even when features and flags are equal.
    for key in [
        "CARGO_MANIFEST_DIR",
        "CARGO_MANIFEST_PATH",
        "CARGO_MANIFEST_LINKS",
        "CARGO_CRATE_NAME",
        "CARGO_BIN_NAME",
        "CARGO_PRIMARY_PACKAGE",
        "CARGO_TARGET_TMPDIR",
        "OUT_DIR",
    ] {
        command.env_remove(key);
    }
    for (key, _) in std::env::vars_os() {
        let name = key.to_string_lossy();
        if ["CARGO_PKG_", "CARGO_CFG_", "CARGO_FEATURE_"]
            .iter()
            .any(|prefix| name.starts_with(prefix))
        {
            command.env_remove(key);
        }
    }

    if workspace {
        command.arg("--workspace");
    } else {
        command.args(["-p", "elastos-server", "--lib"]);
    }
    // Inherit build directories and compiler environment unchanged, including
    // unset values. In particular, build-dir need not equal target-dir.
    if profile != "debug" {
        command.arg("--profile").arg(profile);
    }
    if !cfg!(feature = "product-bundle") {
        command.arg("--no-default-features");
    }
    if cfg!(feature = "prototype-agents") {
        command.args([
            "--features",
            if workspace {
                "elastos-server/prototype-agents"
            } else {
                "prototype-agents"
            },
        ]);
    }
    command
}

fn test_executable(messages: &[serde_json::Value], name: &str, kind: &str) -> PathBuf {
    let paths: Vec<_> = messages
        .iter()
        .filter(|message| {
            message["reason"] == "compiler-artifact"
                && message["target"]["name"] == name
                && message["target"]["kind"]
                    .as_array()
                    .is_some_and(|kinds| kinds.iter().any(|value| value == kind))
                && message["profile"]["test"] == true
        })
        .map(|message| {
            PathBuf::from(
                message["executable"]
                    .as_str()
                    .expect("test artifact executable"),
            )
        })
        .collect();
    assert_eq!(
        paths.len(),
        1,
        "expected one {name} {kind} test executable: {paths:?}"
    );
    paths.into_iter().next().unwrap()
}

fn assert_no_workspace_rebuild(stderr: &[u8], messages: &[serde_json::Value]) {
    let stderr = String::from_utf8_lossy(stderr);
    assert!(
        !stderr
            .lines()
            .any(|line| line.trim_start().starts_with("Compiling ")),
        "nested locator rebuilt an artifact: {stderr}"
    );
    for name in [
        "elastos_server",
        "elastos_runtime",
        "elastos_provider_fence",
    ] {
        let artifacts: Vec<_> = messages
            .iter()
            .filter(|message| {
                message["reason"] == "compiler-artifact" && message["target"]["name"] == name
            })
            .collect();
        assert!(!artifacts.is_empty(), "missing {name} artifact");
        for message in artifacts {
            assert_eq!(
                message["fresh"].as_bool(),
                Some(true),
                "nested locator rebuilt {name}: {message}"
            );
        }
    }
}

#[test]
fn linked_path_native_journeys_use_cargo_builds() {
    use elastos_common::test_process::TestCommand as _;
    let parent = parent_cargo_args();
    if parent.is_none() {
        eprintln!("parent Cargo arguments unavailable; using package shape");
    }
    let args: Vec<_> = parent
        .as_ref()
        .map(|args| args.iter().map(String::as_str).collect())
        .unwrap_or_default();
    let workspace = outer_args_use_workspace_shape(&args, cfg!(feature = "prototype-agents"));
    let harness = std::env::current_exe().unwrap();
    let profile = harness
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .file_name()
        .unwrap();
    let mut locator = cargo_journeys(workspace, profile);
    eprintln!(
        "linked journeys shape: {}",
        if workspace { "workspace" } else { "package" }
    );
    eprintln!(
        "nested locator: {locator:?}; cwd={:?}; profile={profile:?}; current_exe={harness:?}",
        locator.get_current_dir()
    );
    for key in BUILD_ENV {
        eprintln!("{key}={:?}", std::env::var_os(key));
    }
    let output = locator.output().unwrap();
    eprint!("{}", String::from_utf8_lossy(&output.stderr));
    assert!(
        output.status.success(),
        "Cargo locator failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let messages: Vec<serde_json::Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).expect("Cargo JSON message"))
        .collect();
    if workspace {
        assert_no_workspace_rebuild(&output.stderr, &messages);
    }
    let executable = test_executable(&messages, "elastos_server", "lib");
    let ready = workspace.then(|| test_executable(&messages, "elastos", "bin"));
    let journeys = || {
        let mut command = Command::new(&executable);
        command
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .env(
                "ELASTOS_LINKED_JOURNEYS_SHAPE",
                if workspace { "workspace" } else { "package" },
            )
            .args(["linked_start_journey_", "--ignored", "--test-threads=1"]);
        if let Some(ready) = &ready {
            command.env("ELASTOS_LINKED_READY_TEST_EXE", ready);
        }
        command
    };
    let listed = journeys().arg("--list").test_output().unwrap();
    assert!(
        listed.status.success(),
        "{}",
        String::from_utf8_lossy(&listed.stderr)
    );
    let names = String::from_utf8(listed.stdout).unwrap();
    assert_eq!(
        names
            .lines()
            .filter(|line| line.ends_with(": test"))
            .count(),
        10,
        "{names}"
    );
    let output = journeys().arg("--nocapture").output().unwrap();
    print!("{}", String::from_utf8_lossy(&output.stdout));
    eprint!("{}", String::from_utf8_lossy(&output.stderr));
    assert!(
        output.status.success(),
        "Cargo-built native startup journeys failed"
    );
}

#[test]
fn cargo_journeys_matches_workspace_lane() {
    for workspace in [true, false] {
        for profile in ["debug", "release"] {
            let command = cargo_journeys(workspace, OsStr::new(profile));
            let args: Vec<_> = command
                .get_args()
                .map(|arg| arg.to_str().unwrap())
                .collect();
            for flag in ["--no-run", "--message-format=json", "--locked", "--offline"] {
                assert!(args.contains(&flag));
            }
            assert_eq!(args.contains(&"--lib"), !workspace);
            assert_eq!(args.contains(&"--workspace"), workspace);
            assert_eq!(args.contains(&"-p"), !workspace);
            assert_eq!(
                args.windows(2).any(|pair| pair == ["--profile", profile]),
                profile != "debug"
            );
            assert_eq!(
                args.contains(&"--no-default-features"),
                !cfg!(feature = "product-bundle")
            );
            let feature = if workspace {
                "elastos-server/prototype-agents"
            } else {
                "prototype-agents"
            };
            assert_eq!(
                args.windows(2).any(|pair| pair == ["--features", feature]),
                cfg!(feature = "prototype-agents")
            );
            for context in ["CARGO_MANIFEST_DIR", "CARGO_PKG_NAME", "OUT_DIR"] {
                assert!(command
                    .get_envs()
                    .any(|(key, value)| key == context && value.is_none()));
            }
            for (key, value) in command.get_envs() {
                assert!(
                    !BUILD_ENV.iter().any(|name| key == OsStr::new(name)),
                    "build environment must be inherited: {key:?}"
                );
                assert_eq!(value, None);
            }
        }
    }
}

#[test]
fn locator_rejects_rebuilds_and_ambiguous_executables() {
    let messages: Vec<_> = [
        "elastos_server",
        "elastos_runtime",
        "elastos_provider_fence",
    ]
    .into_iter()
    .map(|name| {
        serde_json::json!({
            "reason": "compiler-artifact", "target": {"name": name, "kind": ["lib"]},
            "profile": {"test": true}, "executable": "/candidate/test", "fresh": true
        })
    })
    .collect();
    assert_no_workspace_rebuild(b"", &messages);
    assert!(std::panic::catch_unwind(|| assert_no_workspace_rebuild(
        b"   Compiling ring v0.17.14",
        &messages
    ))
    .is_err());
    let mut dirty = messages.clone();
    dirty[0]["fresh"] = false.into();
    assert!(std::panic::catch_unwind(|| assert_no_workspace_rebuild(b"", &dirty)).is_err());
    assert_eq!(
        test_executable(&messages, "elastos_server", "lib"),
        PathBuf::from("/candidate/test")
    );
    assert!(std::panic::catch_unwind(|| test_executable(&messages, "missing", "bin")).is_err());
    let mut duplicate = messages.clone();
    duplicate.push(messages[0].clone());
    assert!(
        std::panic::catch_unwind(|| test_executable(&duplicate, "elastos_server", "lib")).is_err()
    );
}

fn parent_cargo_args() -> Option<Vec<String>> {
    let parent = std::os::unix::process::parent_id();
    #[cfg(target_os = "linux")]
    {
        let bytes = std::fs::read(format!("/proc/{parent}/cmdline")).ok()?;
        bytes
            .split(|byte| *byte == 0)
            .filter(|arg| !arg.is_empty())
            .map(|arg| String::from_utf8(arg.to_vec()).ok())
            .collect()
    }
    #[cfg(not(target_os = "linux"))]
    {
        use elastos_common::test_process::TestCommand as _;
        let output = std::process::Command::new("ps")
            .args(["-ww", "-o", "args=", "-p", &parent.to_string()])
            .test_output()
            .inspect_err(|error| {
                assert_ne!(error.kind(), std::io::ErrorKind::TimedOut, "{error}");
            })
            .ok()?;
        if !output.status.success() {
            return None;
        }
        Some(
            String::from_utf8(output.stdout)
                .ok()?
                .split_ascii_whitespace()
                .map(str::to_owned)
                .collect(),
        )
    }
}

// CI's full workspace test builds all test targets before running this runner.
// A targeted workspace invocation needs `cargo test --workspace --no-run` first
// with matching features. Only that prepared workspace lane owns the reuse proof.
// Read the parent's selection before the test separator; package/target/feature
// restrictions use a package build instead. ps can split an executable path with
// spaces, so identify its final cargo token rather than assuming argv[0].
fn outer_args_use_workspace_shape(args: &[&str], prototype_agents: bool) -> bool {
    let Some(cargo) = args.iter().position(|arg| {
        std::path::Path::new(arg).file_name() == Some(std::ffi::OsStr::new("cargo"))
    }) else {
        return false;
    };
    let Some(test) = args[cargo + 1..]
        .iter()
        .position(|arg| *arg == "test")
        .map(|index| index + cargo + 1)
    else {
        return false;
    };
    let mut workspace = false;
    let mut flags = args[test + 1..]
        .iter()
        .copied()
        .take_while(|arg| *arg != "--");
    while let Some(flag) = flags.next() {
        let key = flag.split('=').next().unwrap();
        if [
            "-p",
            "--package",
            "--exclude",
            "--all-features",
            "--no-default-features",
            "--lib",
            "--bin",
            "--bins",
            "--example",
            "--examples",
            "--bench",
            "--benches",
            "--doc",
        ]
        .contains(&key)
            || (flag.starts_with("-p") && flag != "--profile")
        {
            return false;
        }
        if ["--workspace", "--all"].contains(&flag) {
            workspace = true;
        }
        if key == "--features" || key == "-F" || flag.starts_with("-F") {
            let value = flag
                .split_once('=')
                .map(|(_, value)| value)
                .or_else(|| flag.strip_prefix("-F").filter(|value| !value.is_empty()))
                .or_else(|| flags.next());
            let Some(value) = value else {
                return false;
            };
            if !prototype_agents
                || !value
                    .split(|c: char| c == ',' || c.is_ascii_whitespace())
                    .filter(|item| !item.is_empty())
                    .all(|item| {
                        ["prototype-agents", "elastos-server/prototype-agents"].contains(&item)
                    })
            {
                return false;
            }
        } else if ["--test", "--manifest-path", "--jobs", "-j"].contains(&key) {
            if !flag.contains('=') && flags.next().is_none() {
                return false;
            }
        } else if ![
            "--workspace",
            "--all",
            "--offline",
            "--locked",
            "--frozen",
            "--no-fail-fast",
            "--no-run",
            "--quiet",
            "-q",
            "--verbose",
            "-v",
            "-vv",
            "--tests",
        ]
        .contains(&flag)
        {
            // In particular, ps cannot retain quotes around feature lists. A
            // leftover word could be another feature, so use the package shape.
            return false;
        }
    }
    workspace
}

#[test]
fn outer_workspace_selection_is_explicit_and_matches_features() {
    for suffix in [
        vec!["--workspace"],
        vec!["--all"],
        vec!["--workspace", "--test", "linked_path_journeys"],
        vec!["--workspace", "--", "--lib"],
    ] {
        let mut args = vec!["/path with spaces/cargo", "test"];
        args.extend(suffix);
        assert!(outer_args_use_workspace_shape(&args, false), "{args:?}");
    }
    for feature in ["elastos-server/prototype-agents", "prototype-agents"] {
        for flag in ["--features", "-F"] {
            assert!(outer_args_use_workspace_shape(
                &["cargo", "test", "--workspace", flag, feature],
                true
            ));
            assert!(!outer_args_use_workspace_shape(
                &["cargo", "test", "--workspace", flag, feature],
                false
            ));
        }
    }
    assert!(outer_args_use_workspace_shape(
        &[
            "cargo",
            "test",
            "--workspace",
            "--features=elastos-server/prototype-agents"
        ],
        true
    ));
    for suffix in [
        vec!["-p", "elastos-server"],
        vec!["--package=elastos-server"],
        vec!["--all-features"],
        vec!["--no-default-features"],
        vec!["--exclude", "other"],
        vec!["--lib"],
        vec!["--profile", "release"],
        vec!["--target", "aarch64-apple-darwin"],
        vec!["--features", "unknown"],
        vec!["--features=prototype-agents,unknown"],
        vec!["--features", "prototype-agents", "unknown"],
        vec!["--features", "prototype-agents", "--features", "unknown"],
    ] {
        let mut args = vec!["cargo", "test", "--workspace"];
        args.extend(suffix);
        assert!(!outer_args_use_workspace_shape(&args, true), "{args:?}");
    }
    assert!(!outer_args_use_workspace_shape(
        &["cargo", "test", "--", "--workspace"],
        false
    ));
    assert!(!outer_args_use_workspace_shape(
        &["runner", "test", "--workspace"],
        false
    ));
}
