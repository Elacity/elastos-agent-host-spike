//! The real Agent Host guest, through ComponentProvider, waits out the
//! owner's approval time. One test millisecond stands for one second: each
//! park is 30ms and the product park is 30s.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use elastos_runtime::capability::{CapabilityManager, CapabilityStore, TokenConstraints};
use elastos_runtime::primitives::audit::AuditLog;
use elastos_runtime::primitives::metrics::MetricsManager;
use elastos_runtime::provider::ProviderRegistry;
use elastos_storage::providers::LocalFSProvider;

struct Host {
    _temp: tempfile::TempDir,
    _home: crate::agents::tests::Home,
    runtime: Arc<crate::runtime::Runtime>,
    manager: Arc<CapabilityManager>,
    store: Arc<elastos_runtime::capability::pending::PendingRequestStore>,
    data_dir: PathBuf,
    folder: PathBuf,
    agent_id: String,
    _providers: Arc<ProviderRegistry>,
}

struct ClockGuard {
    home: PathBuf,
}

impl Drop for ClockGuard {
    fn drop(&mut self) {
        crate::api::gateway::seams::set_plan_park_ms(&self.home, 0);
    }
}

async fn host() -> Host {
    use crate::bundle_admission::tests::key;
    use crate::stage_cmd::bundle_cid;
    let temp = tempfile::tempdir().unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../capsules/agent-host");
    let folder = temp.path().join("agent-host");
    std::fs::create_dir_all(&folder).unwrap();
    let component = std::fs::read(source.join("agent-host.component.wasm")).expect(
        "capsules/agent-host/agent-host.component.wasm is missing; build the component first",
    );
    let mut manifest: elastos_common::CapsuleManifest =
        serde_json::from_slice(&std::fs::read(source.join("capsule.json")).unwrap()).unwrap();
    let publisher = key(108);
    elastos_runtime::signature::sign_capsule(
        &publisher,
        &mut manifest,
        &elastos_runtime::signature::hash_content(&component),
    )
    .unwrap();
    std::fs::write(
        folder.join("capsule.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    std::fs::write(folder.join("agent-host.component.wasm"), &component).unwrap();
    let cid = bundle_cid(&folder).unwrap();
    let (home, agents) = crate::agents::tests::home_with_agents_if_built(1, &cid)
        .expect("the Agent Host wait needs agents built");
    let agent_id = agents.into_iter().next().unwrap();
    let data_dir = home.path().to_path_buf();
    let runtime = Arc::new(crate::runtime::Runtime::with_providers_and_component(
        Arc::new(
            LocalFSProvider::new(temp.path().join("storage"))
                .await
                .unwrap(),
        ),
        Vec::new(),
        Some(Arc::new(
            elastos_compute::providers::ComponentProvider::new(),
        )),
    ));
    runtime
        .configure_capsule_admission(
            &data_dir,
            &[hex::encode(publisher.verifying_key().to_bytes())],
            false,
        )
        .await
        .unwrap();
    let audit_log = Arc::new(AuditLog::new());
    let manager = Arc::new(CapabilityManager::new(
        Arc::new(CapabilityStore::new()),
        audit_log.clone(),
        Arc::new(MetricsManager::new()),
    ));
    let store = Arc::new(elastos_runtime::capability::pending::PendingRequestStore::new(audit_log));
    let providers = Arc::new(ProviderRegistry::new());
    crate::runtime::tests::NoteModel::offer(&providers, &data_dir, &home.owner).await;
    crate::runtime::tests::give_agent_task(&data_dir, &agent_id, "Invite Ana to dinner");
    runtime
        .set_provider_registry(
            providers.clone(),
            manager.clone(),
            store.clone(),
            data_dir.clone(),
        )
        .await;
    Host {
        _temp: temp,
        _home: home,
        runtime,
        manager,
        store,
        data_dir,
        folder,
        agent_id,
        _providers: providers,
    }
}

async fn launch(host: &Host) -> elastos_compute::CapsuleHandle {
    let admission = crate::agent_admission::admit_launch(
        &host.data_dir,
        &host.data_dir,
        Some(crate::agents::tests::OWNER_ID),
        Some(&host.agent_id),
        crate::agent_admission::walk_launch(&host.folder).unwrap(),
    )
    .unwrap()
    .unwrap();
    let started = host
        .runtime
        .run_local_admitted(&host.folder, Vec::new(), admission)
        .await;
    started.expect("the agent starts").0
}

/// The owner says yes to each right that the agent asks for before it hands in
/// its plan: two for its journal, one for plans, one for the task and, where a
/// plan has one step, two for the model.
async fn grant_opening_asks(host: &Host) {
    loop {
        let started = std::time::Instant::now();
        let pending = loop {
            if let Some(request) = host.store.list_pending().await.into_iter().next() {
                break request;
            }
            if crate::runtime::tests::stored_plan_steps(&host.data_dir).is_some() {
                return;
            }
            if started.elapsed() > Duration::from_secs(20) {
                let says = crate::runtime::tests::agent_says(&host.runtime, &host.agent_id).await;
                panic!("the guest did not ask; it says {says}");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        let token = host.manager.grant_for_principal_did(
            pending.session_id.as_str(),
            host.runtime
                .bridge_principal_did(pending.session_id.as_str()),
            pending.resource.clone(),
            pending.action,
            TokenConstraints::default(),
            None,
        );
        host.store
            .grant_request(
                pending.id.as_str(),
                token,
                elastos_runtime::capability::pending::GrantDuration::Session,
            )
            .await
            .unwrap();
    }
}

/// The stored steps of the plan, in their order.
fn plan_records(data_dir: &Path) -> Vec<serde_json::Value> {
    let files = std::fs::read_dir(data_dir.join("inspect-actions")).unwrap();
    let mut steps: Vec<serde_json::Value> = files
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|end| end == "json"))
        .map(|entry| serde_json::from_slice(&std::fs::read(entry.path()).unwrap()).unwrap())
        .collect();
    steps.sort_by_key(|step| step["part"]["number"].as_u64());
    steps
}

/// Settles all steps after approval and only the first step after refusal.
fn settle(data_dir: &Path, status: &str) {
    let mut steps = plan_records(data_dir);
    assert!(!steps.is_empty(), "the guest did not store a plan");
    if status != "completed" {
        steps.truncate(1);
    }
    for record in steps {
        assert_eq!(record["status"], "pending", "{record}");
        let request_id = record["request_id"].as_str().expect("request id");
        super::super::gateway_inspect_actions::settle_plan_through_dispatch_for_test(
            data_dir,
            request_id,
            status,
            serde_json::json!({"status": "ok", "data": {"done": true}}),
        )
        .expect("the approval route settles the plan");
    }
}

/// The agent's own screen, once it says this.
async fn screen(host: &Host, guest: &elastos_compute::CapsuleHandle, words: &str) -> String {
    crate::runtime::tests::agent_screen_with(&host.runtime, &host.agent_id, guest, words).await
}

/// The shipped agent's own plan, once its owner approved it: Home writes the
/// document, the agent says so, and its owner finds and reads it.
#[tokio::test]
#[ignore = "loads capsules/agent-host/agent-host.component.wasm; run capsules/agent-host/run-e2e.sh"]
async fn the_real_guests_approved_plan_is_a_document_that_its_owner_reads() {
    use super::agent_plan::{agent_plan_state, dispatch_context, set_approved};
    let host = host().await;
    let (data_dir, agent) = (&host.data_dir, &host.agent_id);
    let root =
        crate::auth::principal_stored_localhost_root(Some(data_dir.as_path()), agent).unwrap();
    let names = || crate::object_store::agent_document_names(data_dir, &root).unwrap();
    let guest = launch(&host).await;
    // The owner's Start binds the run to its plans. The start of these tests does not.
    host.runtime.bind_plan_instance(&guest.id.0, agent);
    grant_opening_asks(&host).await;
    screen(&host, &guest, "a plan in Inbox").await;
    assert_eq!(names(), ["task.txt"], "a document came before the yes");
    for step in plan_records(data_dir) {
        let id = step["request_id"].as_str().unwrap();
        set_approved(data_dir, id);
        super::super::gateway_inspect_actions::dispatch_approved_agent_plan(
            &agent_plan_state(data_dir),
            &dispatch_context(crate::agents::tests::OWNER_ID),
            id,
        )
        .await
        .unwrap();
    }
    for step in plan_records(data_dir) {
        assert_eq!(step["status"], "completed", "{}", step["result"]);
    }
    let says = screen(&host, &guest, "answer.md is written").await;
    assert!(
        says.contains("Open “Task and documents” in System under Agents to read it."),
        "{says}"
    );
    assert_eq!(names(), ["answer.md", "task.txt"]);
    let uri = format!("{root}/Documents/answer.md");
    let path = elastos_common::localhost::rooted_localhost_fs_path(data_dir, &uri).unwrap();
    let document =
        crate::object_store::read_protected_agent_document(data_dir, agent, &root, &uri, &path)
            .unwrap();
    assert_eq!(document, b"Dear Ana, come at six.");
    host.runtime.stop(&guest).await.unwrap();
}

/// Approval at 31s and at 100s, denial at 45s, and the named limit.
/// Short clocks: 1ms is 1s of the 300s the owner has.
/// The park itself stays long, so only the product notify ends it.
#[tokio::test]
#[ignore = "loads capsules/agent-host/agent-host.component.wasm; run capsules/agent-host/run-e2e.sh"]
async fn the_real_guest_waits_out_the_owner_approval_time() {
    for (owner_ms, status, told) in [
        (31, "completed", "answer.md is written"),
        (100, "completed", "answer.md is written"),
        (45, "denied", "You said no to my plan"),
    ] {
        let host = host().await;
        let _clock = ClockGuard {
            home: host.data_dir.clone(),
        };
        crate::api::gateway::seams::set_plan_park_ms(&host.data_dir, 120_000);
        let guest = launch(&host).await;
        grant_opening_asks(&host).await;
        tokio::time::sleep(Duration::from_millis(owner_ms)).await;
        let waiting = screen(&host, &guest, "a plan in Inbox").await;
        assert!(
            !waiting.contains(told),
            "the guest ended before the {owner_ms}s decision"
        );
        settle(&host.data_dir, status);
        screen(&host, &guest, told).await;
        host.runtime.stop(&guest).await.unwrap();
    }
    let host = host().await;
    let _clock = ClockGuard {
        home: host.data_dir.clone(),
    };
    crate::api::gateway::seams::set_plan_park_ms(&host.data_dir, 30);
    let guest = launch(&host).await;
    grant_opening_asks(&host).await;
    let ended = screen(&host, &guest, "Nobody answered my plan in time").await;
    assert!(
        ended.contains("answer.md was not written"),
        "the guest did not name its limit: {ended}"
    );
    host.runtime.stop(&guest).await.unwrap();
}
