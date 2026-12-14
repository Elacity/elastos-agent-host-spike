//! Falsifier for a selected worker: owner signals, publication, and a lost watcher.
use super::{
    component_manifest_json, component_runtime, elastos_bus_v2_wit_sha256, spin_component,
    v2_home_bytes, AuditLog, CapabilityManager, CapabilityStore, CapsuleHandle, CapsuleManifest,
    ComponentProvider, MetricsManager, Ordering, ProviderRegistry, RunningCapsuleInfo, Runtime,
    CAPSULE_FAILED, CAPSULE_RUNNING, CAPSULE_STARTING, CAPSULE_STOPPED, ELASTOS_BUS_V2_CONTRACT,
};
use elastos_compute::providers::LOCAL_ENGINE_ENTRIES;
use elastos_runtime::capability::{Action, ResourceId, Settler};
use elastos_runtime::primitives::audit::AuditEvent;
use elastos_runtime::provider::bridge::take_worker_transfers;
use elastos_runtime::session::SessionId;
use elastos_runtime::signature::{sign_capsule, SigningKey};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

const ISOLATED: &str =
    "runtime::tests::worker_watcher_tests::worker_owner_reaps_and_publishes_once";

fn children() -> Vec<u32> {
    let mut live: Vec<_> = super::super::worker_load_installed_tests::children()
        .into_iter()
        .collect();
    live.sort_unstable();
    live
}

fn born(before: &[u32]) -> Vec<u32> {
    children()
        .into_iter()
        .filter(|pid| !before.contains(pid))
        .collect()
}

fn wait_born(before: &[u32], count: usize) -> Vec<u32> {
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        let kids = born(before);
        if kids.len() == count || std::time::Instant::now() >= deadline {
            return kids;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn place(data: &Path, key: &SigningKey, name: &str, bytes: &[u8], v2: bool) -> PathBuf {
    let folder = data.join(name);
    std::fs::create_dir_all(&folder).unwrap();
    let mut manifest: CapsuleManifest =
        serde_json::from_str(&component_manifest_json(name)).unwrap();
    if v2 {
        manifest.bus_contract = Some(ELASTOS_BUS_V2_CONTRACT.into());
        manifest.wit_world_sha256 = Some(elastos_bus_v2_wit_sha256());
    }
    sign_capsule(key, &mut manifest, &super::super::hash_content(bytes)).unwrap();
    std::fs::write(
        folder.join("capsule.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    std::fs::write(folder.join(&manifest.entrypoint), bytes).unwrap();
    crate::setup::record_install_cid(data, &folder, &folder);
    folder
}

async fn started(runtime: &Runtime, folder: &Path) -> CapsuleHandle {
    let _ = take_worker_transfers();
    runtime
        .start_local_with_signer(folder, Vec::new(), None, None, None)
        .await
        .unwrap()
        .0
}

async fn until_running(runtime: &Runtime, id: &str) {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let Some(row) = runtime.get_capsule(id).await else {
                tokio::time::sleep(Duration::from_millis(10)).await;
                continue;
            };
            if row.status == CAPSULE_RUNNING {
                return;
            }
            if row.ended_at.is_some() {
                panic!("ended before running: {row:?}");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("running");
}

async fn until_ended(runtime: &Runtime, id: &str, forbid_running: bool) -> RunningCapsuleInfo {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if let Some(row) = runtime.get_capsule(id).await {
                if forbid_running && row.status == CAPSULE_RUNNING {
                    panic!("running after the gate: {row:?}");
                }
                if row.ended_at.is_some() {
                    if forbid_running {
                        assert!(
                            !super::super::running_was_published(id),
                            "Running was published for {id}"
                        );
                    }
                    return row;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("ended")
}

fn owner_pid(before: &[u32]) -> u32 {
    let kids = wait_born(before, 1);
    assert_eq!(kids.len(), 1, "{}", child_commands(&kids));
    let mut transferred = take_worker_transfers();
    transferred.sort_unstable();
    assert_eq!(
        transferred,
        kids,
        "the channel owner is not that child: {}",
        child_commands(&kids)
    );
    kids[0]
}

fn child_commands(pids: &[u32]) -> String {
    pids.iter()
        .map(|pid| {
            let output = std::process::Command::new("ps")
                .args(["-p", &pid.to_string(), "-o", "command="])
                .output();
            match output {
                Ok(output) => format!("{pid} {}", String::from_utf8_lossy(&output.stdout).trim()),
                Err(err) => format!("{pid} {err}"),
            }
        })
        .collect::<Vec<_>>()
        .join("; ")
}

async fn gone(runtime: &Runtime, handle: &CapsuleHandle, pid: u32) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let live = children().contains(&pid);
        let entry = runtime.provider_entry_for_test(handle).await;
        if !live && !entry {
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            let name = runtime
                .get_capsule(handle.id.as_str())
                .await
                .map(|row| row.name);
            panic!("reap and provider cleanup for {name:?}: pid {pid} live {live} entry {entry}");
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(runtime
        .context_left_for_test(handle.id.as_str())
        .await
        .is_empty());
}

async fn seed_authority(
    runtime: &Runtime,
    guest: &CapsuleHandle,
    pending: &elastos_runtime::capability::pending::PendingRequestStore,
    grant: &str,
) -> String {
    let provider = runtime.component_provider.as_ref().unwrap();
    provider
        .testing_hold_grant(&guest.id, grant, "elastos://content/publish", "read")
        .await;
    assert!(
        provider.guest_holds_grant(&guest.id, grant).await,
        "{grant} was not held"
    );
    provider
        .testing_note_read(&guest.id, grant, b"seed-read")
        .await;
    assert!(provider.testing_read_noted(&guest.id, grant).await);
    provider.testing_store_frame(guest.id.as_str());
    assert!(provider
        .read_v2_frame(None, guest.id.as_str())
        .await
        .is_some());
    pending
        .create_request(
            SessionId::from_string(guest.id.as_str()),
            ResourceId::new("elastos://content/publish"),
            Action::Read,
        )
        .await
        .id
        .to_string()
}

async fn assert_authority_cleared(
    runtime: &Runtime,
    component: &ComponentProvider,
    pending: &elastos_runtime::capability::pending::PendingRequestStore,
    audit: &AuditLog,
    guest: &CapsuleHandle,
    grant: &str,
    pending_id: &str,
) {
    assert!(runtime.provider_principal_for_test(guest).await.is_none());
    assert!(!component.guest_holds_grant(&guest.id, grant).await);
    assert!(!component.testing_read_noted(&guest.id, grant).await);
    assert!(component
        .read_v2_frame(None, guest.id.as_str())
        .await
        .is_none());
    let status = pending.get_request(pending_id).await.unwrap().status;
    let elastos_runtime::capability::RequestStatus::Denied { settled_by, .. } = status else {
        panic!("the pending request was not denied");
    };
    assert_eq!(settled_by, Settler::Runtime);
    let denials = audit
        .recent_events(usize::MAX)
        .into_iter()
        .filter(|event| {
            matches!(event, AuditEvent::CapabilityDenied { request_id, .. } if request_id == pending_id)
        })
        .count();
    assert_eq!(denials, 1);
    let stops = audit
        .recent_events(usize::MAX)
        .into_iter()
        .filter(|event| {
            matches!(event, AuditEvent::CapsuleStop { capsule_id, .. } if capsule_id == guest.id.as_str())
        })
        .count();
    assert_eq!(stops, 1, "the end audited a second stop");
}

#[tokio::test]
async fn worker_owner_reaps_and_publishes_once() {
    if !crate::binaries::run_isolated(ISOLATED) {
        return;
    }
    let (runtime, home) = component_runtime().await;
    let runtime = Arc::new(runtime);
    let data = home.path().canonicalize().unwrap();
    let raw: [u8; 32] = rand::random();
    let key = SigningKey::from_bytes(&raw);
    let trusted = hex::encode(key.verifying_key().to_bytes());
    super::super::worker_load_installed_tests::install_worker(
        &data,
        super::super::worker_load_installed_tests::worker_spin_binary(),
        SigningKey::from_bytes(&raw),
    );
    runtime
        .configure_capsule_admission(&data, &[trusted], false)
        .await
        .unwrap();
    // Selector stays off. A local start must move the engine counter, so a
    // later unchanged count cannot pass while the counter is stuck at zero.
    let local_before = children();
    let engine_before = LOCAL_ENGINE_ENTRIES.load(Ordering::Relaxed);
    let quiet = place(&data, &key, "quiet-local", &super::quiet_component(), false);
    let local = started(&runtime, &quiet).await;
    let ended = until_ended(&runtime, local.id.as_str(), false).await;
    assert_eq!(ended.status, CAPSULE_STOPPED, "{ended:?}");
    assert!(
        LOCAL_ENGINE_ENTRIES.load(Ordering::Relaxed) >= engine_before + 3,
        "v1 compile, instantiate and run were not all counted"
    );
    assert!(
        born(&local_before).is_empty(),
        "a local start has no worker child"
    );
    let local_v2 = place(&data, &key, "local-v2", &v2_home_bytes("stay"), true);
    let kids = children();
    let engine_before = LOCAL_ENGINE_ENTRIES.load(Ordering::Relaxed);
    let guest = started(&runtime, &local_v2).await;
    until_running(&runtime, guest.id.as_str()).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if LOCAL_ENGINE_ENTRIES.load(Ordering::Relaxed) >= engine_before + 3 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("v2 compile, instantiate and run were not all counted");
    assert!(
        born(&kids).is_empty(),
        "a local v2 start has no worker child"
    );
    runtime.stop_capsule_by_id(guest.id.as_str()).await.unwrap();
    until_ended(&runtime, guest.id.as_str(), false).await;

    runtime.select_worker_starts_for_test(true);
    // One baseline for the whole worker-selected journey. A local engine
    // entry on any launch below, including peer and child-loss, fails it.
    let worker_journey_engine = LOCAL_ENGINE_ENTRIES.load(Ordering::Relaxed);
    let audit = Arc::new(AuditLog::new());
    let pending =
        Arc::new(elastos_runtime::capability::pending::PendingRequestStore::new(audit.clone()));
    runtime
        .set_provider_registry(
            Arc::new(ProviderRegistry::new()),
            Arc::new(CapabilityManager::new(
                Arc::new(CapabilityStore::new()),
                audit.clone(),
                Arc::new(MetricsManager::new()),
            )),
            pending.clone(),
            data.clone(),
        )
        .await;

    let stay = v2_home_bytes("stay");
    let worker_json = data
        .join("capsules")
        .join("elastos-component-worker")
        .join("capsule.json");
    let saved_worker = std::fs::read(&worker_json).unwrap();
    let mut denied: serde_json::Value = serde_json::from_slice(&saved_worker).unwrap();
    denied["authority"]["rights"] = serde_json::json!([{"id": "storage", "rules": ["read"]}]);
    std::fs::write(&worker_json, denied.to_string()).unwrap();
    let refused = place(&data, &key, "refused", &stay, true);
    let before_engine = LOCAL_ENGINE_ENTRIES.load(Ordering::Relaxed);
    let kids = children();
    match runtime
        .start_local_with_signer(&refused, Vec::new(), None, None, None)
        .await
    {
        Err(error) => assert!(error.to_string().contains("zero rights"), "{error}"),
        Ok((handle, _)) => {
            let ended = until_ended(&runtime, handle.id.as_str(), true).await;
            let cause = ended.cause.unwrap_or_default();
            assert!(cause.contains("zero rights"), "{cause}");
        }
    }
    assert_eq!(LOCAL_ENGINE_ENTRIES.load(Ordering::Relaxed), before_engine);
    assert!(born(&kids).is_empty(), "a refused worker started a child");
    std::fs::write(&worker_json, &saved_worker).unwrap();
    let binary = data.join("bin").join("elastos-component-worker");
    let saved_binary = std::fs::read(&binary).unwrap();
    crate::test_support::write_from_child(&binary, b"not-the-worker", 0o700);
    let before_engine = LOCAL_ENGINE_ENTRIES.load(Ordering::Relaxed);
    match runtime
        .start_local_with_signer(&refused, Vec::new(), None, None, None)
        .await
    {
        Err(error) => assert!(error.to_string().contains("checksum"), "{error}"),
        Ok((handle, _)) => {
            let ended = until_ended(&runtime, handle.id.as_str(), true).await;
            let cause = ended.cause.unwrap_or_default();
            assert!(cause.contains("checksum"), "{cause}");
        }
    }
    assert_eq!(LOCAL_ENGINE_ENTRIES.load(Ordering::Relaxed), before_engine);
    assert!(born(&kids).is_empty(), "a swapped worker started a child");
    crate::test_support::write_from_child(&binary, &saved_binary, 0o700);

    let peer_folder = place(&data, &key, "peer", &stay, true);
    let peer_before = children();
    let peer = started(&runtime, &peer_folder).await;
    until_running(&runtime, peer.id.as_str()).await;
    let peer_pid = owner_pid(&peer_before);
    let acked = super::super::worker_load_home::take_acknowledged_digests();
    assert!(
        acked
            .iter()
            .any(|digest| *digest == <[u8; 32]>::from(Sha256::digest(&stay))),
        "the worker acknowledged a different digest"
    );
    let swap_folder = place(&data, &key, "replaced", &stay, true);
    let entry = swap_folder.join("app.component.wasm");
    let _ = super::super::worker_load_home::take_acknowledged_digests();
    let before_engine = LOCAL_ENGINE_ENTRIES.load(Ordering::Relaxed);
    let swapped = runtime
        .select_component(
            &swap_folder,
            Vec::new(),
            (None, None, None),
            None,
            super::super::Selection::Start(super::super::LaunchMode::Detached),
            (|_| {}, |_| std::fs::write(&entry, b"replaced").unwrap()),
        )
        .await
        .unwrap();
    let super::super::Selected::Started(swapped) = swapped else {
        panic!("worker did not start");
    };
    until_running(&runtime, swapped.0.id.as_str()).await;
    let admitted: [u8; 32] = Sha256::digest(&stay).into();
    assert_ne!(admitted, <[u8; 32]>::from(Sha256::digest(b"replaced")));
    assert_eq!(
        super::super::worker_load_home::take_acknowledged_digests(),
        vec![admitted],
        "the worker ran the bytes written after admission"
    );
    assert_eq!(std::fs::read(&entry).unwrap(), b"replaced");
    assert_eq!(
        LOCAL_ENGINE_ENTRIES.load(Ordering::Relaxed),
        before_engine,
        "replacing the source compiled locally"
    );
    runtime
        .stop_capsule_by_id(swapped.0.id.as_str())
        .await
        .unwrap();
    until_ended(&runtime, swapped.0.id.as_str(), false).await;
    // That stop reaped a clean exit. The loss below is the next signal.
    let _ = super::super::worker_load_home::take_evidence();
    let component = runtime.component_provider.as_ref().unwrap();

    let before = children();
    let launcher = super::super::worker_load_home::arm_load_phase("launcher-ready");
    let loaded = super::super::worker_load_home::arm_load_phase("loaded");
    let early_folder = place(&data, &key, "early", &stay, true);
    let _ = take_worker_transfers();
    let mut wait = std::pin::pin!(loaded.entered.notified());
    let mut starting = std::pin::pin!(runtime.start_local_with_signer(
        &early_folder,
        Vec::new(),
        None,
        None,
        None,
    ));
    let early = tokio::select! {
        biased;
        result = &mut starting => result.expect("early start"),
        _ = &mut wait => panic!("loaded before the handle"),
    };
    tokio::time::timeout(Duration::from_secs(15), launcher.entered.notified())
        .await
        .expect("launcher-ready");
    let row = runtime.get_capsule(early.0.id.as_str()).await.unwrap();
    assert_ne!(row.status, CAPSULE_RUNNING, "{row:?}");
    launcher.release.notify_one();
    tokio::time::timeout(Duration::from_secs(15), wait)
        .await
        .expect("loaded hold");
    let early_pid = owner_pid(&before);
    let early_pending = seed_authority(&runtime, &early.0, &pending, "grant-early").await;
    loaded.loss.notify_one();
    let ended = until_ended(&runtime, early.0.id.as_str(), true).await;
    assert_eq!(ended.status, CAPSULE_FAILED, "{ended:?}");
    gone(&runtime, &early.0, early_pid).await;
    let (words, targets) = super::super::worker_load_home::take_evidence();
    assert_eq!(words, [libc::SIGKILL]);
    assert!(targets.contains(&(early_pid as i32)));
    assert!(
        children().contains(&peer_pid),
        "the peer died with the early loss"
    );
    assert_authority_cleared(
        &runtime,
        component,
        &pending,
        &audit,
        &early.0,
        "grant-early",
        &early_pending,
    )
    .await;

    let engine_before = LOCAL_ENGINE_ENTRIES.load(Ordering::Relaxed);
    let spin = spin_component();
    let spin_before = children();
    let spin_a = held_spin(&runtime, &place(&data, &key, "spin-a", &spin, false)).await;
    let spin_b = held_spin(&runtime, &place(&data, &key, "spin-b", &spin, false)).await;
    let spun = wait_born(&spin_before, 2);
    assert_eq!(spun.len(), 2, "{spun:?}");
    assert!(spun.contains(&spin_a.1) && spun.contains(&spin_b.1));
    assert_eq!(
        LOCAL_ENGINE_ENTRIES.load(Ordering::Relaxed),
        engine_before,
        "a v1 worker start compiled locally"
    );
    runtime
        .stop_capsule_by_id(spin_a.0.id.as_str())
        .await
        .unwrap();
    runtime
        .stop_capsule_by_id(spin_b.0.id.as_str())
        .await
        .unwrap();

    let publish = runtime.arm_watch_pause_for_test("publish");
    let published = runtime.arm_watch_pause_for_test("published");
    let gap_before = children();
    let index = runtime.worker_control_len_for_test();
    let gap_folder = place(&data, &key, "gap-loss", &stay, true);
    let gap = started(&runtime, &gap_folder).await;
    tokio::time::timeout(Duration::from_secs(15), publish.entered.notified())
        .await
        .expect("publish hold");
    let gap_pid = owner_pid(&gap_before);
    let gap_pending = seed_authority(&runtime, &gap, &pending, "grant-gap").await;
    let (_, interrupt) = runtime.worker_control_for_test(index);
    interrupt.notify_one();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let row = runtime.get_capsule(gap.id.as_str()).await.unwrap();
            assert_ne!(row.status, CAPSULE_RUNNING, "{row:?}");
            assert!(
                !super::super::running_was_published(gap.id.as_str()),
                "Running was published for {}",
                gap.id
            );
            if exit_observed(&runtime, gap.id.as_str()) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("exit observed before publication");
    publish.release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), published.entered.notified())
        .await
        .expect("published hold");
    let row = runtime.get_capsule(gap.id.as_str()).await.unwrap();
    assert_ne!(row.status, CAPSULE_RUNNING, "{row:?}");
    assert!(
        !super::super::running_was_published(gap.id.as_str()),
        "Running was published for {}",
        gap.id
    );
    published.release.notify_one();
    let ended = until_ended(&runtime, gap.id.as_str(), true).await;
    assert_eq!(ended.status, CAPSULE_FAILED, "{ended:?}");
    gone(&runtime, &gap, gap_pid).await;
    assert_authority_cleared(
        &runtime,
        component,
        &pending,
        &audit,
        &gap,
        "grant-gap",
        &gap_pending,
    )
    .await;

    let (entered, release) = ComponentProvider::testing_arm_worker_ready();
    let gate = runtime.arm_watch_pause_for_test("publish");
    let mut waiting = std::pin::pin!(entered.notified());
    let ready_folder = place(&data, &key, "ready-stop", &stay, true);
    let _ = take_worker_transfers();
    let mut starting = std::pin::pin!(runtime.start_local_with_signer(
        &ready_folder,
        Vec::new(),
        None,
        None,
        None
    ));
    let ready = tokio::select! {
        biased;
        result = &mut starting => result.expect("ready start"),
        _ = &mut waiting => panic!("ready before the handle"),
    };
    tokio::time::timeout(Duration::from_secs(15), waiting)
        .await
        .expect("ready hold");
    let row = runtime.get_capsule(ready.0.id.as_str()).await.unwrap();
    assert_eq!(row.status, CAPSULE_STARTING, "{row:?}");
    let mut stopping = std::pin::pin!(runtime.stop_capsule_by_id(ready.0.id.as_str()));
    tokio::select! {
        biased;
        _ = tokio::time::sleep(Duration::from_millis(200)) => {}
        result = &mut stopping => panic!("stop finished inside the ready hold: {result:?}"),
    }
    release.notify_one();
    tokio::time::timeout(Duration::from_secs(15), async {
        tokio::select! {
            biased;
            _ = gate.entered.notified() => {}
            result = &mut stopping => panic!("stop finished before the publish gate: {result:?}"),
        }
    })
    .await
    .expect("publish gate");
    let published = runtime.arm_watch_pause_for_test("published");
    let row = runtime.get_capsule(ready.0.id.as_str()).await.unwrap();
    assert_ne!(row.status, CAPSULE_RUNNING, "{row:?}");
    assert!(
        !super::super::running_was_published(ready.0.id.as_str()),
        "Running was published for {}",
        ready.0.id
    );
    gate.release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), published.entered.notified())
        .await
        .expect("published hold");
    let row = runtime.get_capsule(ready.0.id.as_str()).await.unwrap();
    assert_ne!(row.status, CAPSULE_RUNNING, "{row:?}");
    assert!(
        !super::super::running_was_published(ready.0.id.as_str()),
        "Running was published for {}",
        ready.0.id
    );
    published.release.notify_one();
    stopping.await.unwrap();
    let ended = until_ended(&runtime, ready.0.id.as_str(), true).await;
    assert_eq!(ended.status, CAPSULE_STOPPED, "{ended:?}");
    assert_eq!(ended.cause.as_deref(), Some("stopped: user"), "{ended:?}");

    // The child exits first. The watcher is held at outcome-ready, so the
    // stop ticket is still open while the cause is chosen.
    let outcome_ready = runtime.arm_watch_pause_for_test("outcome-ready");
    let exit_before = children();
    let exit_index = runtime.worker_control_len_for_test();
    let exit_folder = place(&data, &key, "exit-first", &stay, true);
    let exit_first = started(&runtime, &exit_folder).await;
    until_running(&runtime, exit_first.id.as_str()).await;
    let exit_pid = owner_pid(&exit_before);
    let exit_pending = seed_authority(&runtime, &exit_first, &pending, "grant-exit").await;
    let (_, interrupt) = runtime.worker_control_for_test(exit_index);
    interrupt.notify_one();
    tokio::time::timeout(Duration::from_secs(15), outcome_ready.entered.notified())
        .await
        .expect("outcome-ready");
    let row = runtime.get_capsule(exit_first.id.as_str()).await.unwrap();
    assert!(row.ended_at.is_none(), "{row:?}");
    assert!(exit_observed(&runtime, exit_first.id.as_str()));
    let committed = runtime.arm_committed_stop_gate(exit_first.id.as_str());
    let stopping = {
        let runtime = Arc::clone(&runtime);
        let id = exit_first.id.as_str().to_string();
        tokio::spawn(async move { runtime.stop_capsule_by_id(&id).await })
    };
    tokio::time::timeout(Duration::from_secs(15), committed.entered())
        .await
        .expect("late ticket commit");
    assert_eq!(
        runtime.requested_stop_for_test(exit_first.id.as_str()),
        None,
        "a ticket opened after the exit recorded a stop cause"
    );
    let row = runtime.get_capsule(exit_first.id.as_str()).await.unwrap();
    assert!(row.ended_at.is_none(), "{row:?}");
    outcome_ready.release.notify_one();
    committed.release();
    let _ = stopping.await.unwrap();
    let ended = until_ended(&runtime, exit_first.id.as_str(), false).await;
    assert_eq!(ended.status, CAPSULE_FAILED, "{ended:?}");
    assert_ne!(ended.cause.as_deref(), Some("stopped: user"), "{ended:?}");
    let cause = ended.cause.clone();
    gone(&runtime, &exit_first, exit_pid).await;
    let again = runtime
        .stop_capsule_by_id(exit_first.id.as_str())
        .await
        .unwrap()
        .expect("the ended row is still listed");
    assert_eq!(again.cause, cause, "a late stop renamed the end");
    assert_authority_cleared(
        &runtime,
        component,
        &pending,
        &audit,
        &exit_first,
        "grant-exit",
        &exit_pending,
    )
    .await;

    // The stop ticket is open before the owner kills the child.
    let outcome = runtime.arm_watch_pause_for_test("outcome");
    let after_exit = runtime.arm_watch_pause_for_test("outcome-ready");
    let open_before = children();
    let open_index = runtime.worker_control_len_for_test();
    let open_folder = place(&data, &key, "open-ticket", &stay, true);
    let open = started(&runtime, &open_folder).await;
    until_running(&runtime, open.id.as_str()).await;
    tokio::time::timeout(Duration::from_secs(15), outcome.entered.notified())
        .await
        .expect("outcome");
    let open_pid = owner_pid(&open_before);
    let open_pending = seed_authority(&runtime, &open, &pending, "grant-open").await;
    assert!(!exit_observed(&runtime, open.id.as_str()));
    let hold = runtime.arm_provider_stop_hold(open.id.as_str());
    let committed = runtime.arm_committed_stop_gate(open.id.as_str());
    let stopping = {
        let runtime = Arc::clone(&runtime);
        let id = open.id.as_str().to_string();
        tokio::spawn(async move { runtime.stop_capsule_by_id(&id).await })
    };
    tokio::time::timeout(Duration::from_secs(15), hold.entered())
        .await
        .expect("open stop ticket");
    assert_eq!(runtime.requested_stop_for_test(open.id.as_str()), None);
    let (loss, interrupt) = runtime.worker_control_for_test(open_index);
    loss.store(true, Ordering::Release);
    interrupt.notify_one();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if exit_observed(&runtime, open.id.as_str()) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("exit while the stop ticket was open");
    let row = runtime.get_capsule(open.id.as_str()).await.unwrap();
    assert!(row.ended_at.is_none(), "{row:?}");
    assert_eq!(
        runtime.requested_stop_for_test(open.id.as_str()),
        None,
        "an open ticket renamed the exit before it committed"
    );
    hold.release_one();
    tokio::time::timeout(Duration::from_secs(15), committed.entered())
        .await
        .expect("preceding ticket commit");
    assert_eq!(
        runtime.requested_stop_for_test(open.id.as_str()).as_deref(),
        Some("stopped: user"),
        "the intent that preceded the exit did not commit"
    );
    let row = runtime.get_capsule(open.id.as_str()).await.unwrap();
    assert!(row.ended_at.is_none(), "{row:?}");
    outcome.release.notify_one();
    tokio::time::timeout(Duration::from_secs(15), after_exit.entered.notified())
        .await
        .expect("outcome-ready after the open ticket");
    let row = runtime.get_capsule(open.id.as_str()).await.unwrap();
    assert!(row.ended_at.is_none(), "{row:?}");
    after_exit.release.notify_one();
    committed.release();
    let _ = stopping.await.unwrap();
    let ended = until_ended(&runtime, open.id.as_str(), false).await;
    assert_eq!(ended.status, CAPSULE_FAILED, "{ended:?}");
    assert_ne!(ended.cause.as_deref(), Some("stopped: user"), "{ended:?}");
    gone(&runtime, &open, open_pid).await;
    assert_authority_cleared(
        &runtime,
        component,
        &pending,
        &audit,
        &open,
        "grant-open",
        &open_pending,
    )
    .await;

    let drop_folder = place(&data, &key, "dropped", &stay, true);
    let pending_for_drop = Arc::clone(&pending);
    let dropped = std::thread::scope(|scope| {
        let runtime = Arc::clone(&runtime);
        scope
            .spawn(move || {
                let local = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                let handle = local.block_on(async {
                    let before = children();
                    let guest = started(&runtime, &drop_folder).await;
                    until_running(&runtime, guest.id.as_str()).await;
                    let pid = owner_pid(&before);
                    assert_eq!(
                        runtime.provider_principal_for_test(&guest).await,
                        Some(None),
                        "the running activation had no principal binding"
                    );
                    let pending_id =
                        seed_authority(&runtime, &guest, &pending_for_drop, "grant-a").await;
                    (guest, pid, pending_id)
                });
                drop(local);
                handle
            })
            .join()
            .unwrap()
    });
    let ended = until_ended(&runtime, dropped.0.id.as_str(), false).await;
    assert_eq!(ended.status, CAPSULE_FAILED, "{ended:?}");
    assert_eq!(ended.cause.as_deref(), Some(super::super::CAUSE_TASK_LOST));
    gone(&runtime, &dropped.0, dropped.1).await;
    assert_authority_cleared(
        &runtime, component, &pending, &audit, &dropped.0, "grant-a", &dropped.2,
    )
    .await;
    let reuse_before = children();
    let reuse = started(&runtime, &place(&data, &key, "reuse", &stay, true)).await;
    until_running(&runtime, reuse.id.as_str()).await;
    assert_eq!(
        wait_born(&reuse_before, 1).len(),
        1,
        "the freed slot did not start"
    );
    assert!(children().contains(&peer_pid));
    let _ = super::super::worker_load_home::take_evidence();
    runtime.stop_capsule_by_id(peer.id.as_str()).await.unwrap();
    let ended = until_ended(&runtime, peer.id.as_str(), false).await;
    assert_eq!(ended.status, CAPSULE_STOPPED, "{ended:?}");
    assert_eq!(ended.cause.as_deref(), Some("stopped: user"), "{ended:?}");
    assert!(
        !children().contains(&peer_pid),
        "stop left the child running"
    );
    let (words, kills) = super::super::worker_load_home::take_evidence();
    assert_eq!(words, vec![0], "peer wait status {words:?}");
    assert!(kills.is_empty(), "peer {peer_pid} was killed: {kills:?}");
    runtime.stop_capsule_by_id(reuse.id.as_str()).await.unwrap();
    assert_eq!(
        LOCAL_ENGINE_ENTRIES.load(Ordering::Relaxed),
        worker_journey_engine,
        "local execution ran beside the worker"
    );
}

async fn held_spin(runtime: &Runtime, folder: &Path) -> (CapsuleHandle, u32) {
    let sees = runtime.arm_watch_pause_for_test("sees-stop");
    let before = children();
    let handle = started(runtime, folder).await;
    tokio::time::timeout(Duration::from_secs(15), sees.entered.notified())
        .await
        .expect("sees-stop");
    runtime
        .prepare_stop_target_for_test(handle.id.as_str())
        .await;
    sees.release.notify_one();
    until_running(runtime, handle.id.as_str()).await;
    (handle, owner_pid(&before))
}

fn exit_observed(runtime: &Runtime, id: &str) -> bool {
    runtime
        .activation_stops
        .read()
        .unwrap_or_else(|err| err.into_inner())
        .get(id)
        .is_some_and(|stop| stop.order.exit_observed())
}
