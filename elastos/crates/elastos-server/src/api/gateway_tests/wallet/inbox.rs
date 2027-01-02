use super::super::*;

/// Only Wallet shows what a request signs, so Inbox offers Approve for no
/// wallet account. A request stays a pending wallet
/// approval, so Home's toast and Wallet badge still count it. A request
/// Runtime raised itself names no app to open.
#[test]
fn test_inbox_wallet_approval_is_given_in_wallet_only() {
    let request =
        |request_id: &str, capsule_id: &str, proof_type: &str, connector_id: Option<&str>| {
            SystemWalletApprovalSummary {
                wallet_outcome: None,
                requesting_app_name: None,
                requesting_origin: None,
                request_id: request_id.to_string(),
                status: "pending".to_string(),
                intent: "publish_envelope".to_string(),
                capsule_id: capsule_id.to_string(),
                resource: "elastos://content/publish".to_string(),
                reason: "Open protected content".to_string(),
                account_id: format!("wallet:{request_id}"),
                chain_namespace: String::new(),
                address: "0xabc".to_string(),
                proof_type: proof_type.to_string(),
                connector_id: connector_id.map(str::to_string),
                review: None,
                review_hash: None,
                created_at: 10,
                expires_at: 20,
                completed_at: None,
                rejected_at: None,
                approved_at: None,
                transaction_hash: None,
                signed_transaction_hash: None,
            }
        };
    let mut notifications = HomeNotificationsSummary::default();
    append_wallet_approval_notifications(
        &mut notifications,
        vec![
            request("built-in", "documents", "managed_evm", None),
            request("external", "runtime", "siwe", Some("metamask")),
        ],
        false,
    );
    let entries = serde_json::to_value(&notifications.entries).unwrap();

    assert!(entries[0].get("passkey_approval").is_none());
    assert_eq!(
        entries[0]["action_ref"]["action_id"],
        "wallet-approve-request:built-in"
    );
    assert!(
        entries[1].get("passkey_approval").is_none(),
        "an external wallet request is approved in Wallet, not Inbox: {}",
        entries[1]
    );
    assert_eq!(
        entries[1]["action_ref"]["action_id"],
        "wallet-review-request:external"
    );
    assert_eq!(entries[0]["source_app"], "documents");
    assert_eq!(
        entries[1]["source_app"], "",
        "Runtime is not an app Inbox can open"
    );
    assert_eq!(
        entries[1]["body"],
        "runtime requests wallet approval for Open protected content."
    );
}

#[cfg(unix)]
#[tokio::test]
async fn test_inbox_sends_wallet_requests_to_wallet_and_signs_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token =
        projection_launch_token_for_authority_context(dir.path(), INBOX_CAPSULE_ID, &authority);
    let wallet_authority =
        runtime_wallet_authority_for_app_token(dir.path(), INBOX_CAPSULE_ID, &token);
    let provider = MockWalletProvider {
        challenges: TokioMutex::default(),
        bitcoin_challenges: TokioMutex::default(),
        accounts: TokioMutex::default(),
        approvals: TokioMutex::new(vec![json!({
            "request_id": "wallet-approval:test",
            "status": "pending",
            "intent": "publish_envelope",
            "capsule_id": "documents",
            "resource": "elastos://content/publish",
            "reason": "Publish document revision",
            "account_id": "wallet:eip155:20:0xabc",
            "address": "0xabc",
            "proof_type": "managed_evm",
            "payload_hash": "0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "principal_id": authority.principal_id.clone(),
            "session_id": authority.session_id.clone(),
            "created_at": 10,
            "expires_at": 20
        })]),
        defaults: TokioMutex::default(),
        ..MockWalletProvider::default()
    };
    let (state, wallet_provider) =
        wallet_test_state_with_recording_provider(dir.path(), provider).await;
    let app = gateway_router(state);

    let summary = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/inbox/summary")
                .header("x-elastos-home-token", token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(summary.status(), StatusCode::OK);
    let summary_body = axum::body::to_bytes(summary.into_body(), usize::MAX)
        .await
        .unwrap();
    let summary_json: serde_json::Value = serde_json::from_slice(&summary_body).unwrap();
    assert_eq!(summary_json["notifications"]["attention_count"], 1);
    assert_eq!(
        home_entries_of_kind(&summary_json["notifications"], "wallet_approval_request")[0]
            ["action_ref"]["action_id"],
        "wallet-approve-request:wallet-approval:test"
    );
    assert_eq!(
        home_entries_of_kind(&summary_json["notifications"], "wallet_approval_request")[0]
            ["action_ref"]["app"],
        WALLET_CAPSULE_ID
    );
    assert_eq!(
        home_entries_of_kind(&summary_json["notifications"], "wallet_approval_request")[0]
            ["source_app"],
        "documents"
    );
    assert_eq!(
        home_entries_of_kind(&summary_json["notifications"], "wallet_approval_request")[0]
            .get("passkey_approval"),
        None,
        "a built-in wallet request is approved in Wallet"
    );

    let approval_token = step_up_token_for_app_context(
        dir.path(),
        INBOX_CAPSULE_ID,
        &token,
        "wallet.approve",
        &json!({
            "request_id": "wallet-approval:test",
            "reason": "Approved in Inbox",
        }),
    );
    let approved = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/inbox/actions")
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"action_id":"wallet-approve-request:wallet-approval:test","step_up_token":"{}"}}"#,
                    approval_token
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_ne!(approved.status(), StatusCode::OK);
    let approved_body = axum::body::to_bytes(approved.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(String::from_utf8(approved_body.to_vec())
        .unwrap()
        .contains("Review this request in Wallet"));
    assert_eq!(
        wallet_provider.provider.approvals.lock().await[0]["status"],
        "pending"
    );
    let auth_state = crate::auth::load_auth_state(dir.path()).unwrap();
    assert!(!auth_state
        .audit
        .iter()
        .any(|event| event.event_type == "wallet.approval.completed"));
    wallet_provider
        .assert_v2_approval_operations(
            &wallet_authority,
            &[
                WalletOperationKind::ListApprovals,
                WalletOperationKind::ListApprovals,
            ],
        )
        .await;
}

/// Home's notice says what kind of question waits, also of a payment that only
/// Wallet may show. Nothing of the payment itself comes along.
#[cfg(unix)]
#[tokio::test]
async fn home_names_the_kind_of_a_payment_request_and_shows_nothing_of_it() {
    use sha2::{Digest, Sha256};
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token =
        projection_launch_token_for_authority_context(dir.path(), INBOX_CAPSULE_ID, &authority);
    let to = "0x2222222222222222222222222222222222222222";
    let approval = |id: &str, value: &str, data: &str| {
        let payload = json!({"transaction_type": "eip155_legacy", "chain_id": 20,
            "from": "0x1111111111111111111111111111111111111111", "to": to, "value": value,
            "data": data, "nonce": "0x7", "gas_limit": "0x5208", "gas_price": "0x3b9aca00"});
        let hash = Sha256::digest(serde_json::to_vec(&payload).unwrap());
        json!({"request_id": id, "status": "pending", "intent": "transaction_intent",
            "capsule_id": "browser", "resource": "elastos://wallet/sign", "reason": "Pay",
            "account_id": "wallet:eip155:20:0x1111111111111111111111111111111111111111",
            "address": payload["from"], "chain_namespace": "eip155:20",
            "proof_type": "managed_evm", "payload_hash": format!("0x{hash:x}"),
            "payload": payload, "principal_id": authority.principal_id,
            "session_id": authority.session_id, "created_at": 10, "expires_at": 20})
    };
    let provider = MockWalletProvider {
        approvals: TokioMutex::new(vec![
            approval("wallet-approval:pay", "0xde0b6b3a7640000", "0x"),
            approval("wallet-approval:call", "0x0", "0x095ea7b3"),
            approval("wallet-approval:none", "0x0", "0x"),
        ]),
        ..MockWalletProvider::default()
    };
    let (state, _) = wallet_test_state_with_recording_provider(dir.path(), provider).await;
    let wallet_authority =
        runtime_wallet_authority_for_app_token(dir.path(), INBOX_CAPSULE_ID, &token);
    let listed = system_wallet_approvals_summary(&state, &wallet_authority, false).await;
    assert_eq!(listed.approval_requests.len(), 3);
    for request in &listed.approval_requests {
        let review = request.review.as_ref().unwrap().as_object().unwrap();
        assert_eq!(review.keys().collect::<Vec<_>>(), ["asks"]);
        assert!(request.review_hash.is_none());
    }
    let answer = gateway_router(state)
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/inbox/summary")
                .header("x-elastos-home-token", token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let bytes = axum::body::to_bytes(answer.into_body(), usize::MAX)
        .await
        .unwrap();
    let text = String::from_utf8(bytes.to_vec()).unwrap();
    assert!(!text.contains(to), "{text}");
    let summary: Value = serde_json::from_str(&text).unwrap();
    let entries = home_entries_of_kind(&summary["notifications"], "wallet_approval_request");
    let kind = |id: &str| {
        let id = format!("wallet-approval-request:wallet-approval:{id}");
        entries.iter().find(|entry| entry["id"] == id).unwrap()["asks"].clone()
    };
    assert_eq!(
        [kind("pay"), kind("call"), kind("none")],
        ["payment", "instruction", "transaction"]
    );
}

#[test]
fn test_capsule_capability_requests_render_as_inbox_notifications() {
    let mut notifications = HomeNotificationsSummary::default();
    append_runtime_capability_notifications(
        &mut notifications,
        std::path::Path::new("/no-such-home"),
        "person:a",
        vec![RuntimeCapabilityPendingRequest {
            request_id: "cap-1".to_string(),
            agent_id: String::new(),
            session_id: String::new(),
            principal_did: None,
            resource: "elastos://content/publish".to_string(),
            action: "execute".to_string(),
            requested_at: 42,
            ..Default::default()
        }],
    );

    assert_eq!(notifications.unread_count, 1);
    assert_eq!(notifications.attention_count, 1);
    assert_eq!(notifications.entries[0].kind, "capability_request");
    assert_eq!(notifications.entries[0].source_app, SYSTEM_CAPSULE_ID);
    assert_eq!(
        notifications.entries[0]
            .action_ref
            .as_ref()
            .map(|action_ref| action_ref.action_id.as_str()),
        Some("capability-approve-request:cap-1")
    );
    assert!(notifications.entries[0]
        .body
        .contains("elastos://content/publish"));
}

/// A local Runtime that keeps capability requests until the shell grants or
/// denies them, as `/api/capability/*` does.
#[derive(Clone, Default)]
struct CapabilityRuntime {
    pending: Arc<TokioMutex<Vec<String>>>,
    granted: Arc<TokioMutex<Vec<String>>>,
    denied: Arc<TokioMutex<Vec<String>>>,
    revoked: Arc<TokioMutex<Vec<String>>>,
    /// It cannot save a revocation now.
    disk_is_full: Arc<std::sync::atomic::AtomicBool>,
    /// What it answers to the next approvals, although it may have given it.
    grant_answers: Arc<TokioMutex<Vec<StatusCode>>>,
}

impl CapabilityRuntime {
    async fn start(data_dir: &std::path::Path) -> Self {
        let runtime = Self::default();
        let app = Router::new()
            .route("/api/health", get(fake_runtime_health))
            .route(
                "/api/auth/attach",
                post(|AxumJson(body): AxumJson<Value>| async move {
                    assert_eq!(body["secret"], "capability-attach");
                    AxumJson(json!({ "token": format!("{}-token", body["scope"].as_str().unwrap()) }))
                }),
            )
            .route(
                "/api/capability/request",
                post(
                    |AxumState(runtime): AxumState<CapabilityRuntime>,
                     AxumJson(body): AxumJson<Value>| async move {
                        let request_id = body["request_id"].as_str().unwrap().to_string();
                        runtime.pending.lock().await.push(request_id.clone());
                        AxumJson(json!({ "request_id": request_id, "status": "pending" }))
                    },
                ),
            )
            .route(
                "/api/capability/pending",
                get(
                    |AxumState(runtime): AxumState<CapabilityRuntime>, headers: HeaderMap| async move {
                        assert_eq!(headers["authorization"], "Bearer shell-token");
                        let requests = runtime
                            .pending
                            .lock()
                            .await
                            .iter()
                            .map(|request_id| {
                                // `who:<identity>` asks who that person is, and
                                // `app:<identity>` is another request of theirs.
                                let mut row = json!({
                                    "request_id": request_id,
                                    "resource": "elastos://content/publish",
                                    "action": "execute",
                                    "requested_at": 42,
                                });
                                if let Some(did) = request_id.strip_prefix("app:") {
                                    row["principal_did"] = json!(did);
                                } else if let Some(did) = request_id.strip_prefix("who:") {
                                    row["principal_did"] = json!(did);
                                    row["resource"] = json!("localhost://people/self/identity");
                                    row["action"] = json!("read");
                                } else if let Some(asked) = request_id.strip_prefix("wants:") {
                                    // `wants:<person>|<action>|<name>`, where the person is
                                    // their identity or, without one, their folder.
                                    let mut asked = asked.splitn(3, '|');
                                    let person = asked.next().unwrap();
                                    let known = match person.starts_with("did:") {
                                        true => "principal_did",
                                        false => "folder",
                                    };
                                    row[known] = json!(person);
                                    row["app"] = json!("Reader");
                                    row["action"] = json!(asked.next().unwrap());
                                    row["resource"] = json!(asked.next().unwrap());
                                } else if let Some(asked) = request_id.strip_prefix("files-of:") {
                                    let (launch, root) = asked.split_once('|').unwrap();
                                    row["session_id"] = json!(launch);
                                    row["resource"] = json!(format!("{root}/Documents/*"));
                                    row["action"] = json!("read");
                                } else if let Some(asked) = request_id.strip_prefix("message:") {
                                    // `message:<launch>|<app>|<publisher>|<verb>|<person>`
                                    let asked: Vec<_> = asked.split('|').collect();
                                    row["session_id"] = json!(asked[0]);
                                    row["app"] = json!(asked[1]);
                                    row["publisher_did"] = json!(asked[2]);
                                    row["resource"] =
                                        json!(format!("elastos://messaging/inbox/{}", asked[3]));
                                    row["action"] = json!("message");
                                    row["principal_did"] = json!(asked[4]);
                                } else if let Some(asked) = request_id.strip_prefix("old-files:") {
                                    // `old-files:<launch>|<app>|<publisher>|<person>`
                                    let asked: Vec<_> = asked.split('|').collect();
                                    row["session_id"] = json!(asked[0]);
                                    row["app"] = json!(asked[1]);
                                    row["publisher_did"] = json!(asked[2]);
                                    row["principal_did"] = json!(asked[3]);
                                    row["place"] = json!(crate::old_app_files::PLACE);
                                    row["action"] = json!("read");
                                } else if let Some(root) = request_id.strip_prefix("files:") {
                                    row["resource"] = json!(format!("{root}/Documents/*"));
                                    row["action"] = json!("read");
                                }
                                row
                            })
                            .collect::<Vec<_>>();
                        AxumJson(json!({ "requests": requests }))
                    },
                ),
            )
            .route(
                "/api/capability/grant",
                post(
                    |AxumState(runtime): AxumState<CapabilityRuntime>,
                     AxumJson(body): AxumJson<Value>| async move {
                        let request_id = body["request_id"].as_str().unwrap().to_string();
                        runtime.pending.lock().await.retain(|id| id != &request_id);
                        let answer = runtime.grant_answers.lock().await.pop();
                        let answer = answer.unwrap_or(StatusCode::OK);
                        if !answer.is_client_error() {
                            runtime.granted.lock().await.push(request_id);
                        }
                        (answer, AxumJson(json!({ "status": "granted" })))
                    },
                ),
            )
            .route(
                "/api/capability/deny",
                post(
                    |AxumState(runtime): AxumState<CapabilityRuntime>,
                     AxumJson(body): AxumJson<Value>| async move {
                        let request_id = body["request_id"].as_str().unwrap().to_string();
                        runtime.pending.lock().await.retain(|id| id != &request_id);
                        runtime.denied.lock().await.push(request_id);
                        AxumJson(json!({ "status": "denied" }))
                    },
                ),
            )
            .route(
                "/api/capability/:id",
                axum::routing::delete(
                    |AxumState(runtime): AxumState<CapabilityRuntime>,
                     headers: HeaderMap,
                     axum::extract::Path(id): axum::extract::Path<String>| async move {
                        assert_eq!(headers["authorization"], "Bearer shell-token");
                        if runtime.disk_is_full.load(std::sync::atomic::Ordering::Relaxed) {
                            return StatusCode::INTERNAL_SERVER_ERROR;
                        }
                        let mut granted = runtime.granted.lock().await;
                        let Some(index) = granted.iter().position(|known| *known == id) else {
                            return StatusCode::NOT_FOUND;
                        };
                        granted.remove(index);
                        runtime.revoked.lock().await.push(id);
                        StatusCode::OK
                    },
                ),
            )
            .with_state(runtime.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api_url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let coords = json!({
            "api_url": api_url,
            "attach_secret": "capability-attach",
            "pid": std::process::id(),
            "runtime_kind": crate::runtime_control::RUNTIME_KIND_OPERATOR,
            "binary_sha256": "",
            "policy_sha256": "",
        });
        std::fs::write(
            crate::runtime_control::home_runtime_coord_path(data_dir),
            serde_json::to_vec_pretty(&coords).unwrap(),
        )
        .unwrap();
        runtime
    }

    /// Files a request the way a running capsule asks the Runtime for access.
    async fn file_request(&self, data_dir: &std::path::Path, request_id: &str) {
        let coords = load_live_runtime_coords(data_dir).await.unwrap();
        reqwest::Client::new()
            .post(format!("{}/api/capability/request", coords.api_url))
            .json(&json!({ "request_id": request_id }))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
    }
}

/// What a card says about the end of a yes.
const YES_LASTS: &str = "This lasts until you take it back in System under Security, the app ends, Home locks or you sign out everywhere. Closing its window does not end it.";

async fn inbox_capability_action(app: &Router, token: &str, action_id: &str) -> StatusCode {
    app.clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/inbox/actions")
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(r#"{{"action_id":"{action_id}"}}"#)))
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
}

async fn get_json(app: &Router, origin: &'static str, uri: &str, token: &str) -> Value {
    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", origin)
                .uri(uri)
                .header("x-elastos-home-token", token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK, "{uri}");
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&body).unwrap()
}

fn capability_entry_count(summary: &Value) -> usize {
    summary["notifications"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["kind"] == "capability_request")
        .count()
}
#[cfg(unix)]
#[tokio::test]
async fn test_inbox_capability_requests_answer_only_to_admin() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let admin = passkey_authority_with_name(dir.path(), Some("admin"));
    let guest = passkey_authority_with_name_role(
        dir.path(),
        Some("guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let admin_inbox = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &admin);
    let guest_inbox = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &guest);
    let runtime = CapabilityRuntime::start(dir.path()).await;
    runtime.file_request(dir.path(), "cap-1").await;

    assert_eq!(
        inbox_capability_action(&app, &guest_inbox, "capability-approve-request:cap-1").await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        inbox_capability_action(&app, &guest_inbox, "capability-deny-request:cap-1").await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(*runtime.pending.lock().await, vec!["cap-1".to_string()]);
    assert!(runtime.granted.lock().await.is_empty());
    assert!(runtime.denied.lock().await.is_empty());

    let admin_summary = get_json(&app, "null", "/api/apps/inbox/summary", &admin_inbox).await;
    assert_eq!(capability_entry_count(&admin_summary), 1);
    assert_eq!(
        inbox_capability_action(&app, &admin_inbox, "capability-approve-request:cap-1").await,
        StatusCode::OK
    );
    assert_eq!(*runtime.granted.lock().await, vec!["cap-1".to_string()]);
    assert!(runtime.pending.lock().await.is_empty());

    runtime.file_request(dir.path(), "cap-2").await;
    assert_eq!(
        inbox_capability_action(&app, &admin_inbox, "capability-deny-request:cap-2").await,
        StatusCode::OK
    );
    assert_eq!(*runtime.denied.lock().await, vec!["cap-2".to_string()]);
}
#[cfg(unix)]
#[tokio::test]
async fn test_inbox_and_home_list_capability_requests_only_for_admin() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let admin = passkey_authority_with_name(dir.path(), Some("admin"));
    let guest = passkey_authority_with_name_role(
        dir.path(),
        Some("guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let admin_inbox = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &admin);
    let guest_inbox = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &guest);
    let home_origin = "http://localhost:61180";
    let runtime = CapabilityRuntime::start(dir.path()).await;

    let events_uri = "/api/apps/home/events?wait_ms=0";
    let guest_before = get_json(&app, home_origin, events_uri, &guest.home_token).await;
    let admin_before = get_json(&app, home_origin, events_uri, &admin.home_token).await;
    runtime.file_request(dir.path(), "cap-1").await;

    let guest_inbox_summary = get_json(&app, "null", "/api/apps/inbox/summary", &guest_inbox).await;
    assert_eq!(capability_entry_count(&guest_inbox_summary), 0);
    let guest_home = get_json(
        &app,
        home_origin,
        "/api/apps/home/summary",
        &guest.home_token,
    )
    .await;
    assert_eq!(capability_entry_count(&guest_home), 0);
    let guest_after = get_json(&app, home_origin, events_uri, &guest.home_token).await;
    assert_eq!(guest_after["cursor"], guest_before["cursor"]);

    let admin_inbox_summary = get_json(&app, "null", "/api/apps/inbox/summary", &admin_inbox).await;
    assert_eq!(capability_entry_count(&admin_inbox_summary), 1);
    let admin_home = get_json(
        &app,
        home_origin,
        "/api/apps/home/summary",
        &admin.home_token,
    )
    .await;
    assert_eq!(capability_entry_count(&admin_home), 1);
    let admin_after = get_json(&app, home_origin, events_uri, &admin.home_token).await;
    assert_ne!(admin_after["cursor"], admin_before["cursor"]);
}
#[cfg(unix)]
#[tokio::test]
async fn test_capability_request_from_guest_launched_capsule_waits_for_admin() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let admin = passkey_authority_with_name(dir.path(), Some("admin"));
    let guest = passkey_authority_with_name_role(
        dir.path(),
        Some("guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let admin_inbox = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &admin);
    let guest_inbox = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &guest);
    let runtime = CapabilityRuntime::start(dir.path()).await;
    // The Runtime records no principal on a capability request, so the one a
    // capsule from the Guest's own session files is still the admin's to answer.
    runtime.file_request(dir.path(), "cap-guest").await;

    assert_eq!(
        inbox_capability_action(&app, &guest_inbox, "capability-approve-request:cap-guest").await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(*runtime.pending.lock().await, vec!["cap-guest".to_string()]);
    assert_eq!(
        inbox_capability_action(&app, &admin_inbox, "capability-approve-request:cap-guest").await,
        StatusCode::OK
    );
    assert_eq!(*runtime.granted.lock().await, vec!["cap-guest".to_string()]);
}

/// "Who are you?" goes to the person whose app asks, admin or guest, and to
/// nobody else. Every other request of a guest's app stays the admin's.
#[cfg(unix)]
#[tokio::test]
async fn test_inbox_asks_each_person_alone_who_they_are() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let app = gateway_router(test_state(dir));
    let admin = passkey_authority_with_name(dir, Some("admin"));
    let guest = passkey_authority_with_name_role(
        dir,
        Some("guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    for (person, name) in [(&admin, "Admin"), (&guest, "Guest")] {
        provision_signed_profile(dir, person, name);
    }
    let (admins, admin_inbox) = signed_in_app(dir, INBOX_CAPSULE_ID, &admin);
    let (guests, guest_inbox) = signed_in_app(dir, INBOX_CAPSULE_ID, &guest);
    assert_ne!(admins, guests);
    let runtime = CapabilityRuntime::start(dir).await;
    let count = |token: String| {
        let app = app.clone();
        async move {
            let summary = get_json(&app, "null", "/api/apps/inbox/summary", &token).await;
            capability_entry_count(&summary)
        }
    };
    for (asked, theirs, other) in [
        (&guests, &guest_inbox, &admin_inbox),
        (&admins, &admin_inbox, &guest_inbox),
    ] {
        let who = format!("who:{asked}");
        runtime.file_request(dir, &who).await;
        assert_eq!(count(theirs.clone()).await, 1);
        assert_eq!(count(other.clone()).await, 0);
        let approve = format!("capability-approve-request:{who}");
        let deny = format!("capability-deny-request:{who}");
        for action in [&approve, &deny] {
            let refused = inbox_capability_action(&app, other, action).await;
            assert_eq!(refused, StatusCode::FORBIDDEN);
        }
        assert!(runtime.pending.lock().await.contains(&who));
        let answered = inbox_capability_action(&app, theirs, &approve).await;
        assert_eq!(answered, StatusCode::OK);
        assert_eq!(runtime.granted.lock().await.last(), Some(&who));
    }
    let request = format!("app:{guests}");
    runtime.file_request(dir, &request).await;
    assert_eq!(count(admin_inbox.clone()).await, 1);
    // The guest reads who can allow it, and has nothing to press.
    let summary = get_json(&app, "null", "/api/apps/inbox/summary", &guest_inbox).await;
    let entries = summary["notifications"]["entries"].as_array().unwrap();
    let mut waits = entries
        .iter()
        .filter(|entry| entry["kind"] == "capability_request");
    let entry = waits.next().unwrap();
    assert!(waits.next().is_none());
    assert!(entry["action_ref"].is_null(), "{entry}");
    let body = entry["body"].as_str().unwrap();
    assert!(
        body.ends_with("The owner of this Home has to allow it."),
        "{body}"
    );
    let approve = format!("capability-approve-request:{request}");
    assert_eq!(
        inbox_capability_action(&app, &guest_inbox, &approve).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        inbox_capability_action(&app, &admin_inbox, &approve).await,
        StatusCode::OK
    );
}

/// An app that asks for a person's own files asks that person. An admin of the
/// Home neither sees nor answers it.
#[cfg(unix)]
#[tokio::test]
async fn test_inbox_asks_each_person_alone_for_their_files() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let app = gateway_router(test_state(dir));
    let admin = passkey_authority_with_name(dir, Some("admin"));
    let guest = passkey_authority_with_name_role(
        dir,
        Some("guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let admin_inbox = app_token_for_authority(dir, INBOX_CAPSULE_ID, &admin);
    let guest_inbox = app_token_for_authority(dir, INBOX_CAPSULE_ID, &guest);
    let runtime = CapabilityRuntime::start(dir).await;
    for (person, theirs, other) in [
        (&guest, &guest_inbox, &admin_inbox),
        (&admin, &admin_inbox, &guest_inbox),
    ] {
        let root = crate::auth::principal_stored_localhost_root(Some(dir), &person.principal_id);
        let request = format!("files:{}", root.unwrap());
        runtime.file_request(dir, &request).await;
        for (inbox, seen) in [(theirs, 1), (other, 0)] {
            let summary = get_json(&app, "null", "/api/apps/inbox/summary", inbox).await;
            assert_eq!(capability_entry_count(&summary), seen, "{request}");
        }
        let approve = format!("capability-approve-request:{request}");
        for action in [&approve, &format!("capability-deny-request:{request}")] {
            let refused = inbox_capability_action(&app, other, action).await;
            assert_eq!(refused, StatusCode::FORBIDDEN);
        }
        assert!(runtime.pending.lock().await.contains(&request));
        let answered = inbox_capability_action(&app, theirs, &approve).await;
        assert_eq!(answered, StatusCode::OK);
        assert_eq!(runtime.granted.lock().await.last(), Some(&request));
    }
}

/// An app that asks for a person's conversations with Assistant, or for their
/// Library, asks that person, with and without a Profile. An admin of the Home
/// neither sees nor answers it, and the card says whose conversations it means.
/// Another name in Assistant reaches no conversations, so its card quotes it.
#[cfg(unix)]
#[tokio::test]
async fn test_inbox_asks_each_person_alone_for_their_conversations() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let app = gateway_router(test_state(dir));
    let guest_role = crate::auth::RuntimePrincipalRole::Guest;
    let admin = passkey_authority_with_name(dir, Some("admin"));
    let guest = passkey_authority_with_name_role(dir, Some("guest"), guest_role);
    let other =
        passkey_authority_with_name_role_credential(dir, Some("other"), guest_role, "other-key");
    let folder = |person: &TestPasskeyAuthority| {
        let root = crate::auth::principal_stored_localhost_root(Some(dir), &person.principal_id);
        root.unwrap()["localhost://Users/".len()..].to_string()
    };
    provision_signed_profile(dir, &admin, "Admin");
    provision_signed_profile(dir, &guest, "Guest");
    let (admins, admin_inbox) = signed_in_app(dir, INBOX_CAPSULE_ID, &admin);
    let (guests, guest_inbox) = signed_in_app(dir, INBOX_CAPSULE_ID, &guest);
    let other_inbox = app_token_for_authority(dir, INBOX_CAPSULE_ID, &other);
    let runtime = CapabilityRuntime::start(dir).await;
    let talks = "localhost://assistant/workspace-v2";
    let theirs = "your conversations with Assistant, with your drafts and notes.";
    for (name, action, says) in [
        (talks, "read", format!("wants to read {theirs}")),
        (talks, "write", format!("wants to change {theirs}")),
        (
            "localhost://assistant/*",
            "read",
            format!("wants to read {theirs}"),
        ),
        (
            "localhost://assistant",
            "read",
            "asks to read \"localhost://assistant\".".into(),
        ),
        (
            "localhost://assistant/workspace",
            "read",
            "asks to read \"localhost://assistant/workspace\".".into(),
        ),
        (
            "localhost://assistant/other/*",
            "write",
            "asks to write \"localhost://assistant/other/*\".".into(),
        ),
        (
            "localhost://object/*",
            "read",
            "asks to read \"localhost://object/*\" in your Library.".into(),
        ),
    ] {
        for (person, asker) in [
            (guests.clone(), &guest_inbox),
            (folder(&other), &other_inbox),
            (admins.clone(), &admin_inbox),
        ] {
            let request = format!("wants:{person}|{action}|{name}");
            runtime.file_request(dir, &request).await;
            let approve = format!("capability-approve-request:{request}");
            for inbox in [&guest_inbox, &other_inbox, &admin_inbox] {
                let summary = get_json(&app, "null", "/api/apps/inbox/summary", inbox).await;
                let entries = summary["notifications"]["entries"].as_array().unwrap();
                let cards: Vec<_> = entries
                    .iter()
                    .filter(|entry| entry["kind"] == "capability_request")
                    .collect();
                if inbox != asker {
                    assert!(cards.is_empty(), "{request} is shown to another: {cards:?}");
                    for tried in [&approve, &format!("capability-deny-request:{request}")] {
                        let refused = inbox_capability_action(&app, inbox, tried).await;
                        assert_eq!(refused, StatusCode::FORBIDDEN, "{request}");
                    }
                    continue;
                }
                assert_eq!(cards.len(), 1, "{request}");
                assert_eq!(cards[0]["action_ref"]["action_id"], approve.as_str());
                assert_eq!(cards[0]["body"], format!("\"Reader\" {says} {YES_LASTS}"));
            }
            assert_eq!(*runtime.pending.lock().await, [request.as_str()]);
            let answered = inbox_capability_action(&app, asker, &approve).await;
            assert_eq!(answered, StatusCode::OK);
            assert_eq!(runtime.granted.lock().await.last(), Some(&request));
        }
    }
}

/// One person opens an app from Home, and it asks for the folder of another.
/// The owner of the folder sees and answers that, as an admin and as a guest.
/// Who opened the app reads that it waits, and has nothing to press.
#[cfg(unix)]
#[tokio::test]
async fn test_inbox_asks_the_owner_of_a_folder_whoever_opened_the_app() {
    use super::super::resident_launch::{approve, stage, stager};
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let app = gateway_router(test_state(dir));
    let admin = passkey_authority_with_name(dir, Some("admin"));
    let guest = passkey_authority_with_name_role(
        dir,
        Some("guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let admin_inbox = app_token_for_authority(dir, INBOX_CAPSULE_ID, &admin);
    let guest_inbox = app_token_for_authority(dir, INBOX_CAPSULE_ID, &guest);
    approve(dir, true);
    let cid = stage(&stager(dir).await, dir, "photos", true).await;
    let registry = Arc::new(elastos_runtime::provider::ProviderRegistry::new());
    let _home = crate::api::home_door::host(dir, registry);
    let runtime = CapabilityRuntime::start(dir).await;
    for (launch, opener, openers, owner, owners) in [
        ("app-1", &admin, &admin_inbox, &guest, &guest_inbox),
        ("app-2", &guest, &guest_inbox, &admin, &admin_inbox),
    ] {
        let context = HomeLaunchTokenContext::for_test(
            opener.principal_id.clone(),
            opener.session_id.clone(),
            Some(opener.proof_binding_id.clone()),
            opener.grant_id.clone(),
            crate::auth::PrincipalKind::Human,
        );
        crate::api::home_door::record_launch(dir, launch, &cid, &context);
        assert!(crate::api::home_door::opened_by(
            dir,
            launch,
            &opener.principal_id
        ));
        let root = crate::auth::principal_stored_localhost_root(Some(dir), &owner.principal_id);
        let root = root.unwrap();
        for decision in ["approve", "deny"] {
            let request = format!("files-of:{launch}|{root}/{decision}");
            runtime.file_request(dir, &request).await;
            let card = |summary: Value| {
                let entries = summary["notifications"]["entries"].as_array().unwrap();
                let id = format!("capability-request:{request}");
                let mut cards = entries.iter().filter(|entry| entry["id"] == id);
                let card = cards.next().cloned();
                assert!(cards.next().is_none());
                card.unwrap_or_else(|| panic!("{request} is not shown"))
            };
            let summary = |inbox| get_json(&app, "null", "/api/apps/inbox/summary", inbox);
            let waits = card(summary(openers).await);
            assert!(waits["action_ref"].is_null(), "{waits}");
            let body = waits["body"].as_str().unwrap();
            assert!(body.ends_with("That person has to allow it."), "{body}");
            let asks = card(summary(owners).await);
            assert!(!asks["action_ref"].is_null(), "{asks}");
            assert!(asks["body"].as_str().unwrap().starts_with("photos "));
            for tried in ["approve", "deny"] {
                let action = format!("capability-{tried}-request:{request}");
                let refused = inbox_capability_action(&app, openers, &action).await;
                assert_eq!(refused, StatusCode::FORBIDDEN);
            }
            let action = format!("capability-{decision}-request:{request}");
            let answered = inbox_capability_action(&app, owners, &action).await;
            assert_eq!(answered, StatusCode::OK);
            let settled = match decision {
                "approve" => &runtime.granted,
                _ => &runtime.denied,
            };
            assert_eq!(settled.lock().await.last(), Some(&request));
            assert!(runtime.pending.lock().await.is_empty());
        }
    }
}

/// An app that asks for the messages of a person is named on its card as on
/// every other one: in quotes, with its publisher's key right behind.
#[cfg(unix)]
#[tokio::test]
async fn test_inbox_names_the_publisher_of_an_app_that_wants_messages() {
    use super::super::resident_launch::{approve, stage, stager};
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let app = gateway_router(test_state(dir));
    let owner = passkey_authority_with_profile(dir, "Owner");
    let (person, inbox) = signed_in_app(dir, INBOX_CAPSULE_ID, &owner);
    approve(dir, true);
    let cid = stage(&stager(dir).await, dir, "letters", true).await;
    let registry = Arc::new(elastos_runtime::provider::ProviderRegistry::new());
    let _home = crate::api::home_door::host(dir, registry);
    let context = HomeLaunchTokenContext::for_test(
        owner.principal_id.clone(),
        owner.session_id.clone(),
        Some(owner.proof_binding_id.clone()),
        owner.grant_id.clone(),
        crate::auth::PrincipalKind::Human,
    );
    crate::api::home_door::record_launch(dir, "app-1", &cid, &context);
    let runtime = CapabilityRuntime::start(dir).await;
    let publisher = crate::bundle_admission::tests::key(139).verifying_key();
    let did = crate::bundle_admission::tests::did(&publisher);
    let key = crate::publisher_key::fingerprint(&publisher);
    for (verb, says) in [
        ("send", "send messages to your contacts as you."),
        (
            "next_event",
            "read messages that your contacts send to your apps.",
        ),
    ] {
        let request = format!("message:app-1|letters|{did}|{verb}|{person}");
        runtime.file_request(dir, &request).await;
        let summary = get_json(&app, "null", "/api/apps/inbox/summary", &inbox).await;
        let entries = summary["notifications"]["entries"].as_array().unwrap();
        let mut cards = entries
            .iter()
            .filter(|entry| entry["kind"] == "capability_request");
        let card = cards.next().unwrap_or_else(|| panic!("no card: {summary}"));
        assert!(cards.next().is_none());
        let body = card["body"].as_str().unwrap();
        let named = format!("\"letters\" (publisher key {key}) wants to {says} {YES_LASTS}");
        assert_eq!(body, named);
        let approve = format!("capability-approve-request:{request}");
        assert_eq!(card["action_ref"]["action_id"], approve.as_str());
        let answered = inbox_capability_action(&app, &inbox, &approve).await;
        assert_eq!(answered, StatusCode::OK);
        assert_eq!(runtime.granted.lock().await.last(), Some(&request));
    }
}

/// System shows what the apps that run now may do, in plain words. The person
/// takes one right back there: the app keeps the others, and Inbox says it when
/// the app asks again. A Runtime that cannot save it is asked again.
#[cfg(unix)]
#[tokio::test]
async fn test_system_takes_back_one_right_and_inbox_says_so_when_the_app_asks_again() {
    use super::super::resident_launch::{approve, stage, stager};
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let app = gateway_router(test_state(dir));
    let owner = passkey_authority_with_profile(dir, "Owner");
    let (person, inbox) = signed_in_app(dir, INBOX_CAPSULE_ID, &owner);
    let system = app_token_for_authority(dir, SYSTEM_CAPSULE_ID, &owner);
    approve(dir, true);
    let cid = stage(&stager(dir).await, dir, "letters", true).await;
    let registry = Arc::new(elastos_runtime::provider::ProviderRegistry::new());
    let _home = crate::api::home_door::host(dir, registry);
    let context = HomeLaunchTokenContext::for_test(
        owner.principal_id.clone(),
        owner.session_id.clone(),
        Some(owner.proof_binding_id.clone()),
        owner.grant_id.clone(),
        crate::auth::PrincipalKind::Human,
    );
    crate::api::home_door::record_launch(dir, "app-1", &cid, &context);
    let runtime = CapabilityRuntime::start(dir).await;
    let publisher = crate::bundle_admission::tests::key(139).verifying_key();
    let did = crate::bundle_admission::tests::did(&publisher);
    let key = crate::publisher_key::fingerprint(&publisher);
    let name = format!("\"letters\" (publisher key {key})");
    let path = "/api/apps/system/app-rights";
    let card = async || {
        let summary = get_json(&app, "null", "/api/apps/inbox/summary", &inbox).await;
        let entries = summary["notifications"]["entries"].as_array().unwrap();
        let mut cards = entries
            .iter()
            .filter(|entry| entry["kind"] == "capability_request");
        let body = cards.next().unwrap()["body"].as_str().unwrap().to_string();
        assert!(cards.next().is_none());
        body
    };
    let approve = async |request: &str| {
        runtime.file_request(dir, request).await;
        let body = card().await;
        let action = format!("capability-approve-request:{request}");
        let answered = inbox_capability_action(&app, &inbox, &action).await;
        assert_eq!(answered, StatusCode::OK);
        body
    };
    let take_back = async |token: &str, launch: &str, right: &str| {
        let request = test_browser_request("localhost:61180", "null")
            .method("POST")
            .uri(format!("{path}/withdraw"))
            .header("x-elastos-home-token", token)
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({"launch": launch, "right": right}).to_string(),
            ))
            .unwrap();
        let answer = app.clone().oneshot(request).await.unwrap();
        let status = answer.status();
        let body = axum::body::to_bytes(answer.into_body(), 8192)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice::<Value>(&body).unwrap_or_default(),
        )
    };
    let letters = |rights: Value| json!({"launch": "app-1", "app": name, "opened_by_another": false, "rights": rights});
    let shown = async || get_json(&app, "null", path, &system).await;
    let mut none = letters(json!([]));
    none["app"] = json!("\"letters\"");
    assert_eq!(shown().await, json!({"apps": [none]}));

    let [send, next, again] = ["send", "next_event", "send"].map(|verb| {
        let app = format!("message:app-1|letters|{did}|{verb}|{person}");
        app
    });
    let again = format!("{again}|again");
    let asks = approve(&send).await;
    assert!(!asks.contains("taken back"), "{asks}");
    approve(&next).await;
    // An app that Home has no record of asks in Inbox too, so it is here too.
    let library = format!("wants:{person}|read|localhost://object/*");
    approve(&library).await;
    // Home asks whose files of version 2.0.2 these are. A yes gives the app no right.
    let old = format!("old-files:app-1|letters|{did}|{person}");
    let asks = approve(&old).await;
    let (place, yours) = (crate::old_app_files::PLACE, crate::old_app_files::YOURS);
    assert_eq!(asks, format!("{name} asks to read {place}. {yours}"));
    let sends = json!({"id": send, "does": "send messages to your contacts as you",
        "unfinished": false});
    let reads = json!({"id": next, "does": "read messages that your contacts send to your apps",
        "unfinished": false});
    let reader = json!({"launch": "", "app": "\"Reader\"", "opened_by_another": false,
        "rights": [{"id": library, "unfinished": false,
            "does": "read \"localhost://object/*\" in your Library"}]});
    let both = letters(json!([sends, reads]));
    assert_eq!(shown().await, json!({"apps": [reader, both]}));

    let refused = take_back(&inbox, "app-1", &send).await.0;
    assert_eq!(refused, StatusCode::FORBIDDEN, "only System asks for this");
    let refused = take_back(&system, "app-1", "no such right").await.0;
    assert_eq!(refused, StatusCode::NOT_FOUND);
    assert_eq!(shown().await["apps"][1], both);

    // Nothing is called done that the apps' Runtime could not save.
    let full = |full| {
        let disk = &runtime.disk_is_full;
        disk.store(full, std::sync::atomic::Ordering::Relaxed);
    };
    full(true);
    let refused = take_back(&system, "app-1", &send).await.0;
    assert_eq!(refused, StatusCode::BAD_GATEWAY);
    let mut unfinished = sends.clone();
    unfinished["unfinished"] = json!(true);
    let waits = letters(json!([unfinished, reads]));
    assert_eq!(shown().await["apps"][1], waits);
    full(false);
    let (done, answer) = take_back(&system, "app-1", &send).await;
    assert_eq!(done, StatusCode::OK);
    assert_eq!(answer, json!({"apps": [reader, letters(json!([reads]))]}));
    assert_eq!(*runtime.revoked.lock().await, [send.as_str()]);
    let granted = [next.as_str(), &library, &old];
    assert_eq!(*runtime.granted.lock().await, granted);

    let asks = approve(&again).await;
    let says = "wants to send messages to your contacts as you. This right was taken back, \
        so the app cannot do this now.";
    assert_eq!(asks, format!("{name} {says} {YES_LASTS}"));
    // An approval that the Runtime refused gave nothing, and one whose answer
    // was lost is ended again. While that fails, it stays in view.
    let kept = shown().await;
    for (answer, disk, left) in [
        (StatusCode::GONE, false, 0),
        (StatusCode::BAD_GATEWAY, false, 0),
        (StatusCode::BAD_GATEWAY, true, 1),
    ] {
        runtime.grant_answers.lock().await.push(answer);
        full(disk);
        let lost = format!("{send}|{answer}|{disk}");
        runtime.file_request(dir, &lost).await;
        card().await;
        let action = format!("capability-approve-request:{lost}");
        let refused = inbox_capability_action(&app, &inbox, &action).await;
        assert_ne!(refused, StatusCode::OK);
        let shown = shown().await;
        let rights = shown["apps"][1]["rights"].as_array().unwrap();
        assert_eq!(rights.len(), 2 + left, "{answer} {disk}: {shown}");
        if left == 0 {
            assert_eq!(shown, kept);
            assert!(!runtime.granted.lock().await.contains(&lost));
            continue;
        }
        assert_eq!(rights[2]["unfinished"], true);
        full(false);
        let (done, answer) = take_back(&system, "app-1", &lost).await;
        assert_eq!(done, StatusCode::OK);
        assert_eq!(answer["still"], sends["does"], "the earlier yes stays");
    }
    assert_eq!(shown().await, kept);
    let (done, answer) = take_back(&system, "", &library).await;
    assert_eq!(done, StatusCode::OK);
    let sends = json!({"id": again, "does": sends["does"], "unfinished": false});
    assert_eq!(answer, json!({"apps": [letters(json!([reads, sends]))]}));

    // Two rights to one place. System names the one that stays, and Inbox says
    // "taken back" only of what the app cannot do now.
    let one = format!("wants:{person}|read|localhost://object/one");
    approve(&one).await;
    approve(&library).await;
    let (_, answer) = take_back(&system, "", &library).await;
    let stays = &answer["apps"][0]["rights"][0];
    assert_eq!(stays["id"], one);
    assert_eq!(answer["parts"], json!([stays["does"]]));
    assert_eq!(answer.get("still"), None);
    let asks = approve(&library).await;
    assert!(asks.contains("taken back"), "{asks}");
    let (_, answer) = take_back(&system, "", &one).await;
    assert_eq!(answer["still"], answer["apps"][0]["rights"][0]["does"]);
    assert_eq!(answer.get("parts"), None);
    let asks = approve(&one).await;
    assert!(!asks.contains("taken back"), "{asks}");
}

#[cfg(unix)]
#[tokio::test]
async fn test_wallet_approval_journey_creates_request_reviews_in_inbox_and_signs() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let system_token = authority.system_token.clone();
    let inbox_token =
        projection_launch_token_for_authority_context(dir.path(), INBOX_CAPSULE_ID, &authority);
    let wallet_token =
        projection_launch_token_for_authority_context(dir.path(), WALLET_CAPSULE_ID, &authority);
    let documents_token =
        projection_launch_token_for_authority_context(dir.path(), DOCUMENTS_CAPSULE_ID, &authority);
    let documents_wallet_authority =
        runtime_wallet_authority_for_app_token(dir.path(), DOCUMENTS_CAPSULE_ID, &documents_token);
    let home_token = authority.home_token.clone();
    let state = wallet_test_state(dir.path()).await;
    let app = gateway_router(state.clone());

    let managed = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/system/wallet/managed")
                .header("x-elastos-home-token", system_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"chain_namespace":"eip155:20"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(managed.status(), StatusCode::OK);
    let managed_body = axum::body::to_bytes(managed.into_body(), usize::MAX)
        .await
        .unwrap();
    let managed_json: serde_json::Value = serde_json::from_slice(&managed_body).unwrap();
    assert_eq!(managed_json["linked_count"], 1);

    let account_id = managed_json["accounts"][0]["account_id"].as_str().unwrap();
    let default_response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/system/wallet/default")
                .header("x-elastos-home-token", system_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"account_id":"{account_id}","chain_namespace":"eip155:20","intent":"capability_grant"}}"#
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(default_response.status(), StatusCode::OK);

    let request_json = runtime_wallet_data(
        &state,
        &documents_wallet_authority,
        WalletProviderOperationV2::RequestApproval {
            account_id: account_id.to_string(),
            chain_namespace: "eip155:20".to_string(),
            intent: "browser_personal_sign".to_string(),
            resource: "elastos://wallet/eip155:20/sign/browser_personal_sign".to_string(),
            reason: "Documents publish approval".to_string(),
            payload: json!({
                "schema": "elastos.browser.wallet-signature-request/v1",
                "method": "personal_sign",
                "address": managed_json["accounts"][0]["address"],
                "message": "Publish this document",
            }),
            expires_at: crate::auth::now_ts().saturating_add(WALLET_APPROVAL_REQUEST_TTL_SECS),
        },
    )
    .await
    .unwrap();
    let request_id = request_json["approval_request"]["request_id"]
        .as_str()
        .unwrap();

    let home = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/apps/home/summary")
                .header("x-elastos-home-token", home_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(home.status(), StatusCode::OK);
    let home_body = axum::body::to_bytes(home.into_body(), usize::MAX)
        .await
        .unwrap();
    let home_json: serde_json::Value = serde_json::from_slice(&home_body).unwrap();
    assert_eq!(home_json["notifications"]["attention_count"], 1);
    assert_eq!(
        home_entries_of_kind(&home_json["notifications"], "wallet_approval_request")[0]
            ["action_ref"]["action_id"],
        format!("wallet-approve-request:{request_id}")
    );

    let inbox = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/inbox/summary")
                .header("x-elastos-home-token", inbox_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(inbox.status(), StatusCode::OK);
    let inbox_body = axum::body::to_bytes(inbox.into_body(), usize::MAX)
        .await
        .unwrap();
    let inbox_json: serde_json::Value = serde_json::from_slice(&inbox_body).unwrap();
    assert_eq!(inbox_json["notifications"]["attention_count"], 1);
    assert_eq!(
        home_entries_of_kind(&inbox_json["notifications"], "wallet_approval_request")[0]
            ["action_ref"]["action_id"],
        format!("wallet-approve-request:{request_id}")
    );
    assert_eq!(
        home_entries_of_kind(&inbox_json["notifications"], "wallet_approval_request")[0]
            ["source_app"],
        "documents"
    );

    let approval_token = step_up_token_for_app_context(
        dir.path(),
        WALLET_CAPSULE_ID,
        &wallet_token,
        "wallet.approve",
        &json!({
            "request_id": request_id,
            "reason": "Approved in Wallet",
            "review_hash": request_json["approval_request"]["payload_hash"],
        }),
    );
    let approved = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!(
                    "/api/apps/wallet/wallet/managed-approvals/{}/approve",
                    request_id.replace(':', "%3A")
                ))
                .header("x-elastos-home-token", wallet_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"reason":"Approved in Wallet","step_up_token":"{}","review_hash":{}}}"#,
                    approval_token, request_json["approval_request"]["payload_hash"]
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(approved.status(), StatusCode::OK);
    let approved_body = axum::body::to_bytes(approved.into_body(), usize::MAX)
        .await
        .unwrap();
    let approved_json: serde_json::Value = serde_json::from_slice(&approved_body).unwrap();
    assert_eq!(
        approved_json["note"].as_str().unwrap(),
        "Approved and signed by built-in wallet."
    );

    let approvals = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/system/wallet/approvals")
                .header("x-elastos-home-token", system_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(approvals.status(), StatusCode::OK);
    let approvals_body = axum::body::to_bytes(approvals.into_body(), usize::MAX)
        .await
        .unwrap();
    let approvals_json: serde_json::Value = serde_json::from_slice(&approvals_body).unwrap();
    assert_eq!(approvals_json["pending_count"], 0);

    let auth_state = crate::auth::load_auth_state(dir.path()).unwrap();
    let event = auth_state
        .audit
        .iter()
        .find(|event| {
            event.event_type == "wallet.approval.completed"
                && event.challenge_id.as_deref() == Some(request_id)
        })
        .expect("wallet approval completion audit event");
    assert_eq!(event.result, "completed");
    assert_eq!(
        event.principal_id.as_deref(),
        Some(authority.principal_id.as_str())
    );
    assert!(!event.signature.as_deref().unwrap_or_default().is_empty());
    assert!(event
        .signer_did
        .as_deref()
        .unwrap_or_default()
        .starts_with("did:key:"));
}

#[cfg(unix)]
#[tokio::test]
async fn test_btc_wallet_approval_journey_reviews_in_inbox_and_signs() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let system_token = authority.system_token.clone();
    let inbox_token =
        projection_launch_token_for_authority_context(dir.path(), INBOX_CAPSULE_ID, &authority);
    let wallet_token =
        projection_launch_token_for_authority_context(dir.path(), WALLET_CAPSULE_ID, &authority);
    let documents_token =
        projection_launch_token_for_authority_context(dir.path(), DOCUMENTS_CAPSULE_ID, &authority);
    let documents_wallet_authority =
        runtime_wallet_authority_for_app_token(dir.path(), DOCUMENTS_CAPSULE_ID, &documents_token);
    let home_token = authority.home_token.clone();
    let state = wallet_test_state(dir.path()).await;
    let app = gateway_router(state.clone());
    let btc_namespace = "bip122:000000000019d6689c085ae165831e93";

    let managed = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/system/wallet/managed")
                .header("x-elastos-home-token", system_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"chain_namespace":"{btc_namespace}"}}"#
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(managed.status(), StatusCode::OK);
    let managed_body = axum::body::to_bytes(managed.into_body(), usize::MAX)
        .await
        .unwrap();
    let managed_json: serde_json::Value = serde_json::from_slice(&managed_body).unwrap();
    assert_eq!(managed_json["linked_count"], 1);
    let account = &managed_json["accounts"][0];
    assert_eq!(account["chain_namespace"], btc_namespace);
    assert_eq!(account["proof_type"], "managed_btc_p2wpkh");
    let account_id = account["account_id"].as_str().unwrap();
    let address = account["address"].as_str().unwrap();

    let default_response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/system/wallet/default")
                .header("x-elastos-home-token", system_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"account_id":"{account_id}","chain_namespace":"{btc_namespace}","intent":"bitcoin_bip322_proof"}}"#
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(default_response.status(), StatusCode::OK);

    let challenge = runtime_wallet_data(
        &state,
        &documents_wallet_authority,
        WalletProviderOperationV2::BitcoinChallenge {
            domain: "localhost".to_string(),
            uri: "https://localhost/apps/home/".to_string(),
            address: address.to_string(),
            network: elastos_wallet_contract::PublicNetwork::new("btc-mainnet").unwrap(),
            resources: vec![
                format!("elastos://principal/{}", authority.principal_id),
                "elastos://wallet/account/link".to_string(),
            ],
        },
    )
    .await
    .unwrap();
    let message = challenge["message"].as_str().unwrap();
    let request_json = runtime_wallet_data(
        &state,
        &documents_wallet_authority,
        WalletProviderOperationV2::RequestApproval {
            account_id: account_id.to_string(),
            chain_namespace: btc_namespace.to_string(),
            intent: "bitcoin_bip322_proof".to_string(),
            resource: "elastos://wallet/proof/bip322/sign".to_string(),
            reason: "Prove Bitcoin account ownership".to_string(),
            payload: json!({
                "schema": "elastos.wallet.bitcoin_bip322_request/v1",
                "wallet_intent": "bitcoin_bip322_proof",
                "network": "btc-mainnet",
                "address": address,
                "message": message,
            }),
            expires_at: crate::auth::now_ts().saturating_add(WALLET_APPROVAL_REQUEST_TTL_SECS),
        },
    )
    .await
    .unwrap();
    let request_id = request_json["approval_request"]["request_id"]
        .as_str()
        .unwrap();
    assert_eq!(
        request_json["approval_request"]["intent"],
        "bitcoin_bip322_proof"
    );
    assert_eq!(
        request_json["approval_request"]["proof_type"],
        "managed_btc_p2wpkh"
    );

    let home = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/apps/home/summary")
                .header("x-elastos-home-token", home_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(home.status(), StatusCode::OK);
    let home_body = axum::body::to_bytes(home.into_body(), usize::MAX)
        .await
        .unwrap();
    let home_json: serde_json::Value = serde_json::from_slice(&home_body).unwrap();
    assert_eq!(home_json["notifications"]["attention_count"], 1);
    assert_eq!(
        home_entries_of_kind(&home_json["notifications"], "wallet_approval_request")[0]["title"],
        "Confirm this Bitcoin account is yours"
    );
    assert_eq!(
        home_entries_of_kind(&home_json["notifications"], "wallet_approval_request")[0]
            ["action_ref"]["action_id"],
        format!("wallet-approve-request:{request_id}")
    );

    let inbox = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/inbox/summary")
                .header("x-elastos-home-token", inbox_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(inbox.status(), StatusCode::OK);
    let inbox_body = axum::body::to_bytes(inbox.into_body(), usize::MAX)
        .await
        .unwrap();
    let inbox_json: serde_json::Value = serde_json::from_slice(&inbox_body).unwrap();
    assert_eq!(
        home_entries_of_kind(&inbox_json["notifications"], "wallet_approval_request")[0]["title"],
        "Confirm this Bitcoin account is yours"
    );

    let approval_token = step_up_token_for_app_context(
        dir.path(),
        WALLET_CAPSULE_ID,
        &wallet_token,
        "wallet.approve",
        &json!({
            "request_id": request_id,
            "reason": "Approved in Wallet",
            "review_hash": request_json["approval_request"]["payload_hash"],
        }),
    );
    let approved = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!(
                    "/api/apps/wallet/wallet/managed-approvals/{}/approve",
                    request_id.replace(':', "%3A")
                ))
                .header("x-elastos-home-token", wallet_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"reason":"Approved in Wallet","step_up_token":"{}","review_hash":{}}}"#,
                    approval_token, request_json["approval_request"]["payload_hash"]
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(approved.status(), StatusCode::OK);
    let approved_body = axum::body::to_bytes(approved.into_body(), usize::MAX)
        .await
        .unwrap();
    let approved_json: serde_json::Value = serde_json::from_slice(&approved_body).unwrap();
    assert_eq!(
        approved_json["note"].as_str().unwrap(),
        "Approved and signed by built-in wallet."
    );

    let approvals = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/system/wallet/approvals")
                .header("x-elastos-home-token", system_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(approvals.status(), StatusCode::OK);
    let approvals_body = axum::body::to_bytes(approvals.into_body(), usize::MAX)
        .await
        .unwrap();
    let approvals_json: serde_json::Value = serde_json::from_slice(&approvals_body).unwrap();
    assert_eq!(approvals_json["pending_count"], 0);

    let auth_state = crate::auth::load_auth_state(dir.path()).unwrap();
    let event = auth_state
        .audit
        .iter()
        .find(|event| {
            event.event_type == "wallet.approval.completed"
                && event.challenge_id.as_deref() == Some(request_id)
        })
        .expect("BTC wallet approval completion audit event");
    assert_eq!(event.result, "completed");
    assert_eq!(
        event.principal_id.as_deref(),
        Some(authority.principal_id.as_str())
    );
    assert!(!event.signature.as_deref().unwrap_or_default().is_empty());
    assert!(event
        .signer_did
        .as_deref()
        .unwrap_or_default()
        .starts_with("did:key:"));
}

#[tokio::test]
async fn test_inbox_reject_resolved_wallet_request_returns_bad_request() {
    for surface in [INBOX_CAPSULE_ID, WALLET_CAPSULE_ID, SYSTEM_CAPSULE_ID] {
        for (status, expected) in [
            (
                "completed",
                if surface == INBOX_CAPSULE_ID {
                    StatusCode::BAD_REQUEST
                } else {
                    StatusCode::INTERNAL_SERVER_ERROR
                },
            ),
            ("approved", StatusCode::OK),
            ("pending", StatusCode::OK),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let authority = passkey_authority(dir.path());
            let token = app_token_for_authority(dir.path(), surface, &authority);
            let provider = MockWalletProvider {
                challenges: TokioMutex::default(),
                bitcoin_challenges: TokioMutex::default(),
                accounts: TokioMutex::default(),
                approvals: TokioMutex::new(vec![json!({
                    "request_id": "wallet-approval:resolved",
                    "principal_id": authority.principal_id,
                    "status": status,
                    "connector_id":"wallet-walletconnect", "approved_at":if status == "pending" { None } else { Some(now_ts()-1) },
                    "intent": "transaction_intent", "requested_by_actor":"browser",
                    "resource":"elastos://transaction", "reason":"Sent", "account_id":"fixture",
                    "address":"0xabc", "created_at":now_ts()-2, "expires_at":now_ts()+300
                })]),
                defaults: TokioMutex::default(),
                approvals_unavailable: TokioMutex::default(),
                reject_behaviour: TokioMutex::default(),
                ..Default::default()
            };
            let state = wallet_test_state_with_provider(dir.path(), provider).await;
            let app = gateway_router(state);
            let uri = if surface == INBOX_CAPSULE_ID {
                "/api/apps/inbox/actions".to_string()
            } else {
                format!("/api/apps/{surface}/wallet/approvals/wallet-approval:resolved/reject")
            };
            let input = if surface == INBOX_CAPSULE_ID {
                json!({"action_id":"wallet-reject-request:wallet-approval:resolved"})
            } else {
                json!({"reason":"Reject from stale card"})
            };
            let response = app
                .oneshot(
                    test_browser_request("localhost:61180", "null")
                        .method("POST")
                        .uri(uri)
                        .header("x-elastos-home-token", token)
                        .header(CONTENT_TYPE, "application/json")
                        .body(Body::from(input.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), expected, "{status}");
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            if status == "approved" {
                assert!(String::from_utf8_lossy(&body).contains("Request dismissed."));
                if surface != INBOX_CAPSULE_ID {
                    let response: serde_json::Value = serde_json::from_slice(&body).unwrap();
                    assert_eq!(response["receipt_status"], "dismissed");
                }
            }
            if expected == StatusCode::OK {
                let auth = crate::auth::load_auth_state(dir.path()).unwrap();
                let event = auth
                    .audit
                    .iter()
                    .find(|event| event.challenge_id.as_deref() == Some("wallet-approval:resolved"))
                    .unwrap();
                assert_eq!(
                    event.event_type,
                    if status == "approved" {
                        "wallet.approval.dismissed"
                    } else {
                        "wallet.approval.rejected"
                    },
                    "{surface} {status}"
                );
                assert_eq!(
                    event.result,
                    if status == "approved" {
                        "dismissed"
                    } else {
                        "rejected"
                    }
                );
                assert_eq!(
                    event.reason.as_str(),
                    if status == "approved" {
                        "Wallet approval dismissed through Runtime authority"
                    } else {
                        "Wallet approval rejected through Runtime authority"
                    }
                );
            }
            if expected != StatusCode::OK {
                let said = String::from_utf8(body.to_vec()).unwrap();
                if surface == INBOX_CAPSULE_ID {
                    assert_eq!(said, "This question is over.");
                } else {
                    assert!(said.contains("cannot be rejected"), "{said}");
                }
            }
        }
    }
}

#[test]
fn test_wallet_activity_summary_preserves_approval_and_late_receipt() {
    let mut request = json!({"request_id":"fixture", "status":"rejected", "intent":"transaction_intent",
        "requested_by_actor":"browser", "resource":"elastos://transaction", "reason":"Dismissed",
        "account_id":"fixture", "address":"0xabc", "created_at":10, "expires_at":20,
        "connector_id":"wallet-walletconnect"});
    assert!(
        serde_json::to_value(system_wallet_approval_summary(&request).unwrap())
            .unwrap()
            .get("approved_at")
            .is_none()
    );
    request["approved_at"] = json!(15);
    request["completed_at"] = json!(25);
    request["signed_result"] = json!({"transaction_hash":format!("0x{}", "a".repeat(64))});
    let summary = serde_json::to_value(system_wallet_approval_summary(&request).unwrap()).unwrap();
    assert_eq!(summary["status"], "rejected");
    assert_eq!(summary["approved_at"], 15);
    assert_eq!(summary["completed_at"], 25);
    assert_eq!(
        summary["transaction_hash"],
        request["signed_result"]["transaction_hash"]
    );
}

/// Of two requests in one second Activity names the later one first, whatever
/// their ids are. What waits for the person stands before both.
#[test]
fn test_wallet_activity_goes_by_the_order_in_which_the_requests_came() {
    let request = |id: &str, status: &str, at: u64| {
        let mut request = json!({"request_id":id, "status":status, "intent":"sign_message",
            "requested_by_actor":"browser", "resource":"elastos://wallet", "reason":"A question",
            "account_id":"fixture", "address":"0xabc", "created_at":at, "expires_at":90});
        if status != "pending" {
            request["completed_at"] = json!(at);
        }
        system_wallet_approval_summary(&request).unwrap()
    };
    let mut requests = vec![
        request("c", "pending", 5),
        request("a", "completed", 10),
        request("z", "completed", 20),
        request("b", "completed", 20),
        request("y", "rejected", 20),
    ];
    gateway_wallet_service::newest_first(&mut requests);
    let ids: Vec<_> = requests.iter().map(|one| one.request_id.as_str()).collect();
    assert_eq!(ids, ["c", "y", "b", "z", "a"]);
    // The clock was put back before the second one was answered.
    let mut requests = vec![
        request("before", "completed", 20),
        request("after", "completed", 20),
    ];
    requests[1].completed_at = Some(18);
    gateway_wallet_service::newest_first(&mut requests);
    assert_eq!(requests[0].request_id, "after");
}

/// Two requests wait at the same time. The one that was answered last stands
/// first, whether the answer was a yes or a no. One that nobody answered has no
/// later place than its question.
#[test]
fn test_wallet_activity_names_the_last_answer_first() {
    let request = |id: &str, status: &str, asked: u64, ended: u64| {
        let mut request = json!({"request_id":id, "status":status, "intent":"sign_message",
            "requested_by_actor":"browser", "resource":"elastos://wallet", "reason":"A question",
            "account_id":"fixture", "address":"0xabc", "created_at":asked, "expires_at":90,
            "resolved_at":ended});
        if status == "completed" {
            request["completed_at"] = json!(ended);
        }
        system_wallet_approval_summary(&request).unwrap()
    };
    for first in ["completed", "rejected"] {
        for second in ["completed", "rejected"] {
            for (one, two, order) in [(20, 30, ["two", "one"]), (30, 20, ["one", "two"])] {
                let mut requests = vec![
                    request("one", first, 10, one),
                    request("two", second, 11, two),
                ];
                gateway_wallet_service::newest_first(&mut requests);
                let ids: Vec<_> = requests.iter().map(|one| one.request_id.as_str()).collect();
                assert_eq!(ids, order, "{first} at {one}, {second} at {two}");
            }
        }
    }
    let mut requests = vec![
        request("late", "expired", 10, 40),
        request("no", "rejected", 11, 12),
    ];
    gateway_wallet_service::newest_first(&mut requests);
    assert_eq!(requests[0].request_id, "no");
}

/// Activity tells what a finished payment sent and to whom. Of an instruction
/// to a contract it gets the first bytes, and nothing that could be approved.
#[test]
fn test_wallet_activity_summary_names_what_a_finished_payment_sent() {
    let address = format!("0x{}", "1".repeat(40));
    let to = format!("0x{}", "2".repeat(40));
    let data = format!("0xa9059cbb{}", "0".repeat(128));
    let payload = json!({"transaction_type":"eip155_legacy", "chain_id":20, "from":address, "to":to,
        "data":data, "nonce":"0x7", "value":"0xb1a2bc2ec50000", "gas_limit":"0x5208", "gas_price":"0x1"});
    let hash = {
        use sha2::Digest as _;
        format!(
            "0x{:x}",
            sha2::Sha256::digest(serde_json::to_vec(&payload).unwrap())
        )
    };
    let mut request = json!({"request_id":"fixture", "status":"pending", "intent":"transaction_intent",
        "requested_by_actor":"browser", "resource":"elastos://transaction", "reason":"Pay",
        "account_id":"fixture", "address":address, "chain_namespace":"eip155:20", "created_at":10,
        "expires_at":20, "proof_type":"managed_evm", "payload":payload, "payload_hash":hash});
    let summary =
        |request: &Value| serde_json::to_value(system_wallet_approval_summary(request).unwrap());
    let waiting = summary(&request).unwrap();
    assert_eq!(waiting["review"]["transaction"]["data"], data.as_str());
    assert_eq!(waiting["review_hash"], hash.as_str());
    for status in ["completed", "rejected", "expired"] {
        request["status"] = json!(status);
        let shown = summary(&request).unwrap();
        let transaction = &shown["review"]["transaction"];
        assert_eq!(transaction["to"], to.as_str(), "{shown}");
        assert_eq!(transaction["value"], "0xb1a2bc2ec50000", "{shown}");
        assert_eq!(transaction["chain_id"], 20, "{shown}");
        assert_eq!(transaction["data"], "0xa9059cbb", "{shown}");
        assert_eq!(shown["review_hash"], Value::Null, "{shown}");
    }
    // An outside wallet still decides about this one.
    request["status"] = json!("approved");
    assert_eq!(summary(&request).unwrap()["review"], Value::Null);
}

/// A payment that Home signed counts as sent once the chain answered for it.
/// Until then its hash goes to Wallet under a name of its own.
#[test]
fn test_wallet_activity_summary_calls_a_signed_payment_sent_once_the_chain_answered() {
    let hash = format!("0x{}", "a".repeat(64));
    let mut request = json!({"request_id":"fixture", "status":"completed", "intent":"transaction_intent",
        "requested_by_actor":"browser", "resource":"elastos://transaction", "reason":"Pay",
        "account_id":"fixture", "address":"0xabc", "created_at":10, "expires_at":20, "completed_at":15,
        "proof_type":"managed_evm", "signed_result":{"transaction_hash":hash, "signed_transaction":"0x02"}});
    let summary =
        |request: &Value| serde_json::to_value(system_wallet_approval_summary(request).unwrap());
    let signed = summary(&request).unwrap();
    assert_eq!(signed["transaction_hash"], Value::Null);
    assert_eq!(signed["signed_transaction_hash"], hash.as_str());
    request["validated_chain_outcome"] = json!({"transaction_hash":hash});
    let sent = summary(&request).unwrap();
    assert_eq!(sent["transaction_hash"], hash.as_str());
    assert_eq!(sent["signed_transaction_hash"], Value::Null);
}
