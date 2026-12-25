use super::super::*;

const MANAGED_ADDRESS: &str = "0x1111111111111111111111111111111111111111";

fn signed_message_payload(message: &str) -> Value {
    json!({
        "schema": "elastos.browser.wallet-signature-request/v1",
        "method": "personal_sign",
        "address": MANAGED_ADDRESS,
        "message": message,
    })
}

fn payload_hash(payload: &Value) -> String {
    format!(
        "0x{:x}",
        Sha256::digest(serde_json::to_vec(payload).unwrap())
    )
}

#[cfg(unix)]
#[tokio::test]
async fn test_system_can_select_default_wallet_without_exposing_connector_authority() {
    let dir = tempfile::tempdir().unwrap();
    let context = bind_device_session_grant(dir.path(), &[SYSTEM_CAPSULE_ID]).unwrap();
    let token =
        issue_home_launch_token_with_context(dir.path(), SYSTEM_CAPSULE_ID, &context).unwrap();
    let account_id = "wallet:eip155:8453:0xA4C02dB8653DD0cA18A8736D693B0dB85C5b246C";
    let provider = MockWalletProvider {
        challenges: TokioMutex::default(),
        bitcoin_challenges: TokioMutex::default(),
        accounts: TokioMutex::new(vec![json!({
            "account_id": account_id,
            "principal_id": context.principal_id(),
            "proof_binding_id": "proof:wallet:siwe:eip155:8453:0xa4c02db8653dd0ca18a8736d693b0db85c5b246c",
            "chain_namespace": "eip155:8453",
            "address": "0xA4C02dB8653DD0cA18A8736D693B0dB85C5b246C",
            "proof_type": "siwe",
            "connector_id": "wallet-metamask",
            "linked_at": 20
        })]),
        approvals: TokioMutex::default(),
        defaults: TokioMutex::default(),
        ..MockWalletProvider::default()
    };
    let app = gateway_router(wallet_test_state_with_provider(dir.path(), provider).await);

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/system/wallet/default")
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"account_id":"{account_id}","chain_namespace":"eip155:8453","intent":"transaction_intent"}}"#
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["linked_count"], 1);
    assert_eq!(json["default_accounts"][0]["account_id"], account_id);
    assert_eq!(json["default_accounts"][0]["intent"], "transaction_intent");
}

#[cfg(unix)]
#[tokio::test]
async fn test_wallet_approves_managed_wallet_request_and_executes_signature() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token =
        projection_launch_token_for_authority_context(dir.path(), WALLET_CAPSULE_ID, &authority);
    let wallet_authority =
        runtime_wallet_authority_for_app_token(dir.path(), WALLET_CAPSULE_ID, &token);
    let payload = signed_message_payload("Publish this document");
    let payload_hash = payload_hash(&payload);
    let provider = MockWalletProvider {
        challenges: TokioMutex::default(),
        bitcoin_challenges: TokioMutex::default(),
        accounts: TokioMutex::default(),
        approvals: TokioMutex::new(vec![json!({
            "request_id": "wallet-approval:managed",
            "status": "pending",
            "intent": "browser_personal_sign",
            "capsule_id": "documents",
            "resource": "elastos://content/publish",
            "reason": "Publish document revision",
            "account_id": "wallet:eip155:20:0x1111111111111111111111111111111111111111",
            "address": "0x1111111111111111111111111111111111111111",
            "proof_type": "managed_evm",
            "payload_hash": payload_hash,
            "payload": payload,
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

    let missing_fresh_token = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/wallet/wallet/managed-approvals/wallet-approval%3Amanaged/approve")
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"reason":"Looks correct"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(missing_fresh_token.status(), StatusCode::FORBIDDEN);
    let missing_body = axum::body::to_bytes(missing_fresh_token.into_body(), usize::MAX)
        .await
        .unwrap();
    let missing_text = String::from_utf8(missing_body.to_vec()).unwrap();
    assert!(missing_text.contains("fresh passkey verification is required"));

    // System has no door for approvals: they belong to Wallet, which shows them.
    let system = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/system/wallet/approvals/wallet-approval%3Amanaged/approve")
                .header("x-elastos-home-token", authority.system_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"reason":"Looks correct"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(system.status(), StatusCode::BAD_REQUEST);
    let system = axum::body::to_bytes(system.into_body(), usize::MAX)
        .await
        .unwrap();
    let system = String::from_utf8(system.to_vec()).unwrap();
    assert!(
        system.contains("unknown wallet connector capsule"),
        "{system}"
    );

    let approval_token = step_up_token_for_app_context(
        dir.path(),
        WALLET_CAPSULE_ID,
        &token,
        "wallet.approve",
        &json!({
            "request_id": "wallet-approval:managed",
            "reason": "Looks correct",
            "review_hash": payload_hash,
        }),
    );
    let approved = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/wallet/wallet/managed-approvals/wallet-approval%3Amanaged/approve")
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"reason":"Looks correct","step_up_token":"{}","review_hash":"{}"}}"#,
                    approval_token, payload_hash
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(approved.status(), StatusCode::OK);
    let body = axum::body::to_bytes(approved.into_body(), usize::MAX)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["pending_count"], 0);
    assert_eq!(json["note"], "Approved and signed by built-in wallet.");
    wallet_provider
        .assert_v2_approval_operations(
            &wallet_authority,
            &[
                WalletOperationKind::ListApprovals,
                WalletOperationKind::ListApprovals,
                WalletOperationKind::ApproveAndSignManaged,
                WalletOperationKind::ListApprovals,
            ],
        )
        .await;
}

#[cfg(unix)]
#[tokio::test]
async fn test_wallet_does_not_sign_external_wallet_request() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token =
        projection_launch_token_for_authority_context(dir.path(), WALLET_CAPSULE_ID, &authority);
    let provider = MockWalletProvider {
        challenges: TokioMutex::default(),
        bitcoin_challenges: TokioMutex::default(),
        accounts: TokioMutex::default(),
        approvals: TokioMutex::new(vec![json!({
            "request_id": "wallet-approval:external",
            "status": "pending",
            "intent": "publish_envelope",
            "capsule_id": "documents",
            "resource": "elastos://content/publish",
            "reason": "Publish document revision",
            "account_id": "wallet:eip155:20:0xabc",
            "address": "0xabc",
            "proof_type": "siwe",
            "connector_id": "wallet-metamask",
            "payload_hash": "0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "principal_id": authority.principal_id.clone(),
            "session_id": authority.session_id.clone(),
            "created_at": 10,
            "expires_at": 20
        })]),
        defaults: TokioMutex::default(),
        ..MockWalletProvider::default()
    };
    let app = gateway_router(wallet_test_state_with_provider(dir.path(), provider).await);

    let approval_token = step_up_token_for_app_context(
        dir.path(),
        WALLET_CAPSULE_ID,
        &token,
        "wallet.approve",
        &json!({
            "request_id": "wallet-approval:external",
            "reason": "Looks correct",
        }),
    );
    let approved = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/wallet/wallet/managed-approvals/wallet-approval%3Aexternal/approve")
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"reason":"Looks correct","step_up_token":"{}"}}"#,
                    approval_token
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(approved.status(), StatusCode::BAD_REQUEST);
    let body = axum::body::to_bytes(approved.into_body(), usize::MAX)
        .await
        .unwrap();
    let text = String::from_utf8(body.to_vec()).unwrap();
    assert!(text.contains("approval method"));
}

/// The passkey stands for the text that Wallet showed. A request that changed
/// since, the hash of another request, a page that names no hash, and a request
/// Home cannot show are all refused, and nothing is signed.
#[cfg(unix)]
#[tokio::test]
async fn test_wallet_signs_only_the_request_that_was_shown() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token =
        projection_launch_token_for_authority_context(dir.path(), WALLET_CAPSULE_ID, &authority);
    let request = |id: &str, payload: Value| {
        json!({
            "schema": "elastos.wallet.approval_request/v1",
            "request_id": id,
            "status": "pending",
            "intent": "browser_personal_sign",
            "requested_by_actor": "browser",
            "resource": "elastos://wallet/eip155:20/sign/browser_personal_sign",
            "reason": "Browser asks you to sign a message.",
            "account_id": "wallet:eip155:20:managed",
            "chain_namespace": "eip155:20",
            "address": MANAGED_ADDRESS,
            "proof_type": "managed_evm",
            "payload_hash": payload_hash(&payload),
            "payload": payload,
            "principal_id": authority.principal_id.clone(),
            "session_id": authority.session_id.clone(),
            "created_at": now_ts(),
            "expires_at": now_ts() + 600,
        })
    };
    let provider = MockWalletProvider {
        approvals: TokioMutex::new(vec![
            request("request:shown", signed_message_payload("Pay 1")),
            request("request:other", signed_message_payload("Pay 2")),
            request("request:unclear", json!({"method": "personal_sign"})),
        ]),
        ..MockWalletProvider::default()
    };
    let (state, recorder) = wallet_test_state_with_recording_provider(dir.path(), provider).await;
    let app = gateway_router(state);
    let summary = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/wallet/wallet/summary")
                .header("x-elastos-home-token", token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let bytes = axum::body::to_bytes(summary.into_body(), usize::MAX)
        .await
        .unwrap();
    let summary: Value = serde_json::from_slice(&bytes).unwrap();
    let shown = summary["wallet_approvals"]["approval_requests"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(
        shown[0]["review"],
        json!({"kind": "message", "text": "Pay 1"})
    );
    assert!(shown[2].get("review").is_none());

    // The step-up token always carries exactly what the page sends.
    let approve = |id: &'static str, hash: Option<Value>| {
        let mut intent = json!({"request_id": id, "reason": "Approved in Wallet"});
        let mut body = json!({"reason": "Approved in Wallet"});
        if let Some(hash) = hash {
            intent["review_hash"] = hash.clone();
            body["review_hash"] = hash;
        }
        body["step_up_token"] = json!(step_up_token_for_app_context(
            dir.path(),
            WALLET_CAPSULE_ID,
            &token,
            "wallet.approve",
            &intent,
        ));
        let route = id.replace(':', "%3A");
        let call = app.clone().oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!(
                    "/api/apps/wallet/wallet/managed-approvals/{route}/approve"
                ))
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        );
        async move {
            let response = call.await.unwrap();
            let ok = response.status() == StatusCode::OK;
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            (ok, String::from_utf8(bytes.to_vec()).unwrap())
        }
    };
    let hash = |index: usize| Some(shown[index]["review_hash"].clone());
    for (id, sent, answer) in [
        ("request:shown", hash(1), "This request changed"),
        ("request:shown", None, "Reload Wallet"),
        (
            "request:unclear",
            hash(2),
            "cannot show what this would sign",
        ),
    ] {
        let (ok, text) = approve(id, sent).await;
        assert!(!ok && text.contains(answer), "{id}: {text}");
    }
    let changed = signed_message_payload("Pay 1000");
    {
        let mut stored = recorder.provider.approvals.lock().await;
        stored[0]["payload_hash"] = json!(payload_hash(&changed));
        stored[0]["payload"] = changed;
    }
    let (ok, text) = approve("request:shown", hash(0)).await;
    assert!(!ok && text.contains("This request changed"), "{text}");
    for stored in recorder.provider.approvals.lock().await.iter() {
        assert_eq!(stored["status"], "pending", "nothing was signed: {stored}");
    }

    let (ok, text) = approve("request:other", hash(1)).await;
    assert!(ok, "{text}");
    assert_eq!(
        recorder.provider.approvals.lock().await[1]["status"],
        "completed"
    );
}
