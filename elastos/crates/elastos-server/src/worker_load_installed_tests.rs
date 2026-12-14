use super::*;
use elastos_runtime::signature::{sign_capsule, SigningKey};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{fs, process::Command, sync::OnceLock};

const WORKER: &str = "elastos-component-worker";

// A server-only test run also needs the worker from this checkout.
fn built_worker(spin: bool) -> Vec<u8> {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut build = Command::new(env!("CARGO"));
    build.current_dir(&manifest_dir).args([
        "build",
        "--locked",
        "--offline",
        "--message-format=json",
        "-p",
        WORKER,
    ]);
    if spin {
        // The journey binary and the package-test binary are different
        // programs. They do not share a target path. Cargo ignores
        // `RUSTFLAGS` whenever `CARGO_ENCODED_RUSTFLAGS` is present.
        let target = std::env::var_os("CARGO_TARGET_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| manifest_dir.join("target"));
        build.arg("--target-dir").arg(target.join("journey-spin"));
        match std::env::var("CARGO_ENCODED_RUSTFLAGS") {
            Ok(mut encoded) => {
                if !encoded.is_empty() {
                    encoded.push('\u{1f}');
                }
                encoded.push_str("--cfg");
                encoded.push('\u{1f}');
                encoded.push_str("journey_spin");
                build.env("CARGO_ENCODED_RUSTFLAGS", encoded);
            }
            Err(_) => {
                let mut flags = std::env::var("RUSTFLAGS").unwrap_or_default();
                if !flags.is_empty() && !flags.ends_with(' ') {
                    flags.push(' ');
                }
                flags.push_str("--cfg journey_spin");
                build.env("RUSTFLAGS", flags);
            }
        }
    }
    let build = build.output().unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let path = build
        .stdout
        .split(|b| *b == b'\n')
        .filter_map(|line| serde_json::from_slice::<Value>(line).ok())
        .find_map(|row| row["executable"].as_str().map(PathBuf::from))
        .unwrap();
    assert_eq!(path.file_name().unwrap(), WORKER);
    fs::read(path).unwrap()
}

pub(super) fn worker_binary() -> &'static [u8] {
    if std::env::var("ELASTOS_TEST_WORKER_STARTS").ok().as_deref() == Some("1") {
        return worker_spin_binary();
    }
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    BYTES.get_or_init(|| built_worker(false)).as_slice()
}

/// The installed journey binary. `--cfg journey_spin` sets that binary's own
/// v1 fuel. The worker package tests are not built with it, and this binary
/// is not written into their target path.
pub(super) fn worker_spin_binary() -> &'static [u8] {
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    BYTES.get_or_init(|| built_worker(true)).as_slice()
}

pub(super) fn install_worker(data: &Path, bytes: &[u8], key: SigningKey) {
    let path = format!("bin/{WORKER}");
    fs::create_dir_all(data.join("bin")).unwrap();
    crate::test_support::write_from_child(&data.join(&path), bytes, 0o700);
    let platform = crate::setup::detect_platform();
    let mut template: Value =
        serde_json::from_str(include_str!("../../../../components.json")).unwrap();
    let mut worker = template["external"][WORKER].take();
    let mut info = worker["platforms"][&platform].take();
    assert_eq!(info["install_path"], path);
    assert_eq!(info["release_path"], format!("{WORKER}-{platform}"));
    info["checksum"] = json!(format!("sha256:{:x}", Sha256::digest(bytes)));
    info["cid"] = json!(crate::setup::catalog_head_cid(bytes).unwrap());
    info["size"] = json!(bytes.len());
    worker["platforms"] = json!({(platform): info});
    worker["version"] = json!("0.1.0");
    let components = serde_json::to_vec(&json!({
        "external": {(WORKER): worker}, "capsules":{}, "profiles":{}
    }))
    .unwrap();
    fs::write(data.join("components.json"), &components).unwrap();
    let records = crate::capsule_record::records_matching_components(&components, &key);
    crate::installed_release::tests::sign_fixture_release(data, Some(records), key);
    let dir = data.join("capsules").join(WORKER);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("capsule.json"),
        include_bytes!("../../../../capsules/elastos-component-worker/capsule.json"),
    )
    .unwrap();
}

async fn installed() -> (Runtime, tempfile::TempDir, PathBuf, Vec<u8>) {
    fixture(false).await
}

async fn fixture(parked: bool) -> (Runtime, tempfile::TempDir, PathBuf, Vec<u8>) {
    fixture_worker(parked, false).await
}

async fn fixture_worker(
    parked: bool,
    spin: bool,
) -> (Runtime, tempfile::TempDir, PathBuf, Vec<u8>) {
    let (runtime, home) = tests::test_runtime().await;
    let data = home.path().canonicalize().unwrap();
    let key = SigningKey::from_bytes(&rand::random());
    let folder = data.join("load-app");
    fs::create_dir(&folder).unwrap();
    let mut manifest: CapsuleManifest =
        serde_json::from_str(&tests::component_manifest_json("load-app")).unwrap();
    let mut bytes = tests::quiet_component();
    if parked {
        manifest.bus_contract = Some(elastos_common::ELASTOS_BUS_V2_CONTRACT.into());
        manifest.wit_world_sha256 = Some(elastos_common::elastos_bus_v2_wit_sha256());
        bytes = wat::parse_str(include_str!(
            "../../../tests/fixtures/components/v2-resident.wat"
        ))
        .unwrap();
    }
    // A custom section with an empty name and 64 KiB of padding.
    bytes.extend_from_slice(&[0, 0x81, 0x80, 4, 0]);
    bytes.resize(bytes.len() + 65536, 0);
    sign_capsule(&key, &mut manifest, &hash_content(&bytes)).unwrap();
    fs::write(
        folder.join("capsule.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    fs::write(folder.join(manifest.entrypoint), &bytes).unwrap();
    let worker = if spin {
        worker_spin_binary()
    } else {
        worker_binary()
    };
    install_worker(&data, worker, key);
    crate::setup::record_install_cid(&data, &folder, &folder);
    runtime
        .configure_capsule_admission(&data, &[], true)
        .await
        .unwrap();
    (runtime, home, folder, bytes)
}

#[tokio::test]
async fn installed_worker_loads_only_checked_bytes() {
    let (runtime, _home, folder, bytes) = installed().await;
    let mut previous = String::new();
    for _ in 0..2 {
        let receipt = runtime.load_checked_component_only(&folder).await.unwrap();
        assert_eq!(receipt.generation, 1);
        assert_eq!(receipt.total, bytes.len() as u64);
        assert_eq!(receipt.digest, <[u8; 32]>::from(Sha256::digest(&bytes)));
        assert_eq!(receipt.activation.len(), 32);
        assert_eq!(
            receipt.activation,
            hex::encode(hex::decode(&receipt.activation).unwrap())
        );
        assert_ne!(receipt.activation, previous);
        previous = receipt.activation;
        assert!(runtime.list_capsules().await.is_empty());
    }
}

#[tokio::test]
async fn replacing_the_source_after_admission_keeps_the_saved_digest() {
    let (runtime, _home, folder, bytes) = installed().await;
    let entry = folder.join("app.component.wasm");
    let result = runtime
        .select_component(
            &folder,
            vec![],
            (None, None, None),
            None,
            Selection::LoadOnly,
            (|_| {}, |_| fs::write(&entry, b"replaced").unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(fs::read(entry).unwrap(), b"replaced");
    let Selected::Loaded(receipt) = result else {
        panic!("guest started")
    };
    assert_eq!(receipt.digest, <[u8; 32]>::from(Sha256::digest(bytes)));
}

#[tokio::test]
async fn dev_mode_refuses_missing_and_invalid_release_inputs() {
    use elastos_common::localhost::{publisher_release_head_path, publisher_release_manifest_path};
    let (runtime, home, folder, _) = installed().await;
    let data = home.path();
    fs::write(data.join("config.toml"), "dev_mode = true\n").unwrap();
    for path in [
        publisher_release_head_path(data),
        publisher_release_manifest_path(data),
    ] {
        let saved = fs::read(&path).unwrap();
        fs::remove_file(&path).unwrap();
        for invalid in [false, true] {
            if invalid {
                fs::write(&path, b"{}").unwrap();
            }
            let error = runtime
                .load_checked_component_only(&folder)
                .await
                .unwrap_err();
            assert!(error.to_string().contains("installed publisher"), "{error}");
            let error = worker_load_home::load(data.to_owned(), vec![1])
                .await
                .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("release envelope verification failed"),
                "{error}"
            );
        }
        fs::write(path, saved).unwrap();
    }
    fs::remove_file(data.join("sources.json")).unwrap();
    fs::remove_file(publisher_release_head_path(data)).unwrap();
    fs::remove_file(publisher_release_manifest_path(data)).unwrap();
    let error = runtime
        .load_checked_component_only(&folder)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("installed publisher"), "{error}");
    let error = worker_load_home::load(data.to_owned(), vec![1])
        .await
        .unwrap_err();
    assert!(error.to_string().contains("signed release"), "{error}");

    runtime
        .configure_capsule_admission(data, &[], true)
        .await
        .unwrap();
    fs::write(
        folder.join("capsule.json"),
        tests::component_manifest_json("load-app"),
    )
    .unwrap();
    let error = runtime
        .load_checked_component_only(&folder)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("checked admission"), "{error}");
}

#[tokio::test]
async fn worker_requires_signed_bytes_and_zero_rights() {
    let (runtime, home, folder, _) = installed().await;
    let path = home
        .path()
        .join("capsules")
        .join(WORKER)
        .join("capsule.json");
    let manifest: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    for field in ["rights", "engine_rights"] {
        let mut denied = manifest.clone();
        denied["authority"][field] = json!([{"id":"storage","rules":["read"]}]);
        fs::write(&path, denied.to_string()).unwrap();
        let error = runtime
            .load_checked_component_only(&folder)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("zero rights"), "{error}");
    }
    fs::write(&path, manifest.to_string()).unwrap();
    let binary = home.path().join("bin").join(WORKER);
    crate::test_support::write_from_child(&binary, b"replacement", 0o700);
    let error = runtime
        .load_checked_component_only(&folder)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("checksum"), "{error}");
    fs::remove_file(binary).unwrap();
    let error = runtime
        .load_checked_component_only(&folder)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("refused by name"), "{error}");
}

#[tokio::test]
async fn worker_refuses_a_release_without_a_signed_worker_record() {
    let (_runtime, home, _, bytes) = installed().await;
    let data = home.path().canonicalize().unwrap();
    let key = SigningKey::from_bytes(&rand::random());
    let records = crate::capsule_record::record_release_fields(&key, Vec::new());
    crate::installed_release::tests::sign_fixture_release(&data, Some(records), key);
    let error = worker_load_home::load(data, bytes).await.unwrap_err();
    assert!(error.to_string().contains("record"), "{error}");
}

#[tokio::test]
async fn worker_refuses_empty_or_oversized_components_before_launch() {
    let home = tempfile::tempdir().unwrap();
    for size in [0, elastos_common::worker_load::MAX_TOTAL_BYTES as usize + 1] {
        let error = worker_load_home::load(home.path().to_owned(), vec![0; size])
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "invalid worker load size");
    }
}

pub(super) fn children() -> std::collections::HashSet<u32> {
    let mut ps = Command::new("ps");
    ps.args(["-axo", "pid=,ppid="])
        .stdout(std::process::Stdio::piped());
    let probe = ps.spawn().unwrap();
    let id = probe.id();
    let output = probe.wait_with_output().unwrap();
    assert!(output.status.success());
    let rows = String::from_utf8(output.stdout).unwrap();
    rows.lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace().map(|s| s.parse::<u32>().unwrap());
            let pid = fields.next()?;
            (pid != id && fields.next()? == std::process::id()).then_some(pid)
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resident_owns_the_loaded_child() -> anyhow::Result<()> {
    use crate::worker_resident::TestStop::{Cooperate, LoseWorker, Stall};
    use elastos_common::worker_load::Outcome::{StopDeadline, Stopped};
    use elastos_runtime::provider::bridge::take_worker_transfers;
    use futures_util::future::Either::Right;
    let name = "runtime::worker_load_installed_tests::resident_owns_the_loaded_child";
    if !crate::binaries::run_isolated(name) {
        return Ok(());
    }
    let (runtime, home, folder, bytes) = fixture(true).await;
    let home_path = home.path().canonicalize()?;
    let before = children();
    runtime.load_checked_component_only(&folder).await?;
    assert_eq!(take_worker_transfers().len(), 1);
    assert_eq!(worker_load_home::take_evidence(), (vec![0], vec![]));
    assert_eq!(children(), before);
    for mode in [Cooperate, LoseWorker, Stall] {
        let json = fs::read(folder.join("capsule.json"))?;
        let (request, started, control) = worker_load_home::request(&json, mode)?;
        let run = worker_load_home::spawn(home_path.clone(), bytes.clone(), Some(request), None);
        let done = tokio::spawn(run);
        started.await?;
        let live: Vec<_> = children().difference(&before).copied().collect();
        assert_eq!(live.len(), 1);
        assert_eq!(take_worker_transfers(), live);
        control.send(tokio::time::Instant::now()).unwrap();
        let result = done.await?;
        let expected = if mode == Cooperate { 0 } else { libc::SIGKILL };
        let (reaped, targets) = worker_load_home::take_evidence();
        assert_eq!(reaped, [expected]);
        if mode == Cooperate {
            assert!(targets.is_empty());
        } else {
            assert!(targets.contains(&(live[0] as i32)));
        }
        match mode {
            Cooperate => assert!(matches!(result?, Right(Stopped))),
            LoseWorker => assert!(result.is_err()),
            Stall => assert!(matches!(result?, Right(StopDeadline))),
        }
        assert_eq!(children(), before);
    }
    Ok(())
}

#[tokio::test]
async fn installed_provider_owns_the_resident_child() -> anyhow::Result<()> {
    use crate::worker_resident::TestStop::{Cooperate, LoseWorker};
    use elastos_runtime::provider::bridge::take_worker_transfers;
    let name = "runtime::worker_load_installed_tests::installed_provider_owns_the_resident_child";
    if !crate::binaries::run_isolated(name) {
        return Ok(());
    }
    use elastos_common::CapsuleStatus;
    use elastos_compute::providers::ActivationOutcome;
    let (_, home, folder, parked) = fixture_worker(true, true).await;
    let provider = ComponentProvider::new();
    let before = children();
    let v1: CapsuleManifest = serde_json::from_str(&tests::component_manifest_json("spin"))?;
    let v2: CapsuleManifest = serde_json::from_slice(&fs::read(folder.join("capsule.json"))?)?;
    for case in ["v1", "v2", "v1-loss", "v2-loss", "start"] {
        let (kill, starting) = (case.ends_with("loss"), case == "start");
        let (manifest, bytes) = if case.starts_with("v2") {
            (v2.clone(), parked.clone())
        } else {
            (v1.clone(), tests::spinning_guest(starting))
        };
        let path = home.path().canonicalize()?;
        let (sent, run) = tokio::sync::oneshot::channel();
        let handle = provider
            .register_worker(
                manifest.clone(),
                move |ready, stop, order, reap| async move {
                    let request = crate::worker_resident::Resident {
                        manifest,
                        ready,
                        stop,
                        order,
                        mode: if kill { LoseWorker } else { Cooperate },
                        loss: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
                        interrupt: std::sync::Arc::new(tokio::sync::Notify::new()),
                        run_sent: Some(sent),
                    };
                    match worker_load_home::spawn(path, bytes, Some(request), Some(reap)).await {
                        Ok(futures_util::future::Either::Right(end)) => Ok(end),
                        other => Err(ElastosError::Compute(format!("{other:?}"))),
                    }
                },
            )
            .await?;
        assert_eq!(provider.status(&handle).await?, CapsuleStatus::Loading);
        assert!(take_worker_transfers().is_empty());
        let start = provider.start_resident(&handle);
        if starting {
            let (result, stopped) = tokio::join!(start, async {
                run.await.unwrap();
                let status = provider.status(&handle).await.unwrap();
                assert_eq!(status, CapsuleStatus::Loading);
                provider.stop(&handle).await
            });
            stopped?;
            let error = result.err().unwrap().to_string();
            assert!(error.contains(STOPPED_BEFORE_RUN));
            assert_eq!(take_worker_transfers().len(), 1);
        } else {
            let mut activation = start.await?;
            let live: Vec<_> = children().difference(&before).copied().collect();
            assert_eq!(live.len(), 1);
            assert_eq!(take_worker_transfers(), live);
            assert_eq!(provider.status(&handle).await?, CapsuleStatus::Running);
            let result = provider.stop_resident(&handle).await;
            let end = activation.ended().await;
            assert_eq!(activation.outcome(), Some(end.clone()));
            if kill {
                assert!(result.is_err() && matches!(end, ActivationOutcome::Trapped(_)));
            } else {
                result?;
                assert_eq!(end, ActivationOutcome::Stopped);
            }
        }
        let word = if kill { libc::SIGKILL } else { 0 };
        assert_eq!(worker_load_home::take_evidence().0, [word]);
        assert_eq!(children(), before);
        assert!(provider.status(&handle).await.is_err());
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_before_transfer_reaps_before_the_compile_permit_returns() -> anyhow::Result<()> {
    use crate::worker_resident::TestStop::Cooperate;
    use elastos_common::ElastosError;
    let name = "runtime::worker_load_installed_tests::cancel_before_transfer_reaps_before_the_compile_permit_returns";
    if !crate::binaries::run_isolated(name) {
        return Ok(());
    }
    let (_, home, folder, bytes) = fixture(true).await;
    let provider = ComponentProvider::new();
    let before = children();
    let phase = worker_load_home::arm_load_phase("launcher-ready");
    let path = home.path().canonicalize()?;
    let manifest: CapsuleManifest =
        serde_json::from_slice(&fs::read(folder.join("capsule.json"))?)?;
    let handle = provider
        .register_worker(
            manifest.clone(),
            move |ready, stop, order, reap| async move {
                let request = crate::worker_resident::Resident {
                    manifest,
                    ready,
                    stop,
                    order,
                    mode: Cooperate,
                    loss: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
                    interrupt: std::sync::Arc::new(tokio::sync::Notify::new()),
                    run_sent: None,
                };
                match worker_load_home::spawn(path, bytes, Some(request), Some(reap)).await {
                    Ok(futures_util::future::Either::Right(end)) => Ok(end),
                    other => Err(ElastosError::Compute(format!("{other:?}"))),
                }
            },
        )
        .await?;
    let mut start = provider.start_resident(&handle);
    tokio::select! {
        biased;
        _ = &mut start => panic!("ready before launcher-ready"),
        _ = phase.entered.notified() => {}
        _ = tokio::time::sleep(std::time::Duration::from_secs(15)) => {
            panic!("launcher-ready did not arrive")
        }
    }
    assert_eq!(provider.testing_compile_permits(), 0);
    let live: Vec<_> = children().difference(&before).copied().collect();
    assert_eq!(
        live.len(),
        1,
        "the child exists before the channel transfer"
    );
    provider.testing_abort_worker_supervisor(&handle.id).await;
    assert_eq!(
        provider.testing_compile_permits(),
        0,
        "supervisor cancel released the compile permit before reap"
    );
    assert_eq!(children().difference(&before).count(), 1);
    provider.testing_abort_worker_driver(&handle.id).await;
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let alive = children().difference(&before).next().is_some();
            let permits = provider.testing_compile_permits();
            if alive {
                assert_eq!(
                    permits, 0,
                    "the compile permit returned before the child was reaped"
                );
            }
            if !alive && permits == 1 {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("cancel before transfer left the child or the compile permit");
    drop(start);
    provider.forget_instance(&handle.id).await;
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if provider.status(&handle).await.is_err() {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("confirmed reap left the resident slot");
    Ok(())
}
