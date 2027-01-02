use super::*;
use crate::provider::{macos_profile, rights, rights_table::RuntimeProviderId};
use std::os::unix::fs::{symlink, PermissionsExt};

fn authority() -> ProviderAuthority {
    let manifest: elastos_common::CapsuleManifest = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../capsules/model-provider/capsule.json"
    )))
    .unwrap();
    manifest.authority.unwrap()
}

fn fixture() -> (tempfile::TempDir, EngineInputs) {
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let lib_dir = root.join("checked-libs");
    fs::create_dir(&lib_dir).unwrap();
    let copy = lib_dir.join("engine");
    fs::write(&copy, b"checked engine fixture").unwrap();
    fs::write(lib_dir.join("libengine.so"), b"checked library fixture").unwrap();
    let weight = root.join("offer-a.gguf");
    fs::write(&weight, b"weight A").unwrap();
    let bind_dir = root.join("bind-a");
    (
        temp,
        EngineInputs {
            copy,
            lib_dir,
            weight,
            bind_dir,
            netns: Default::default(),
            graphics: None,
        },
    )
}

fn provider_profile(authority: &ProviderAuthority) -> String {
    let admitted = rights::check_rights_against_runtime_templates(
        RuntimeProviderId::Model,
        authority,
        crate::provider::rights_table::RIGHTS,
    )
    .unwrap();
    macos_profile::render_macos_profile(RuntimeProviderId::Model, &admitted)
}

#[cfg(all(
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
#[test]
fn engine_library_staging_uses_verified_bytes_and_regular_aliases() {
    use sha2::{Digest, Sha256};
    let (_temp, inputs) = fixture();
    let source = inputs.weight.clone();
    let digest = format!(
        "sha256:{}",
        hex::encode(Sha256::digest(fs::read(&source).unwrap()))
    );
    let staged = StagedLibraries {
        files: vec![(fs::File::open(&source).unwrap(), digest)],
        entries: vec![("libprobe.so.0".into(), 0), ("libprobe.so.0.1".into(), 0)],
    };
    // A later path replacement cannot replace the descriptor Runtime verified.
    fs::rename(&source, source.with_extension("held")).unwrap();
    fs::write(&source, b"unverified replacement").unwrap();
    let copied = with_copy(&inputs, &inputs.copy, &inputs.lib_dir, &staged).unwrap();
    let first = copied.lib_dir.join("libprobe.so.0");
    let alias = copied.lib_dir.join("libprobe.so.0.1");
    assert_eq!(fs::read(&first).unwrap(), b"weight A");
    let first_meta = fs::symlink_metadata(&first).unwrap();
    let alias_meta = fs::symlink_metadata(&alias).unwrap();
    assert!(first_meta.is_file() && alias_meta.is_file());
    assert_eq!(first_meta.ino(), alias_meta.ino());
    assert_eq!(first_meta.mode() & 0o777, 0o700);
}

/// The folder of an engine goes when the engine ends, also in the middle of
/// its start. macOS must have checked the libraries in it before that. Two
/// programs stand for them, because a program can tell when it is held.
#[cfg(all(target_os = "macos", not(elastos_unsupported_os_check)))]
#[test]
fn macos_has_checked_the_libraries_of_an_engine_before_it_starts() {
    use elastos_common::first_check::{new_program, starts_held};
    use elastos_common::test_process::TestCommand as _;
    use sha2::{Digest, Sha256};
    let (temp, inputs) = fixture();
    let programs = elastos_common::ProgramDir::new().unwrap();
    let staging = programs.path().join("private-libraries");
    fs::create_dir(&staging).unwrap();
    let library = |name: &str| {
        let built = temp.path().join(name);
        new_program(&built);
        let digest = format!(
            "sha256:{}",
            hex::encode(Sha256::digest(fs::read(&built).unwrap()))
        );
        (fs::File::open(built).unwrap(), digest)
    };
    let real = temp.path().join("real.dylib");
    let source = temp.path().join("real.c");
    fs::write(&source, "int real(void) { return 1; }\n").unwrap();
    let built = std::process::Command::new("/usr/bin/cc")
        .args(["-dynamiclib", "-o"])
        .args([&real, &source])
        .test_status();
    assert!(built.unwrap().success(), "cc did not build a library");
    let digest = format!(
        "sha256:{}",
        hex::encode(Sha256::digest(fs::read(&real).unwrap()))
    );
    let staged = StagedLibraries {
        files: vec![
            library("one"),
            library("two"),
            (fs::File::open(real).unwrap(), digest),
        ],
        entries: vec![
            ("libone.dylib".into(), 0),
            ("libtwo.dylib".into(), 1),
            ("libreal.dylib".into(), 2),
        ],
    };
    with_copy(&inputs, &inputs.copy, &staging, &staged).unwrap();
    assert!(
        elastos_common::first_check::was_checked(&staging.join("libreal.dylib")),
        "macOS was not asked to check the library"
    );
    let mut held = vec!["libone.dylib", "libtwo.dylib"];
    held.retain(|name| starts_held(&mut std::process::Command::new(staging.join(name))));
    assert!(held.is_empty(), "macOS still had to check {held:?}");
}

#[cfg(all(
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
#[test]
fn engine_library_staging_keeps_installed_binary_separate() {
    use sha2::{Digest, Sha256};
    let (temp, inputs) = fixture();
    let staging = temp.path().join("private-libraries");
    fs::create_dir(&staging).unwrap();
    let staging = fs::canonicalize(staging).unwrap();
    let staged = StagedLibraries {
        files: vec![(
            fs::File::open(&inputs.weight).unwrap(),
            format!("sha256:{}", hex::encode(Sha256::digest(b"weight A"))),
        )],
        entries: vec![("libprobe.so".into(), 0)],
    };
    fs::create_dir(inputs.lib_dir.join("licenses")).unwrap();
    symlink("libengine.so", inputs.lib_dir.join("libalias.so")).unwrap();
    fs::set_permissions(&inputs.lib_dir, fs::Permissions::from_mode(0o500)).unwrap();
    let result = with_copy(&inputs, &inputs.copy, &staging, &staged);
    fs::set_permissions(&inputs.lib_dir, fs::Permissions::from_mode(0o700)).unwrap();
    let copied = result.unwrap();
    assert_eq!(copied.copy, inputs.copy);
    assert_eq!(copied.lib_dir, staging);
    assert_eq!(
        fs::read(copied.lib_dir.join("libprobe.so")).unwrap(),
        b"weight A"
    );
    assert!(!inputs.lib_dir.join("libprobe.so").exists());
}

#[cfg(all(
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
#[test]
fn engine_library_staging_rehashes_copy_and_rejects_reserved_names() {
    for name in [
        "",
        ".",
        "..",
        "provider",
        ".copy-live.lock",
        "../outside",
        "nul\0name",
        "libprobe.so",
    ] {
        let (_temp, inputs) = fixture();
        let staged = StagedLibraries {
            files: vec![(
                fs::File::open(&inputs.weight).unwrap(),
                "sha256:wrong".into(),
            )],
            entries: vec![(name.into(), 0)],
        };
        let error = with_copy(&inputs, &inputs.copy, &inputs.lib_dir, &staged)
            .err()
            .unwrap();
        assert!(
            error.contains(if name == "libprobe.so" {
                "copy digest"
            } else {
                "invalid library name"
            }),
            "{error}"
        );
    }
}

#[test]
fn changed_engine_row_refuses_before_bind_creation() {
    let (_temp, inputs) = fixture();
    let mut authority = authority();
    authority.engine_rights[0]
        .rules
        .push("(allow network*)".into());
    for result in [
        render_macos(&authority, &inputs, &inputs.weight).map(|_| ()),
        build_landlock(&authority, &inputs, &inputs.weight).map(|_| ()),
    ] {
        assert!(result.unwrap_err().contains("rule text"));
    }
    assert!(!inputs.bind_dir.exists());
}

#[test]
fn one_authority_owns_distinct_provider_and_engine_plans() {
    let (_temp, inputs) = fixture();
    let authority = authority();
    let provider = provider_profile(&authority);
    let engine = render_macos(&authority, &inputs, &inputs.weight).unwrap();
    let linux = build_landlock(&authority, &inputs, &inputs.weight).unwrap();
    assert_ne!(provider, engine);
    assert!(engine.contains(&format!(
        "(allow network-bind (literal {}))",
        literal(&inputs.bind_dir.join("engine.sock")).unwrap()
    )));
    assert!(engine.contains(&format!(
        "(allow network-inbound (literal {}))",
        literal(&inputs.bind_dir.join("engine.sock")).unwrap()
    )));
    assert!(engine.contains(&format!(
        "(allow file-read* file-write* (literal {}))",
        literal(&inputs.bind_dir.join("engine.sock")).unwrap()
    )));
    assert!(!engine.contains(&format!(
        "file-write* (subpath {})",
        literal(&inputs.bind_dir).unwrap()
    )));
    assert!(!engine.contains("(param "));
    assert_eq!(provider, include_str!("model-provider-slice1.sb"));
    assert!(provider.contains("STORAGE_ROOT"));
    for name in [
        "ENGINE_BUNDLE",
        "\"ENGINE\"",
        "BROKER_SOCKET_",
        "ENGINE_SOCKET_",
        "AGXDeviceUserClient",
        "MTLCompilerService",
        "IOGPUDeviceUserClient",
        "AppleParavirtGPUMetalIOGPUFamily",
        "signal",
    ] {
        assert!(!provider.contains(name), "provider gained {name}");
    }
    for name in [
        "AGXMetal",
        "AGXDeviceUserClient",
        "IOSurfaceRootUserClient",
        "MTLCompilerService",
        "IOGPUDeviceUserClient",
        "AppleParavirtGPUMetalIOGPUFamily",
    ] {
        assert!(engine.contains(name), "engine lost {name}");
    }
    let expected = [
        ("ENGINE_COPY", &inputs.copy, 5),
        ("ENGINE_LIB_DIR", &inputs.lib_dir, 12),
        ("ENGINE_WEIGHT", &inputs.weight, 4),
        ("ENGINE_BIND", &inputs.bind_dir, 518),
    ];
    assert_eq!(linux.len(), expected.len());
    for (rule, (name, path, access)) in linux.iter().zip(expected) {
        assert_eq!((rule.name, &rule.path, rule.access), (name, path, access));
        assert!(engine.contains(path.to_str().unwrap()));
        assert!(!provider.contains(path.to_str().unwrap()));
    }
    for rule in [
        "(deny default)",
        "(deny network*)",
        "(allow sysctl-read)",
        "(subpath \"/usr/lib\")",
        "(subpath \"/System/Library\")",
        "(allow file-read-data (literal \"/\"))",
        "(literal \"/dev/urandom\")",
        "file-write-data (literal \"/dev/null\")",
        "file-read-metadata",
    ] {
        assert!(engine.contains(rule), "missing baseline: {rule}");
    }
    // Fork authority stays in the watcher; the payload only creates threads.
    assert!(!engine.contains("(allow process-fork)"));
    assert!(!engine.contains("signal"));
}

/// 15.6.1 VZ probe: the window server holds IOGPUDeviceUserClient and no
/// AppleParavirtDeviceUserClient. IOGPUFamily's device user client is
/// IOGPUDeviceUserClient. The GL drawable client, the memory-info client,
/// and AppleParavirtGPUMetal.bundle stay closed. The bundle read is the one
/// Metal plugin, not every extension.
#[test]
fn engine_profile_grants_paravirt_metal_device_without_widening_extensions() {
    let (_temp, inputs) = fixture();
    let engine = render_macos(&authority(), &inputs, &inputs.weight).unwrap();
    let provider = provider_profile(&authority());
    assert!(engine.contains(
        "(allow iokit-open-user-client (iokit-user-client-class \"AGXDeviceUserClient\") (iokit-user-client-class \"IOSurfaceRootUserClient\") (iokit-user-client-class \"IOGPUDeviceUserClient\"))"
    ));
    assert_eq!(engine.matches("(allow iokit-open").count(), 1);
    assert!(engine.contains(
        "(allow file-read* (subpath \"/System/Library/Extensions/AppleParavirtGPUMetalIOGPUFamily.bundle\"))"
    ));
    assert!(engine.contains("AGXDeviceUserClient"));
    assert!(!engine.contains("AppleParavirtDeviceUserClient"));
    assert!(!engine.contains("IOGPUGLDrawableUserClient"));
    assert!(!engine.contains("IOGPUMemoryInfoUserClient"));
    assert!(!engine.contains("AppleParavirtGPUMetal.bundle"));
    assert!(!engine.contains("(subpath \"/System/Library/Extensions\")"));
    assert!(!provider.contains("IOGPUDeviceUserClient"));
    assert!(!provider.contains("AppleParavirtGPUMetalIOGPUFamily"));
}

#[test]
fn deleted_engine_row_removes_all_engine_grants_and_keeps_provider() {
    let (_temp, inputs) = fixture();
    let mut authority = authority();
    authority.engine_rights.clear();
    for result in [
        render_macos(&authority, &inputs, &inputs.weight).map(|_| ()),
        build_landlock(&authority, &inputs, &inputs.weight).map(|_| ()),
    ] {
        assert_eq!(
            result.unwrap_err(),
            "engine start refused: signed engine right is missing"
        );
    }
    assert!(
        !inputs.bind_dir.exists(),
        "admission must precede filesystem effects"
    );
    assert_eq!(
        provider_profile(&authority),
        include_str!("model-provider-slice1.sb")
    );
}

#[test]
fn offer_b_weight_is_refused_in_offer_a_plan() {
    let (temp, mut inputs) = fixture();
    let expected = inputs.weight.clone();
    inputs.weight = fs::canonicalize(temp.path()).unwrap().join("offer-b.gguf");
    fs::write(&inputs.weight, b"weight B").unwrap();
    let authority = authority();
    for result in [
        render_macos(&authority, &inputs, &expected).map(|_| ()),
        build_landlock(&authority, &inputs, &expected).map(|_| ()),
    ] {
        assert!(result
            .unwrap_err()
            .contains("ENGINE_WEIGHT differs from the selected offer"));
    }
    inputs.weight = expected;
    render_macos(&authority, &inputs, &inputs.weight).unwrap();
}

#[test]
fn bind_directory_is_created_0700_and_0755_is_refused() {
    let (_temp, inputs) = fixture();
    let authority = authority();
    build_landlock(&authority, &inputs, &inputs.weight).unwrap();
    assert_eq!(
        fs::metadata(&inputs.bind_dir).unwrap().mode() & 0o7777,
        0o700
    );
    fs::set_permissions(&inputs.bind_dir, fs::Permissions::from_mode(0o755)).unwrap();
    for result in [
        render_macos(&authority, &inputs, &inputs.weight).map(|_| ()),
        build_landlock(&authority, &inputs, &inputs.weight).map(|_| ()),
    ] {
        assert!(result
            .unwrap_err()
            .contains("ENGINE_BIND requires owner mode 0700"));
    }
}

#[test]
fn writable_bind_parent_is_refused_before_directory_creation() {
    let (temp, mut inputs) = fixture();
    let parent = fs::canonicalize(temp.path()).unwrap().join("parent");
    fs::create_dir(&parent).unwrap();
    inputs.bind_dir = parent.join("bind");
    for mode in [0o777, 0o775] {
        fs::set_permissions(&parent, fs::Permissions::from_mode(mode)).unwrap();
        for result in [
            render_macos(&authority(), &inputs, &inputs.weight).map(|_| ()),
            build_landlock(&authority(), &inputs, &inputs.weight).map(|_| ()),
        ] {
            assert!(result.unwrap_err().contains("ENGINE_BIND parent"));
        }
        assert!(!inputs.bind_dir.exists());
    }
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
    render_macos(&authority(), &inputs, &inputs.weight).unwrap();
    // Check every ancestor, even when the immediate parent is protected.
    let nested = inputs.bind_dir.join("nested");
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o777)).unwrap();
    assert!(ensure_bind_dir(&nested)
        .unwrap_err()
        .contains("ENGINE_BIND parent"));
    assert!(!nested.exists());
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
}

// Runs on every macOS test run (CI and the lab Macs), like the other sandbox-exec rows.
#[cfg(target_os = "macos")]
#[test]
fn host_engine_plan_binds_only_its_fixed_socket() {
    use elastos_common::test_process::TestCommand as _;
    use std::{
        io::{Read, Write},
        os::unix::net::{UnixListener, UnixStream},
        process::{Command, Stdio},
        time::{Duration, Instant},
    };
    // Plants and failed assertions retain one owner for kill and wait.
    struct ProbeChild(Option<std::process::Child>);
    impl Drop for ProbeChild {
        fn drop(&mut self) {
            if let Some(child) = self.0.as_mut() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
    let (_temp, inputs) = fixture();
    let source = inputs.copy.with_extension("c");
    fs::write(&source, include_str!("engine_bind_probe.c")).unwrap();
    let build = Command::new("cc")
        .arg(&source)
        .arg("-o")
        .arg(&inputs.copy)
        .test_output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    fs::remove_file(source).unwrap();
    // A failed wait ends it and removes its folder, so macOS checks it first.
    elastos_common::first_check::let_macos_check([inputs.copy.clone()]);
    let profile = render_macos(&authority(), &inputs, &inputs.weight).unwrap();
    let socket = inputs.bind_dir.join("engine.sock");
    let second = inputs.bind_dir.join("second.sock");
    let outside = inputs.bind_dir.parent().unwrap().join("outside.sock");
    for (path, allowed) in [(&socket, true), (&second, false), (&outside, false)] {
        // Control proves each target is bindable without Seatbelt.
        drop(UnixListener::bind(path).unwrap_or_else(|err| {
            panic!("host control bind {path:?} failed before sandbox-exec: {err}")
        }));
        fs::remove_file(path).unwrap();
        // Give the outside target file permission only, so its refusal proves
        // network-bind confinement rather than a missing file-write grant.
        let probe_profile = if path == &outside {
            format!(
                "{profile}(allow file-read* file-write* (literal {}))\n",
                literal(&outside).unwrap()
            )
        } else {
            profile.clone()
        };
        let output = Command::new("/usr/bin/sandbox-exec")
            .args(["-p", &probe_profile])
            .arg(&inputs.copy)
            .env_clear()
            .env("ELASTOS_ENGINE_BIND_PROBE", path)
            .env(
                "ELASTOS_ENGINE_BIND_ALLOWED",
                if allowed { "1" } else { "0" },
            )
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut child = ProbeChild(Some(output));
        if allowed {
            // Match the other macOS sandbox-exec fixtures under suite load.
            let deadline = Instant::now() + Duration::from_secs(30);
            let mut stream = loop {
                match UnixStream::connect(path) {
                    Ok(stream) => break stream,
                    Err(error) => {
                        if child.0.as_mut().unwrap().try_wait().unwrap().is_some() {
                            let output = child.0.take().unwrap().wait_with_output().unwrap();
                            panic!(
                                "engine exited before connect: {error}\n{}\n{}",
                                String::from_utf8_lossy(&output.stdout),
                                String::from_utf8_lossy(&output.stderr)
                            );
                        }
                        if Instant::now() >= deadline {
                            let mut process = child.0.take().unwrap();
                            process.kill().unwrap();
                            let output = process.wait_with_output().unwrap();
                            panic!(
                                "engine connect timed out: {error}\n{}\n{}",
                                String::from_utf8_lossy(&output.stdout),
                                String::from_utf8_lossy(&output.stderr)
                            );
                        }
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
            };
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            stream
                .set_write_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            stream.write_all(b"probe").unwrap();
            let mut answer = [0; 6];
            stream.read_exact(&mut answer).unwrap();
            assert_eq!(&answer, b"answer");
        }
        let mut process = child.0.take().unwrap();
        let output = elastos_common::test_process::finish(&mut process, None).unwrap();
        assert!(
            output.status.success(),
            "Seatbelt bind probe {path:?}: {}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stderr).contains("engine bind probe passed"));
        assert_eq!(path.exists(), allowed);
        if allowed {
            fs::remove_file(path).unwrap();
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
fn host_bind_probe() {
    // Child of host_engine_plan_binds_only_its_fixed_socket: does nothing unless that test runs it.
    let Some(path) = std::env::var_os("ELASTOS_ENGINE_BIND_PROBE") else {
        return;
    };
    let result = std::os::unix::net::UnixListener::bind(path);
    if std::env::var("ELASTOS_ENGINE_BIND_ALLOWED").unwrap() == "1" {
        use std::io::{Read, Write};
        let listener = result.unwrap();
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0; 5];
        stream.read_exact(&mut request).unwrap();
        assert_eq!(&request, b"probe");
        stream.write_all(b"answer").unwrap();
    } else {
        assert_eq!(result.unwrap_err().raw_os_error(), Some(libc::EPERM));
    }
    eprintln!("engine bind probe passed");
}

#[test]
fn symlinked_library_copy_and_bind_directory_are_refused() {
    let (temp, inputs) = fixture();
    let authority = authority();
    let library = inputs.lib_dir.join("libengine.so");
    fs::remove_file(&library).unwrap();
    symlink(&inputs.weight, &library).unwrap();
    for result in [
        render_macos(&authority, &inputs, &inputs.weight).map(|_| ()),
        build_landlock(&authority, &inputs, &inputs.weight).map(|_| ()),
    ] {
        assert!(result.unwrap_err().contains("ENGINE_LIB_DIR copy"));
    }
    fs::remove_file(&library).unwrap();
    fs::write(&library, b"checked library").unwrap();
    let outside = fs::canonicalize(temp.path()).unwrap().join("outside");
    fs::create_dir(&outside).unwrap();
    symlink(&outside, &inputs.bind_dir).unwrap();
    assert!(build_landlock(&authority, &inputs, &inputs.weight)
        .unwrap_err()
        .contains("ENGINE_BIND"));
}

#[test]
fn symlinked_engine_copy_and_weight_are_refused() {
    let (_temp, inputs) = fixture();
    let authority = authority();
    fs::remove_file(&inputs.copy).unwrap();
    symlink(&inputs.weight, &inputs.copy).unwrap();
    assert!(render_macos(&authority, &inputs, &inputs.weight)
        .unwrap_err()
        .contains("ENGINE_COPY"));
    fs::remove_file(&inputs.copy).unwrap();
    fs::write(&inputs.copy, b"checked engine").unwrap();
    fs::remove_file(&inputs.weight).unwrap();
    symlink(&inputs.copy, &inputs.weight).unwrap();
    assert!(build_landlock(&authority, &inputs, &inputs.weight)
        .unwrap_err()
        .contains("ENGINE_WEIGHT"));
}

#[cfg(all(
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
#[test]
fn engine_linux_plan_pins_weight_without_provider_storage() {
    use elastos_common::local_engine::Artifact;
    use sha2::{Digest, Sha256};
    use std::os::fd::{AsFd, AsRawFd};

    let (_temp, inputs) = fixture();
    let artifact = Artifact {
        path: inputs.weight.clone(),
        digest: format!("sha256:{}", hex::encode(Sha256::digest(b"weight A"))),
    };
    let weight = artifact.held().unwrap();
    let original = weight.metadata().unwrap();
    let aside = inputs.weight.with_extension("verified");
    fs::rename(&inputs.weight, &aside).unwrap();
    fs::write(&inputs.weight, b"weight B").unwrap();

    let plan =
        crate::provider::landlock_plan::build_engine(&authority(), &inputs, weight.as_fd(), 3)
            .unwrap();
    let index = plan
        .rules
        .iter()
        .position(|rule| rule.0 == "ENGINE_BIND")
        .unwrap();
    let meta = fs::metadata(&inputs.bind_dir).unwrap();
    assert_eq!(
        (plan.root_dev[index], plan.root_ino[index]),
        (meta.dev(), meta.ino())
    );
    assert!(plan.rules.iter().any(|rule| {
        rule.0 == "ENGINE_COPY"
            && rule.1 == inputs.copy
            && rule.2 == crate::provider::landlock_plan::BINARY
    }));
    assert!(plan
        .rules
        .iter()
        .any(|rule| rule.0 == "ENGINE_WEIGHT" && rule.1 == inputs.weight && rule.2 == 4));
    assert!(!plan
        .rules
        .iter()
        .any(|rule| rule.0.contains("STORAGE") || rule.0.contains("JOURNAL")));
    let index = plan
        .rules
        .iter()
        .position(|rule| rule.0 == "ENGINE_WEIGHT")
        .unwrap();
    let identity = |meta: &fs::Metadata| (meta.dev(), meta.ino());
    assert_ne!(
        identity(&original),
        identity(&fs::metadata(&inputs.weight).unwrap())
    );
    assert_eq!(plan.file_pins[index], Some(identity(&original)));
    let held = plan.held[index].as_ref().unwrap();
    let actual = fs::File::from(held.try_clone().unwrap())
        .metadata()
        .unwrap();
    assert_eq!(identity(&actual), identity(&original));
    assert!(held.as_raw_fd() >= 3);
    let flags = unsafe { libc::fcntl(held.as_raw_fd(), libc::F_GETFD) };
    assert!(flags >= 0 && flags & libc::FD_CLOEXEC != 0);

    let directory = fs::File::open(&inputs.lib_dir).unwrap();
    let error =
        crate::provider::landlock_plan::build_engine(&authority(), &inputs, directory.as_fd(), 3)
            .expect_err("a directory descriptor cannot be used for ENGINE_WEIGHT");
    assert!(error.contains("cannot hold ENGINE_WEIGHT"), "{error}");
    assert!(build_landlock(&authority(), &inputs, &aside)
        .unwrap_err()
        .contains("differs from the selected offer"));
    assert!(artifact
        .held()
        .unwrap_err()
        .contains("changed artifact digest"));
}

#[test]
fn s3_p_socket_paths_count_bytes_and_reject_nul() {
    use std::os::unix::ffi::OsStringExt;
    for multibyte in [false, true] {
        for length in [103usize, 104, 105] {
            let prefix = if multibyte { "/é" } else { "/a" };
            let directory = format!(
                "{}{}",
                prefix,
                "x".repeat(length - prefix.len() - "/engine.sock".len())
            );
            let result = socket_path(Path::new(&directory));
            if length == 103 {
                assert_eq!(result.unwrap().as_os_str().len(), length);
            } else {
                assert!(result.unwrap_err().contains("engine socket path too long"));
            }
        }
    }
    let path = PathBuf::from(std::ffi::OsString::from_vec(b"/nul\0dir".to_vec()));
    assert!(socket_path(&path).unwrap_err().contains("NUL"));
}

#[tokio::test]
async fn s3_p_long_socket_refuses_before_checked_start_including_restart() {
    use crate::provider::child;
    use std::os::fd::AsFd;
    let launch_fixture = child::tests::Fixture::new();
    let (_temp, mut inputs) = fixture();
    let authority = authority();
    let weight = fs::File::open(&inputs.weight).unwrap();
    for prefix in ["/a", "/é"] {
        for length in [104usize, 105] {
            inputs.bind_dir = PathBuf::from(format!(
                "{}{}",
                prefix,
                "x".repeat(length - prefix.len() - "/engine.sock".len())
            ));
            for _restart in 0..2 {
                let mut spec = launch_fixture.spec();
                let staged = super::StagedLibraries {
                    files: vec![],
                    entries: vec![],
                };
                spec.engine = Some((&authority, &inputs, &staged, weight.as_fd()));
                let before = child::CHECKED_STARTS.with(|starts| starts.get());
                let error = child::start(spec).err().expect("long socket refused");
                assert!(error.contains("engine socket path too long"), "{error}");
                assert_eq!(child::CHECKED_STARTS.with(|starts| starts.get()), before);
            }
        }
    }
}

#[test]
fn engine_gpu_rules_require_admitted_signed_model_gpu_right() {
    let (_temp, inputs) = fixture();
    let mut authority = authority();
    authority.rights.retain(|right| right.id != "model-gpu");
    let profile = render_macos(&authority, &inputs, &inputs.weight).unwrap();
    for rule in [
        "AGXMetal",
        "AGXDeviceUserClient",
        "IOSurfaceRootUserClient",
        "MTLCompilerService",
        "IOGPUDeviceUserClient",
        "AppleParavirtGPUMetalIOGPUFamily",
    ] {
        assert!(!profile.contains(rule), "ungranted GPU rule: {rule}");
    }
    let mut authority = self::authority();
    authority
        .rights
        .iter_mut()
        .find(|right| right.id == "model-gpu")
        .unwrap()
        .rules
        .push("(allow default)".into());
    assert!(render_macos(&authority, &inputs, &inputs.weight)
        .unwrap_err()
        .contains("rule text"));
}

#[test]
fn kept_graphics_code_opens_one_folder_and_making_it_closes_the_model() {
    let (temp, mut inputs) = fixture();
    let before = render_macos(&authority(), &inputs, &inputs.weight).unwrap();
    let dir = fs::canonicalize(temp.path())
        .unwrap()
        .join("elastos-engine-abcdef");
    let code = dir.join("com.apple.metal");
    for folder in [&dir, &code] {
        fs::DirBuilder::new().mode(0o700).create(folder).unwrap();
    }
    inputs.graphics = Some(Graphics {
        dir: dir.clone(),
        making: false,
    });
    let with = render_macos(&authority(), &inputs, &inputs.weight).unwrap();
    let added: Vec<_> = with.lines().filter(|line| !before.contains(line)).collect();
    assert_eq!(
        added,
        [
            r#"(allow mach-lookup (global-name "com.apple.system.opendirectoryd.membership"))"#.to_string(),
            format!("(allow file-read-metadata (literal \"/var\") (literal {dir:?}))"),
            format!("(allow file-read* file-write-create file-write-data file-write-unlink (subpath {code:?}))"),
            format!("(deny file-write-create file-write-unlink (literal {code:?}))"),
            "(deny file-link file-clone)".to_string(),
        ]
    );
    assert!(before.lines().all(|line| with.contains(line)));
    inputs.graphics.as_mut().unwrap().making = true;
    let making = render_macos(&authority(), &inputs, &inputs.weight).unwrap();
    let closed: Vec<_> = with.lines().filter(|line| !making.contains(line)).collect();
    assert_eq!(closed.len(), 4, "{closed:?}");
    let (weight, socket) = (
        inputs.weight.to_str().unwrap(),
        socket_path(&inputs.bind_dir).unwrap(),
    );
    assert!(closed
        .iter()
        .all(|line| line.contains(weight) || line.contains(socket.to_str().unwrap())));
    assert!(making.lines().all(|line| with.contains(line)));
    assert!(!making.contains(weight) && !making.contains("network-bind"));
}

#[test]
fn a_linked_or_open_graphics_folder_is_refused() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let (temp, mut inputs) = fixture();
    let temp = fs::canonicalize(temp.path()).unwrap();
    let render = |inputs: &EngineInputs| render_macos(&authority(), inputs, &inputs.weight);
    for name in ["", "com.apple.metal"] {
        let dir = temp.join(format!("graphics-{}", name.len()));
        let mut make = fs::DirBuilder::new();
        make.mode(0o700).recursive(true);
        make.create(dir.join("com.apple.metal")).unwrap();
        inputs.graphics = Some(Graphics {
            dir: dir.clone(),
            making: false,
        });
        render(&inputs).unwrap();
        let folder = if name.is_empty() { dir } else { dir.join(name) };
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o750)).unwrap();
        assert!(render(&inputs).unwrap_err().contains("owner's alone"));
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
        let moved = folder.with_extension("moved");
        fs::rename(&folder, &moved).unwrap();
        symlink(&moved, &folder).unwrap();
        assert!(render(&inputs).unwrap_err().contains("canonical directory"));
    }
}
