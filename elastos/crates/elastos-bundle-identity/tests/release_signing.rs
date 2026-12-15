//! The workspace's compiled test gate exercises the custodian with the real CLI.
#[cfg(unix)]
use std::{path::Path, process::Command};

#[cfg(unix)]
fn signer_suite_command(root: &Path, script: &str, tests: &[&str], helper: &Path) -> Command {
    let mut command = Command::new("python3");
    // Cargo can export TLS certificate paths on Linux. An operator runs the
    // signer from a normal shell or env -i; these suites model that environment.
    // The signer itself still refuses real TLS environment overrides.
    command
        .args(["-I", "-S"])
        .arg(root.join("scripts").join(script))
        .args(tests)
        .env("ELASTOS_REAL_BUNDLE_CID_BIN", helper)
        .env_remove("SSL_CERT_FILE")
        .env_remove("SSL_CERT_DIR");
    command
}

#[cfg(unix)]
#[test]
fn signer_suite_command_removes_tls_env_overrides() {
    use std::ffi::OsStr;

    let command = signer_suite_command(
        Path::new("root"),
        "suite.py",
        &["Suite.test_first", "Suite.test_second"],
        Path::new("bundle-cid"),
    );
    assert_eq!(
        command.get_args().collect::<Vec<_>>(),
        [
            "-I",
            "-S",
            "root/scripts/suite.py",
            "Suite.test_first",
            "Suite.test_second"
        ]
        .map(OsStr::new)
    );
    for name in ["SSL_CERT_FILE", "SSL_CERT_DIR"] {
        assert!(
            command
                .get_envs()
                .any(|entry| entry == (OsStr::new(name), None)),
            "{name} must be removed from the suite environment"
        );
    }
}

#[cfg(unix)]
fn unittest_ran_strictly(stderr: &str, expected: usize) -> bool {
    let summary = format!(
        "Ran {expected} test{} in ",
        if expected == 1 { "" } else { "s" }
    );
    let mut summaries = stderr.lines().filter(|line| line.starts_with("Ran "));
    expected > 0
        && summaries
            .next()
            .is_some_and(|line| line.starts_with(&summary))
        && summaries.next().is_none()
        && stderr.lines().rev().find(|line| !line.trim().is_empty()) == Some("OK")
}

#[cfg(unix)]
#[test]
fn unittest_summary_requires_exact_count_and_unqualified_success() {
    for stderr in [
        "Ran 0 tests in 0.1s\n\nOK\n",
        "Ran 10 tests in 0.1s\n\nOK\n",
        "Ran 1 test in 0.1s\n\nOK (skipped=1)\n",
        "Ran 1 test in 0.1s\n\nOK (expected failures=1)\n",
        "Ran 1 test in 0.1s\n\nFAILED (failures=1)\n",
        "Ran 1 test in 0.1s\nRan 0 tests in 0.1s\n\nOK\n",
        "OK\n",
    ] {
        assert!(!unittest_ran_strictly(stderr, 1), "{stderr}");
    }
    assert!(!unittest_ran_strictly("Ran 0 tests in 0.1s\n\nOK\n", 0));
    assert!(unittest_ran_strictly("Ran 1 test in 0.1s\n\nOK\n\n", 1));
    assert!(unittest_ran_strictly("Ran 4 tests in 0.1s\n\nOK\n", 4));
}

#[cfg(unix)]
#[test]
fn release_signing_uses_the_compiled_bundle_cid() {
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    struct Scratch(std::path::PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    // Choose a protected parent independently of the checkout's ownership.
    // The signer checks every ancestor before the helper is copied or used.
    let output = Command::new("python3")
        .args(["-I", "-S", "-c"])
        .arg(
            r#"import os, runpy, sys, tempfile
from pathlib import Path
signer = runpy.run_path(sys.argv[1])
failures = []
for candidate in (os.environ.get('HOME'), os.environ.get('TMPDIR'), sys.argv[2]):
    if not candidate:
        continue
    try:
        parent = Path(candidate).resolve(strict=True)
        for ancestor in (*reversed(parent.parents), parent):
            try:
                os.close(signer['directory_fd'](ancestor, trusted=True))
            except (OSError, ValueError) as error:
                raise ValueError(f'unsafe parent {ancestor}: {error}') from error
        if parent.stat().st_uid != os.getuid():
            raise ValueError(f'parent {parent} is not owned by test user {os.getuid()}')
        folder = tempfile.mkdtemp(prefix='release-signing-', dir=parent)
        try:
            os.chmod(folder, 0o700)
            os.close(signer['directory_fd'](folder, trusted=True))
        except Exception:
            os.rmdir(folder)
            raise
        print(folder)
        break
    except (OSError, ValueError) as error:
        failures.append(f'{candidate}: {error}')
else:
    sys.exit('No owned, signer-protected helper path is available: ' + '; '.join(failures))
"#,
        )
        .arg(root.join("scripts/release-signer.py"))
        .arg(env!("CARGO_TARGET_TMPDIR"))
        .output()
        .expect("choose helper directory with the signer trusted-path walk");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let temporary = std::path::PathBuf::from(
        String::from_utf8(output.stdout)
            .expect("helper path is UTF-8")
            .trim_end(),
    );
    let scratch = Scratch(temporary);
    // Cargo can hard-link its binary into deps. The signer requires one link.
    let helper = scratch.0.join("bundle-cid");
    fs::copy(env!("CARGO_BIN_EXE_bundle-cid"), &helper).unwrap();
    #[cfg(unix)]
    {
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(fs::metadata(&scratch.0).unwrap().mode() & 0o777, 0o700);
        assert_eq!(fs::metadata(&helper).unwrap().mode() & 0o777, 0o700);
    }
    let suites: [(&str, &[&str]); 3] = [
        ("release-signer-test.py", &[
            "SignerTests.test_each_released_archive_is_signed_on_its_own_and_listed_at_the_release_top_level",
            "CapsuleRecordTests.test_dual_upstream_rows_share_the_metadata_bundle_identity",
            "CapsuleRecordTests.test_real_bundle_cid_matches_home_cli_and_provider_receipts",
            "CapsuleRecordTests.test_missing_bundle_cid_helper_is_refused_and_over_budget_keeps_the_archive_cid",
        ]),
        ("release-platform-input-test.py", &[
            "PlatformInputTest.test_bundle_cid_names_the_installed_extraction_root_and_receipts",
            "PlatformInputTest.test_single_file_bundle_cid_uses_the_inherited_install_name",
            "PlatformInputTest.test_unsigned_mac_canary_handoff_binds_exact_files_installer_and_source",
            "PlatformInputTest.test_publish_scripts_pin_the_bundle_cid_helper_and_refuse_a_missing_one",
        ]),
        ("release-fixture-records-test.py", &[
            "FixtureRecordsTests.test_cargo_helper_is_staged_before_trusted_binding",
            "FixtureRecordsTests.test_installed_source_capsules_become_signed_cached_release_members",
            "FixtureRecordsTests.test_source_kubo_executable_and_capsule_share_the_signed_archive",
        ]),
    ];
    // Explicit methods bypass unittest's module load_tests hook. Full release
    // suites, including Browser image recipes, have their own source CI step.
    for (script, tests) in suites {
        assert_eq!(fs::metadata(&helper).unwrap().nlink(), 1);
        let output = signer_suite_command(&root, script, tests, &helper)
            .output()
            .expect("run release signing tests");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success() && unittest_ran_strictly(&stderr, tests.len()),
            "{script} must pass all {} selected tests with the compiled bundle-cid\nstdout:\n{stdout}\nstderr:\n{stderr}",
            tests.len()
        );
    }

    // Compare the signer's binding to the library, rather than another call
    // to the same CLI: a canonical but incorrect digest must also fail.
    use elastos_bundle_identity::{encode_entries, BundleEntry};
    let output = Command::new("python3")
        .args(["-I", "-S", "-c"])
        .arg(
            r#"import runpy, sys
signer = runpy.run_path(sys.argv[1])
data = b'native support bytes'
manifest = {'external': {'helper': {'install_path': 'bin/installed-helper', 'platforms': {'*': {
    'release_path': 'helper-platform', 'cid': signer['raw_cid'](data),
    'checksum': 'sha256:' + signer['sha256'](data), 'size': len(data)}}}}}
bound = signer['bind_bundle_cids'](manifest, lambda name: data)
print(bound['external']['helper']['platforms']['*']['bundle_cid'])
"#,
        )
        .arg(root.join("scripts/release-signer.py"))
        .env("ELASTOS_BUNDLE_CID_BIN", &helper)
        .output()
        .expect("bind deterministic single-file manifest");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let expected = encode_entries(&[BundleEntry {
        path: "installed-helper".into(),
        content: b"native support bytes".to_vec(),
    }])
    .unwrap();
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        format!("{expected}\n")
    );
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
        (
            "entries_and_leaf",
            174 * 262_144 + 1,
            Budget::RELEASE.max_entries,
            0,
            false,
        ),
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

/// Nested listings can be reached before or after the byte overflow. The
/// structural refusal wins in both creation orders, including on the CLI path.
#[cfg(unix)]
#[test]
fn entry_and_byte_overflow_have_a_fixed_priority() {
    use elastos_bundle_identity::{checked_bundle_within, folder_cid_within, Budget, Refusal};
    use std::fs;
    assert_eq!(
        Budget::RELEASE.max_entries,
        elastos_bundle_identity::RELEASE_CAPSULE_MAX_ENTRIES
    );
    for reverse in [false, true] {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("walk-priority-{}-{unique}", std::process::id()));
        fs::create_dir(&root).unwrap();
        for index in if reverse { [1, 0] } else { [0, 1] } {
            if index == 0 {
                fs::File::create(root.join("large"))
                    .unwrap()
                    .set_len(65 * 1024 * 1024)
                    .unwrap();
            } else {
                fs::create_dir(root.join("nested")).unwrap();
                for name in ["a", "b", "c"] {
                    fs::write(root.join("nested").join(name), b"").unwrap();
                }
            }
        }
        let budget = Budget {
            max_entries: 4,
            ..Budget::RELEASE
        };
        for error in [
            checked_bundle_within(&root, budget).unwrap_err(),
            folder_cid_within(&root, budget).unwrap_err(),
        ] {
            assert!(
                matches!(
                    error,
                    Refusal::OverBudget {
                        limit: "entries",
                        ref path,
                    } if path == "nested/…"
                ),
                "{error}"
            );
        }
        fs::remove_file(root.join("nested/c")).unwrap();
        for error in [
            checked_bundle_within(&root, budget).unwrap_err(),
            folder_cid_within(&root, budget).unwrap_err(),
        ] {
            assert!(
                matches!(
                    error,
                    Refusal::OverBudget {
                        limit: "total bytes",
                        ref path,
                    } if path == "large"
                ),
                "{error}"
            );
        }
        fs::remove_dir_all(root).unwrap();
    }
}
