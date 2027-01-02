//! The installed, signed worker as a whole Home finds, checks and runs it.
use crate::binaries::{run_isolated_with, Needs};
use crate::bundle_start_tests::replace_program;
use crate::runtime::{tests, Launch, Runtime};
use crate::worker_load_home::{self, admit, StoredProgram};
use elastos_common::test_process::TestCommand as _;
use elastos_common::{worker_load::Outcome, CapsuleManifest};
use elastos_compute::providers::{ComponentProvider, STOPPED_BEFORE_RUN, STOPPED_DURING_START};
use elastos_compute::{ComputeProvider, ResidentLifecycle};
use elastos_runtime::signature::{hash_content, sign_capsule, SigningKey};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock,
    },
};

const WORKER: &str = "elastos-component-worker";

// A server-only test run also needs the worker from this checkout.
// The shared bytes match a release build. `stop-test-fuel` stays off.
pub(crate) fn worker_binary() -> &'static [u8] {
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    BYTES
        .get_or_init(|| {
            let built = crate::binaries::Needs::Worker.handed_over();
            built.unwrap_or_else(|| build_worker(None))
        })
        .as_slice()
}

/// v1 fuel raised to the stop-test ceiling. Only tests that stop a spinning
/// v1 guest install this build. See the component-worker README.
pub(super) fn stop_target_worker_binary() -> &'static [u8] {
    static BYTES: OnceLock<Vec<u8>> = OnceLock::new();
    BYTES
        .get_or_init(|| {
            let built = crate::binaries::Needs::StopTargetWorker.handed_over();
            built.unwrap_or_else(|| build_worker(Some("stop-test-fuel")))
        })
        .as_slice()
}

fn build_worker(feature: Option<&str>) -> Vec<u8> {
    // Both builds write one executable path, and other test programs build
    // here too. Hold it across processes until the bytes are read.
    let held = std::env::current_exe()
        .unwrap()
        .with_file_name("worker-build.lock");
    let held = fs::File::create(held).unwrap();
    held.lock().unwrap();
    let mut command = Command::new(env!("CARGO"));
    command
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .args(["build", "--locked", "--offline"]);
    if let Some(feature) = feature {
        command.args(["--features", feature]);
    }
    let build = command
        .args(["--message-format=json", "-p", WORKER])
        .output()
        .unwrap();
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

#[test]
fn stop_target_worker_is_not_the_release_worker() {
    assert_ne!(
        worker_binary(),
        stop_target_worker_binary(),
        "stop-test-fuel must stay off the shared worker"
    );
}

pub(crate) fn install_worker(data: &Path, bytes: &[u8]) {
    let path = format!("bin/{WORKER}");
    fs::create_dir_all(data.join("bin")).unwrap();
    fs::set_permissions(data.join("bin"), fs::Permissions::from_mode(0o700)).unwrap();
    crate::test_support::write_from_child(&data.join(&path), bytes, 0o700);
    let platform = crate::setup::detect_platform();
    let mut template: Value =
        serde_json::from_str(include_str!("../../../../components.json")).unwrap();
    let mut worker = template["external"][WORKER].take();
    let mut info = worker["platforms"][&platform].take();
    assert_eq!(info["install_path"], path);
    assert_eq!(info["release_path"], format!("{WORKER}-{platform}"));
    assert!(worker.get("provider_runtime").is_none());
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
    let publisher = SigningKey::from_bytes(&[0x71; 32]);
    let records = crate::capsule_record::records_matching_components(&components, &publisher);
    crate::installed_release::tests::sign_recorded_test_install(data, Some(records));
}

/// Only the program, where setup puts it, for a Home that no release signed.
pub(crate) fn install_worker_program(data: &Path) {
    fs::create_dir_all(data.join("bin")).unwrap();
    fs::set_permissions(data.join("bin"), fs::Permissions::from_mode(0o700)).unwrap();
    let path = data.join("bin").join(WORKER);
    crate::test_support::write_from_child(&path, worker_binary(), 0o700);
}

/// A signed Home with the worker, and one signed app folder in it.
async fn installed(
    v2: bool,
    bytes: Vec<u8>,
    worker: &'static [u8],
) -> (Runtime, tempfile::TempDir, PathBuf) {
    let home = tempfile::tempdir().unwrap();
    let data = home.path().canonicalize().unwrap();
    let folder = signed_app(&data, "load-app", v2, &bytes, None);
    install_worker(&data, worker);
    release_names(&data, &["load-app"]);
    let provider = worker_load_home::app_provider(&data);
    (runtime_of(&data, provider).await, home, folder)
}

/// A provider whose apps run in processes of their own, and the Home that holds
/// its worker.
pub(crate) async fn provider_with_worker() -> (Arc<ComponentProvider>, tempfile::TempDir) {
    let (_, home, _) = installed(true, parked_guest(), worker_binary()).await;
    let provider = worker_load_home::app_provider(&home.path().canonicalize().unwrap());
    (Arc::new(provider), home)
}

/// Makes these apps members of the signed release, installed as setup does. In
/// a Home that has a release, no other folder starts.
fn release_names(data: &Path, names: &[&str]) {
    crate::setup::release_closure_tests::sign_installed_route_capsules(data, names);
    for name in names {
        let folder = data.join("capsules").join(name);
        crate::setup::record_install_cid(data, &folder, &folder);
    }
}

/// An app folder signed by the fixture release's own publisher.
fn signed_app(
    data: &Path,
    name: &str,
    v2: bool,
    bytes: &[u8],
    window: Option<elastos_common::CapsuleWindowPolicy>,
) -> PathBuf {
    let key = SigningKey::from_bytes(&[0x71; 32]);
    let folder = data.join("capsules").join(name);
    fs::create_dir_all(&folder).unwrap();
    let mut manifest: CapsuleManifest =
        serde_json::from_str(&tests::component_manifest_json(name)).unwrap();
    if v2 {
        elastos_common::name_app_interfaces(&mut manifest);
    }
    manifest.window_policy = window.or(manifest.window_policy);
    sign_capsule(&key, &mut manifest, &hash_content(bytes)).unwrap();
    fs::write(
        folder.join("capsule.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    fs::write(folder.join(manifest.entrypoint), bytes).unwrap();
    folder
}

async fn runtime_of(data: &Path, provider: ComponentProvider) -> Runtime {
    let storage = elastos_storage::providers::LocalFSProvider::new(data.join("storage"))
        .await
        .unwrap();
    let runtime = Runtime::with_providers_and_component(
        Arc::new(storage),
        Vec::new(),
        Some(Arc::new(provider)),
    );
    runtime
        .configure_capsule_admission(data, &[], false)
        .await
        .unwrap();
    runtime
}

pub(crate) fn parked_guest() -> Vec<u8> {
    let text = include_str!("../../../tests/fixtures/components/v2-resident.wat");
    wat::parse_str(text).unwrap()
}

fn spinning_guest(start: bool) -> Vec<u8> {
    let init = if start { "(start $spin)" } else { "" };
    wat::parse_str(format!(
        r#"(component
          (import "elastos:bus/types@1.0.0" (instance $types
            (type $error (variant
              (case "denied" string) (case "not-found" string) (case "invalid" string)
              (case "unavailable" string) (case "timeout" string) (case "internal" string)))
            (export "bus-error" (type (eq $error)))))
          (alias export $types "bus-error" (type $bus-error))
          (core module $m
            (memory (export "memory") 1)
            (func $spin (loop $again (br $again)))
            (func (export "run") (result i32) (call $spin) (i32.const 0)) {init})
          (core instance $i (instantiate $m))
          (func $run (result (result (error $bus-error)))
            (canon lift (core func $i "run") (memory $i "memory")))
          (instance $lifecycle (export "run" (func $run)))
          (export "elastos:bus/lifecycle@1.0.0" (instance $lifecycle)))"#,
    ))
    .expect("component text")
}

async fn start(runtime: &Runtime, folder: &Path) -> elastos_common::Result<String> {
    let started = runtime
        .start_local_with_signer(folder, Vec::new(), None, None, None)
        .await?;
    Ok(started.0.id.0)
}

async fn row(runtime: &Runtime, id: &str, wanted: &str) -> crate::runtime::RunningCapsuleInfo {
    // A debug worker compiles the guest slowly on a busy machine.
    for _ in 0..2400 {
        let info = runtime.get_capsule(id).await.expect("listed app");
        if info.status == wanted {
            return info;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("{id} is not {wanted}: {:?}", runtime.get_capsule(id).await);
}

/// The path every launch takes: signed folder, checked worker, one child per
/// app, no guest thread in this process, and a stop that reaps that child.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_launch_runs_the_app_in_its_own_process() {
    let name = "worker_load_installed_tests::a_launch_runs_the_app_in_its_own_process";
    if !run_isolated_with(name, &[Needs::Worker]) {
        return;
    }
    let (runtime, _home, folder) = installed(true, parked_guest(), worker_binary()).await;
    let before = children();
    let first = start(&runtime, &folder).await.unwrap();
    row(&runtime, &first, "running").await;
    let own: Vec<_> = children().difference(&before).copied().collect();
    let [lost] = own[..] else {
        panic!("one process for the first app: {own:?}")
    };
    let second = start(&runtime, &folder).await.unwrap();
    row(&runtime, &second, "running").await;
    let live: Vec<_> = children().difference(&before).copied().collect();
    let listed = Command::new("ps")
        .args(["-axo", "pid=,ppid=,etime=,stat=,command="])
        .test_output()
        .unwrap();
    let listed = String::from_utf8_lossy(&listed.stdout).into_owned();
    let ours: Vec<_> = listed
        .lines()
        .filter(|line| live.iter().any(|pid| line.contains(&pid.to_string())))
        .collect();
    assert_eq!(live.len(), 2, "one process per app: {ours:#?}");

    // Losing one worker ends that app only.
    assert_eq!(unsafe { libc::kill(lost as i32, libc::SIGKILL) }, 0);
    let ended = row(&runtime, &first, "failed").await;
    assert_eq!(ended.cause.as_deref(), Some("abnormal worker exit"));
    row(&runtime, &second, "running").await;
    runtime.stop_capsule_by_id(&second).await.unwrap();
    row(&runtime, &second, "stopped").await;
    assert_eq!(children(), before);
}

/// A program that leaves a mark beside itself if it ever runs.
fn swap_worker(home: &Path) -> PathBuf {
    let mark = home.join("the-swapped-worker-ran");
    let script = format!("#!/bin/sh\necho ran > '{}'\n", mark.display());
    let binary = home.join("bin").join(WORKER);
    let _ = fs::remove_file(&binary);
    crate::test_support::write_from_child(&binary, script.as_bytes(), 0o700);
    mark
}

/// A missing worker refuses the launch itself. A changed one refuses it at the
/// start, where the bytes that would run are checked, and it does not run.
/// Nothing falls back to this process.
#[tokio::test]
async fn a_missing_or_changed_worker_refuses_the_launch() {
    let (runtime, home, folder) = installed(true, parked_guest(), worker_binary()).await;
    let runtime = Arc::new(runtime);
    fs::remove_file(home.path().join("bin").join(WORKER)).unwrap();
    let error = start(&runtime, &folder).await.unwrap_err().to_string();
    assert!(error.contains("app_worker_unavailable"), "{error}");
    assert!(error.contains("is not installed"), "{error}");
    assert!(runtime.list_capsules().await.is_empty());

    let mark = swap_worker(home.path());
    let (id, launch) = Launch::of(&runtime, Box::pin(start(&runtime, &folder))).await;
    id.unwrap();
    let error = launch.opened().await.unwrap_err();
    assert!(error.contains("the app did not start"), "{error}");
    assert!(error.contains("app_worker_unavailable"), "{error}");
    assert!(error.contains("differs from verified release"), "{error}");
    assert!(runtime.list_capsules().await.is_empty());
    assert!(!mark.exists(), "the changed worker ran");
}

/// The worker is swapped on the disk after Home admitted it for this app and
/// before it starts. The swapped program does not run.
#[tokio::test]
async fn a_worker_swapped_between_admission_and_start_does_not_run() {
    let (_runtime, home, _) = installed(true, parked_guest(), worker_binary()).await;
    let data = home.path().canonicalize().unwrap();
    let provider = worker_load_home::app_provider(&data);
    let mut manifest: CapsuleManifest =
        serde_json::from_str(&tests::component_manifest_json("swapped")).unwrap();
    elastos_common::name_app_interfaces(&mut manifest);
    let app = provider
        .load_admitted(parked_guest(), manifest)
        .await
        .unwrap();
    let mark = swap_worker(&data);
    let error = provider.start(&app).await.unwrap_err().to_string();
    assert!(error.contains("app_worker_unavailable"), "{error}");
    assert!(error.contains("differs from verified release"), "{error}");
    assert!(!mark.exists(), "the swapped worker ran");
}

/// A bounded Bus v1 app asks for a grant and reads with it. This process
/// answers over the pipe, once with far more than one frame holds.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bus_v1_app_reads_through_its_own_process() {
    let (_runtime, home, _) = installed(false, tests::quiet_component(), worker_binary()).await;
    let data = home.path().canonicalize().unwrap();
    let provider = worker_load_home::app_provider(&data);
    let kinds = Arc::new(Mutex::new(Vec::new()));
    let seen = kinds.clone();
    let refuse = Arc::new(AtomicBool::new(false));
    let refused = refuse.clone();
    provider.set_bus_hostcall(Arc::new(move |line, _, principal| {
        assert!(principal.is_some_and(|id| id.starts_with("agent:v2:")));
        let request: Value = serde_json::from_str(line).unwrap();
        let kind = request["request"]["type"].as_str().unwrap().to_owned();
        let response = if kind == "request_capability" && refused.load(Ordering::Acquire) {
            json!({"type": "error", "code": "permission_denied", "message": "no read grant"})
        } else if kind == "request_capability" {
            json!({"type": "capability_token", "token": "g"})
        } else {
            json!({"type": "resource_result", "audit": "read",
                "result": {"status": "ok", "data": "x".repeat(1 << 20)}})
        };
        seen.lock().unwrap().push(kind);
        Ok(json!({"id": request["id"], "response": response}).to_string())
    }));
    let manifest: CapsuleManifest =
        serde_json::from_str(&tests::component_manifest_json("reader")).unwrap();
    let bytes = include_bytes!(
        "../../../tests/fixtures/components/bus-v1/bus-v1-conformance.component.wasm"
    );
    let handle = provider
        .load_admitted(bytes.to_vec(), manifest.clone())
        .await
        .unwrap();
    let agent = format!("agent:v2:{}", "0".repeat(32));
    let person = Some(agent.clone());
    provider.set_bridge_principal(&handle.id, person).await;
    provider.start(&handle).await.unwrap();
    assert_eq!(
        *kinds.lock().unwrap(),
        ["request_capability", "resource_invoke"]
    );
    assert!(provider.status(&handle).await.is_err());

    // An app that ends with an error says why, in its own words.
    refuse.store(true, Ordering::Release);
    let handle = provider.load_admitted(bytes.to_vec(), manifest).await;
    let handle = handle.unwrap();
    provider.set_bridge_principal(&handle.id, Some(agent)).await;
    let why = provider.start(&handle).await.unwrap_err().to_string();
    assert!(
        why.contains("the app ended: Component capsule denied"),
        "{why}"
    );
    assert!(why.contains("no read grant"), "{why}");
}

#[tokio::test]
async fn resident_stop_before_spawn_is_a_start_error() -> anyhow::Result<()> {
    use crate::worker_resident::{StartFailure, TestStop};

    let (_, home, folder) = installed(true, parked_guest(), worker_binary()).await;
    let json = fs::read(folder.join("capsule.json"))?;
    let (request, started, stop) = worker_load_home::request(&json, TestStop::Cooperate)?;
    stop.send(tokio::time::Instant::now()).unwrap();
    let data = home.path().canonicalize()?;
    let error = worker_load_home::spawn(&data, &admit(&data)?, parked_guest(), Some(request))
        .await
        .unwrap_err();
    assert!(started.await.is_err());
    assert_eq!(error.to_string(), STOPPED_DURING_START);
    assert_eq!(
        error.downcast_ref::<StartFailure>().unwrap().0,
        Outcome::Stopped
    );
    Ok(())
}

#[tokio::test]
async fn worker_refuses_empty_or_oversized_components_before_launch() {
    let (_runtime, home, _) = installed(true, parked_guest(), worker_binary()).await;
    let data = home.path().canonicalize().unwrap();
    for size in [0, elastos_common::worker_load::MAX_TOTAL_BYTES as usize + 1] {
        let error = worker_load_home::load(data.clone(), vec![0; size])
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "invalid worker load size");
    }
}

/// The `count` processes that are new since `before`. A surplus is named.
pub(crate) fn new_children(before: &std::collections::HashSet<u32>, count: usize) -> Vec<u32> {
    let new: Vec<_> = children().difference(before).copied().collect();
    if new.len() != count {
        let listed = Command::new("ps")
            .args(["-axwwo", "pid=,ppid=,etime=,stat=,command="])
            .test_output()
            .unwrap();
        let listed = String::from_utf8_lossy(&listed.stdout).into_owned();
        let own = |line: &&str| {
            let pid = line.split_whitespace().next().unwrap();
            new.iter().any(|new| new.to_string() == pid)
        };
        let named: Vec<_> = listed.lines().filter(own).collect();
        panic!("{count} expected, {new:?}: {named:#?}");
    }
    new
}

/// The live processes this one started, and those it has not reaped. One that is
/// already ending (state E) is left out: `ps` lists a test helper of this
/// program for a moment after it was waited for. The whole path of `ps`: for each
/// folder of PATH without one, macOS makes a child that ends at once and is listed.
pub(crate) fn children() -> std::collections::HashSet<u32> {
    let mut ps = Command::new("/bin/ps");
    ps.args(["-axo", "pid=,ppid=,stat="])
        .stdout(std::process::Stdio::piped());
    let mut probe = ps.spawn().unwrap();
    let id = probe.id();
    let output = elastos_common::test_process::finish(&mut probe, None).unwrap();
    assert!(output.status.success());
    let mut found = std::collections::HashSet::new();
    for line in String::from_utf8(output.stdout).unwrap().lines() {
        let fields: Vec<_> = line.split_whitespace().collect();
        let [pid, parent, state] = fields[..] else {
            panic!("a process line of three fields: {line:?}");
        };
        let (pid, parent): (u32, u32) = (pid.parse().unwrap(), parent.parse().unwrap());
        if pid != id && parent == std::process::id() && !state.contains('E') {
            found.insert(pid);
        }
    }
    found
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resident_owns_the_loaded_child() -> anyhow::Result<()> {
    use crate::worker_resident::TestStop::{Cooperate, LoseWorker, Stall};
    use elastos_common::worker_load::Outcome::{StopDeadline, Stopped};
    use elastos_runtime::provider::bridge::take_worker_transfers;
    use futures_util::future::Either::Right;
    let name = "worker_load_installed_tests::resident_owns_the_loaded_child";
    if !run_isolated_with(name, &[Needs::Worker]) {
        return Ok(());
    }
    let bytes = parked_guest();
    let (_runtime, home, folder) = installed(true, bytes.clone(), worker_binary()).await;
    let home_path = home.path().canonicalize()?;
    let before = children();
    worker_load_home::load(home_path.clone(), bytes.clone()).await?;
    assert_eq!(take_worker_transfers().len(), 1);
    assert_eq!(worker_load_home::take_evidence(), (vec![0], vec![]));
    assert_eq!(children(), before);
    for mode in [Cooperate, LoseWorker, Stall] {
        let json = fs::read(folder.join("capsule.json"))?;
        let (request, started, control) = worker_load_home::request(&json, mode)?;
        let (data, bytes) = (home_path.clone(), bytes.clone());
        let done = tokio::spawn(async move {
            worker_load_home::spawn(&data, &admit(&data)?, bytes, Some(request)).await
        });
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
    let name = "worker_load_installed_tests::installed_provider_owns_the_resident_child";
    if !run_isolated_with(name, &[Needs::StopTargetWorker]) {
        return Ok(());
    }
    use elastos_common::CapsuleStatus;
    use elastos_compute::providers::ActivationOutcome;
    let parked = parked_guest();
    let (_, home, folder) = installed(true, parked.clone(), stop_target_worker_binary()).await;
    let provider = ComponentProvider::new();
    let before = children();
    let v1: CapsuleManifest = serde_json::from_str(&tests::component_manifest_json("spin"))?;
    let v2: CapsuleManifest = serde_json::from_slice(&fs::read(folder.join("capsule.json"))?)?;
    for case in ["v1", "v2", "v1-loss", "v2-loss", "start"] {
        let (kill, starting) = (case.ends_with("loss"), case == "start");
        let (manifest, bytes) = if case.starts_with("v2") {
            (v2.clone(), parked.clone())
        } else {
            (v1.clone(), spinning_guest(starting))
        };
        let path = home.path().canonicalize()?;
        let (sent, run) = tokio::sync::oneshot::channel();
        let handle = provider
            .register_worker(
                manifest.clone(),
                false,
                [0; 32],
                move |ready, stop, order, bus| async move {
                    let request = crate::worker_resident::Resident {
                        manifest,
                        ready,
                        stop,
                        order,
                        mode: if kill { LoseWorker } else { Cooperate },
                        run_sent: Some(sent),
                        bus: Some(bus),
                        made: None,
                        start_by: None,
                    };
                    let worker = worker_load_home::pinned_worker(&path).expect("installed worker");
                    let workers = worker_load_home::Workers::new(&path);
                    let run = workers.run_app(None, &worker, bytes, request);
                    worker_load_home::resident_result(run.await)
                },
            )
            .await?;
        assert_eq!(provider.status(&handle).await?, CapsuleStatus::Loading);
        assert!(take_worker_transfers().is_empty());
        provider
            .set_activation_order(&handle.id, Arc::default())
            .await;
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
            // One worker compiled the app, and one was to run it.
            assert_eq!(take_worker_transfers().len(), 2);
        } else {
            let mut activation = start.await?;
            let live = new_children(&before, 1);
            // The worker that compiled the app is gone. This one runs it.
            let transfers = take_worker_transfers();
            assert_eq!(transfers.len(), 2);
            assert_eq!(transfers[1..], live);
            assert_eq!(provider.status(&handle).await?, CapsuleStatus::Running);
            let result = provider.stop_resident(&handle).await;
            let end = activation.ended().await;
            assert_eq!(activation.outcome(), Some(end.clone()));
            if kill {
                assert!(
                    result.is_err()
                        && matches!(
                            end,
                            ActivationOutcome::Driver(
                                elastos_compute::providers::DriverCause::AbnormalExit
                            )
                        )
                );
            } else {
                result?;
                assert_eq!(end, ActivationOutcome::Stopped);
            }
        }
        let word = if kill { libc::SIGKILL } else { 0 };
        // The worker that compiled the app ended cleanly before.
        assert_eq!(worker_load_home::take_evidence().0, [0, word]);
        assert_eq!(children(), before);
        assert!(provider.status(&handle).await.is_err());
    }
    Ok(())
}

/// The folder changes after its one walk. The worker still runs the bytes that
/// were admitted: the replacement is no component and could never be ready.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replacing_the_source_after_admission_runs_the_admitted_bytes() {
    let (runtime, _home, folder) = installed(true, parked_guest(), worker_binary()).await;
    let entry = folder.join("app.component.wasm");
    let (handle, _) = runtime
        .run_local_with_signer_observed(
            &folder,
            Vec::new(),
            |_| {},
            |_| fs::write(&entry, b"replaced").unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(fs::read(&entry).unwrap(), b"replaced");
    row(&runtime, &handle.id.0, "running").await;
    runtime.stop_capsule_by_id(&handle.id.0).await.unwrap();
}

/// The worker does not provide every interface an app may name. The launch is
/// refused with its name, and no process starts.
#[tokio::test]
async fn an_app_that_needs_an_interface_the_worker_lacks_is_refused_by_name() {
    let name = "elastos:access/proof@0.1.0";
    let app = wat::parse_str(format!(r#"(component (import "{name}" (instance)))"#)).unwrap();
    let (_runtime, home, _) = installed(true, parked_guest(), worker_binary()).await;
    let data = home.path().canonicalize().unwrap();
    let provider = worker_load_home::app_provider(&data);
    let mut manifest: CapsuleManifest =
        serde_json::from_str(&tests::component_manifest_json("mail")).unwrap();
    elastos_common::name_app_interfaces(&mut manifest);
    let error = provider.load_admitted(app, manifest).await.unwrap_err();
    assert!(error.to_string().contains(name), "{error}");
}

/// An app that pins its interfaces one by one runs in its own process too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pinned_app_runs_in_its_own_process() {
    let name = "worker_load_installed_tests::a_pinned_app_runs_in_its_own_process";
    if !run_isolated_with(name, &[Needs::Worker]) {
        return;
    }
    let guest = include_str!("../../../tests/fixtures/components/v2-resident.wat")
        .replace("elastos:bus/", "elastos:core/")
        .replace("@2.0.0", "@0.1.0");
    let (_runtime, home, _) = installed(true, parked_guest(), worker_binary()).await;
    let provider = worker_load_home::app_provider(&home.path().canonicalize().unwrap());
    let mut manifest: CapsuleManifest =
        serde_json::from_str(&tests::component_manifest_json("pinned")).unwrap();
    let core = "elastos:core@0.1";
    // The guest is written down in the earlier form.
    let digest = elastos_common::earlier_wit_interface_sha256(core).unwrap();
    manifest.bus_contract = None;
    manifest.wit_world_sha256 = None;
    manifest.wit_interfaces.insert(core.into(), digest);
    let before = children();
    let app = provider
        .load_admitted(wat::parse_str(guest).unwrap(), manifest)
        .await
        .unwrap();
    provider.start(&app).await.unwrap();
    assert_eq!(children().difference(&before).count(), 1);
    provider.stop(&app).await.unwrap();
    assert_eq!(children(), before);
}

/// The larger screen crosses the pipe of the app's own process: every element,
/// rows, a file, a text and pictures that move.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_app_with_the_larger_screen_runs_in_its_own_process() {
    use crate::bundle_start_tests::screen_kit::{kit, kit_source, meets_a_person, Page};
    let name = "worker_load_installed_tests::an_app_with_the_larger_screen_runs_in_its_own_process";
    if !run_isolated_with(name, &[Needs::Worker, Needs::Guest(&kit_source())]) {
        return;
    }
    let (manifest, program) = kit();
    let (_runtime, home, _) = installed(true, parked_guest(), worker_binary()).await;
    let provider = worker_load_home::app_provider(&home.path().canonicalize().unwrap());
    let before = children();
    let manifest = serde_json::from_str(manifest).unwrap();
    let app = provider.load_admitted(program.clone(), manifest);
    let app = app.await.unwrap();
    let person = "person:local:kit";
    provider
        .set_bridge_principal(&app.id, Some(person.into()))
        .await;
    provider.start(&app).await.unwrap();
    assert_eq!(children().difference(&before).count(), 1);
    let host = provider.host_state();
    assert!(host.screen(Some("person:other"), &app.id).is_none());
    let screen = host.screen(Some(person), &app.id);
    let mut page = Page::of(screen.expect("the screen of the kit"));
    meets_a_person(&mut page).await;
    provider.stop(&app).await.unwrap();
    assert!(page.screen.is_closed());
    assert_eq!(children(), before);
}

/// A signed Home starts the worker its release names, and no other. Each part
/// of the release that is missing or not the publisher's refuses it. Only a
/// development Home without any release goes on without one.
#[tokio::test]
async fn a_signed_home_refuses_the_worker_when_its_release_is_not_whole() {
    use elastos_common::localhost::{publisher_release_head_path, publisher_release_manifest_path};
    let (_runtime, home, _) = installed(true, parked_guest(), worker_binary()).await;
    let data = home.path().canonicalize().unwrap();
    admit(&data).unwrap();
    let config = data.join("config.toml");
    // This Home has no settings of its own, so it is not a development Home.
    assert!(!config.exists());
    for dev_mode in [false, true] {
        if dev_mode {
            fs::write(&config, "dev_mode = true\n").unwrap();
        }
        for path in [
            publisher_release_head_path(&data),
            publisher_release_manifest_path(&data),
        ] {
            let saved = fs::read(&path).unwrap();
            let mut foreign: Value = serde_json::from_slice(&saved).unwrap();
            foreign["signature"] = json!("0".repeat(128));
            for damaged in [None, Some(b"{}".to_vec()), Some(foreign.to_string().into())] {
                match &damaged {
                    Some(bytes) => fs::write(&path, bytes).unwrap(),
                    None => fs::remove_file(&path).unwrap(),
                }
                assert!(
                    admit(&data).is_err(),
                    "dev_mode {dev_mode}, {path:?}: {damaged:?}"
                );
            }
            fs::write(&path, saved).unwrap();
            admit(&data).unwrap();
        }
    }
    fs::remove_file(&config).unwrap();
    // A whole release of the same publisher that does not name the worker.
    let components = data.join("components.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&components).unwrap()).unwrap();
    manifest["external"] = json!({});
    let manifest = manifest.to_string();
    fs::write(&components, &manifest).unwrap();
    let publisher = SigningKey::from_bytes(&[0x71; 32]);
    let records =
        crate::capsule_record::records_matching_components(manifest.as_bytes(), &publisher);
    crate::installed_release::tests::sign_recorded_test_install(&data, Some(records));
    assert!(admit(&data).is_err());
}

/// Home admits this app, and no compiler takes it: its one function returns
/// nothing where it promised a number. The launch says so. It is not reported
/// as started, and it stays off the list.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_app_that_cannot_be_compiled_is_not_launched() {
    let text = include_str!("../../../tests/fixtures/components/v2-resident.wat");
    let next = "(func $next (result i32)";
    let broken = text.replacen(next, &format!("(func (result i32)) {next}"), 1);
    assert_ne!(broken, text);
    let bytes = wat::parse_str(&broken).unwrap();
    let (runtime, _home, folder) = installed(true, bytes, worker_binary()).await;
    let runtime = Arc::new(runtime);
    let (id, launch) = Launch::of(&runtime, Box::pin(start(&runtime, &folder))).await;
    id.unwrap();
    let error = launch.opened().await.unwrap_err();
    assert!(error.contains("the app did not start"), "{error}");
    assert!(error.contains("could not be compiled"), "{error}");
    assert!(runtime.list_capsules().await.is_empty());
}

/// A Home with its workers, whose prepared programs a test can reach.
async fn workers() -> (
    tempfile::TempDir,
    Arc<worker_load_home::Workers>,
    ComponentProvider,
) {
    let (_runtime, home, _) = installed(true, parked_guest(), worker_binary()).await;
    let data = home.path().canonicalize().unwrap();
    let workers = Arc::new(worker_load_home::Workers::new(&data));
    let provider = workers.clone().provider();
    (home, workers, provider)
}

fn app_manifest(name: &str) -> CapsuleManifest {
    let mut manifest: CapsuleManifest =
        serde_json::from_str(&tests::component_manifest_json(name)).unwrap();
    elastos_common::name_app_interfaces(&mut manifest);
    manifest
}

/// The same app with other bytes: a component may carry a note of any text.
fn other_guest() -> Vec<u8> {
    let mut bytes = parked_guest();
    bytes.extend([0, 5, 4, b'n', b'o', b't', b'e']);
    bytes
}

async fn open(provider: &ComponentProvider, app: Vec<u8>) -> elastos_common::Result<()> {
    let app = provider.load_admitted(app, app_manifest("opened")).await?;
    provider.start(&app).await?;
    provider.stop(&app).await
}

/// macOS examines a new file for long and the same file once, so each run of
/// Home starts all its workers from one checked copy. It goes with the run.
#[cfg(target_os = "macos")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_run_of_home_has_one_copy_of_the_worker() {
    let (home, workers, provider) = workers().await;
    let copies = || {
        let all = fs::read_dir(home.path().join("provider-copies")).unwrap();
        all.map(|copy| copy.unwrap().path()).collect::<Vec<_>>()
    };
    let both = tokio::join!(
        open(&provider, parked_guest()),
        open(&provider, other_guest())
    );
    both.0.unwrap();
    both.1.unwrap();
    let one = copies();
    assert_eq!(one.len(), 1, "{one:?}");
    // Another part of this Home that starts apps uses the same copy.
    let part = Arc::new(worker_load_home::Workers::new(
        &home.path().canonicalize().unwrap(),
    ));
    open(&part.provider(), parked_guest()).await.unwrap();
    open(&provider, parked_guest()).await.unwrap();
    assert_eq!(copies(), one);
    // A changed copy starts nothing. The app opens from a new one.
    replace_program(&one[0].join("provider"), b"changed", 0o500);
    open(&provider, parked_guest()).await.unwrap();
    let new = copies();
    assert!(new.len() == 1 && new != one, "{new:?}");
    // The installed worker is still what counts.
    let installed = home.path().join("bin/elastos-component-worker");
    replace_program(&installed, b"changed", 0o700);
    assert!(open(&provider, parked_guest()).await.is_err());
    drop((provider, workers));
    // The last worker is reaped a moment after its app is stopped.
    for _ in 0..200 {
        if copies().is_empty() {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("the copy outlived its Home: {:?}", copies());
}

/// A guest with a program many times its own size: the program lists every
/// place of a function table, 5 bytes each, and only the last one is used. That
/// takes no compiling, so a slow computer makes it within the time of a start.
fn wide_guest(tables: usize) -> Vec<u8> {
    let places = 1024 * 1024;
    let table = |n| {
        format!(
            "(table {places} funcref) (elem (table {n}) (i32.const {}) func 0)",
            places - 1
        )
    };
    let wide: String = (0..tables).map(table).collect();
    let wide = format!("(component (core module (func) {wide})");
    let text = include_str!("../../../tests/fixtures/components/v2-resident.wat");
    wat::parse_str(text.replacen("(component", &wide, 1)).unwrap()
}

/// What counts is the size of an app's program, not of its file. One whose
/// program is over the limit never opens, so the refusal says that it is too
/// large, not that another try may help. Only the first press compiles it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_app_too_large_to_open_says_so() {
    let (_home, workers, provider) = workers().await;
    let limit = elastos_common::worker_load::MAX_LOAD_BYTES as usize;
    open(&provider, wide_guest(2)).await.unwrap();
    let fits = workers.kept.lock().unwrap()[0].1.program.len();
    assert!(limit / 3 < fits && fits < limit, "{fits}");

    // Over three times as many tables as in the one that takes over a third
    // of the limit. If it were not over the limit, it would open and fail this.
    let large = wide_guest(7);
    let file = large.len();
    assert!(file < elastos_compute::providers::COMPONENT_MAX_BYTES);
    let refused = |error: elastos_common::ElastosError| {
        let error = error.to_string();
        let says = "app_too_large: this app is too large to open";
        assert!(error.contains(says), "{error}");
    };
    refused(open(&provider, large.clone()).await.unwrap_err());
    let known = workers.kept.lock().unwrap()[1].1.clone();
    refused(open(&provider, large.clone()).await.unwrap_err());
    let manifest = app_manifest("large");
    let prepare = provider.compile_ahead(Path::new("large"), &large, &[], manifest);
    prepare.await.unwrap();
    let kept = workers.kept.lock().unwrap();
    assert_eq!(kept.len(), 2);
    assert!(Arc::ptr_eq(&kept[1].1, &known), "it was compiled again");
}

/// An install opens the app once the way a launch does, with its parts. One
/// that is too large only together with them is refused there, so it never
/// takes the place of a version that opens.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_app_too_large_with_its_parts_is_not_installed() {
    use crate::bundle_start_tests::app_parts::{plant, recorded};
    let (runtime, home, _) = installed(true, parked_guest(), worker_binary()).await;
    let data = home.path().canonicalize().unwrap();
    let key = SigningKey::from_bytes(&[0x72; 32]);
    crate::bundle_start_tests::write_approved_publishers_config(&data, &[&key]);
    // The app alone takes most of the limit, and `wide_guest` says why a slow
    // computer makes it in time. Its parts are data, which needs no compiling.
    let wide = wide_guest(4);
    for (bytes, opens) in [(1, true), (1_900_000, false)] {
        let part = |mark: &str| {
            let data = "x".repeat(bytes);
            wat::parse_str(format!(
                r#"(module (memory (export "memory") 32) (data (i32.const 0) "{data}")
                    (func (export "alloc") (param i32) (result i32) i32.const 16)
                    (func (export "run") (param i32 i32) (result i64) i64.const 0)
                    (@custom "marker" "{mark}"))"#
            ))
            .unwrap()
        };
        let (a, b) = (part("a"), part("b"));
        let app = recorded(wide.clone(), "parts-app", &[("one", &a), ("two", &b)], &key);
        let folder = home.path().join(format!("offer-{bytes}"));
        fs::create_dir_all(folder.join("modules")).unwrap();
        let manifest = crate::bundle_start_tests::v2_manifest("parts-app", Value::Null);
        fs::write(folder.join("capsule.json"), manifest).unwrap();
        fs::write(folder.join("app.component.wasm"), app).unwrap();
        fs::write(folder.join("modules/one.wasm"), a).unwrap();
        fs::write(folder.join("modules/two.wasm"), b).unwrap();
        let cid = crate::stage_cmd::bundle_cid(&folder).unwrap();
        plant(&data, &folder, &cid, &key);
        let tried = runtime.admit_app_install(&data, &cid).await.map(|_| ());
        match opens {
            true => tried.unwrap(),
            false => {
                let why = tried.unwrap_err().to_string();
                assert!(why.contains("app_too_large"), "{why}");
            }
        }
    }
}

/// An app from `capsule init`, as one Home published it, installs on another
/// Home. The worker of that Home opens it once before it is stored.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_published_app_from_capsule_init_installs_on_another_home() {
    use crate::{marketplace_capsule_publish as market, stage_cmd};
    let publisher = tempfile::tempdir().unwrap();
    let publisher = publisher.path().canonicalize().unwrap();
    let work = tempfile::tempdir().unwrap();
    let app = market::tests::built_from_init(work.path(), "letters").unwrap();
    let key = crate::publisher_key::open_publisher_key(&publisher).unwrap();
    let did = key.did().to_string();
    let offer = market::publish_signed_third_party_bundle(&publisher, did, &app).unwrap();
    let cid = offer.bundle_cid();
    let slots = publisher.join("marketplace-published");
    let (folder, signature) = (slots.join(cid), slots.join(format!("{cid}.sig.json")));

    let (runtime, home, _) = installed(true, parked_guest(), worker_binary()).await;
    let data = home.path().canonicalize().unwrap();
    crate::bundle_start_tests::write_approved_publishers_config(&data, &[key.signing_key()]);
    let (bundle, report) = stage_cmd::staged_walk(&folder).unwrap();
    let checked = runtime.admit_app_offer(&data, &signature, &bundle, &report, false);
    checked.await.unwrap();
    let stored = stage_cmd::stage_bundle(&runtime, &data, &folder, &signature);
    stored.await.unwrap();
    let app = crate::app_install::install_or_update_staged_app(&runtime, &data, cid);
    let app = app.await.unwrap();
    assert_eq!(
        (app.app_name.as_str(), app.active_cid.as_str()),
        ("letters", cid)
    );
}

/// A prepared program is used, and only as the program Home noted for the app
/// it was made from. A changed one and another app's are refused before they
/// are loaded, and the next press compiles the app again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_the_program_made_from_an_app_opens_it() {
    let (home, workers, provider) = workers().await;
    let prepare = |folder: &'static str, app: Vec<u8>| {
        let provider = &provider;
        async move {
            let manifest = app_manifest("prepared");
            provider
                .compile_ahead(Path::new(folder), &app, &[], manifest)
                .await
        }
    };
    prepare("a", parked_guest()).await.unwrap();
    prepare("b", other_guest()).await.unwrap();
    let kept: Vec<_> = workers.kept.lock().unwrap().clone();
    let (a, b) = (kept[0].1.clone(), kept[1].1.clone());
    assert_ne!(a.app.app, b.app.app);
    assert_eq!(a.app.engine, b.app.engine);
    open(&provider, parked_guest()).await.unwrap();
    assert_eq!(workers.kept.lock().unwrap().len(), 2, "both still wait");

    let mut swapped = (*a).clone();
    let mut bytes = swapped.program.read().unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    swapped.program = StoredProgram::keep(home.path(), &bytes);
    let mut anothers = (*b).clone();
    anothers.app = a.app.clone();
    let mut engine = (*a).clone();
    engine.app.engine = "0".repeat(16);
    for wrong in [swapped, anothers, engine] {
        *workers.kept.lock().unwrap() = vec![(Some("a".into()), Arc::new(wrong))];
        open(&provider, parked_guest()).await.unwrap_err();
        assert!(workers.kept.lock().unwrap().is_empty());
        open(&provider, parked_guest()).await.unwrap();
    }
}

/// On a slow computer an app can be made in time and not opened in time. The next
/// press opens the program that was made, and does not make it again.
#[tokio::test]
async fn an_app_that_was_made_late_opens_at_the_next_press() {
    let (_home, workers, provider) = workers().await;
    let ended = std::cell::Cell::new(false);
    let opening = async {
        let opened = open(&provider, parked_guest()).await;
        ended.set(true);
        opened
    };
    let time_goes_by = async {
        while workers.kept.lock().unwrap().is_empty() && !ended.get() {
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
        // It is made, and its own process begins only now.
        tokio::time::pause();
        tokio::time::advance(std::time::Duration::from_secs(30)).await;
        tokio::time::resume();
    };
    let (opened, ()) = tokio::join!(opening, time_goes_by);
    opened.unwrap_err();
    let made = {
        let kept = workers.kept.lock().unwrap();
        assert_eq!(kept.len(), 1, "it would be made again, and be late again");
        kept[0].1.clone()
    };
    open(&provider, parked_guest()).await.unwrap();
    assert!(Arc::ptr_eq(&workers.kept.lock().unwrap()[0].1, &made));
}

/// An app opened before it was prepared is compiled once: the preparing takes
/// the program that the press left. While the app runs, nothing else in this
/// process holds its program.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_early_press_leaves_its_program_to_the_preparing() {
    let (_home, workers, provider) = workers().await;
    let app = provider
        .load_admitted(parked_guest(), app_manifest("early"))
        .await
        .unwrap();
    provider.start(&app).await.unwrap();
    let left = {
        let kept = workers.kept.lock().unwrap();
        assert_eq!((kept.len(), &kept[0].0), (1, &None));
        kept[0].1.clone()
    };
    assert_eq!(Arc::strong_count(&left), 2, "the list and this test");
    let (bytes, manifest) = (parked_guest(), app_manifest("early"));
    let prepare = provider.compile_ahead(Path::new("early"), &bytes, &[], manifest);
    prepare.await.unwrap();
    {
        let kept = workers.kept.lock().unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].0.as_deref(), Some(Path::new("early")));
        assert!(Arc::ptr_eq(&kept[0].1, &left), "it was compiled again");
    }
    provider.stop(&app).await.unwrap();
}

/// Neither the number of programs nor their bytes grow beyond the limits, and
/// nothing is compiled that could not be kept.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prepared_programs_stay_within_their_limits() {
    use worker_load_home::{KEPT_APPS, KEPT_BYTES};
    let (home, workers, provider) = workers().await;
    let prepare = |app: Vec<u8>| {
        let provider = &provider;
        async move {
            let manifest = app_manifest("one-more");
            provider
                .compile_ahead(Path::new("one-more"), &app, &[], manifest)
                .await
        }
    };
    prepare(parked_guest()).await.unwrap();
    let one = workers.kept.lock().unwrap().pop().unwrap().1;
    let place = |n: usize| Some(PathBuf::from(format!("app-{n}")));
    *workers.kept.lock().unwrap() = (0..KEPT_APPS).map(|n| (place(n), one.clone())).collect();
    prepare(other_guest()).await.unwrap();
    assert_eq!(workers.kept.lock().unwrap().len(), KEPT_APPS);

    for (left, kept) in [(0, 1), (1, 1), (one.program.len() * 2, 2)] {
        let mut large = (*one).clone();
        large.program = StoredProgram::keep(home.path(), &vec![0; KEPT_BYTES - left]);
        *workers.kept.lock().unwrap() = vec![(place(0), Arc::new(large))];
        prepare(other_guest()).await.unwrap();
        assert_eq!(
            workers.kept.lock().unwrap().len(),
            kept,
            "{left} bytes left"
        );
    }
}

/// A press begins the worker of its app while the app is still being checked.
/// The app then runs in that one: an opening starts one process, not two. One
/// that no app took ends with the launch that began it, and none is given to an
/// app when the release names another program by then.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_press_begins_the_one_worker_of_its_app() {
    let name = "worker_load_installed_tests::a_press_begins_the_one_worker_of_its_app";
    if !run_isolated_with(name, &[Needs::Worker]) {
        return;
    }
    use elastos_runtime::provider::bridge::take_worker_transfers;
    let (_home, workers, provider) = workers().await;
    let (app, manifest) = (parked_guest(), app_manifest("opened"));
    let prepare = provider.compile_ahead(Path::new("a"), &app, &[], manifest);
    prepare.await.unwrap();
    let before = children();
    take_worker_transfers();

    let press = provider.expect_app().unwrap();
    let begun = async {
        let mut tries = 0;
        while children().difference(&before).count() == 0 {
            tries += 1;
            assert!(tries < 2000, "no worker was begun");
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        new_children(&before, 1)
    };
    let begun = begun.await;
    let manifest = app_manifest("opened");
    let app = provider.load_admitted(parked_guest(), manifest).await;
    let app = app.unwrap();
    // The app has passed its checks and owns the worker from here on.
    assert!(!workers.has_begun_worker());
    drop(press);
    assert!(provider.expect_app().is_none(), "a second one was begun");
    provider.start(&app).await.unwrap();
    assert_eq!(
        new_children(&before, 1),
        begun,
        "the app has another worker"
    );
    assert_eq!(take_worker_transfers(), begun);
    provider.stop(&app).await.unwrap();
    assert_eq!(children(), before);

    let left = provider.expect_app().unwrap();
    assert!(workers.has_begun_worker());
    drop(left);
    assert!(!workers.has_begun_worker());
    let other = async {
        loop {
            match provider.expect_app() {
                Some(press) => return press,
                None => tokio::time::sleep(std::time::Duration::from_millis(10)).await,
            }
        }
    };
    let within = std::time::Duration::from_secs(20);
    // The place is free again once the one that was left has ended.
    let other = tokio::time::timeout(within, other).await.unwrap();
    assert!(workers.begun_of("sha256:another").await.is_none());
    drop(other);
    let ended = async {
        while children() != before {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(within, ended).await.unwrap();
    assert!(take_worker_transfers().is_empty(), "one got an app");
}

/// The worker that compiles an app dies in the middle. The app says so, and
/// the next press opens it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_app_whose_compiler_died_opens_at_the_next_press() {
    let name = "worker_load_installed_tests::an_app_whose_compiler_died_opens_at_the_next_press";
    if !run_isolated_with(name, &[Needs::Worker]) {
        return;
    }
    use elastos_runtime::provider::bridge::take_worker_transfers;
    let (_home, workers, provider) = workers().await;
    let provider = Arc::new(provider);
    let before = children();
    assert!(take_worker_transfers().is_empty());
    let held = worker_load_home::hold::next_compiler();
    let opening = tokio::spawn({
        let provider = provider.clone();
        async move { open(&provider, wide_guest(1)).await }
    });
    let within = std::time::Duration::from_secs(20);
    let mut held = tokio::time::timeout(within, held).await.unwrap().unwrap();
    // It has its order. It cannot end before Home reads the program, which is
    // larger than any pipe (checked below).
    let compiler = new_children(&before, 1);
    assert_eq!(take_worker_transfers(), compiler);
    assert_eq!(*held.exit.borrow(), None);
    assert_eq!(unsafe { libc::kill(compiler[0] as i32, libc::SIGKILL) }, 0);
    // Home still does nothing, so it was this signal that ended the compiler.
    let ended = held.exit.wait_for(Option::is_some);
    let ended = *tokio::time::timeout(within, ended).await.unwrap().unwrap();
    assert_eq!(ended, Some(libc::SIGKILL));
    drop(held);
    let error = opening.await.unwrap().unwrap_err().to_string();
    // The refusal says that the compiler died, so it was the first process.
    assert!(error.contains("app_not_prepared"), "{error}");
    assert!(error.contains("compiles this app stopped"), "{error}");
    assert!(workers.kept.lock().unwrap().is_empty());
    open(&provider, wide_guest(1)).await.unwrap();
    let size = workers.kept.lock().unwrap()[0].1.program.len();
    assert!(size > 4 * 1024 * 1024, "{size}");
    assert_eq!(children(), before);
}

/// Prepared programs go when their app is removed or withdrawn, or when it is
/// not in the next list any more.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prepared_program_goes_with_its_app() {
    let (_, home, folder) = installed(true, parked_guest(), worker_binary()).await;
    let data = home.path().canonicalize().unwrap();
    let workers = Arc::new(worker_load_home::Workers::new(&data));
    let runtime = Arc::new(runtime_of(&data, workers.clone().provider()).await);
    let count = |wanted: usize| {
        let workers = workers.clone();
        async move {
            let reached = async {
                while workers.kept.lock().unwrap().len() != wanted {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
            };
            let within = std::time::Duration::from_secs(30);
            tokio::time::timeout(within, reached).await.unwrap();
        }
    };
    runtime.prepare_apps(vec![folder.clone()]);
    count(1).await;
    runtime.prepare_apps(Vec::new());
    assert!(workers.kept.lock().unwrap().is_empty(), "at once");
    runtime.prepare_apps(vec![folder.clone()]);
    count(1).await;
    fs::remove_file(folder.join("capsule.json")).unwrap();
    count(0).await;
}

/// A lock ends the preparing and drops the programs it made. Until Home is
/// unlocked nothing is prepared again.
#[cfg(feature = "passphrase-unlock")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_home_lock_drops_the_prepared_apps() {
    let (_, home, folder) = installed(true, parked_guest(), worker_binary()).await;
    let data = home.path().canonicalize().unwrap();
    let workers = Arc::new(worker_load_home::Workers::new(&data));
    let runtime = Arc::new(runtime_of(&data, workers.clone().provider()).await);
    runtime.serve_a_home_with_a_passphrase(&data);
    runtime.prepare_apps(vec![folder.clone()]);
    let made = async {
        while workers.kept.lock().unwrap().is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    let within = std::time::Duration::from_secs(30);
    tokio::time::timeout(within, made).await.unwrap();
    assert!(runtime.lock_home_for_test().await);
    assert!(workers.kept.lock().unwrap().is_empty());
    let component = runtime.component_guests().unwrap();
    let again = runtime.prepare_app(&component, &folder).await;
    assert!(again.unwrap_err().to_string().contains("home_locked"));
    assert!(workers.kept.lock().unwrap().is_empty());
}

/// A withdrawn app loses its program, and it is not prepared again. A folder
/// that this Home never admitted is not compiled either.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_withdrawn_or_foreign_app_is_not_prepared() {
    let (_, home, folder) = installed(true, parked_guest(), worker_binary()).await;
    let data = home.path().canonicalize().unwrap();
    let foreign = signed_app(&data, "foreign", true, &other_guest(), None);
    let workers = Arc::new(worker_load_home::Workers::new(&data));
    let runtime = Arc::new(runtime_of(&data, workers.clone().provider()).await);
    let within = std::time::Duration::from_secs(30);
    let count = |wanted: usize| {
        let workers = workers.clone();
        async move {
            while workers.kept.lock().unwrap().len() != wanted {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        }
    };
    runtime.prepare_apps(vec![foreign, folder.clone()]);
    tokio::time::timeout(within, count(1)).await.unwrap();
    assert_eq!(workers.kept.lock().unwrap()[0].0.as_ref(), Some(&folder));
    let publisher = SigningKey::from_bytes(&[0x71; 32]);
    let cid = crate::setup::recorded_install_cid(&data, &folder).unwrap();
    let notice = crate::bundle_start_tests::withdrawal(&publisher, &cid);
    crate::bundle_revocation::record_revocations(&data, &[notice]).unwrap();
    tokio::time::timeout(within, count(0)).await.unwrap();
    let component = runtime.component_guests().unwrap();
    assert!(matches!(
        runtime.prepare_app(&component, &folder).await,
        Ok(None)
    ));
    assert!(start(&runtime, &folder).await.is_err());
}

/// A compiler of prepared apps that works until it is told to be ready.
#[derive(Default)]
struct Slow {
    begun: std::sync::atomic::AtomicUsize,
    given_up: std::sync::atomic::AtomicUsize,
    go: tokio::sync::Notify,
}

impl elastos_compute::providers::AppPreparer for Slow {
    fn prepare(
        self: Arc<Self>,
        _: PathBuf,
        _: [u8; 32],
        _: Vec<u8>,
        _: CapsuleManifest,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send>> {
        use std::sync::atomic::Ordering::SeqCst;
        struct Work(Arc<Slow>, bool);
        impl Drop for Work {
            fn drop(&mut self) {
                self.0.given_up.fetch_add(usize::from(!self.1), SeqCst);
            }
        }
        Box::pin(async move {
            self.begun.fetch_add(1, SeqCst);
            let mut work = Work(self.clone(), false);
            self.go.notified().await;
            work.1 = true;
            Ok(())
        })
    }
    fn keep(&self, _: &dyn Fn(Option<&Path>) -> bool) {}
}

impl Slow {
    async fn has_begun(&self, count: usize) {
        Self::reaches(&self.begun, count).await;
    }

    async fn reaches(counter: &std::sync::atomic::AtomicUsize, count: usize) {
        let reached = async {
            while counter.load(std::sync::atomic::Ordering::SeqCst) < count {
                tokio::task::yield_now().await;
            }
        };
        let within = std::time::Duration::from_secs(20);
        let reached = tokio::time::timeout(within, reached).await;
        reached.expect("the compiler does not get there");
    }
}

/// Preparing gives the compiler up to a person's press, and goes on after it.
#[tokio::test]
async fn a_press_goes_before_preparing() {
    use std::sync::atomic::Ordering::SeqCst;
    let slow = Arc::new(Slow::default());
    let told = Arc::new(tokio::sync::Semaphore::new(0));
    let provider = Arc::new(workers_that_wait(told.clone(), true).preparing(slow.clone()));
    let preparing = tokio::spawn({
        let provider = provider.clone();
        async move {
            let manifest = app_manifest("prepared");
            provider
                .compile_ahead(Path::new("a"), b"", &[], manifest)
                .await
        }
    });
    slow.has_begun(1).await;
    let opening = tokio::spawn({
        let provider = provider.clone();
        async move { open(&provider, parked_guest()).await }
    });
    Slow::reaches(&slow.given_up, 1).await;
    assert_eq!(slow.begun.load(SeqCst), 1, "it waits for the press");
    told.add_permits(1);
    opening.await.unwrap().unwrap();
    slow.has_begun(2).await;
    slow.go.notify_one();
    preparing.await.unwrap().unwrap();
    assert_eq!(slow.given_up.load(SeqCst), 1);
}

/// A press for the very app that is being prepared waits for that program. It
/// is compiled once, and the press loses nothing of what was done already.
#[tokio::test]
async fn a_press_joins_the_preparing_of_its_own_app() {
    use std::sync::atomic::Ordering::SeqCst;
    let slow = Arc::new(Slow::default());
    let told = Arc::new(tokio::sync::Semaphore::new(1));
    let provider = Arc::new(workers_that_wait(told.clone(), true).preparing(slow.clone()));
    let preparing = tokio::spawn({
        let provider = provider.clone();
        async move {
            let (app, manifest) = (parked_guest(), app_manifest("prepared"));
            let made = provider.compile_ahead(Path::new("a"), &app, &[], manifest);
            made.await
        }
    });
    slow.has_begun(1).await;
    let opening = tokio::spawn({
        let provider = provider.clone();
        async move { open(&provider, parked_guest()).await }
    });
    // One thread runs both, so by now the press waits for the compiler.
    for _ in 0..100 {
        tokio::task::yield_now().await;
    }
    assert_eq!(slow.given_up.load(SeqCst), 0, "the work was given up");
    assert_eq!(told.available_permits(), 1, "a worker started meanwhile");
    slow.go.notify_one();
    preparing.await.unwrap().unwrap();
    opening.await.unwrap().unwrap();
    assert_eq!(
        (slow.begun.load(SeqCst), slow.given_up.load(SeqCst)),
        (1, 0)
    );
}

/// Workers whose compiler takes no app. Each says so once `told` lets it.
pub(crate) fn workers_that_cannot_compile(told: Arc<tokio::sync::Semaphore>) -> ComponentProvider {
    workers_that_wait(told, false)
}

/// Workers that finish compiling once `told` lets them, with this result.
pub(crate) fn workers_that_wait(
    told: Arc<tokio::sync::Semaphore>,
    compiles: bool,
) -> ComponentProvider {
    waiting_workers(told, compiles, Arc::default(), Outcome::Stopped)
}

fn waiting_workers(
    told: Arc<tokio::sync::Semaphore>,
    compiles: bool,
    compiling: Arc<tokio::sync::Notify>,
    on_stop: Outcome,
) -> ComponentProvider {
    use elastos_compute::providers::WorkerStart;
    ComponentProvider::in_workers(Arc::new(move |_, _| {
        let told = told.clone();
        let compiling = compiling.clone();
        Box::pin(async move {
            let start: WorkerStart = Box::new(move |job| {
                Box::pin(async move {
                    let (ready, mut stop) = (job.ready, job.stop);
                    compiling.notify_one();
                    tokio::select! {
                        permit = told.acquire() => permit.unwrap().forget(),
                        _ = &mut stop => return Ok(on_stop),
                    }
                    if !compiles {
                        return Ok(Outcome::Trapped);
                    }
                    let _ = ready.send(());
                    let _ = stop.await;
                    Ok(Outcome::Stopped)
                })
            });
            Ok(start)
        })
    }))
}

/// However long the worker takes, the answer is its own: the same sentence for
/// a late failure and for a stop that came first, and neither stays listed.
#[tokio::test]
async fn a_slow_start_is_answered_by_what_became_of_it() {
    let home = tempfile::tempdir().unwrap();
    let data = home.path().canonicalize().unwrap();
    let folder = signed_app(&data, "slow", true, &parked_guest(), None);
    install_worker(&data, b"not started here");
    release_names(&data, &["slow"]);
    let told = Arc::new(tokio::sync::Semaphore::new(0));
    let runtime = Arc::new(runtime_of(&data, workers_that_cannot_compile(told.clone())).await);
    for stopped in [false, true] {
        let (id, launch) = Launch::of(&runtime, Box::pin(start(&runtime, &folder))).await;
        let id = id.unwrap();
        let mut answer = Box::pin(launch.opened());
        let soon = std::time::Duration::from_millis(200);
        assert!(tokio::time::timeout(soon, &mut answer).await.is_err());
        assert_eq!(runtime.get_capsule(&id).await.unwrap().status, "starting");
        if stopped {
            runtime.stop_capsule_by_id(&id).await.unwrap();
        } else {
            told.add_permits(1);
        }
        let why = answer.await.unwrap_err();
        assert!(why.starts_with("the app did not start: "), "{why}");
        assert_eq!(why.contains("could not be compiled"), !stopped, "{why}");
        assert!(runtime.list_capsules().await.is_empty());
    }
}

/// The compiler answers only when the provider asks it to stop.
async fn compiling_home(
    data: &Path,
    on_stop: Outcome,
) -> (Arc<Runtime>, PathBuf, Arc<tokio::sync::Notify>) {
    let folder = signed_app(data, "slow", true, &parked_guest(), None);
    install_worker(data, b"not started here");
    release_names(data, &["slow"]);
    let compiling = Arc::new(tokio::sync::Notify::new());
    let told = Arc::new(tokio::sync::Semaphore::new(0));
    let worker = waiting_workers(told, true, compiling.clone(), on_stop);
    (Arc::new(runtime_of(data, worker).await), folder, compiling)
}

async fn within_stop_timeout(check: impl std::future::Future<Output = ()>) {
    tokio::time::timeout(std::time::Duration::from_secs(20), Box::pin(check))
        .await
        .unwrap();
}

enum CompilationEnd<'a> {
    Stopped,
    Trapped,
    WipeFailed(&'a Path),
}

/// The launch takes the worker's error before DELETE reads the end.
async fn check_compiling_stop(end: CompilationEnd<'_>) {
    use axum::http::StatusCode;
    let home = tempfile::tempdir().unwrap();
    let data = home.path().canonicalize().unwrap();
    let on_stop = match end {
        CompilationEnd::Trapped => Outcome::Trapped,
        _ => Outcome::Stopped,
    };
    let (runtime, folder, compiling) = compiling_home(&data, on_stop).await;
    let person = match end {
        CompilationEnd::WipeFailed(_) => crate::enclave::bridge::tests::signed_in("visitor"),
        _ => crate::resource_bridge::BridgePrincipal::for_test("person"),
    };
    let start = runtime.start_local_with_signer(&folder, vec![], Some(person), Some("slow"), None);
    let (started, launch) = Launch::of(&runtime, Box::pin(start)).await;
    let id = started.unwrap().0.id.0;
    compiling.notified().await;
    if let CompilationEnd::WipeFailed(guest) = end {
        let slot = fs::read_dir(guest.join("enclaves"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        fs::rename(slot, guest.join("moved")).unwrap();
    }
    assert_eq!(runtime.get_capsule(&id).await.unwrap().status, "starting");
    assert_eq!(runtime.list_capsules().await[0].id, id);

    let stop = || {
        crate::api::routes::stop_capsule(
            axum::Extension(runtime.clone()),
            axum::extract::Path(id.clone()),
            axum::body::Bytes::new(),
        )
    };
    let gate = runtime.arm_committed_stop_gate(&id);
    let first = tokio::spawn(stop());
    gate.entered().await;
    let opened = launch.opened().await;
    let cause = match end {
        CompilationEnd::Trapped => {
            "Compute error: its program could not be compiled, or failed while it started"
        }
        _ => "stopped: user",
    };
    assert_eq!(
        opened.unwrap_err(),
        format!("the app did not start: {cause}")
    );
    assert!(runtime.list_capsules().await.is_empty());
    gate.release();
    let first = first.await.unwrap();
    let (code, status, cause) = match end {
        CompilationEnd::Stopped => (StatusCode::OK, "stopped", "stopped: user"),
        CompilationEnd::Trapped => (StatusCode::OK, "failed", cause),
        CompilationEnd::WipeFailed(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            "failed",
            "stopped: user; guest storage wipe failed",
        ),
    };
    for response in [first, stop().await] {
        assert_eq!(response.status(), code);
        let bytes = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["id"], id);
        assert_eq!(body["status"], status);
        assert_eq!(body["cause"], cause);
    }
}

#[tokio::test]
async fn a_stop_during_compilation_keeps_its_answer_after_launch_fails() {
    within_stop_timeout(check_compiling_stop(CompilationEnd::Stopped)).await;
}

#[tokio::test]
async fn a_stop_during_compilation_reports_the_trap() {
    within_stop_timeout(check_compiling_stop(CompilationEnd::Trapped)).await;
}

#[test]
fn a_stop_during_compilation_reports_the_failed_guest_wipe() -> anyhow::Result<()> {
    use crate::enclave::bridge::tests::{signed_in, Visitor};

    let home = tempfile::tempdir()?;
    let guest = home.path();
    let visitor = Visitor::new(guest)?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let person = signed_in("visitor");
    let check = check_compiling_stop(CompilationEnd::WipeFailed(guest));
    rt.block_on(within_stop_timeout(visitor.open(guest, &person, check)));
    Ok(())
}

#[tokio::test]
async fn a_stop_during_compilation_stays_listed_until_revocation_is_saved() {
    within_stop_timeout(check_revocation_retry()).await;
}

async fn check_revocation_retry() {
    use elastos_runtime::capability::{Action, GrantDuration, ResourceId};
    use elastos_runtime::session::SessionId;

    let home = tempfile::tempdir().unwrap();
    let data = home.path().canonicalize().unwrap();
    let (runtime, folder, compiling) = compiling_home(&data, Outcome::Stopped).await;
    let ctx =
        crate::resource_bridge::tests::plan_wait_bridge_for_test(&data, "person", "slow", "slow");
    let pending = ctx.pending_store;
    let manager = ctx.capability_manager;
    runtime
        .set_provider_registry(
            ctx.provider_registry.clone(),
            manager.clone(),
            pending.clone(),
            data.clone(),
        )
        .await;
    let (id, launch) = press(&runtime, &folder).await;
    compiling.notified().await;
    let resource = ResourceId::new("localhost://Local/note");
    let ask = pending
        .create_request(SessionId::from_string(&id), resource.clone(), Action::Read)
        .await;
    let token = manager.grant(&id, resource, ask.action, Default::default(), None);
    pending
        .grant_request(ask.id.as_str(), token.clone(), GrantDuration::Session)
        .await
        .unwrap();
    let blocked = data.join("capability_store/pending_revocations");
    fs::create_dir_all(&blocked).unwrap();

    let ended = runtime.stop_capsule_by_id(&id).await.unwrap().unwrap();
    assert!(!ended.authority_settled);
    assert_eq!(
        launch.opened().await.unwrap_err(),
        "the app did not start: stopped: user"
    );
    let row = runtime.get_capsule(&id).await.unwrap();
    assert_eq!(row.status, "failed");
    assert!(row.ended_at.is_some() && !row.authority_settled);
    assert!(row.cause.unwrap().contains("revocation not saved"));
    assert!(!manager.can_still_validate(&token).await);
    let listed = runtime.list_capsules().await;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, id);
    assert!(!listed[0].authority_settled);

    let publisher = SigningKey::from_bytes(&[0x71; 32]);
    let cid = crate::setup::recorded_install_cid(&data, &folder).unwrap();
    let notice = crate::bundle_start_tests::withdrawal(&publisher, &cid);
    crate::bundle_revocation::record_revocations(&data, &[notice]).unwrap();
    let error = runtime.stop_revoked_bundles(&data).await.unwrap_err();
    assert_eq!(
        error.to_string(),
        "revocation not saved: pending revocations not saved: not a regular file"
    );
    assert_eq!(runtime.list_capsules().await[0].id, id);
    fs::remove_dir(&blocked).unwrap();
    assert_eq!(
        runtime.stop_revoked_bundles(&data).await.unwrap(),
        std::slice::from_ref(&id)
    );
    assert_eq!(
        fs::read_to_string(blocked).unwrap(),
        format!("{}\n", token.id())
    );
    assert!(runtime.get_capsule(&id).await.unwrap().authority_settled);
    assert!(runtime.list_capsules().await.is_empty());
}

/// A Home whose workers wait for `told`, and one one-window app a person opens.
async fn slow_home(
    data: &Path,
    compiles: bool,
) -> (Arc<Runtime>, Arc<tokio::sync::Semaphore>, PathBuf) {
    let single = Some(elastos_common::CapsuleWindowPolicy::Single);
    let folder = signed_app(data, "slow", true, &parked_guest(), single);
    install_worker(data, b"not started here");
    release_names(data, &["slow"]);
    let told = Arc::new(tokio::sync::Semaphore::new(0));
    let runtime = runtime_of(data, workers_that_wait(told.clone(), compiles)).await;
    (Arc::new(runtime), told, folder)
}

/// One press of one person, held by its own launch.
async fn press(runtime: &Arc<Runtime>, folder: &Path) -> (String, Launch) {
    let person = Some(crate::resource_bridge::BridgePrincipal::for_test("person"));
    let start = runtime.start_local_with_signer(folder, vec![], person, Some("slow"), None);
    let (started, launch) = Launch::of(runtime, Box::pin(start)).await;
    (started.unwrap().0.id.0, launch)
}

async fn ended(runtime: &Runtime, id: &str) {
    let ended = async {
        let row = || runtime.get_capsule(id);
        while row().await.is_some_and(|row| row.ended_at.is_none()) {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    };
    let within = std::time::Duration::from_secs(5);
    tokio::time::timeout(within, ended).await.unwrap();
}

/// Two launches wait for one app. While one still waits, or one has taken the
/// answer, the other may go away and nothing happens to the app.
#[tokio::test]
async fn an_app_stays_while_one_launch_answers_for_it() {
    let home = tempfile::tempdir().unwrap();
    let data = home.path().canonicalize().unwrap();
    let (runtime, told, folder) = slow_home(&data, true).await;
    for ready in [false, true] {
        let (id, one) = press(&runtime, &folder).await;
        let (joined, two) = press(&runtime, &folder).await;
        assert_eq!(joined, id, "this app is joined");
        if ready {
            told.add_permits(1);
            row(&runtime, &id, "running").await;
        }
        drop(one);
        assert!(!runtime.opening_is_ending(&id), "one launch still waits");
        if ready {
            assert_eq!(two.opened().await, Ok("running"));
            assert!(!runtime.opening_is_ending(&id), "a launch shows this app");
            runtime.stop_capsule_by_id(&id).await.unwrap();
        } else {
            drop(two);
            assert!(runtime.opening_is_ending(&id));
        }
        ended(&runtime, &id).await;
    }
}

/// The page got a frame of the app before its launch took the answer. A person
/// sees that app, so it stays when the launch goes away. A page that asked and
/// got no frame saw nothing, and an app that is ending is not shown any more.
#[tokio::test]
async fn an_app_whose_frame_was_shown_is_not_ended_as_unseen() {
    use elastos_compute::providers::bus2_ui::Block;
    let home = tempfile::tempdir().unwrap();
    let data = home.path().canonicalize().unwrap();
    let (runtime, _told, folder) = slow_home(&data, true).await;
    let nodes = |id: String| {
        let runtime = runtime.clone();
        async move {
            let person = runtime.get_capsule(&id).await.unwrap().principal.unwrap();
            let answer =
                crate::api::routes::resident_frame_body(&runtime, Some(&id), &person).await;
            let body = axum::body::to_bytes(answer.into_body(), 1 << 20).await;
            let body: Value = serde_json::from_slice(&body.unwrap()).unwrap();
            body["nodes"].as_array().unwrap().len()
        }
    };
    let present = |id: String| {
        let runtime = runtime.clone();
        async move {
            let person = runtime.get_capsule(&id).await.unwrap().principal;
            let text = Block::Code { text: "x".into() };
            let guests = runtime.component_guests().unwrap();
            guests.testing_store_v2_frame(&id, person.as_deref(), vec![text]);
        }
    };
    for (asked, presented) in [(false, false), (true, false), (true, true)] {
        let (id, launch) = press(&runtime, &folder).await;
        if presented {
            present(id.clone()).await;
        }
        if asked {
            assert_eq!(nodes(id.clone()).await, usize::from(presented));
        }
        drop(launch);
        assert_eq!(runtime.opening_is_ending(&id), !presented);
        if presented {
            runtime.stop_capsule_by_id(&id).await.unwrap();
        }
        ended(&runtime, &id).await;
    }
    let (id, launch) = press(&runtime, &folder).await;
    drop(launch);
    present(id.clone()).await;
    assert_eq!(nodes(id.clone()).await, 0, "an ending app is not shown");
    ended(&runtime, &id).await;
}

/// Both launches leave at the same moment: one of them ends the app.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn launches_that_leave_together_end_the_app() {
    let home = tempfile::tempdir().unwrap();
    let data = home.path().canonicalize().unwrap();
    let (runtime, _told, folder) = slow_home(&data, true).await;
    for _ in 0..20 {
        let (id, one) = press(&runtime, &folder).await;
        let (joined, two) = press(&runtime, &folder).await;
        assert_eq!(joined, id);
        let gate = Arc::new(std::sync::Barrier::new(2));
        let leave = |launch: Launch| {
            let gate = gate.clone();
            tokio::task::spawn_blocking(move || {
                gate.wait();
                drop(launch);
            })
        };
        let (one, two) = tokio::join!(leave(one), leave(two));
        one.and(two).unwrap();
        assert!(runtime.opening_is_ending(&id));
        ended(&runtime, &id).await;
    }
}

/// The only launch leaves an app that is ready, and the person presses again
/// at once. The new launch gets an app of its own, and the end of the first
/// one does not touch it.
#[tokio::test]
async fn a_press_after_the_last_launch_left_starts_afresh() {
    let home = tempfile::tempdir().unwrap();
    let data = home.path().canonicalize().unwrap();
    let (runtime, told, folder) = slow_home(&data, true).await;
    told.add_permits(2);
    let (first, left) = press(&runtime, &folder).await;
    row(&runtime, &first, "running").await;
    drop(left);
    let (second, launch) = press(&runtime, &folder).await;
    assert_ne!(first, second);
    assert_eq!(launch.opened().await, Ok("running"));
    ended(&runtime, &first).await;
    assert_eq!(
        runtime.get_capsule(&second).await.unwrap().status,
        "running"
    );
}

/// A request goes away at each await of its start in turn. Whatever was
/// started by then ends, and the next press opens the app.
#[tokio::test]
async fn a_request_that_leaves_at_any_await_leaves_no_app() {
    use std::future::{poll_fn, Future};
    use std::task::Poll;
    let home = tempfile::tempdir().unwrap();
    let data = home.path().canonicalize().unwrap();
    let (runtime, told, folder) = slow_home(&data, true).await;
    let (mut polls, mut listed, mut whole_runs) = (1, 0, 0);
    loop {
        let mut request = Box::pin(press(&runtime, &folder));
        let mut left = polls;
        let whole = poll_fn(|cx| match request.as_mut().poll(cx) {
            Poll::Ready(_) => Poll::Ready(true),
            Poll::Pending => {
                left -= 1;
                if left == 0 {
                    Poll::Ready(false)
                } else {
                    Poll::Pending
                }
            }
        })
        .await;
        drop(request);
        for app in runtime.list_capsules().await {
            listed += usize::from(app.ended_at.is_none());
            ended(&runtime, &app.id).await;
        }
        whole_runs += usize::from(whole);
        // On a busy machine all that a request waits for can be ready at its
        // first look. Then nobody could leave it, and it is asked once more.
        if whole && (polls > 1 || whole_runs == 1000) {
            break;
        }
        polls += usize::from(!whole);
    }
    assert!(polls > 1 && listed > 0, "{polls} awaits, {listed} apps");
    told.add_permits(1);
    let (_, launch) = press(&runtime, &folder).await;
    assert_eq!(launch.opened().await, Ok("running"));
}

/// A request goes away when its app is loaded and not counted yet. Nothing of
/// that app is held on: no waiting task, no bytes and no grant book.
#[tokio::test]
async fn a_request_that_leaves_a_loaded_app_leaves_nothing_of_it() {
    let home = tempfile::tempdir().unwrap();
    let data = home.path().canonicalize().unwrap();
    let (runtime, _told, folder) = slow_home(&data, true).await;
    let component = runtime.component_guests().unwrap();
    let pause = runtime.arm_live_run_await("loaded");
    let request = tokio::spawn({
        let (runtime, folder) = (runtime.clone(), folder.clone());
        async move { press(&runtime, &folder).await.0 }
    });
    let within = std::time::Duration::from_secs(15);
    let reached = tokio::time::timeout(within, pause.entered.notified());
    reached.await.unwrap();
    assert_eq!(component.testing_held().await, (1, 1));
    assert!(runtime.list_capsules().await.is_empty());
    request.abort();
    assert!(request.await.is_err_and(|error| error.is_cancelled()));
    let gone = async {
        while component.testing_held().await != (0, 0) {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(within, gone).await.unwrap();
}

/// Two launches wait for an app that fails. After the first reports the error,
/// the next press starts a fresh app. The second still gets the same failure.
#[tokio::test]
async fn a_joined_launch_keeps_the_failure_of_its_app() {
    let home = tempfile::tempdir().unwrap();
    let data = home.path().canonicalize().unwrap();
    let (runtime, told, folder) = slow_home(&data, false).await;
    let (id, one) = press(&runtime, &folder).await;
    let (joined, two) = press(&runtime, &folder).await;
    assert_eq!(joined, id);
    told.add_permits(1);
    let first = one.opened().await.unwrap_err();
    assert!(runtime.list_capsules().await.is_empty());
    let failed = runtime.get_capsule(&id).await.expect("retained for DELETE");
    assert_eq!(failed.status, "failed");
    assert_eq!(
        first,
        format!("the app did not start: {}", failed.cause.unwrap())
    );
    assert!(failed.ended_at.is_some() && failed.authority_settled);
    let (fresh, _third) = press(&runtime, &folder).await;
    assert_ne!(fresh, id, "a failed app is not joined");
    assert_eq!(two.opened().await.unwrap_err(), first);
    let expires = failed.ended_at.unwrap() + crate::runtime::ENDED_CAPSULE_RETENTION;
    let listed = runtime.list_capsules_at(expires).await;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, fresh);
    assert!(runtime.get_capsule(&id).await.is_none());
}

/// One person opens two one-window apps. The first is still starting, and the
/// second is accepted all the same: no lock is held while a worker works.
#[tokio::test]
async fn two_one_window_apps_opened_together_do_not_wait_for_each_other() {
    let home = tempfile::tempdir().unwrap();
    let data = home.path().canonicalize().unwrap();
    let single = Some(elastos_common::CapsuleWindowPolicy::Single);
    let folders =
        ["left", "right"].map(|name| signed_app(&data, name, true, &parked_guest(), single));
    install_worker(&data, b"not started here");
    release_names(&data, &["left", "right"]);
    let told = Arc::new(tokio::sync::Semaphore::new(0));
    let runtime = Arc::new(runtime_of(&data, workers_that_cannot_compile(told.clone())).await);
    let person = || Some(crate::resource_bridge::BridgePrincipal::for_test("person"));
    let open = |i: usize, name| {
        let start =
            runtime.start_local_with_signer(&folders[i], vec![], person(), Some(name), None);
        Launch::of(&runtime, Box::pin(start))
    };
    let soon = std::time::Duration::from_secs(5);
    let both = async { tokio::join!(open(0, "left"), open(1, "right")) };
    let ((left, one), (right, two)) = tokio::time::timeout(soon, both).await.unwrap();
    assert_ne!(left.unwrap().0.id, right.unwrap().0.id);
    let rows = runtime.list_capsules().await;
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|row| row.status == "starting"), "{rows:?}");
    told.add_permits(2);
    for launch in [one, two] {
        assert!(launch.opened().await.is_err());
    }
}

/// Counts the apps that Home hands over to be compiled ahead of a press.
#[derive(Default)]
struct Handed(Mutex<Vec<Vec<u8>>>);

impl elastos_compute::providers::AppPreparer for Handed {
    fn prepare(
        self: Arc<Self>,
        _: PathBuf,
        _: [u8; 32],
        source: Vec<u8>,
        _: CapsuleManifest,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send>> {
        self.0.lock().unwrap().push(source);
        Box::pin(async { Ok(()) })
    }
    fn keep(&self, _: &dyn Fn(Option<&Path>) -> bool) {}
}

/// Preparing asks the check of a start first. What it refuses reaches no
/// compiler, also when the list of installed folders was changed with it.
#[tokio::test]
async fn only_an_admitted_app_is_compiled_ahead() {
    let told = Arc::new(tokio::sync::Semaphore::new(0));
    let prepare = async |data: &Path, folder: &Path, key: Option<&SigningKey>| {
        let handed = Arc::new(Handed::default());
        let provider = workers_that_wait(told.clone(), true).preparing(handed.clone());
        let runtime = runtime_of(data, provider).await;
        if let Some(key) = key {
            let keys = [hex::encode(key.verifying_key().to_bytes())];
            let trusted = runtime.configure_capsule_admission(data, &keys, false);
            trusted.await.unwrap();
        }
        let component = runtime.component_guests().unwrap();
        let answer = runtime.prepare_app(&component, folder).await;
        let handed = handed.0.lock().unwrap().len();
        (answer.map(|made| made.is_some()), handed)
    };
    let refused = |(answer, handed): (elastos_common::Result<bool>, usize), why: &str| {
        let answer = answer.unwrap_err().to_string();
        assert!(answer.contains(why), "{answer}");
        assert_eq!(handed, 0, "{why}: it was handed to the compiler");
    };

    // A member of the release, and the same folder changed with its record.
    let (_, home, folder) = installed(true, parked_guest(), worker_binary()).await;
    let data = home.path().canonicalize().unwrap();
    assert!(matches!(prepare(&data, &folder, None).await, (Ok(true), 1)));
    fs::write(folder.join("note.txt"), "changed").unwrap();
    crate::setup::record_install_cid(&data, &folder, &folder);
    refused(
        prepare(&data, &folder, None).await,
        "differs from the signed capsule record",
    );

    // The release of a Home from before the records.
    let (_, home, folder) = installed(true, parked_guest(), worker_binary()).await;
    let data = home.path().canonicalize().unwrap();
    crate::installed_release::tests::sign_recorded_test_install(&data, None);
    refused(prepare(&data, &folder, None).await, "update required");

    // A Home without a release takes an app of a key it trusts, and no part
    // that the publisher did not sign.
    let home = tempfile::tempdir().unwrap();
    let data = home.path().canonicalize().unwrap();
    let key = SigningKey::from_bytes(&[0x71; 32]);
    let folder = signed_app(&data, "parts", true, &parked_guest(), None);
    crate::setup::record_install_cid(&data, &folder, &folder);
    let answer = prepare(&data, &folder, Some(&key)).await;
    assert!(matches!(answer, (Ok(true), 1)), "{answer:?}");
    fs::create_dir(folder.join("modules")).unwrap();
    fs::write(folder.join("modules/extra.wasm"), b"\0asm\x01\0\0\0").unwrap();
    crate::setup::record_install_cid(&data, &folder, &folder);
    refused(prepare(&data, &folder, Some(&key)).await, "extra");
}

/// The digest in the release is not enough. The worker needs the signed record
/// that every other installed program needs, at a compile and at a start.
#[tokio::test]
async fn a_worker_without_its_signed_record_is_not_started() {
    let (_, home, _) = installed(true, parked_guest(), worker_binary()).await;
    let data = home.path().canonicalize().unwrap();
    let ask = async || {
        let workers = Arc::new(worker_load_home::Workers::new(&data));
        let ahead = workers.clone().provider();
        let app = parked_guest();
        let manifest = app_manifest("recordless");
        let made = ahead.compile_ahead(Path::new("a"), &app, &[], manifest.clone());
        let made = made.await.err().unwrap_or_default();
        let loaded = ahead.load_admitted(app, manifest).await;
        assert!(made.is_empty() || workers.kept.lock().unwrap().is_empty());
        [
            made,
            loaded.err().map(|e| e.to_string()).unwrap_or_default(),
        ]
    };
    assert_eq!(ask().await, ["", ""]);
    crate::installed_release::tests::sign_recorded_test_install(&data, None);
    for refusal in ask().await {
        assert!(refusal.contains("update required"), "{refusal}");
    }
}

/// An installed Home keeps the signed worker. A changed copy is refused by
/// that pin, even when a preview asks for the worker.
#[test]
fn preview_on_an_installed_home_keeps_the_signed_worker() {
    let home = tempfile::tempdir().unwrap();
    let data = home.path().canonicalize().unwrap();
    install_worker(&data, worker_binary());
    assert!(crate::setup::installed_release_source(&data)
        .unwrap()
        .is_some());
    let signed_pin = match worker_load_home::pinned_preview_worker(&data) {
        Ok((_, pin)) => pin,
        Err(err) => panic!("an installed Home refused its signed worker: {err:#}"),
    };
    let worker = data.join("bin").join(WORKER);
    replace_program(&worker, b"changed worker bytes", 0o700);
    let (checked, pin) = match worker_load_home::pinned_preview_worker(&data) {
        Ok(held) => held,
        Err(err) => panic!("an installed Home left the signed pin: {err:#}"),
    };
    assert_eq!(pin, signed_pin);
    let self_pin = format!("sha256:{:x}", Sha256::digest(b"changed worker bytes"));
    assert_ne!(pin, self_pin);
    let said = match checked.verify_at_spawn() {
        Ok(_) => panic!("an installed Home ran a changed worker"),
        Err(why) => why,
    };
    assert!(
        said.contains("differs from verified release checksum"),
        "{said}"
    );
}

/// The bytes that were read are the bytes that run: a file changed before the
/// start is refused, and one changed after the check does not reach the start.
#[test]
fn preview_runs_exactly_the_worker_bytes_it_read() {
    let home = tempfile::tempdir().unwrap();
    let data = home.path().canonicalize().unwrap();
    let folder = data.join("bin");
    fs::create_dir(&folder).unwrap();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
    let worker = folder.join(WORKER);
    fs::write(&worker, b"the worker that was read").unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();
    let Ok((checked, _)) = worker_load_home::pinned_preview_worker(&data) else {
        panic!("a safe worker was refused");
    };

    fs::write(&worker, b"another worker").unwrap();
    let Err(said) = checked.verify_at_spawn() else {
        panic!("a preview ran a changed worker");
    };
    assert!(
        said.contains("differs from verified release checksum"),
        "{said}"
    );

    fs::write(&worker, b"the worker that was read").unwrap();
    let Ok(held) = checked.verify_at_spawn() else {
        panic!("the worker that was read was refused");
    };
    fs::write(&worker, b"another worker").unwrap();
    assert_eq!(
        fs::read(held.exec_path()).unwrap(),
        b"the worker that was read"
    );
}

/// The label of the one field that `v2-remembers.wat` shows: all it was given.
fn remembered(frame: &elastos_compute::providers::bus2_ui::Frame) -> String {
    use elastos_compute::providers::bus2_ui::{Block, Span};
    let [Block::Composer { spans, .. }] = &frame.nodes[..] else {
        panic!("one field: {:?}", frame.nodes)
    };
    let [Span::Plain(label)] = &spans[..] else {
        panic!("a plain label: {spans:?}")
    };
    label.clone()
}

/// Waits until `app` shows `person` this label, and answers with its revision.
async fn shows(provider: &ComponentProvider, person: &str, app: &str, label: &str) -> u64 {
    let mut last = None;
    for _ in 0..2400 {
        if let Some(frame) = provider.read_v2_frame(Some(person), app).await {
            if remembered(&frame) == label {
                return frame.revision;
            }
            last = Some(remembered(&frame));
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("{app} shows {last:?} and not {label:?}");
}

async fn opened_for(provider: &ComponentProvider, person: &str) -> elastos_common::Result<String> {
    let app = include_str!("../../../tests/fixtures/components/v2-remembers.wat");
    let bytes = wat::parse_str(app).unwrap();
    let app = provider.load_admitted(bytes, app_manifest("typed")).await?;
    provider
        .set_bridge_principal(&app.id, Some(person.into()))
        .await;
    provider.start(&app).await?;
    Ok(app.id.0)
}

/// Forty apps, one after the other, each with a text that a person typed. None
/// is refused, each stays one process of its own, and each still has its text
/// when the person comes back to it: the second text stands behind the first.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn forty_apps_open_one_after_the_other_and_keep_what_was_typed() {
    let name =
        "worker_load_installed_tests::forty_apps_open_one_after_the_other_and_keep_what_was_typed";
    if !run_isolated_with(name, &[Needs::Worker]) {
        return;
    }
    let (_home, _workers, provider) = workers().await;
    let before = children();
    let person = "person:local:one";
    let mut open = Vec::new();
    for number in 1..=40 {
        let app = opened_for(&provider, person)
            .await
            .unwrap_or_else(|why| panic!("app {number} did not open: {why}"));
        let at = shows(&provider, person, &app, "g").await;
        let text = format!("app {number}");
        let typed = provider.submit_v2_frame(Some(person), &app, at, "g", &text);
        typed.await.unwrap();
        open.push((app, text));
    }
    for (app, text) in &open {
        let at = shows(&provider, person, app, text).await;
        let typed = provider.submit_v2_frame(Some(person), app, at, "g", ", again");
        typed.await.unwrap();
        shows(&provider, person, app, &format!("{text}, again")).await;
    }
    let live = children().difference(&before).count();
    assert_eq!(live, 40, "each app kept the process it had");
}
