//! Child-count proof for the installed worker.
//! The same source compiles on the parent. There the starts stay local, so the
//! child count fails. Here `ELASTOS_TEST_WORKER_STARTS` selects the worker.
use super::{
    component_manifest_json, component_runtime, elastos_bus_v2_wit_sha256, spin_component,
    v2_home_bytes, CAPSULE_RUNNING, ELASTOS_BUS_V2_CONTRACT,
};
use elastos_runtime::provider::bridge::take_worker_transfers;
use elastos_runtime::signature::{sign_capsule, SigningKey};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::Duration;

const ISOLATED: &str =
    "runtime::tests::worker_red_tests::installed_residents_are_separate_children";

fn child_pids() -> Vec<u32> {
    let mut probe = std::process::Command::new("ps");
    probe
        .args(["-axo", "pid=,ppid="])
        .stdout(std::process::Stdio::piped());
    let probe = probe.spawn().unwrap();
    let probe_id = probe.id();
    let output = probe.wait_with_output().unwrap();
    assert!(output.status.success());
    let me = std::process::id();
    let mut pids = Vec::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let mut cols = line.split_whitespace();
        let Some(pid) = cols.next().and_then(|text| text.parse::<u32>().ok()) else {
            continue;
        };
        let Some(ppid) = cols.next().and_then(|text| text.parse::<u32>().ok()) else {
            continue;
        };
        if ppid == me && pid != probe_id {
            pids.push(pid);
        }
    }
    pids.sort_unstable();
    pids
}

fn born(before: &[u32]) -> Vec<u32> {
    let mut live: Vec<_> = child_pids()
        .into_iter()
        .filter(|pid| !before.contains(pid))
        .collect();
    live.sort_unstable();
    live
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

fn install_worker(data: &Path, bytes: &[u8], key: SigningKey) {
    const WORKER: &str = "elastos-component-worker";
    let path = format!("bin/{WORKER}");
    std::fs::create_dir_all(data.join("bin")).unwrap();
    crate::test_support::write_from_child(&data.join(&path), bytes, 0o700);
    let platform = crate::setup::detect_platform();
    let mut template: Value =
        serde_json::from_str(include_str!("../../../../../../components.json")).unwrap();
    let mut worker = template["external"][WORKER].take();
    let mut info = worker["platforms"][&platform].take();
    info["checksum"] = json!(format!("sha256:{:x}", Sha256::digest(bytes)));
    info["cid"] = json!(crate::setup::catalog_head_cid(bytes).unwrap());
    info["size"] = json!(bytes.len());
    worker["platforms"] = json!({(platform): info});
    worker["version"] = json!("0.1.0");
    let components = serde_json::to_vec(&json!({
        "external": {(WORKER): worker}, "capsules": {}, "profiles": {}
    }))
    .unwrap();
    std::fs::write(data.join("components.json"), &components).unwrap();
    let records = crate::capsule_record::records_matching_components(&components, &key);
    crate::installed_release::tests::sign_fixture_release(data, Some(records), key);
    let dir = data.join("capsules").join(WORKER);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("capsule.json"),
        include_bytes!("../../../../../../capsules/elastos-component-worker/capsule.json"),
    )
    .unwrap();
}

fn place(data: &Path, key: &SigningKey, name: &str, bytes: &[u8], v2: bool) -> PathBuf {
    let folder = data.join(name);
    std::fs::create_dir_all(&folder).unwrap();
    let mut manifest: super::CapsuleManifest =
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

async fn until_running(runtime: &super::Runtime, id: &str) {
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

async fn one_child(runtime: &super::Runtime, folder: &Path) -> (super::CapsuleHandle, u32) {
    let before = child_pids();
    let _ = take_worker_transfers();
    let (handle, _) = runtime
        .start_local_with_signer(folder, Vec::new(), None, None, None)
        .await
        .unwrap();
    until_running(runtime, handle.id.as_str()).await;
    let kids = wait_born(&before, 1);
    assert_eq!(kids.len(), 1, "{kids:?}");
    let mut transferred = take_worker_transfers();
    transferred.sort_unstable();
    assert_eq!(transferred, kids, "the channel owner is not that child");
    (handle, kids[0])
}

#[tokio::test]
async fn installed_residents_are_separate_children() {
    if !crate::binaries::run_isolated(ISOLATED) {
        return;
    }
    std::env::set_var("ELASTOS_TEST_WORKER_STARTS", "1");
    let (runtime, home) = component_runtime().await;
    let data = home.path().canonicalize().unwrap();
    let raw: [u8; 32] = rand::random();
    let key = SigningKey::from_bytes(&raw);
    let trusted = hex::encode(key.verifying_key().to_bytes());
    install_worker(
        &data,
        super::super::worker_load_installed_tests::worker_binary(),
        SigningKey::from_bytes(&raw),
    );
    runtime
        .configure_capsule_admission(&data, &[trusted], false)
        .await
        .unwrap();

    let stay = v2_home_bytes("stay");
    let folder_a = place(&data, &key, "stay-a", &stay, true);
    let folder_b = place(&data, &key, "stay-b", &stay, true);
    assert_ne!(
        crate::setup::recorded_install_cid(&data, &folder_a).unwrap(),
        crate::setup::recorded_install_cid(&data, &folder_b).unwrap()
    );
    let (guest_a, pid_a) = one_child(&runtime, &folder_a).await;
    let (guest_b, pid_b) = one_child(&runtime, &folder_b).await;
    assert_ne!(pid_a, pid_b);
    assert!(child_pids().contains(&pid_a), "A left when B started");
    runtime
        .stop_capsule_by_id(guest_a.id.as_str())
        .await
        .unwrap();
    runtime
        .stop_capsule_by_id(guest_b.id.as_str())
        .await
        .unwrap();

    let spin = spin_component();
    let folder_spin_a = place(&data, &key, "spin-a", &spin, false);
    let folder_spin_b = place(&data, &key, "spin-b", &spin, false);
    let before = child_pids();
    let spin_a = held_spin(&runtime, &folder_spin_a).await;
    let kids = wait_born(&before, 1);
    assert_eq!(kids.len(), 1, "{kids:?}");
    let pid_spin_a = kids[0];
    let spin_b = held_spin(&runtime, &folder_spin_b).await;
    let kids = wait_born(&before, 2);
    assert_eq!(kids.len(), 2, "{kids:?}");
    assert!(
        kids.contains(&pid_spin_a),
        "spin A left when spin B started"
    );
    let _ = (spin_a, spin_b);
}

async fn held_spin(runtime: &super::Runtime, folder: &Path) -> super::CapsuleHandle {
    let sees = runtime.arm_watch_pause_for_test("sees-stop");
    let (handle, _) = runtime
        .start_local_with_signer(folder, Vec::new(), None, None, None)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(15), sees.entered.notified())
        .await
        .expect("sees-stop");
    runtime
        .prepare_stop_target_for_test(handle.id.as_str())
        .await;
    sees.release.notify_one();
    until_running(runtime, handle.id.as_str()).await;
    handle
}
