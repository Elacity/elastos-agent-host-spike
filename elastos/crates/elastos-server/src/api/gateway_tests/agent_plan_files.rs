//! A plan that names files of the owner: the card, the yes, and each refusal.

use super::*;

const REPORT_A: &str = "localhost://Users/self/Documents/Q4/report-a.txt";
const REPORT_B: &str = "localhost://Users/self/Documents/Q4/report-b.txt";
const REPORT_C: &str = "localhost://Users/self/Documents/Q4/report-c.txt";

fn read_owner(path: &str) -> serde_json::Value {
    json!({ "steps": [{ "scheme": "localhost", "operation": "read", "request": { "path": path } }] })
}

fn plant_owner_file(dir: &Path, owner: &str, rest: &str, bytes: &[u8]) -> std::path::PathBuf {
    let root = crate::auth::principal_stored_localhost_root(Some(dir), owner).unwrap();
    let uri = format!("{root}/{rest}");
    let path = elastos_common::localhost::rooted_localhost_fs_path(dir, &uri).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    crate::auth::write_principal_root_object(dir, owner, &root, &uri, &path, bytes).unwrap();
    path
}

fn owner_disk(dir: &Path, owner: &str, rest: &str) -> std::path::PathBuf {
    let root = crate::auth::principal_stored_localhost_root(Some(dir), owner).unwrap();
    elastos_common::localhost::rooted_localhost_fs_path(dir, &format!("{root}/{rest}")).unwrap()
}

async fn ready_home() -> (tempfile::TempDir, axum::Router, String, String, String) {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(routed_agent_plan_state(dir.path()).await);
    let owner = passkey_authority(dir.path());
    let agent = crate::agents::tests::plant_for_dispatch(
        dir.path(),
        &owner.principal_id,
        &owner.principal_id,
    );
    let token = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &owner);
    (dir, app, owner.principal_id, agent, token)
}

async fn approve_one(
    dir: &Path,
    app: &axum::Router,
    token: &str,
    id: &str,
) -> (StatusCode, String) {
    let card = owner_card(app, token, id).await;
    let passkey = step_up_token_for_app_context(
        dir,
        INBOX_CAPSULE_ID,
        token,
        "agent_plan.approve",
        &json!({"request_id": id}),
    );
    post_action(
        app,
        token,
        approve_body(id, &card["request_binding"], Some(&passkey)),
    )
    .await
}

/// What the record of a read of an owner's file keeps: how long it was.
fn assert_read(record: &serde_json::Value, bytes: &[u8]) {
    assert_eq!(record["status"], "completed", "{record}");
    assert_eq!(
        record["result"],
        json!({"status": "ok", "data": {"size": bytes.len()}}),
        "{record}"
    );
}

/// The forms in which a record could hold `text`.
fn forms_of(text: &str) -> Vec<String> {
    use base64::Engine as _;
    let bytes: Vec<String> = text.bytes().map(|byte| byte.to_string()).collect();
    vec![
        text.to_string(),
        bytes.join(","),
        base64::engine::general_purpose::STANDARD.encode(text),
        base64::engine::general_purpose::STANDARD_NO_PAD.encode(text),
        hex::encode(text),
    ]
}

/// Fails when any file below `dir` holds `text` in the clear.
pub(super) fn assert_nowhere(dir: &Path, text: &str) {
    let forms = forms_of(text);
    let mut folders = vec![dir.to_path_buf()];
    let mut seen = 0;
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let entry = entry.unwrap();
            let kind = entry.file_type().unwrap();
            if kind.is_dir() {
                folders.push(entry.path());
                continue;
            }
            if !kind.is_file() {
                continue;
            }
            let bytes = match std::fs::read(entry.path()) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => panic!("{}: {error}", entry.path().display()),
            };
            seen += 1;
            let held = String::from_utf8_lossy(&bytes);
            let squeezed: String = held.chars().filter(|c| !c.is_whitespace()).collect();
            for form in &forms {
                assert!(
                    !held.contains(form.as_str()) && !squeezed.contains(form.as_str()),
                    "{} holds {form}",
                    entry.path().display()
                );
            }
        }
    }
    assert!(seen > 0);
}

async fn wait_status(dir: &Path, id: &str, status: &str) {
    let reached = async {
        loop {
            if read_record(dir, id)["status"] == status {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(15), reached)
        .await
        .unwrap_or_else(|_| panic!("{id} is {}", read_record(dir, id)));
}

fn owner_bytes(dir: &Path, owner: &str, rest: &str) -> Vec<u8> {
    let root = crate::auth::principal_stored_localhost_root(Some(dir), owner).unwrap();
    let uri = format!("{root}/{rest}");
    let path = elastos_common::localhost::rooted_localhost_fs_path(dir, &uri).unwrap();
    crate::auth::read_principal_root_object(dir, owner, &root, &uri, &path).unwrap()
}

#[tokio::test]
async fn a_plan_reads_the_owners_named_file_after_the_yes() {
    let (dir, app, owner, agent, token) = ready_home().await;
    plant_owner_file(
        dir.path(),
        &owner,
        "Documents/Q4/report-a.txt",
        b"Sales rose.",
    );
    let created = submit(dir.path(), &owner, &agent, read_owner(REPORT_A), 201);
    let id = created["request_id"].as_str().unwrap();
    // The agent's own list of rights holds no file of the owner.
    crate::resource_bridge::narrow_agent_plan_manifest_for_test(id);
    let card = owner_card(&app, &token, id).await;
    let body = card["body"].as_str().unwrap();
    assert!(
        body.contains(r#"Reads: "report-a.txt" in Documents/Q4"#),
        "{body}"
    );
    let (status, answer) = approve_one(dir.path(), &app, &token, id).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let record = read_record(dir.path(), id);
    assert_eq!(record["status"], "completed", "{record}");
    assert_read(&record, b"Sales rose.");
    assert_nowhere(dir.path(), "Sales rose.");
}

#[test]
fn a_plan_that_names_a_computer_path_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let agent = crate::agents::tests::plant_for_dispatch(
        dir.path(),
        &owner.principal_id,
        &owner.principal_id,
    );
    let err = submit_pending_agent_plan(
        dir.path(),
        &owner.principal_id,
        &agent,
        "capsule:agent-host",
        "session:agent-1",
        &read_owner("/Users/alice/Documents/Q4/report-a.txt"),
        crate::auth::now_ts(),
    )
    .unwrap_err();
    assert!(
        err.to_string()
            .contains("an agent plan names a file as Home names it"),
        "{err}"
    );
}

#[tokio::test]
async fn a_third_file_is_refused_after_the_yes_to_two() {
    let (dir, app, owner, agent, token) = ready_home().await;
    plant_owner_file(dir.path(), &owner, "Documents/Q4/report-a.txt", b"A");
    plant_owner_file(dir.path(), &owner, "Documents/Q4/report-b.txt", b"B");
    plant_owner_file(dir.path(), &owner, "Documents/Q4/report-c.txt", b"C");
    let plan = json!({ "steps": [
        { "scheme": "localhost", "operation": "read", "request": { "path": REPORT_A } },
        { "scheme": "localhost", "operation": "read", "request": { "path": REPORT_B } },
    ]});
    let created = submit_pending_agent_plan(
        dir.path(),
        &owner,
        &agent,
        "capsule:agent-host",
        "session:agent-1",
        &plan,
        crate::auth::now_ts(),
    )
    .unwrap();
    let ids: Vec<String> = created["request_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_str().unwrap().to_string())
        .collect();
    let registry = super::plan_registries()
        .lock()
        .unwrap()
        .get(dir.path())
        .cloned()
        .unwrap();
    let audit = Arc::new(elastos_runtime::primitives::audit::AuditLog::new());
    let manager = Arc::new(elastos_runtime::capability::CapabilityManager::new(
        Arc::new(elastos_runtime::capability::CapabilityStore::new()),
        audit.clone(),
        Arc::new(elastos_runtime::primitives::metrics::MetricsManager::new()),
    ));
    let mut ctx = crate::resource_bridge::BridgeContext {
        provider_registry: registry,
        capability_manager: manager,
        pending_store: Arc::new(
            elastos_runtime::capability::pending::PendingRequestStore::new(audit),
        ),
        capsule_id: "capsule:agent-host".to_string(),
        session_id: "session:agent-1".to_string(),
        principal_did: None,
        principal_id: Some(agent.clone()),
        manifest_capabilities: vec![
            "elastos://availability/*",
            "localhost://UsersAI/*",
            "localhost://Users/*",
        ]
        .into_iter()
        .map(|resource| elastos_common::AuthorityBound {
            resource: resource.to_string(),
            actions: None,
        })
        .collect(),
        data_dir: Some(dir.path().to_path_buf()),
        launch: None,
        model_token_ceiling: Some(16),
        model_budget: None,
        stop: None,
        host_state: None,
        plan_book: None,
    };
    crate::runtime::Runtime::bind_detached_plan_for_test(&mut ctx, "capsule:agent-host", &agent);
    for (id, step) in ids.iter().zip(created["steps"].as_array().unwrap()) {
        crate::resource_bridge::retain_agent_plan_dispatch_authority(id, &owner, &ctx, step)
            .unwrap();
    }
    let cards = agent_plan_cards(&app, &token).await;
    assert_eq!(cards.len(), 1, "{cards:?}");
    let body = cards[0]["body"].as_str().unwrap();
    assert!(body.contains("report-a.txt"), "{body}");
    assert!(body.contains("report-b.txt"), "{body}");
    assert!(!body.contains("report-c.txt"), "{body}");
    let first = cards[0]["step_bindings"][0]["request_id"].as_str().unwrap();
    let passkey = step_up_token_for_app_context(
        dir.path(),
        INBOX_CAPSULE_ID,
        &token,
        "agent_plan.approve",
        &json!({"request_id": first, "steps": ids}),
    );
    let (status, answer) = post_action(
        &app,
        &token,
        json!({
            "action_id": format!("agent-plan-approve-all:{first}"),
            "request_binding": cards[0]["step_bindings"],
            "step_up_token": passkey,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    for id in &ids {
        wait_status(dir.path(), id, "completed").await;
    }
    let third = submit(dir.path(), &owner, &agent, read_owner(REPORT_C), 203);
    let third_id = third["request_id"].as_str().unwrap();
    assert_eq!(read_record(dir.path(), third_id)["status"], "pending");
    assert_eq!(
        owner_bytes(dir.path(), &owner, "Documents/Q4/report-c.txt"),
        b"C"
    );
}

#[tokio::test]
async fn a_name_changed_after_the_yes_is_refused() {
    let (dir, app, owner, agent, token) = ready_home().await;
    plant_owner_file(dir.path(), &owner, "Documents/Q4/report-a.txt", b"A");
    plant_owner_file(dir.path(), &owner, "Documents/Q4/report-c.txt", b"C");
    let created = submit(dir.path(), &owner, &agent, read_owner(REPORT_A), 204);
    let id = created["request_id"].as_str().unwrap().to_string();
    owner_card(&app, &token, &id).await;
    set_approved(dir.path(), &id);
    let mut stored = read_record(dir.path(), &id);
    stored["request"]["request"]["path"] = json!(REPORT_C);
    write_record(dir.path(), &id, &stored);
    let state = routed_agent_plan_state(dir.path()).await;
    let _ =
        crate::api::gateway::dispatch_approved_agent_plan(&state, &dispatch_context(&owner), &id)
            .await;
    let record = read_record(dir.path(), &id);
    assert!(
        matches!(record["status"].as_str(), Some("stale" | "refused")),
        "{record}"
    );
    assert!(record["result"]["data"].is_null(), "{record}");
}

#[tokio::test]
async fn a_folder_that_holds_a_link_is_refused() {
    let (dir, app, owner, agent, token) = ready_home().await;
    let real = plant_owner_file(dir.path(), &owner, "Documents/Q4/report-a.txt", b"A");
    let link = owner_disk(dir.path(), &owner, "Documents/Q4/via-link.txt");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let created = submit(
        dir.path(),
        &owner,
        &agent,
        read_owner("localhost://Users/self/Documents/Q4/via-link.txt"),
        205,
    );
    let id = created["request_id"].as_str().unwrap();
    let (status, answer) = approve_one(dir.path(), &app, &token, id).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let record = read_record(dir.path(), id);
    assert_eq!(record["result"]["code"], "plan_file_link", "{record}");
}

#[tokio::test]
async fn a_file_moved_after_the_yes_is_refused() {
    let (dir, _app, owner, agent, _token) = ready_home().await;
    let path = plant_owner_file(dir.path(), &owner, "Documents/Q4/report-a.txt", b"A");
    plant_owner_file(dir.path(), &owner, "Documents/Q4/report-b.txt", b"B");
    let stays = submit(dir.path(), &owner, &agent, read_owner(REPORT_B), 206);
    let stays = stays["request_id"].as_str().unwrap();
    set_approved(dir.path(), stays);
    let state = routed_agent_plan_state(dir.path()).await;
    crate::api::gateway::dispatch_approved_agent_plan(&state, &dispatch_context(&owner), stays)
        .await
        .unwrap();
    assert_read(&read_record(dir.path(), stays), b"B");
    let created = submit(dir.path(), &owner, &agent, read_owner(REPORT_A), 206);
    let id = created["request_id"].as_str().unwrap();
    set_approved(dir.path(), id);
    std::fs::rename(&path, path.with_file_name("moved-away.txt")).unwrap();
    let state = routed_agent_plan_state(dir.path()).await;
    let _ =
        crate::api::gateway::dispatch_approved_agent_plan(&state, &dispatch_context(&owner), id)
            .await;
    let record = read_record(dir.path(), id);
    assert_eq!(record["result"]["code"], "plan_file_moved", "{record}");
}

#[tokio::test]
async fn a_write_into_a_folder_that_was_moved_is_refused() {
    let (dir, _app, owner, agent, _token) = ready_home().await;
    let path = plant_owner_file(dir.path(), &owner, "Documents/Q4/report-a.txt", b"A");
    let plan = json!({ "steps": [{
        "scheme": "localhost",
        "operation": "write",
        "request": { "path": REPORT_A, "content": [66] },
    }]});
    let created = submit(dir.path(), &owner, &agent, plan, 210);
    let id = created["request_id"].as_str().unwrap();
    set_approved(dir.path(), id);
    let folder = path.parent().unwrap();
    std::fs::rename(folder, folder.with_file_name("Q4-old")).unwrap();
    let state = routed_agent_plan_state(dir.path()).await;
    let _ =
        crate::api::gateway::dispatch_approved_agent_plan(&state, &dispatch_context(&owner), id)
            .await;
    let record = read_record(dir.path(), id);
    assert_eq!(record["result"]["code"], "plan_file_moved", "{record}");
    assert!(!folder.exists());
}

#[tokio::test]
async fn a_third_file_sent_in_the_middle_of_a_plan_is_refused() {
    let (dir, _app, owner, agent, _token) = ready_home().await;
    plant_owner_file(dir.path(), &owner, "Documents/Q4/report-a.txt", b"A");
    plant_owner_file(dir.path(), &owner, "Documents/Q4/report-c.txt", b"C");
    let created = submit(dir.path(), &owner, &agent, read_owner(REPORT_A), 211);
    let id = created["request_id"].as_str().unwrap();
    set_approved(dir.path(), id);
    let third = read_owner(REPORT_C)["steps"][0].clone();
    crate::resource_bridge::fill_in_agent_plan_step(id, third);
    let state = routed_agent_plan_state(dir.path()).await;
    let _ =
        crate::api::gateway::dispatch_approved_agent_plan(&state, &dispatch_context(&owner), id)
            .await;
    let record = read_record(dir.path(), id);
    assert_eq!(record["result"]["code"], "plan_file_not_named", "{record}");
}

#[tokio::test]
async fn a_yes_does_not_survive_home_starting_again() {
    let (dir, _app, owner, agent, _token) = ready_home().await;
    plant_owner_file(dir.path(), &owner, "Documents/Q4/report-a.txt", b"A");
    let created = submit(dir.path(), &owner, &agent, read_owner(REPORT_A), 207);
    let id = created["request_id"].as_str().unwrap();
    set_approved(dir.path(), id);
    super::settle(dir.path());
    let record = read_record(dir.path(), id);
    assert_eq!(record["status"], "unresolved", "{record}");
    let state = routed_agent_plan_state(dir.path()).await;
    let refused =
        crate::api::gateway::dispatch_approved_agent_plan(&state, &dispatch_context(&owner), id)
            .await;
    assert!(refused.is_err(), "{refused:?}");
    assert_eq!(read_record(dir.path(), id)["status"], "unresolved");
}

#[tokio::test]
async fn a_plan_writes_the_owners_named_file_after_the_yes() {
    let (dir, app, owner, agent, token) = ready_home().await;
    plant_owner_file(dir.path(), &owner, "Documents/Q4/keep.txt", b"keep");
    let plan = json!({ "steps": [{
        "scheme": "localhost",
        "operation": "write",
        "request": {
            "path": "localhost://Users/self/Documents/Q4/note.txt",
            "content": [104, 105],
        },
    }]});
    let created = submit(dir.path(), &owner, &agent, plan, 208);
    let id = created["request_id"].as_str().unwrap();
    let card = owner_card(&app, &token, id).await;
    let body = card["body"].as_str().unwrap();
    assert!(
        body.contains(r#"Writes: "note.txt" in Documents/Q4"#),
        "{body}"
    );
    let (status, answer) = approve_one(dir.path(), &app, &token, id).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(read_record(dir.path(), id)["status"], "completed");
    assert_eq!(
        owner_bytes(dir.path(), &owner, "Documents/Q4/note.txt"),
        b"hi"
    );
}

#[tokio::test]
async fn a_folder_that_holds_a_link_beside_the_named_file_is_refused() {
    let (dir, app, owner, agent, token) = ready_home().await;
    let real = plant_owner_file(dir.path(), &owner, "Documents/Q4/report-a.txt", b"A");
    let link = owner_disk(dir.path(), &owner, "Documents/Q4/via-link.txt");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let created = submit(dir.path(), &owner, &agent, read_owner(REPORT_A), 209);
    let id = created["request_id"].as_str().unwrap();
    let (status, answer) = approve_one(dir.path(), &app, &token, id).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let record = read_record(dir.path(), id);
    assert_eq!(record["result"]["code"], "plan_file_link", "{record}");
}

#[tokio::test]
async fn a_later_step_writes_what_the_named_file_held() {
    let (dir, app, owner, agent, token) = ready_home().await;
    plant_owner_file(
        dir.path(),
        &owner,
        "Documents/Q4/report-a.txt",
        b"Sales rose.",
    );
    let plan = json!({ "steps": [
        { "scheme": "localhost", "operation": "read", "request": { "path": REPORT_A } },
        { "scheme": "localhost", "operation": "write", "request": {
            "path": "localhost://UsersAI/self/Documents/from-report.txt",
            "content": { "from_step": 1 },
        }},
    ]});
    let created = submit_pending_agent_plan(
        dir.path(),
        &owner,
        &agent,
        "capsule:agent-host",
        "session:agent-1",
        &plan,
        crate::auth::now_ts(),
    )
    .unwrap();
    let ids: Vec<String> = created["request_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_str().unwrap().to_string())
        .collect();
    let registry = super::plan_registries()
        .lock()
        .unwrap()
        .get(dir.path())
        .cloned()
        .unwrap();
    let audit = Arc::new(elastos_runtime::primitives::audit::AuditLog::new());
    let manager = Arc::new(elastos_runtime::capability::CapabilityManager::new(
        Arc::new(elastos_runtime::capability::CapabilityStore::new()),
        audit.clone(),
        Arc::new(elastos_runtime::primitives::metrics::MetricsManager::new()),
    ));
    let mut ctx = crate::resource_bridge::BridgeContext {
        provider_registry: registry,
        capability_manager: manager,
        pending_store: Arc::new(
            elastos_runtime::capability::pending::PendingRequestStore::new(audit),
        ),
        capsule_id: "capsule:agent-host".to_string(),
        session_id: "session:agent-1".to_string(),
        principal_did: None,
        principal_id: Some(agent.clone()),
        manifest_capabilities: vec![
            "elastos://availability/*",
            "localhost://UsersAI/*",
            "localhost://Users/*",
        ]
        .into_iter()
        .map(|resource| elastos_common::AuthorityBound {
            resource: resource.to_string(),
            actions: None,
        })
        .collect(),
        data_dir: Some(dir.path().to_path_buf()),
        launch: None,
        model_token_ceiling: Some(16),
        model_budget: None,
        stop: None,
        host_state: None,
        plan_book: None,
    };
    crate::runtime::Runtime::bind_detached_plan_for_test(&mut ctx, "capsule:agent-host", &agent);
    for (id, step) in ids.iter().zip(created["steps"].as_array().unwrap()) {
        crate::resource_bridge::retain_agent_plan_dispatch_authority(id, &owner, &ctx, step)
            .unwrap();
    }
    let cards = agent_plan_cards(&app, &token).await;
    let first = cards[0]["step_bindings"][0]["request_id"].as_str().unwrap();
    let passkey = step_up_token_for_app_context(
        dir.path(),
        INBOX_CAPSULE_ID,
        &token,
        "agent_plan.approve",
        &json!({"request_id": first, "steps": ids}),
    );
    let (status, answer) = post_action(
        &app,
        &token,
        json!({
            "action_id": format!("agent-plan-approve-all:{first}"),
            "request_binding": cards[0]["step_bindings"],
            "step_up_token": passkey,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    for id in &ids {
        wait_status(dir.path(), id, "completed").await;
    }
    let root = crate::auth::principal_stored_localhost_root(Some(dir.path()), &agent).unwrap();
    let uri = format!("{root}/Documents/from-report.txt");
    let path = elastos_common::localhost::rooted_localhost_fs_path(dir.path(), &uri).unwrap();
    let written =
        crate::auth::read_principal_root_object(dir.path(), &agent, &root, &uri, &path).unwrap();
    assert_eq!(written, b"Sales rose.");
}

#[tokio::test]
async fn each_copy_holds_the_report_that_its_step_read() {
    let (dir, app, owner, agent, token) = ready_home().await;
    plant_owner_file(
        dir.path(),
        &owner,
        "Documents/Q4/report-a.txt",
        b"Sales rose in March.\n",
    );
    plant_owner_file(
        dir.path(),
        &owner,
        "Documents/Q4/report-b.txt",
        b"Costs fell in April.\n",
    );
    let plan = json!({ "steps": [
        { "scheme": "localhost", "operation": "read", "request": { "path": REPORT_A } },
        { "scheme": "localhost", "operation": "write", "request": {
            "path": "localhost://UsersAI/self/Documents/from-a.txt",
            "content": { "from_step": 1 },
        }},
        { "scheme": "localhost", "operation": "read", "request": { "path": REPORT_B } },
        { "scheme": "localhost", "operation": "write", "request": {
            "path": "localhost://UsersAI/self/Documents/from-b.txt",
            "content": { "from_step": 3 },
        }},
    ]});
    let created = submit_pending_agent_plan(
        dir.path(),
        &owner,
        &agent,
        "capsule:agent-host",
        "session:agent-1",
        &plan,
        crate::auth::now_ts(),
    )
    .unwrap();
    let ids: Vec<String> = created["request_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_str().unwrap().to_string())
        .collect();
    let registry = super::plan_registries()
        .lock()
        .unwrap()
        .get(dir.path())
        .cloned()
        .unwrap();
    let audit = Arc::new(elastos_runtime::primitives::audit::AuditLog::new());
    let manager = Arc::new(elastos_runtime::capability::CapabilityManager::new(
        Arc::new(elastos_runtime::capability::CapabilityStore::new()),
        audit.clone(),
        Arc::new(elastos_runtime::primitives::metrics::MetricsManager::new()),
    ));
    let mut ctx = crate::resource_bridge::BridgeContext {
        provider_registry: registry,
        capability_manager: manager,
        pending_store: Arc::new(
            elastos_runtime::capability::pending::PendingRequestStore::new(audit),
        ),
        capsule_id: "capsule:agent-host".to_string(),
        session_id: "session:agent-1".to_string(),
        principal_did: None,
        principal_id: Some(agent.clone()),
        manifest_capabilities: vec![
            "elastos://availability/*",
            "localhost://UsersAI/*",
            "localhost://Users/*",
        ]
        .into_iter()
        .map(|resource| elastos_common::AuthorityBound {
            resource: resource.to_string(),
            actions: None,
        })
        .collect(),
        data_dir: Some(dir.path().to_path_buf()),
        launch: None,
        model_token_ceiling: Some(16),
        model_budget: None,
        stop: None,
        host_state: None,
        plan_book: None,
    };
    crate::runtime::Runtime::bind_detached_plan_for_test(&mut ctx, "capsule:agent-host", &agent);
    for (id, step) in ids.iter().zip(created["steps"].as_array().unwrap()) {
        crate::resource_bridge::retain_agent_plan_dispatch_authority(id, &owner, &ctx, step)
            .unwrap();
    }
    let cards = agent_plan_cards(&app, &token).await;
    let first = cards[0]["step_bindings"][0]["request_id"].as_str().unwrap();
    let passkey = step_up_token_for_app_context(
        dir.path(),
        INBOX_CAPSULE_ID,
        &token,
        "agent_plan.approve",
        &json!({"request_id": first, "steps": ids}),
    );
    let (status, answer) = post_action(
        &app,
        &token,
        json!({
            "action_id": format!("agent-plan-approve-all:{first}"),
            "request_binding": cards[0]["step_bindings"],
            "step_up_token": passkey,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    for id in &ids {
        wait_status(dir.path(), id, "completed").await;
    }
    let root = crate::auth::principal_stored_localhost_root(Some(dir.path()), &agent).unwrap();
    for (name, held) in [
        ("from-a.txt", b"Sales rose in March.\n".as_slice()),
        ("from-b.txt", b"Costs fell in April.\n".as_slice()),
    ] {
        let uri = format!("{root}/Documents/{name}");
        let path = elastos_common::localhost::rooted_localhost_fs_path(dir.path(), &uri).unwrap();
        let written =
            crate::auth::read_principal_root_object(dir.path(), &agent, &root, &uri, &path)
                .unwrap();
        assert_eq!(written, held, "{name}");
    }
}

const SECRET: &str = "The vault code is 4417-orchid.";
const REPLACED_WORDS: &str = "This file was replaced or changed after the plan was made.";

async fn dispatch(dir: &Path, owner: &str, id: &str) -> anyhow::Result<String> {
    let state = routed_agent_plan_state(dir).await;
    crate::api::gateway::dispatch_approved_agent_plan(&state, &dispatch_context(owner), id).await
}

fn one(dir: &Path, owner: &str, agent: &str, plan: serde_json::Value) -> String {
    let created = submit(dir, owner, agent, plan, 220);
    created["request_id"].as_str().unwrap().to_string()
}

fn write_owner(path: &str, bytes: &[u8]) -> serde_json::Value {
    json!({ "steps": [{ "scheme": "localhost", "operation": "write",
        "request": { "path": path, "content": bytes } }] })
}

#[tokio::test]
async fn no_file_of_home_holds_the_text_of_an_owners_file_after_a_fault() {
    use super::gateway_inspect_actions as plans;
    let (dir, _app, owner, agent, _token) = ready_home().await;
    let dir = dir.path();
    plant_owner_file(dir, &owner, "Documents/Q4/report-a.txt", SECRET.as_bytes());
    assert_nowhere(dir, SECRET);

    // The record write fails once and lands on the next try.
    let id = one(dir, &owner, &agent, read_owner(REPORT_A));
    set_approved(dir, &id);
    plans::arm_plan_settle_fault(dir, &id, "record");
    dispatch(dir, &owner, &id).await.unwrap();
    assert_read(&read_record(dir, &id), SECRET.as_bytes());
    assert_nowhere(dir, SECRET);

    // The audit write fails.
    let id = one(dir, &owner, &agent, read_owner(REPORT_A));
    set_approved(dir, &id);
    plans::arm_plan_settle_fault(dir, &id, "audit");
    dispatch(dir, &owner, &id).await.unwrap();
    assert_read(&read_record(dir, &id), SECRET.as_bytes());
    assert_nowhere(dir, SECRET);

    // No record write lands, and Home starts again.
    let id = one(dir, &owner, &agent, read_owner(REPORT_A));
    set_approved(dir, &id);
    plans::arm_plan_settle_faults(dir, &id, "record", 3);
    assert!(dispatch(dir, &owner, &id).await.is_err());
    assert_nowhere(dir, SECRET);
    super::settle(dir);
    let record = read_record(dir, &id);
    assert_eq!(record["status"], "unresolved", "{record}");
    assert_eq!(
        record["result"]["reason"],
        "a dispatch cannot survive a restart"
    );
    assert_nowhere(dir, SECRET);

    // A panic during the step.
    let (dir, _app, owner, agent, _token) = ready_home().await;
    let dir = dir.path();
    plant_owner_file(dir, &owner, "Documents/Q4/report-a.txt", SECRET.as_bytes());
    let id = one(dir, &owner, &agent, read_owner(REPORT_A));
    set_approved(dir, &id);
    crate::resource_bridge::arm_plan_dispatch_panic(&id);
    let _ = dispatch(dir, &owner, &id).await;
    assert_eq!(read_record(dir, &id)["status"], "unknown");
    assert_nowhere(dir, SECRET);

    // A result without a status, and one that carries the text elsewhere.
    for result in [
        json!({"data": {"content": SECRET.as_bytes(), "text": SECRET}}),
        json!({"status": "ok", "message": SECRET, "reason": SECRET, "code": SECRET,
            "data": {"content": SECRET, "revision": SECRET, "size": SECRET}}),
        json!({"status": SECRET}),
    ] {
        let id = one(dir, &owner, &agent, read_owner(REPORT_A));
        set_approved(dir, &id);
        plans::settle_plan_through_dispatch_for_test(dir, &id, "completed", result).unwrap();
        assert_nowhere(dir, SECRET);
    }
}

#[tokio::test]
async fn a_restart_takes_the_text_out_of_an_older_record() {
    let (dir, _app, owner, agent, _token) = ready_home().await;
    let dir = dir.path();
    plant_owner_file(dir, &owner, "Documents/Q4/report-a.txt", SECRET.as_bytes());
    let id = one(dir, &owner, &agent, read_owner(REPORT_A));
    let mut record = read_record(dir, &id);
    record.as_object_mut().unwrap().remove("owner_files");
    record["status"] = json!("completed");
    record["audit_recorded"] = json!(true);
    record["result"] = json!({"status": "ok",
        "data": {"content": SECRET.as_bytes(), "size": SECRET.len(), "revision": "r"}});
    write_record(dir, &id, &record);
    super::gateway_inspect_actions::rebind_agent_plan_for_test(dir, &id).unwrap();
    // Rebinding went through the store, so put the text back as an older Home left it.
    let mut older = read_record(dir, &id);
    older["result"] = record["result"].clone();
    write_record(dir, &id, &older);
    let told = crate::api::gateway::agent_plan_result_for_requester(
        dir,
        &id,
        &owner,
        &agent,
        "capsule:agent-host",
        "session:agent-1",
    )
    .unwrap();
    assert_eq!(
        told["dispatch_result"],
        json!({"status": "ok", "data": {"size": SECRET.len()}})
    );
    super::settle(dir);
    assert_read(&read_record(dir, &id), SECRET.as_bytes());
    assert_nowhere(dir, SECRET);
    crate::api::gateway::agent_plan_result_for_requester(
        dir,
        &id,
        &owner,
        &agent,
        "capsule:agent-host",
        "session:agent-1",
    )
    .unwrap();
}

#[tokio::test]
async fn a_file_too_long_for_a_plan_is_refused_before_it_is_read() {
    let (dir, _app, owner, agent, _token) = ready_home().await;
    let dir = dir.path();
    let most = vec![b'a'; 16 * 1024];
    plant_owner_file(dir, &owner, "Documents/Q4/report-a.txt", &most);
    let id = one(dir, &owner, &agent, read_owner(REPORT_A));
    set_approved(dir, &id);
    dispatch(dir, &owner, &id).await.unwrap();
    assert_read(&read_record(dir, &id), &most);
    for length in [16 * 1024 + 1, 64 * 1024] {
        plant_owner_file(
            dir,
            &owner,
            "Documents/Q4/report-b.txt",
            &vec![b'b'; length],
        );
        let id = one(dir, &owner, &agent, read_owner(REPORT_B));
        set_approved(dir, &id);
        crate::object_store::take_protected_read_bytes();
        let said = dispatch(dir, &owner, &id).await.unwrap();
        assert_eq!(crate::object_store::take_protected_read_bytes(), 0);
        assert_eq!(said, "This file is too long for a plan.");
        let record = read_record(dir, &id);
        assert_eq!(record["result"]["code"], "plan_file_too_large", "{record}");
    }
}

#[tokio::test]
async fn a_yes_to_a_file_replaced_since_the_card_is_refused() {
    let (dir, app, owner, agent, token) = ready_home().await;
    let dir = dir.path();
    plant_owner_file(dir, &owner, "Documents/Q4/report-a.txt", b"A");
    for plan in [read_owner(REPORT_A), write_owner(REPORT_A, b"C")] {
        let id = one(dir, &owner, &agent, plan);
        let card = owner_card(&app, &token, &id).await;
        let binding = card["request_binding"].to_string();
        assert!(
            card["request_binding"]["preview"]["owner_files"].is_string(),
            "{binding}"
        );
        plant_owner_file(dir, &owner, "Documents/Q4/report-a.txt", b"B");
        let (status, said) = approve_one(dir, &app, &token, &id).await;
        assert_ne!(status, StatusCode::OK, "{said}");
        assert!(said.contains(REPLACED_WORDS), "{said}");
        assert_eq!(read_record(dir, &id)["status"], "pending");
        assert_eq!(owner_bytes(dir, &owner, "Documents/Q4/report-a.txt"), b"B");
        let mut record = read_record(dir, &id);
        record["status"] = json!("denied");
        write_record(dir, &id, &record);
    }
    // A new file whose name was taken meanwhile.
    let id = one(dir, &owner, &agent, write_owner(REPORT_B, b"C"));
    owner_card(&app, &token, &id).await;
    plant_owner_file(dir, &owner, "Documents/Q4/report-b.txt", b"B");
    let (status, said) = approve_one(dir, &app, &token, &id).await;
    assert_ne!(status, StatusCode::OK, "{said}");
    assert!(said.contains(REPLACED_WORDS), "{said}");
}

#[tokio::test]
async fn a_file_or_folder_that_was_never_there_is_said_to_be_missing() {
    let (dir, app, owner, agent, token) = ready_home().await;
    let dir = dir.path();
    plant_owner_file(dir, &owner, "Documents/Q4/report-a.txt", b"A");
    let elsewhere = "localhost://Users/self/Documents/Q4/new/note.txt";
    for plan in [
        read_owner(REPORT_B),
        write_owner(elsewhere, b"C"),
        read_owner(elsewhere),
    ] {
        let id = one(dir, &owner, &agent, plan);
        let (status, said) = approve_one(dir, &app, &token, &id).await;
        assert_eq!(status, StatusCode::OK, "{said}");
        assert!(said.contains("The file is not there."), "{said}");
        let record = read_record(dir, &id);
        assert_eq!(record["result"]["code"], "plan_file_not_there", "{record}");
    }
    assert!(!owner_disk(dir, &owner, "Documents/Q4/new").exists());
    // A file that came after the card is still one that changed.
    let id = one(dir, &owner, &agent, read_owner(REPORT_B));
    owner_card(&app, &token, &id).await;
    plant_owner_file(dir, &owner, "Documents/Q4/report-b.txt", b"B");
    let (status, said) = approve_one(dir, &app, &token, &id).await;
    assert_ne!(status, StatusCode::OK, "{said}");
    assert!(said.contains(REPLACED_WORDS), "{said}");
}

#[tokio::test]
async fn a_file_replaced_during_the_run_is_refused() {
    use crate::resource_bridge::{arm_plan_dispatch_hold, PlanDispatchPoint};
    let (dir, app, owner, agent, token) = ready_home().await;
    let dir = dir.path();
    plant_owner_file(dir, &owner, "Documents/Q4/report-a.txt", b"A");
    for point in [
        PlanDispatchPoint::BeforeCheck,
        PlanDispatchPoint::AfterToken,
        PlanDispatchPoint::InEffect,
    ] {
        for plan in [read_owner(REPORT_A), write_owner(REPORT_A, b"C")] {
            let id = one(dir, &owner, &agent, plan);
            let pause = arm_plan_dispatch_hold(&id, point);
            let replace = async {
                pause.entered.notified().await;
                plant_owner_file(dir, &owner, "Documents/Q4/report-a.txt", b"B");
                pause.release.notify_one();
            };
            let ((status, said), ()) = tokio::join!(approve_one(dir, &app, &token, &id), replace);
            assert_eq!(status, StatusCode::OK, "{said}");
            assert!(said.contains(REPLACED_WORDS), "{point:?}: {said}");
            let record = read_record(dir, &id);
            assert_eq!(
                record["result"]["code"], "plan_file_replaced",
                "{point:?}: {record}"
            );
            assert_eq!(owner_bytes(dir, &owner, "Documents/Q4/report-a.txt"), b"B");
        }
    }
}

#[tokio::test]
async fn a_changed_identity_in_the_record_is_refused() {
    let (dir, _app, owner, agent, _token) = ready_home().await;
    let dir = dir.path();
    plant_owner_file(dir, &owner, "Documents/Q4/report-a.txt", b"A");
    let id = one(dir, &owner, &agent, read_owner(REPORT_A));
    set_approved(dir, &id);
    plant_owner_file(dir, &owner, "Documents/Q4/report-a.txt", b"B");
    let later = one(dir, &owner, &agent, read_owner(REPORT_A));
    let mut record = read_record(dir, &id);
    record["owner_files"]["seen"] = read_record(dir, &later)["owner_files"]["seen"].clone();
    write_record(dir, &id, &record);
    assert!(dispatch(dir, &owner, &id).await.is_err());
    assert_eq!(read_record(dir, &id)["status"], "stale");
}

#[tokio::test]
async fn a_plan_with_an_owners_file_keeps_to_the_two_folders() {
    let (dir, _app, owner, agent, _token) = ready_home().await;
    let dir = dir.path();
    plant_owner_file(dir, &owner, "Documents/Q4/report-a.txt", b"A");
    let read = read_owner(REPORT_A)["steps"][0].clone();
    let write = write_owner(REPORT_A, b"B")["steps"][0].clone();
    let elsewhere = json!({"scheme": "localhost", "operation": "write",
        "request": {"path": "localhost://Local/copy.txt", "content": {"from_step": 1}}});
    for (steps, why) in [
        (json!([read, write]), "only once"),
        (json!([write, read]), "only once"),
        (
            json!([read, elsewhere]),
            "the owner's and the agent's files",
        ),
    ] {
        let refused = submit_pending_agent_plan(
            dir,
            &owner,
            &agent,
            "capsule:agent-host",
            "session:agent-1",
            &json!({ "steps": steps }),
            crate::auth::now_ts(),
        )
        .unwrap_err()
        .to_string();
        assert!(refused.contains(why), "{refused}");
    }
}

/// What the owner reads beside the agent when a plan of two steps ended with
/// the result of `id`.
fn note_of(dir: &Path, owner: &str, agent: &str, id: &str) -> String {
    let ended = read_record(dir, id);
    let own = "localhost://UsersAI/self/Documents/task.txt";
    let plan = json!({ "steps": [ended["request"], read_owner(own)["steps"][0]] });
    let created = submit_pending_agent_plan(
        dir,
        owner,
        agent,
        "capsule:agent-host",
        "session:agent-1",
        &plan,
        crate::auth::now_ts(),
    )
    .unwrap();
    let first = created["request_ids"][0].as_str().unwrap();
    super::gateway_inspect_actions::settle_plan_through_dispatch_for_test(
        dir,
        first,
        "refused",
        ended["result"].clone(),
    )
    .unwrap();
    let notes = super::gateway_inspect_actions::agent_plan_notes(dir, owner);
    for step in created["request_ids"].as_array().unwrap() {
        std::fs::remove_file(record_path(dir, step.as_str().unwrap())).unwrap();
    }
    notes[agent].text.clone()
}

#[tokio::test]
async fn a_folder_of_the_owner_is_said_to_be_a_folder() {
    let (dir, app, owner, agent, token) = ready_home().await;
    let dir = dir.path();
    plant_owner_file(dir, &owner, "Documents/Q4/report-a.txt", b"A");
    let folder = "localhost://Users/self/Documents/Q4";
    for plan in [read_owner(folder), write_owner(folder, b"C")] {
        let id = one(dir, &owner, &agent, plan);
        let (status, said) = approve_one(dir, &app, &token, &id).await;
        assert_eq!(status, StatusCode::OK, "{said}");
        let record = read_record(dir, &id);
        assert_eq!(record["result"]["code"], "plan_file_folder", "{record}");
        assert!(
            said.contains("This is a folder. A plan opens only files."),
            "{said}"
        );
        assert_eq!(
            note_of(dir, &owner, &agent, &id),
            "Its plan ended at step 1 of 2: this is a folder, and a plan opens only files."
        );
    }
    assert_eq!(owner_bytes(dir, &owner, "Documents/Q4/report-a.txt"), b"A");
}

#[tokio::test]
async fn a_file_that_home_could_not_look_at_is_refused_before_the_yes() {
    use std::os::unix::fs::PermissionsExt as _;
    let (dir, app, owner, agent, token) = ready_home().await;
    let dir = dir.path();
    let path = plant_owner_file(dir, &owner, "Documents/Q4/report-a.txt", b"A");
    let folder = path.parent().unwrap();
    let words = "Home could not look at this file when the plan was made.";
    for plan in [read_owner(REPORT_A), write_owner(REPORT_A, b"C")] {
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o000)).unwrap();
        let id = one(dir, &owner, &agent, plan);
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(read_record(dir, &id)["owner_files"]["seen"], "Unknown");
        let (status, said) = approve_one(dir, &app, &token, &id).await;
        assert_ne!(status, StatusCode::OK, "{said}");
        assert!(said.contains(words), "{said}");
        assert_eq!(read_record(dir, &id)["status"], "pending");
        set_approved(dir, &id);
        let said = dispatch(dir, &owner, &id).await.unwrap();
        assert!(said.starts_with(words), "{said}");
        let record = read_record(dir, &id);
        assert_eq!(record["result"]["code"], "plan_file_unseen", "{record}");
        assert_eq!(
            note_of(dir, &owner, &agent, &id),
            "Its plan ended at step 1 of 2: Home could not look at the file when the plan was made."
        );
    }
    assert_eq!(owner_bytes(dir, &owner, "Documents/Q4/report-a.txt"), b"A");
}

const OLDER_WORDS: &str = "This plan was made before Home could hold to this file.";

/// The record of `id` as an earlier Home stored it.
fn as_older(dir: &Path, id: &str) {
    let mut record = read_record(dir, id);
    record.as_object_mut().unwrap().remove("owner_files");
    write_record(dir, id, &record);
    super::gateway_inspect_actions::rebind_agent_plan_for_test(dir, id).unwrap();
}

#[tokio::test]
async fn a_plan_of_an_earlier_home_says_that_it_is_older() {
    let (dir, app, owner, agent, token) = ready_home().await;
    let dir = dir.path();
    plant_owner_file(dir, &owner, "Documents/Q4/report-a.txt", b"A");
    let settled = one(dir, &owner, &agent, read_owner(REPORT_A));
    as_older(dir, &settled);
    super::settle(dir);
    let mark = read_record(dir, &settled)["owner_files"].clone();
    assert!(mark.is_object());
    let id = one(dir, &owner, &agent, read_owner(REPORT_A));
    let mut record = read_record(dir, &id);
    record["owner_files"] = mark;
    write_record(dir, &id, &record);
    super::gateway_inspect_actions::rebind_agent_plan_for_test(dir, &id).unwrap();
    let (status, said) = approve_one(dir, &app, &token, &id).await;
    assert_ne!(status, StatusCode::OK, "{said}");
    assert!(said.contains(OLDER_WORDS), "{said}");
    set_approved(dir, &id);
    let said = dispatch(dir, &owner, &id).await.unwrap();
    assert!(said.starts_with(OLDER_WORDS), "{said}");
    let record = read_record(dir, &id);
    assert_eq!(record["result"]["code"], "plan_file_older", "{record}");
    assert_eq!(
        note_of(dir, &owner, &agent, &id),
        "Its plan ended at step 1 of 2: the plan was made before Home could hold to this file."
    );
}

#[tokio::test]
async fn a_moved_file_is_said_to_be_out_of_its_place() {
    let (dir, app, owner, agent, token) = ready_home().await;
    let dir = dir.path();
    let path = plant_owner_file(dir, &owner, "Documents/Q4/report-a.txt", b"A");
    let words = "This file or its folder is no longer in its place.";
    let id = one(dir, &owner, &agent, read_owner(REPORT_A));
    owner_card(&app, &token, &id).await;
    std::fs::rename(&path, path.with_file_name("moved-away.txt")).unwrap();
    let (status, said) = approve_one(dir, &app, &token, &id).await;
    assert_ne!(status, StatusCode::OK, "{said}");
    assert!(said.contains(words), "{said}");
    deny(dir, &id);
    let path = plant_owner_file(dir, &owner, "Documents/Q4/report-b.txt", b"B");
    let id = one(dir, &owner, &agent, read_owner(REPORT_B));
    set_approved(dir, &id);
    std::fs::rename(&path, path.with_file_name("also-away.txt")).unwrap();
    let said = dispatch(dir, &owner, &id).await.unwrap();
    assert!(said.starts_with(words), "{said}");
    assert_eq!(read_record(dir, &id)["result"]["code"], "plan_file_moved");
    assert_eq!(
        note_of(dir, &owner, &agent, &id),
        "Its plan ended at step 1 of 2: the file or its folder is no longer in its place."
    );
}

#[tokio::test]
async fn names_that_differ_only_in_case_are_refused_with_that_reason() {
    let (dir, _app, owner, agent, _token) = ready_home().await;
    let dir = dir.path();
    plant_owner_file(dir, &owner, "Documents/Q4/keep.txt", b"A");
    let read = read_owner("localhost://Users/self/Documents/Q4/A.txt")["steps"][0].clone();
    let write = write_owner("localhost://Users/self/Documents/Q4/a.txt", b"B")["steps"][0].clone();
    let refused = submit_pending_agent_plan(
        dir,
        &owner,
        &agent,
        "capsule:agent-host",
        "session:agent-1",
        &json!({ "steps": [read, write] }),
        crate::auth::now_ts(),
    )
    .unwrap_err()
    .to_string();
    assert!(
        refused.contains("names that differ only in upper and lower case count as one"),
        "{refused}"
    );
}

#[tokio::test]
async fn an_own_file_of_a_private_plan_is_in_an_agents_folder() {
    let (dir, _app, owner, _agent, _token) = ready_home().await;
    let dir = dir.path();
    plant_owner_file(dir, &owner, "Documents/Q4/report-a.txt", b"A");
    let own = write_owner("localhost://UsersAI/self/Documents/copy.txt", b"B");
    let plan = json!({ "steps": [read_owner(REPORT_A)["steps"][0], own["steps"][0]] });
    // The requester here is a person, whose own folder is no agent's folder.
    let created = submit_pending_agent_plan(
        dir,
        &owner,
        &owner,
        "capsule:agent-host",
        "session:agent-1",
        &plan,
        crate::auth::now_ts(),
    )
    .unwrap();
    let id = created["request_ids"][1].as_str().unwrap();
    let root = crate::auth::principal_stored_localhost_root(Some(dir), &owner).unwrap();
    let uri = format!("{root}/Documents/copy.txt");
    let path = elastos_common::localhost::rooted_localhost_fs_path(dir, &uri).unwrap();
    let file = crate::api::gateway::PlanFile {
        data_dir: dir,
        principal_id: &owner,
        localhost_root: &root,
        uri: &uri,
        path: &path,
    };
    let answer = file.used_by(dir, &owner, id, "write", &json!({"content": [66]}));
    assert_eq!(answer["code"], "plan_file_not_named", "{answer}");
    assert!(!path.exists());
}

#[tokio::test]
async fn an_older_record_without_its_mark_is_not_called_forged() {
    let (dir, app, owner, agent, token) = ready_home().await;
    let dir = dir.path();
    plant_owner_file(dir, &owner, "Documents/Q4/report-a.txt", b"A");
    let id = one(dir, &owner, &agent, read_owner(REPORT_A));
    as_older(dir, &id);
    let (status, said) = approve_one(dir, &app, &token, &id).await;
    assert_ne!(status, StatusCode::OK, "{said}");
    assert!(said.contains(OLDER_WORDS), "{said}");
    assert_eq!(read_record(dir, &id)["status"], "pending");
    // A forged signature is still named as that.
    let good = read_record(dir, &id);
    let mut forged = good.clone();
    forged["agent_envelope"] = serde_json::Value::Null;
    write_record(dir, &id, &forged);
    let (status, said) = approve_one(dir, &app, &token, &id).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{said}");
    assert!(said.contains("not signed by its agent"), "{said}");
    write_record(dir, &id, &good);
    set_approved(dir, &id);
    let said = dispatch(dir, &owner, &id).await.unwrap();
    assert!(said.starts_with(OLDER_WORDS), "{said}");
    let record = read_record(dir, &id);
    assert_eq!(record["result"]["code"], "plan_file_older", "{record}");
}

fn deny(dir: &Path, id: &str) {
    let mut record = read_record(dir, id);
    record["status"] = json!("denied");
    write_record(dir, id, &record);
}
