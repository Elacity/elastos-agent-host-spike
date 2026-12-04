//! The workspace's compiled test gate exercises the custodian with the real CLI.
use std::{path::Path, process::Command};

#[test]
fn release_signing_uses_the_compiled_bundle_cid() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    for script in [
        "release-signer-test.py",
        "release-platform-input-test.py",
        "release-fixture-records-test.py",
    ] {
        let status = Command::new("python3")
            .args(["-I", "-S"])
            .arg(root.join("scripts").join(script))
            .env(
                "ELASTOS_REAL_BUNDLE_CID_BIN",
                env!("CARGO_BIN_EXE_bundle-cid"),
            )
            .status()
            .expect("run release signing tests");
        assert!(
            status.success(),
            "{script} failed with the compiled bundle-cid"
        );
    }
}

/// The helper and Runtime's folder walk see the same tree in the same order.
/// Combined failures matter: a byte fallback must preserve earlier structural
/// refusals, including ones in a folder listed before a large file is read.
#[cfg(unix)]
#[test]
fn signer_and_runtime_walk_results_match_on_the_same_inputs() {
    use elastos_bundle_identity::{checked_bundle_within, Budget, Refusal};
    use std::{
        fs,
        time::{SystemTime, UNIX_EPOCH},
    };
    struct Scratch(std::path::PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }
    for (case, large, entries, depth, long_path) in [
        ("small", 0, 0, 0, false),
        ("leaf", 174 * 262_144 + 1, 0, 0, false),
        ("total", 34 * 1024 * 1024, 0, 0, false),
        ("entries_and_leaf", 174 * 262_144 + 1, 4096, 0, false),
        ("depth_and_leaf", 174 * 262_144 + 1, 0, 16, false),
        ("path_and_total", 34 * 1024 * 1024, 0, 0, true),
    ] {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = Scratch(std::env::temp_dir().join(format!("release-walk-{case}-{unique}")));
        fs::create_dir(&root.0).unwrap();
        fs::write(root.0.join("capsule.json"), br#"{"schema":"elastos.capsule/v1","name":"test","version":"1.0.0","role":"content","type":"data","projections":["content"],"entrypoint":"payload","requires":[]}"#).unwrap();
        fs::write(root.0.join("payload"), b"ok").unwrap();
        let mut nested = root.0.clone();
        for _ in 0..depth {
            nested.push("d");
            fs::create_dir(&nested).unwrap();
        }
        if long_path {
            // Relative handles also exercise paths beyond macOS PATH_MAX.
            // Runtime lists them by handle and returns its own path refusal.
            use rustix::fs::{mkdirat, open, openat, Mode, OFlags};
            let mut dir = open(&root.0, OFlags::RDONLY | OFlags::DIRECTORY, Mode::empty()).unwrap();
            for _ in 0..5 {
                let name = "p".repeat(220);
                mkdirat(&dir, name.as_str(), Mode::RWXU).unwrap();
                dir = openat(
                    &dir,
                    name.as_str(),
                    OFlags::RDONLY | OFlags::DIRECTORY,
                    Mode::empty(),
                )
                .unwrap();
            }
            for name in ["large-a", "large-b"] {
                let file = openat(&dir, name, OFlags::CREATE | OFlags::WRONLY, Mode::RWXU).unwrap();
                fs::File::from(file).set_len(large).unwrap();
            }
        }
        for index in 0..entries {
            fs::write(root.0.join(format!("e{index}")), b"").unwrap();
        }
        if large > 0 && !long_path {
            // Sparse files avoid writing the fixture's large byte ranges.
            for name in ["large-a", "large-b"] {
                fs::File::create(nested.join(name))
                    .unwrap()
                    .set_len(large)
                    .unwrap();
            }
        }
        let runtime = checked_bundle_within(&root.0, Budget::RELEASE);
        let output = Command::new(env!("CARGO_BIN_EXE_bundle-cid"))
            .arg(&root.0)
            .output()
            .unwrap();
        match runtime {
            Ok(bundle) => {
                assert!(output.status.success(), "{case}: {:?}", output);
                assert_eq!(
                    String::from_utf8(output.stdout).unwrap().trim(),
                    bundle.cid().to_string()
                );
            }
            Err(
                Refusal::OverBudget {
                    limit: "total bytes",
                    ..
                }
                | Refusal::FileOverLeafLimit { .. },
            ) => {
                assert_eq!(output.status.code(), Some(2), "{case}: {:?}", output);
            }
            Err(error) => {
                assert_eq!(output.status.code(), Some(1), "{case}: {error}");
                assert_eq!(
                    String::from_utf8(output.stderr).unwrap().trim(),
                    error.to_string()
                );
            }
        }
    }
}
