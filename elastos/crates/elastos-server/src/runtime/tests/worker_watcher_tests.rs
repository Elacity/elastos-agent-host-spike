//! Installed residents: the watcher publishes `running` only while that
//! activation is still the one that was admitted.
use super::{
    component_manifest_json, component_runtime, elastos_bus_v2_wit_sha256, quiet_component,
    spinning_guest, v2_home_bytes, AuditLog, CapabilityManager, CapabilityStore, CapsuleHandle,
    CapsuleManifest, ComponentProvider, MetricsManager, Ordering, ProviderRegistry,
    RunningCapsuleInfo, Runtime, CAPSULE_FAILED, CAPSULE_RUNNING, CAPSULE_STARTING,
    CAPSULE_STOPPED, CAUSE_COMPLETED, ELASTOS_BUS_V2_CONTRACT,
};
use elastos_runtime::capability::{Action, RequestStatus, ResourceId, Settler};
use elastos_runtime::primitives::audit::AuditEvent;
use elastos_runtime::provider::bridge::WORKER_TRANSFERS;
use elastos_runtime::session::SessionId;
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::time::Duration;

const ISOLATED: &str =
    "runtime::tests::worker_watcher_tests::installed_residents_are_separate_children";

fn engine_entries() -> usize {
    elastos_compute::providers::LOCAL_ENGINE_ENTRIES.load(Ordering::Relaxed)
}

fn born(before: &std::collections::HashSet<u32>) -> Vec<u32> {
    let mut live: Vec<_> = super::super::worker_load_installed_tests::children()
        .difference(before)
        .copied()
        .collect();
    live.sort_unstable();
    live
}

fn transfers() -> Vec<u32> {
    let mut pids = WORKER_TRANSFERS.take();
    pids.sort_unstable();
    pids
}

fn place(
    data: &std::path::Path,
    key: &elastos_runtime::signature::SigningKey,
    name: &str,
    bytes: &[u8],
    v2: bool,
) -> std::path::PathBuf {
    let folder = data.join(name);
    std::fs::create_dir_all(&folder).unwrap();
    let mut manifest: CapsuleManifest =
        serde_json::from_str(&component_manifest_json(name)).unwrap();
    if v2 {
        manifest.bus_contract = Some(ELASTOS_BUS_V2_CONTRACT.into());
        manifest.wit_world_sha256 = Some(elastos_bus_v2_wit_sha256());
    }
    elastos_runtime::signature::sign_capsule(
        key,
        &mut manifest,
        &super::super::hash_content(bytes),
    )
    .unwrap();
    std::fs::write(
        folder.join("capsule.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    std::fs::write(folder.join(&manifest.entrypoint), bytes).unwrap();
    crate::setup::record_install_cid(data, &folder, &folder);
    folder
}

async fn started(runtime: &Runtime, folder: &std::path::Path) -> CapsuleHandle {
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

async fn stays_starting(runtime: &Runtime, id: &str) {
    for _ in 0..20 {
        let row = runtime.get_capsule(id).await.expect("row");
        assert_eq!(row.status, CAPSULE_STARTING, "{row:?}");
        assert!(row.ended_at.is_none(), "{row:?}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn ended_without_running(runtime: &Runtime, id: &str) -> RunningCapsuleInfo {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if let Some(row) = runtime.get_capsule(id).await {
                assert_ne!(row.status, CAPSULE_RUNNING, "{row:?}");
                if row.ended_at.is_some() {
                    return row;
                }
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("ended without running")
}

fn exit_observed(runtime: &Runtime, id: &str) -> bool {
    runtime
        .activation_stops
        .read()
        .unwrap_or_else(|err| err.into_inner())
        .get(id)
        .is_some_and(|stop| stop.order.exit_observed())
}

fn kill_child(pid: u32) {
    assert_eq!(unsafe { libc::kill(pid as i32, libc::SIGKILL) }, 0, "{pid}");
}

async fn until_ended(runtime: &Runtime, id: &str) -> RunningCapsuleInfo {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if let Some(row) = runtime.get_capsule(id).await {
                if row.ended_at.is_some() {
                    return row;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("ended")
}

#[tokio::test]
async fn installed_residents_are_separate_children() {
    if !crate::binaries::run_isolated(ISOLATED) {
        return;
    }
    let (runtime, home) = component_runtime().await;
    let runtime = Arc::new(runtime);
    let data = home.path().canonicalize().unwrap();
    let raw: [u8; 32] = rand::random();
    let key = elastos_runtime::signature::SigningKey::from_bytes(&raw);
    let trusted = hex::encode(key.verifying_key().to_bytes());

    runtime
        .configure_capsule_admission(&data, &[], true)
        .await
        .unwrap();
    runtime.select_worker_starts_for_test(true);
    let unsigned = data.join("unsigned");
    std::fs::create_dir_all(&unsigned).unwrap();
    std::fs::write(
        unsigned.join("capsule.json"),
        component_manifest_json("unsigned"),
    )
    .unwrap();
    std::fs::write(unsigned.join("app.component.wasm"), quiet_component()).unwrap();
    let before_engine = engine_entries();
    let error = runtime
        .start_local_with_signer(&unsigned, Vec::new(), None, None, None)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("checked admission"), "{error}");
    assert_eq!(
        engine_entries(),
        before_engine,
        "unsigned dev load compiled locally"
    );

    runtime.select_worker_starts_for_test(false);
    runtime
        .configure_capsule_admission(&data, std::slice::from_ref(&trusted), false)
        .await
        .unwrap();
    let quiet = place(&data, &key, "quiet", &quiet_component(), false);
    let kids = super::super::worker_load_installed_tests::children();
    let before_engine = engine_entries();
    let local = started(&runtime, &quiet).await;
    let ended = until_ended(&runtime, local.id.as_str()).await;
    assert_eq!(ended.status, CAPSULE_STOPPED);
    assert!(
        engine_entries() > before_engine,
        "the local engine did not run"
    );
    assert_eq!(
        born(&kids),
        Vec::<u32>::new(),
        "a local start has no worker child"
    );

    let local_v2 = place(&data, &key, "local-v2", &v2_home_bytes("stay"), true);
    let kids = super::super::worker_load_installed_tests::children();
    let before_engine = engine_entries();
    let guest = started(&runtime, &local_v2).await;
    until_running(&runtime, guest.id.as_str()).await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if engine_entries() >= before_engine + 3 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("v2 compile, instantiate and run were not all counted");
    assert_eq!(
        born(&kids),
        Vec::<u32>::new(),
        "a local v2 start has no worker child"
    );
    runtime.stop_capsule_by_id(guest.id.as_str()).await.unwrap();
    until_ended(&runtime, guest.id.as_str()).await;

    super::super::worker_load_installed_tests::install_worker(
        &data,
        super::super::worker_load_installed_tests::worker_spin_binary(),
        elastos_runtime::signature::SigningKey::from_bytes(&raw),
    );
    runtime
        .configure_capsule_admission(&data, &[trusted], false)
        .await
        .unwrap();
    let audit = Arc::new(AuditLog::new());
    let pending_store =
        Arc::new(elastos_runtime::capability::pending::PendingRequestStore::new(audit.clone()));
    runtime
        .set_provider_registry(
            Arc::new(ProviderRegistry::new()),
            Arc::new(CapabilityManager::new(
                Arc::new(CapabilityStore::new()),
                audit.clone(),
                Arc::new(MetricsManager::new()),
            )),
            pending_store.clone(),
            data.clone(),
        )
        .await;
    runtime.select_worker_starts_for_test(true);

    let worker_json = data
        .join("capsules")
        .join("elastos-component-worker")
        .join("capsule.json");
    let saved_worker = std::fs::read(&worker_json).unwrap();
    let mut denied: serde_json::Value = serde_json::from_slice(&saved_worker).unwrap();
    denied["authority"]["rights"] = serde_json::json!([{"id":"storage","rules":["read"]}]);
    std::fs::write(&worker_json, denied.to_string()).unwrap();
    let stay_bytes = v2_home_bytes("stay");
    let refused = place(&data, &key, "refused", &stay_bytes, true);
    let before_engine = engine_entries();
    let kids = super::super::worker_load_installed_tests::children();
    match runtime
        .start_local_with_signer(&refused, Vec::new(), None, None, None)
        .await
    {
        Err(error) => assert!(error.to_string().contains("zero rights"), "{error}"),
        Ok((handle, _)) => {
            let ended = until_ended(&runtime, handle.id.as_str()).await;
            let cause = ended.cause.unwrap_or_default();
            assert!(cause.contains("zero rights"), "{cause}");
        }
    }
    assert_eq!(engine_entries(), before_engine);
    assert_eq!(born(&kids), Vec::<u32>::new());
    std::fs::write(&worker_json, &saved_worker).unwrap();
    let binary = data.join("bin").join("elastos-component-worker");
    let saved_binary = std::fs::read(&binary).unwrap();
    crate::test_support::write_from_child(&binary, b"not-the-worker", 0o700);
    let before_engine = engine_entries();
    match runtime
        .start_local_with_signer(&refused, Vec::new(), None, None, None)
        .await
    {
        Err(error) => assert!(error.to_string().contains("checksum"), "{error}"),
        Ok((handle, _)) => {
            let ended = until_ended(&runtime, handle.id.as_str()).await;
            let cause = ended.cause.unwrap_or_default();
            assert!(cause.contains("checksum"), "{cause}");
        }
    }
    assert_eq!(engine_entries(), before_engine);
    assert_eq!(born(&kids), Vec::<u32>::new());
    crate::test_support::write_from_child(&binary, &saved_binary, 0o700);

    let folder_a = place(&data, &key, "stay-a", &stay_bytes, true);
    let folder_b = place(&data, &key, "stay-b", &stay_bytes, true);
    let cid_a = crate::setup::recorded_install_cid(&data, &folder_a).unwrap();
    let cid_b = crate::setup::recorded_install_cid(&data, &folder_b).unwrap();
    assert_ne!(cid_a, cid_b);
    let before = super::super::worker_load_installed_tests::children();
    let before_engine = engine_entries();
    let index_a = runtime.worker_control_len_for_test();
    let guest_a = started(&runtime, &folder_a).await;
    until_running(&runtime, guest_a.id.as_str()).await;
    let child_a = born(&before);
    assert_eq!(child_a.len(), 1, "{child_a:?}");
    assert_eq!(transfers(), child_a);
    let guest_b = started(&runtime, &folder_b).await;
    until_running(&runtime, guest_b.id.as_str()).await;
    let child_b = born(&before);
    assert_eq!(child_b.len(), 2, "{child_b:?}");
    assert!(child_b.contains(&child_a[0]));
    let only_b: Vec<_> = child_b
        .iter()
        .copied()
        .filter(|pid| *pid != child_a[0])
        .collect();
    assert_eq!(transfers(), only_b);
    assert_eq!(
        engine_entries(),
        before_engine,
        "a worker start compiled locally"
    );
    assert!(runtime.list_capsules().await.len() >= 2);

    let component = runtime.component_provider.as_ref().unwrap();
    component
        .testing_hold_grant(&guest_a.id, "grant-a", "elastos://content/publish", "read")
        .await;
    assert!(component.guest_holds_grant(&guest_a.id, "grant-a").await);
    component
        .testing_note_read(&guest_a.id, "grant-a", b"seed-read")
        .await;
    assert!(
        component.testing_read_noted(&guest_a.id, "grant-a").await,
        "the seeded read was not recorded"
    );
    component.testing_store_frame(guest_a.id.as_str());
    assert!(component
        .read_v2_frame(None, guest_a.id.as_str())
        .await
        .is_some());
    let pending_id = pending_store
        .create_request(
            SessionId::from_string(guest_a.id.as_str()),
            ResourceId::new("elastos://content/publish"),
            Action::Read,
        )
        .await
        .id
        .to_string();
    let (loss, _) = runtime.worker_control_for_test(index_a);
    let _ = super::super::worker_load_home::REAPED.take();
    loss.store(true, Ordering::Release);
    let _ = runtime.stop_capsule_by_id(guest_a.id.as_str()).await;
    let ended = until_ended(&runtime, guest_a.id.as_str()).await;
    assert_eq!(ended.status, CAPSULE_FAILED, "{ended:?}");
    let cause = ended.cause.as_deref().unwrap_or("");
    assert!(
        cause.contains("abnormal") || cause.contains("trapped"),
        "{ended:?}"
    );
    assert_eq!(
        super::super::worker_load_home::REAPED.take(),
        [libc::SIGKILL]
    );
    assert!(!born(&before).contains(&child_a[0]));
    assert!(born(&before).contains(&only_b[0]));
    assert!(runtime
        .context_left_for_test(guest_a.id.as_str())
        .await
        .is_empty());
    assert!(!runtime.provider_entry_for_test(&guest_a).await);
    assert!(runtime
        .provider_principal_for_test(&guest_a)
        .await
        .is_none());
    assert!(!component.guest_holds_grant(&guest_a.id, "grant-a").await);
    assert!(
        !component.testing_read_noted(&guest_a.id, "grant-a").await,
        "the seeded read was still recorded"
    );
    assert!(component
        .read_v2_frame(None, guest_a.id.as_str())
        .await
        .is_none());
    let RequestStatus::Denied { reason, settled_by } =
        pending_store.get_request(&pending_id).await.unwrap().status
    else {
        panic!("the pending request was not denied");
    };
    assert_eq!(settled_by, Settler::Runtime);
    let denials = || {
        audit
            .recent_events(usize::MAX)
            .into_iter()
            .filter(|event| {
                matches!(event, AuditEvent::CapabilityDenied { request_id, .. } if request_id == &pending_id)
            })
            .count()
    };
    assert_eq!(denials(), 1);
    let denied_reason = reason;
    let stops = || {
        audit
            .recent_events(usize::MAX)
            .into_iter()
            .filter(|event| {
                matches!(event, AuditEvent::CapsuleStop { capsule_id, .. } if capsule_id == guest_a.id.as_str())
            })
            .count()
    };
    assert_eq!(stops(), 1);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(stops(), 1, "the end audited a second stop");
    assert_eq!(denials(), 1, "the end denied the request twice");
    let RequestStatus::Denied { reason, settled_by } =
        pending_store.get_request(&pending_id).await.unwrap().status
    else {
        panic!("the pending request was not denied");
    };
    assert_eq!(settled_by, Settler::Runtime);
    assert_eq!(reason, denied_reason);

    let folder_c = place(&data, &key, "stay-c", &stay_bytes, true);
    let before_c = super::super::worker_load_installed_tests::children();
    let guest_c = started(&runtime, &folder_c).await;
    until_running(&runtime, guest_c.id.as_str()).await;
    let child_c = born(&before_c);
    assert_eq!(child_c.len(), 1, "{child_c:?}");
    assert_eq!(transfers(), child_c);
    assert!(born(&before).contains(&only_b[0]));
    runtime
        .stop_capsule_by_id(guest_b.id.as_str())
        .await
        .unwrap();
    let ended = until_ended(&runtime, guest_b.id.as_str()).await;
    assert_eq!(ended.status, CAPSULE_STOPPED, "{ended:?}");
    assert_eq!(super::super::worker_load_home::REAPED.take(), [0]);
    runtime
        .stop_capsule_by_id(guest_c.id.as_str())
        .await
        .unwrap();
    until_ended(&runtime, guest_c.id.as_str()).await;

    let folder_d = place(&data, &key, "stay-d", &stay_bytes, true);
    let before_d = super::super::worker_load_installed_tests::children();
    let index_d = runtime.worker_control_len_for_test();
    let guest_d = started(&runtime, &folder_d).await;
    until_running(&runtime, guest_d.id.as_str()).await;
    let child_d = born(&before_d);
    assert_eq!(child_d.len(), 1, "{child_d:?}");
    assert_eq!(transfers(), child_d);
    let (_, interrupt) = runtime.worker_control_for_test(index_d);
    interrupt.notify_one();
    let ended = until_ended(&runtime, guest_d.id.as_str()).await;
    let cause = ended.cause.clone();
    assert_eq!(ended.status, CAPSULE_FAILED, "{ended:?}");
    let again = runtime
        .stop_capsule_by_id(guest_d.id.as_str())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(again.cause, cause, "a late stop renamed the end");

    let spin = spinning_guest(false);
    let before_spin_a = super::super::worker_load_installed_tests::children();
    let folder_spin = place(&data, &key, "spin-a", &spin, false);
    let sees = runtime.arm_watch_pause_for_test("sees-stop");
    let outcome = runtime.arm_watch_pause_for_test("outcome");
    let ready_end = runtime.arm_watch_pause_for_test("outcome-ready");
    let guest_spin = started(&runtime, &folder_spin).await;
    sees.entered.notified().await;
    let row = runtime.get_capsule(guest_spin.id.as_str()).await.unwrap();
    assert_eq!(row.status, CAPSULE_STARTING);
    assert!(row.ended_at.is_none());
    runtime
        .prepare_stop_target_for_test(guest_spin.id.as_str())
        .await;
    sees.release.notify_one();
    outcome.entered.notified().await;
    let row = runtime.get_capsule(guest_spin.id.as_str()).await.unwrap();
    assert_eq!(row.status, CAPSULE_RUNNING, "{row:?}");
    outcome.release.notify_one();
    until_running(&runtime, guest_spin.id.as_str()).await;
    let child_spin_a = born(&before_spin_a);
    assert_eq!(child_spin_a.len(), 1, "{child_spin_a:?}");
    assert_eq!(transfers(), child_spin_a);
    let before_spin = super::super::worker_load_installed_tests::children();
    let folder_spin_b = place(&data, &key, "spin-b", &spin, false);
    let guest_spin_b = started(&runtime, &folder_spin_b).await;
    until_running(&runtime, guest_spin_b.id.as_str()).await;
    let spun = born(&before_spin);
    assert_eq!(spun.len(), 1, "{spun:?}");
    assert_eq!(transfers(), spun);
    let mut stopping = std::pin::pin!(runtime.stop_capsule_by_id(guest_spin.id.as_str()));
    tokio::select! {
        biased;
        _ = ready_end.entered.notified() => {}
        result = &mut stopping => panic!("stop finished before the outcome gate: {result:?}"),
    }
    let row = runtime.get_capsule(guest_spin.id.as_str()).await.unwrap();
    assert!(row.ended_at.is_none(), "{row:?}");
    ready_end.release.notify_one();
    stopping.await.unwrap();
    let ended = until_ended(&runtime, guest_spin.id.as_str()).await;
    assert_eq!(ended.status, CAPSULE_STOPPED, "{ended:?}");
    runtime
        .stop_capsule_by_id(guest_spin_b.id.as_str())
        .await
        .unwrap();
    until_ended(&runtime, guest_spin_b.id.as_str()).await;

    let (entered, release) = ComponentProvider::testing_arm_worker_ready();
    let mut waiting = std::pin::pin!(entered.notified());
    let folder_gap = place(&data, &key, "gap", &stay_bytes, true);
    let mut starting =
        std::pin::pin!(runtime.start_local_with_signer(&folder_gap, Vec::new(), None, None, None,));
    let gap = tokio::select! {
        biased;
        result = &mut starting => result.expect("gap start"),
        _ = &mut waiting => panic!("ready before the handle"),
    };
    tokio::time::timeout(Duration::from_secs(15), waiting)
        .await
        .expect("ready hold");
    stays_starting(&runtime, gap.0.id.as_str()).await;
    let mut stopping = std::pin::pin!(runtime.stop_capsule_by_id(gap.0.id.as_str()));
    tokio::select! {
        biased;
        _ = tokio::time::sleep(Duration::from_millis(200)) => {}
        result = &mut stopping => panic!("stop finished inside the ready hold: {result:?}"),
    }
    release.notify_one();
    stopping.await.unwrap();
    let ended = until_ended(&runtime, gap.0.id.as_str()).await;
    assert_ne!(ended.status, CAPSULE_RUNNING);
    assert!(ended.ended_at.is_some());

    let folder_swap = place(&data, &key, "swapped", &stay_bytes, true);
    let entry = folder_swap.join("app.component.wasm");
    let _ = super::super::worker_load_home::take_acknowledged_digests();
    let before_engine = engine_entries();
    let swapped = runtime
        .select_component(
            &folder_swap,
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
    let admitted: [u8; 32] = Sha256::digest(&stay_bytes).into();
    let replaced: [u8; 32] = Sha256::digest(b"replaced").into();
    assert_ne!(admitted, replaced);
    assert_eq!(
        super::super::worker_load_home::take_acknowledged_digests(),
        vec![admitted],
        "the worker did not acknowledge the bytes it was given"
    );
    assert_eq!(std::fs::read(&entry).unwrap(), b"replaced");
    assert_ne!(
        super::super::hash_content(b"replaced"),
        super::super::hash_content(&stay_bytes)
    );
    assert_eq!(engine_entries(), before_engine);
    runtime
        .stop_capsule_by_id(swapped.0.id.as_str())
        .await
        .unwrap();
    until_ended(&runtime, swapped.0.id.as_str()).await;

    let folder_drop = place(&data, &key, "dropped", &stay_bytes, true);
    let dropped = std::thread::scope(|scope| {
        scope
            .spawn(|| {
                let local = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                let handle = local.block_on(async {
                    let guest = started(&runtime, &folder_drop).await;
                    until_running(&runtime, guest.id.as_str()).await;
                    guest
                });
                drop(local);
                handle
            })
            .join()
            .unwrap()
    });
    let ended = until_ended(&runtime, dropped.id.as_str()).await;
    assert_eq!(ended.status, CAPSULE_FAILED, "{ended:?}");
    assert_eq!(ended.cause.as_deref(), Some(super::super::CAUSE_TASK_LOST));

    let before_phase = super::super::worker_load_installed_tests::children();
    let launcher = super::super::worker_load_home::arm_load_phase("launcher-ready");
    let loaded = super::super::worker_load_home::arm_load_phase("loaded");
    let folder_phase = place(&data, &key, "phases", &stay_bytes, true);
    let mut launcher_wait = std::pin::pin!(launcher.entered.notified());
    let mut loaded_wait = std::pin::pin!(loaded.entered.notified());
    let mut starting = std::pin::pin!(runtime.start_local_with_signer(
        &folder_phase,
        Vec::new(),
        None,
        None,
        None,
    ));
    let phase = tokio::select! {
        biased;
        result = &mut starting => result.expect("phase start"),
        _ = &mut launcher_wait => panic!("launcher-ready before the handle"),
        _ = &mut loaded_wait => panic!("loaded before the handle"),
    };
    tokio::time::timeout(Duration::from_secs(15), launcher_wait)
        .await
        .expect("launcher-ready hold");
    let phase_child = born(&before_phase);
    assert_eq!(phase_child.len(), 1, "{phase_child:?}");
    stays_starting(&runtime, phase.0.id.as_str()).await;
    launcher.release.notify_one();
    tokio::time::timeout(Duration::from_secs(15), loaded_wait)
        .await
        .expect("loaded hold");
    assert_eq!(born(&before_phase), phase_child);
    stays_starting(&runtime, phase.0.id.as_str()).await;
    loaded.release.notify_one();
    until_running(&runtime, phase.0.id.as_str()).await;
    runtime
        .stop_capsule_by_id(phase.0.id.as_str())
        .await
        .unwrap();
    until_ended(&runtime, phase.0.id.as_str()).await;

    let before_early = super::super::worker_load_installed_tests::children();
    let early_loaded = super::super::worker_load_home::arm_load_phase("loaded");
    let mut early_wait = std::pin::pin!(early_loaded.entered.notified());
    let folder_early = place(&data, &key, "early-loss", &stay_bytes, true);
    let mut starting = std::pin::pin!(runtime.start_local_with_signer(
        &folder_early,
        Vec::new(),
        None,
        None,
        None,
    ));
    let early = tokio::select! {
        biased;
        result = &mut starting => result.expect("early start"),
        _ = &mut early_wait => panic!("loaded before the handle"),
    };
    tokio::time::timeout(Duration::from_secs(15), early_wait)
        .await
        .expect("loaded hold");
    stays_starting(&runtime, early.0.id.as_str()).await;
    let early_child = born(&before_early);
    assert_eq!(early_child.len(), 1, "{early_child:?}");
    kill_child(early_child[0]);
    early_loaded.release.notify_one();
    let ended = ended_without_running(&runtime, early.0.id.as_str()).await;
    assert_eq!(ended.status, CAPSULE_FAILED, "{ended:?}");

    let before_race = super::super::worker_load_installed_tests::children();
    let publish = runtime.arm_watch_pause_for_test("publish");
    let folder_race = place(&data, &key, "publish-race", &stay_bytes, true);
    let race = started(&runtime, &folder_race).await;
    tokio::time::timeout(Duration::from_secs(15), publish.entered.notified())
        .await
        .expect("publish hold");
    let row = runtime.get_capsule(race.id.as_str()).await.unwrap();
    assert_eq!(row.status, CAPSULE_STARTING, "{row:?}");
    let race_child = born(&before_race);
    assert_eq!(race_child.len(), 1, "{race_child:?}");
    kill_child(race_child[0]);
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if exit_observed(&runtime, race.id.as_str()) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the exit was not observed before publication");
    let row = runtime.get_capsule(race.id.as_str()).await.unwrap();
    assert_ne!(row.status, CAPSULE_RUNNING, "{row:?}");
    publish.release.notify_one();
    let ended = ended_without_running(&runtime, race.id.as_str()).await;
    assert_eq!(ended.status, CAPSULE_FAILED, "{ended:?}");

    let publish = runtime.arm_watch_pause_for_test("publish");
    let folder_deadline = place(&data, &key, "start-deadline", &spinning_guest(false), false);
    let deadline = started(&runtime, &folder_deadline).await;
    tokio::time::timeout(Duration::from_secs(15), publish.entered.notified())
        .await
        .expect("publish hold");
    let row = runtime.get_capsule(deadline.id.as_str()).await.unwrap();
    assert_eq!(row.status, CAPSULE_STARTING, "{row:?}");
    let registry = runtime.running_capsules.write().await;
    publish.release.notify_one();
    tokio::time::sleep(Runtime::WORKER_START_DEADLINE + Duration::from_secs(2)).await;
    drop(registry);
    let ended = until_ended(&runtime, deadline.id.as_str()).await;
    assert_eq!(ended.status, CAPSULE_STOPPED, "{ended:?}");
    assert!(
        ended
            .cause
            .as_deref()
            .is_some_and(|cause| cause.contains(Runtime::WORKER_START_DEADLINE_REASON)),
        "{ended:?}"
    );

    let quiet_worker = place(&data, &key, "quiet-worker", &quiet_component(), false);
    let natural = started(&runtime, &quiet_worker).await;
    let ended = until_ended(&runtime, natural.id.as_str()).await;
    assert_eq!(ended.status, CAPSULE_STOPPED, "{ended:?}");
    assert_eq!(ended.cause.as_deref(), Some(CAUSE_COMPLETED));
}
