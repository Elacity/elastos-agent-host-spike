use super::super::*;

#[cfg(unix)]
#[tokio::test]
async fn test_wallet_send_signs_and_broadcasts_managed_evm_transaction() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), WALLET_CAPSULE_ID, &authority);
    let wallet_read_authority =
        runtime_wallet_authority_for_app_token(dir.path(), WALLET_CAPSULE_ID, &token);
    let (state, wallet_provider) = wallet_chain_test_state_with_observer(dir.path()).await;
    let app = gateway_router(state.clone());

    let created = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/wallet/wallet/managed")
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"chain_namespace":"eip155:20","label":"ELA Wallet","create_new":true}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::OK);
    let body = axum::body::to_bytes(created.into_body(), usize::MAX)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let account = json["accounts"]
        .as_array()
        .and_then(|accounts| {
            accounts.iter().find(|account| {
                account
                    .get("chain_namespace")
                    .and_then(|value| value.as_str())
                    == Some("eip155:20")
            })
        })
        .expect("created EVM account");
    assert_eq!(account["signing_available"], true);
    assert_eq!(account["signing_status"], "managed_key_available");
    let account_id = account["account_id"].as_str().unwrap().to_string();
    let account_address = account["address"].as_str().unwrap();
    let expected_signed_transaction = mock_sign_eip155_transaction(&json!({
        "from": account_address,
        "to": "0x2222222222222222222222222222222222222222",
        "value": "0x1",
        "data": "0x",
        "chain_id": 20,
        "nonce": "0x1",
        "gas_price": "0x3b9aca00",
        "gas_limit": "0x5208"
    }))
    .unwrap();
    let expected_transaction_hash =
        signed_evm_transaction_hash_for_test(&expected_signed_transaction);
    let mut send_intent = json!({
        "account_id": account_id,
        "chain_namespace": "eip155:20",
        "to": "0x2222222222222222222222222222222222222222",
        "amount": "0.000000000000000001",
    });
    let post = async |path: &str, body: String| {
        let response = app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .method("POST")
                    .uri(path)
                    .header("x-elastos-home-token", token.clone())
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, String::from_utf8(bytes.to_vec()).unwrap())
    };
    let signed = |intent: &Value| {
        let mut body = intent.clone();
        body["step_up_token"] = json!(step_up_token_for_app_context(
            dir.path(),
            WALLET_CAPSULE_ID,
            &token,
            "wallet.send",
            intent,
        ));
        body.to_string()
    };
    let (send, review) = (
        "/api/apps/wallet/wallet/send",
        "/api/apps/wallet/wallet/send/review",
    );
    // Without a review, with a made-up one, and for another amount than the
    // shown one, nothing is signed.
    let (status, text) = post(send, signed(&send_intent)).await;
    assert!(status != StatusCode::OK && text.contains("Reload Wallet"));
    let (status, shown) = post(review, send_intent.to_string()).await;
    assert_eq!(status, StatusCode::OK, "{shown}");
    let shown: Value = serde_json::from_str(&shown).unwrap();
    assert_eq!(
        shown["review"]["transaction"],
        json!({"chain_id": 20, "from": account_address, "nonce": "0x1", "value": "0x1",
            "to": "0x2222222222222222222222222222222222222222", "data": "0x",
            "gas_price": "0x3b9aca00", "gas_limit": "0x5208"})
    );
    for (field, value) in [
        ("review_hash", json!(format!("0x{}", "0".repeat(64)))),
        ("amount", json!("1")),
        ("to", json!("0x3333333333333333333333333333333333333333")),
    ] {
        post(review, send_intent.to_string()).await;
        let mut other = send_intent.clone();
        other["review_hash"] = shown["review_hash"].clone();
        other[field] = value;
        let (status, text) = post(send, signed(&other)).await;
        assert!(
            status == StatusCode::BAD_REQUEST && text.contains("not the one Wallet showed"),
            "{field}: {text}"
        );
    }
    assert!(wallet_provider.provider.approvals.lock().await.is_empty());
    post(review, send_intent.to_string()).await;
    send_intent["review_hash"] = shown["review_hash"].clone();
    let send_token = step_up_token_for_app_context(
        dir.path(),
        WALLET_CAPSULE_ID,
        &token,
        "wallet.send",
        &send_intent,
    );
    let send_body = format!(
        r#"{{"account_id":"{account_id}","chain_namespace":"eip155:20","to":"0x2222222222222222222222222222222222222222","amount":"0.000000000000000001","step_up_token":"{}","review_hash":{}}}"#,
        send_token, send_intent["review_hash"]
    );
    reset_mock_chain_broadcast_count(&expected_signed_transaction);

    let sent = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/wallet/wallet/send")
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(send_body.clone()))
                .unwrap(),
        )
        .await
        .unwrap();
    let sent_status = sent.status();
    let body = axum::body::to_bytes(sent.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(
        sent_status,
        StatusCode::OK,
        "wallet send failed: {}",
        String::from_utf8_lossy(&body)
    );
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["schema"], "elastos.wallet.send-transaction-result/v1");
    assert_eq!(json["transaction_hash"], expected_transaction_hash.as_str());
    assert_eq!(
        json["signed_result"]["schema"],
        "elastos.wallet.signed-transaction-result/v1"
    );
    assert_eq!(
        json["receipt"]["schema"],
        "elastos.chain.broadcast_receipt/v1"
    );
    assert_eq!(mock_chain_broadcast_count(&expected_signed_transaction), 1);
    let effect_store = transaction_effect_store_for_test(
        &state,
        wallet_read_authority.verified_context().principal_id(),
    );
    let effects = effect_store["effects"].as_array().unwrap();
    assert_eq!(effects.len(), 1);
    assert!(effects[0].get("signed_transaction").is_none());
    assert_eq!(effects[0]["wallet_binding"]["kind"], "managed_signed");

    let encoded_account_id = account_id.replace(':', "%3A");
    let delete_token = step_up_token_for_app_context(
        dir.path(),
        WALLET_CAPSULE_ID,
        &token,
        "wallet.account.delete",
        &json!({ "account_id": account_id }),
    );
    let deleted = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("DELETE")
                .uri(format!(
                    "/api/apps/wallet/wallet/accounts/{encoded_account_id}"
                ))
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{"step_up_token":"{delete_token}"}}"#
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(deleted.status(), StatusCode::OK);

    let replay = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/wallet/wallet/send")
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(send_body))
                .unwrap(),
        )
        .await
        .unwrap();
    let replay_status = replay.status();
    let replay_body = axum::body::to_bytes(replay.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(
        replay_status,
        StatusCode::OK,
        "wallet send exact replay failed: {}",
        String::from_utf8_lossy(&replay_body)
    );
    let replay_json: serde_json::Value = serde_json::from_slice(&replay_body).unwrap();
    assert_eq!(replay_json["request_id"], json["request_id"]);
    assert_eq!(replay_json["transaction_hash"], json["transaction_hash"]);
    assert_eq!(replay_json["completion_status"], "complete");
    assert_eq!(mock_chain_broadcast_count(&expected_signed_transaction), 1);

    let summary = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/wallet/wallet/summary")
                .header("x-elastos-home-token", token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(summary.status(), StatusCode::OK);
    let body = axum::body::to_bytes(summary.into_body(), usize::MAX)
        .await
        .unwrap();
    let summary_json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let activity = summary_json["wallet_approvals"]["approval_requests"]
        .as_array()
        .unwrap();
    assert!(activity.iter().any(|request| {
        request["status"] == "completed"
            && request["capsule_id"] == WALLET_CAPSULE_ID
            && request["intent"] == "transaction_intent"
            && request["transaction_hash"] == expected_transaction_hash.as_str()
            && request["completed_at"].as_u64().is_some()
    }));
    assert_eq!(summary_json["wallet_approvals"]["pending_count"], 0);
    wallet_provider
        .assert_v2_account_operations(
            &wallet_read_authority,
            &[
                WalletOperationKind::CreateManagedAccount,
                WalletOperationKind::ListAccounts,
                // Five reviews, three refused sends and the one that is signed.
                WalletOperationKind::ListAccounts,
                WalletOperationKind::ListAccounts,
                WalletOperationKind::ListAccounts,
                WalletOperationKind::ListAccounts,
                WalletOperationKind::ListAccounts,
                WalletOperationKind::ListAccounts,
                WalletOperationKind::ListAccounts,
                WalletOperationKind::ListAccounts,
                WalletOperationKind::ListAccounts,
                WalletOperationKind::RevokeAccount,
                WalletOperationKind::ListAccounts,
                WalletOperationKind::ListAccounts,
            ],
        )
        .await;
    wallet_provider
        .assert_v2_approval_operations(
            &wallet_read_authority,
            &[
                WalletOperationKind::RequestApproval,
                WalletOperationKind::ListApprovals,
                WalletOperationKind::ApproveAndSignManaged,
                WalletOperationKind::AttachValidatedChainOutcome,
                WalletOperationKind::ListApprovals,
            ],
        )
        .await;

    let auth_state = crate::auth::load_auth_state(dir.path()).unwrap();
    assert!(auth_state.audit.iter().any(|event| {
        event.event_type == "wallet.transaction.requested" && event.result == "requested"
    }));
    assert!(auth_state.audit.iter().any(|event| {
        event.event_type == "wallet.approval.completed" && event.result == "completed"
    }));
    assert!(auth_state.audit.iter().any(|event| {
        event.event_type == "wallet.transaction.completed" && event.result == "completed"
    }));
}

#[cfg(unix)]
#[tokio::test]
async fn test_wallet_send_recovered_step_up_rejects_missing_transaction_effect() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), WALLET_CAPSULE_ID, &authority);
    let (state, _) = wallet_chain_test_state_with_observer(dir.path()).await;
    let app = gateway_router(state);
    let account_id = "wallet-account:missing";
    let mut send_intent = json!({
        "account_id": account_id,
        "chain_namespace": "eip155:20",
        "to": "0x2222222222222222222222222222222222222222",
        "amount": "0.000000000000000001",
    });
    send_intent["review_hash"] = json!(format!("0x{}", "0".repeat(64)));
    let send_token = step_up_token_for_app_context(
        dir.path(),
        WALLET_CAPSULE_ID,
        &token,
        "wallet.send",
        &send_intent,
    );
    let send_body = format!(
        r#"{{"account_id":"{account_id}","chain_namespace":"eip155:20","to":"0x2222222222222222222222222222222222222222","amount":"0.000000000000000001","step_up_token":"{send_token}","review_hash":{}}}"#,
        send_intent["review_hash"]
    );

    let first = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/wallet/wallet/send")
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(send_body.clone()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(first.status(), StatusCode::BAD_REQUEST);

    let recovered = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/wallet/wallet/send")
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(send_body))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = recovered.status();
    let body = axum::body::to_bytes(recovered.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(String::from_utf8_lossy(&body).contains("no durable Runtime effect"));
}

/// A chain whose fee and payment number move between two questions.
#[cfg(unix)]
#[derive(Default)]
struct MovingChain(std::sync::atomic::AtomicU64);

#[cfg(unix)]
#[async_trait::async_trait]
impl Provider for MovingChain {
    async fn handle(&self, request: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        MockChainProvider.handle(request).await
    }
    fn schemes(&self) -> Vec<&'static str> {
        MockChainProvider.schemes()
    }
    fn name(&self) -> &'static str {
        MockChainProvider.name()
    }
    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        let mut answer = MockChainProvider.send_raw(request).await?;
        if request["op"] == "prepare_transaction" {
            let step = self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            answer["data"]["nonce"] = json!(format!("0x{step:x}"));
            answer["data"]["gas_price"] = json!(format!("0x{:x}", step * 1_000_000_000));
        }
        Ok(answer)
    }
}

/// Send signs the fee and payment number that were shown, or nothing: also when
/// the chain moved on, with two windows, after a restart, and around a lock.
#[cfg(unix)]
#[tokio::test]
async fn test_wallet_send_signs_the_shown_fee_and_number_or_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), WALLET_CAPSULE_ID, &authority);
    let (state, wallet) = wallet_chain_test_state_with_observer(dir.path()).await;
    let registry = state.provider_registry.as_ref().unwrap();
    registry.unregister_sub_provider("chain").await.unwrap();
    registry
        .register_sub_provider("chain", Arc::new(MovingChain::default()))
        .await
        .unwrap();
    let app = gateway_router(state.clone());
    let post = async |path: &str, body: Value| {
        let response = app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .method("POST")
                    .uri(format!("/api/apps/wallet/wallet/{path}"))
                    .header("x-elastos-home-token", token.clone())
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, String::from_utf8(bytes.to_vec()).unwrap())
    };
    let created = json!({"chain_namespace": "eip155:20", "label": "Main", "create_new": true});
    let (status, created) = post("managed", created).await;
    assert_eq!(status, StatusCode::OK, "{created}");
    let created: Value = serde_json::from_str(&created).unwrap();
    let payment = |amount: &str| {
        json!({"account_id": created["accounts"][0]["account_id"], "chain_namespace": "eip155:20",
            "to": "0x2222222222222222222222222222222222222222", "amount": amount})
    };
    // What a window shows, and what it sends when the person signs.
    let review = async |amount: &str| {
        let (status, shown) = post("send/review", payment(amount)).await;
        assert_eq!(status, StatusCode::OK, "{shown}");
        serde_json::from_str::<Value>(&shown).unwrap()
    };
    let sign = async |amount: &str, shown: &Value| {
        let mut body = payment(amount);
        body["review_hash"] = shown["review_hash"].clone();
        let proof = step_up_token_for_app_context(
            dir.path(),
            WALLET_CAPSULE_ID,
            &token,
            "wallet.send",
            &body,
        );
        body["step_up_token"] = json!(proof);
        post("send", body).await
    };
    let signed = async || wallet.provider.approvals.lock().await.clone();
    let is_shown = |request: &Value, shown: &Value| {
        for field in ["to", "value", "data", "nonce", "gas_price", "gas_limit"] {
            assert_eq!(
                request["payload"][field], shown["review"]["transaction"][field],
                "{field}"
            );
        }
    };

    // Two windows: the older one signs nothing and leaves the newer one alone.
    // The chain moved on after each review, and the shown fee is signed.
    let older = review("1").await;
    let newer = review("2").await;
    assert_ne!(
        older["review"]["transaction"]["gas_price"],
        newer["review"]["transaction"]["gas_price"]
    );
    let (status, text) = sign("1", &older).await;
    assert!(
        status == StatusCode::BAD_REQUEST && text.contains("Review it again"),
        "{text}"
    );
    assert!(signed().await.is_empty());
    let (status, text) = sign("2", &newer).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(signed().await.len(), 1);
    is_shown(&signed().await[0], &newer);
    // A shown payment is signed once.
    let (status, _) = sign("2", &newer).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let before_restart = review("3").await;
    forget_shown_payments(dir.path());
    let (status, _) = sign("3", &before_restart).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(signed().await.len(), 1);

    let lock = async |locked: bool| {
        let account = &mut wallet.provider.accounts.lock().await[0];
        account["signing_available"] = json!(!locked);
        account["signing_status"] = json!(if locked {
            "wallet_locked"
        } else {
            "managed_key_available"
        });
    };
    let before_lock = review("4").await;
    lock(true).await;
    let (status, text) = sign("4", &before_lock).await;
    assert_eq!(status, StatusCode::CONFLICT, "{text}");
    assert_eq!(signed().await.len(), 1);
    lock(false).await;
    let (status, text) = sign("4", &before_lock).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(signed().await.len(), 2);
    is_shown(&signed().await[1], &before_lock);
}

/// The chain takes a payment and its answer is lost: Send answers that the
/// payment may have been sent, with its hash, and Activity shows it as signed
/// and not confirmed. Once the chain knows the payment, it is sent.
#[cfg(unix)]
#[tokio::test]
async fn test_wallet_send_says_when_a_payment_may_have_been_sent() {
    let home = SendHome::new().await;
    let shown = home.review("0.5").await;
    let signed = mock_sign_eip155_transaction(&shown["review"]["transaction"]).unwrap();
    let hash = signed_evm_transaction_hash_for_test(&signed);
    reset_mock_chain_broadcast_count(&signed);
    mark_mock_chain_broadcast_uncertain(&signed, false);

    let body = home.signed("0.5", &shown);
    let (status, text) = home.post("send", body.clone()).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let answer: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(answer["completion_status"], "unknown", "{answer}");
    assert_eq!(answer["transaction_hash"], hash.as_str());
    assert_eq!(answer["receipt"], Value::Null);
    let activity = || home.activity(0);
    let row = activity().await;
    assert_eq!(row["status"], "completed", "{row}");
    assert_eq!(row["transaction_hash"], Value::Null);
    assert_eq!(row["signed_transaction_hash"], hash.as_str());

    // The same request asks the chain again and never sends again.
    hide_mock_chain_transaction(&hash, false);
    let (status, text) = home.post("send", body).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let answer: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(answer["completion_status"], "complete", "{answer}");
    assert_eq!(activity().await["transaction_hash"], hash.as_str());
    assert_eq!(mock_chain_broadcast_count(&signed), 1);

    // The answer is lost and the chain knows the payment: it is sent.
    let shown = home.review("0.75").await;
    let signed = mock_sign_eip155_transaction(&shown["review"]["transaction"]).unwrap();
    reset_mock_chain_broadcast_count(&signed);
    mark_mock_chain_broadcast_uncertain(&signed, true);
    let (status, text) = home.post("send", home.signed("0.75", &shown)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let answer: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(answer["completion_status"], "complete", "{answer}");
    assert_eq!(mock_chain_broadcast_count(&signed), 1);
}

/// A site that asks for many payments keeps the owner's own Send free.
#[cfg(unix)]
#[tokio::test]
async fn test_a_site_with_many_payment_requests_leaves_send_free() {
    let home = SendHome::new().await;
    let browser = app_token_for_authority(home.dir.path(), BROWSER_CAPSULE_ID, &home.authority);
    let mut taken = 0;
    let ask = async |value: u32| {
        let request = json!({"method": "eth_sendTransaction",
            "params": [{"from": home.account["address"], "to": home.to, "value": format!("0x{value:x}"), "data": "0x"}],
            "account_id": home.account["account_id"], "chain_namespace": "eip155:20", "address": home.account["address"],
            "page_url": "https://shop.example/pay", "origin": "https://shop.example"});
        home.ask(
            &browser,
            "/api/apps/browser/wallet/request-transaction",
            request,
        )
        .await
    };
    for value in 1..=130 {
        let (status, text) = ask(value).await;
        if status == StatusCode::OK {
            taken += 1;
        } else {
            assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{text}");
            assert!(text.contains("Try again in ten minutes"), "{text}");
        }
    }
    let shown = home.review("0.25").await;
    let (status, text) = home.post("send", home.signed("0.25", &shown)).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "after {taken} site payments: {text}"
    );
    assert_eq!(taken, 10);

    // A rejected request gives its place back at once.
    let waiting = home.wallet.provider.approvals.lock().await[0].clone();
    assert_eq!(waiting["status"], "pending");
    let waiting = waiting["request_id"].as_str().unwrap();
    let path = format!("approvals/{waiting}/reject");
    let (status, text) = home.post(&path, json!({})).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let (status, text) = ask(131).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let (status, _) = ask(132).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
}

/// One Browser window keeps the owner's own Send free too, however many sites
/// it names.
#[cfg(unix)]
#[tokio::test]
async fn test_a_browser_window_with_many_sites_leaves_send_free() {
    let home = SendHome::new().await;
    let browser = app_token_for_authority(home.dir.path(), BROWSER_CAPSULE_ID, &home.authority);
    let mut taken = 0;
    for site in 1..=130 {
        let origin = format!("https://shop{site}.example");
        let (status, text) = home.asks_as_site(&browser, &origin, &origin).await;
        if status == StatusCode::OK {
            taken += 1;
        } else {
            assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{text}");
            assert_eq!(
                text,
                "This Browser window asked for too many payments. Try again in ten minutes."
            );
        }
    }
    let shown = home.review("0.25").await;
    let (status, text) = home.post("send", home.signed("0.25", &shown)).await;
    assert_eq!(
        status,
        StatusCode::OK,
        "after {taken} site payments: {text}"
    );
    assert_eq!(taken, 20);

    // Another window still asks.
    let other = app_token_for_authority(home.dir.path(), BROWSER_CAPSULE_ID, &home.authority);
    let origin = "https://other.example";
    let (status, text) = home.asks_as_site(&other, origin, origin).await;
    assert_eq!(status, StatusCode::OK, "{text}");
}

/// Wallet names the site of the page on a payment and on a message, or Home
/// takes no request.
#[cfg(unix)]
#[tokio::test]
async fn test_a_site_request_names_the_site_of_its_page() {
    let home = SendHome::new().await;
    let browser = app_token_for_authority(home.dir.path(), BROWSER_CAPSULE_ID, &home.authority);
    let page = "https://shop.example";
    for origin in [
        "https://bank.example",
        "http://shop.example",
        "https://shop.example/",
        "a",
        "",
    ] {
        let (status, text) = home.asks_as_site(&browser, page, origin).await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "payment as {origin}: {text}"
        );
        let (status, text) = home.signs_as_site(&browser, page, origin).await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "message as {origin}: {text}"
        );
    }
    assert!(home.wallet.provider.approvals.lock().await.is_empty());
    let (status, text) = home.asks_as_site(&browser, page, page).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let (status, text) = home.signs_as_site(&browser, page, page).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let asked = home.wallet.provider.approvals.lock().await;
    assert_eq!(asked.len(), 2);
    for request in asked.iter() {
        assert_eq!(request["payload"]["origin"], page);
    }
}

/// The chain took a payment and Wallet's own record does not say so yet:
/// Activity shows it as sent.
#[cfg(unix)]
#[tokio::test]
async fn test_wallet_activity_shows_what_the_chain_took_before_its_own_record_does() {
    let home = SendHome::new().await;
    let shown = home.review("0.35").await;
    let (status, text) = home.post("send", home.signed("0.35", &shown)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let hash = home.activity(0).await["transaction_hash"].clone();
    assert!(hash.is_string());
    let own = home.wallet.provider.approvals.lock().await[0]
        .as_object_mut()
        .unwrap()
        .remove("validated_chain_outcome");
    assert!(own.is_some());
    let row = home.activity(0).await;
    assert_eq!(row["transaction_hash"], hash, "{row}");
    assert_eq!(row["signed_transaction_hash"], Value::Null, "{row}");
}

/// The payment's number went to another one: Send and Activity say so, and
/// Activity gets no hash of a sent payment.
#[cfg(unix)]
#[tokio::test]
async fn test_wallet_activity_says_that_another_payment_used_the_number() {
    let home = SendHome::new().await;
    let registry = home.state.provider_registry.as_ref().unwrap();
    registry.unregister_sub_provider("chain").await.unwrap();
    let chain = Arc::new(super::super::library::UsedNumberChain);
    registry
        .register_sub_provider("chain", chain)
        .await
        .unwrap();
    let shown = home.review("0.45").await;
    let body = home.signed("0.45", &shown);
    // The refused payment, and one look at the chain that finds nothing.
    let (status, text) = home.post("send", body.clone()).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let answer: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(answer["completion_status"], "unknown", "{answer}");
    // From the next look on, Send says what Activity says.
    for _ in 0..2 {
        let (status, text) = home.post("send", body.clone()).await;
        assert_eq!(status, StatusCode::CONFLICT, "{text}");
        assert_eq!(text, gateway_transaction_effects::TRANSACTION_NUMBER_USED);
    }
    let row = home.activity(0).await;
    assert_eq!(row["wallet_outcome"], "number_used", "{row}");
    assert_eq!(row["transaction_hash"], Value::Null, "{row}");
}

/// A Home with one built-in address, and what its Wallet page asks.
#[cfg(unix)]
struct SendHome {
    dir: tempfile::TempDir,
    state: GatewayState,
    wallet: Arc<RecordingWalletProvider>,
    app: Router,
    authority: TestPasskeyAuthority,
    token: String,
    account: Value,
    to: &'static str,
}

#[cfg(unix)]
impl SendHome {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let authority = passkey_authority(dir.path());
        let token = app_token_for_authority(dir.path(), WALLET_CAPSULE_ID, &authority);
        let (state, wallet) = wallet_chain_test_state_with_observer(dir.path()).await;
        let mut home = Self {
            dir,
            app: gateway_router(state.clone()),
            state,
            wallet,
            authority,
            token,
            account: Value::Null,
            to: "0x2222222222222222222222222222222222222222",
        };
        let create = json!({"chain_namespace": "eip155:20", "label": "Main", "create_new": true});
        let (status, created) = home.post("managed", create).await;
        assert_eq!(status, StatusCode::OK, "{created}");
        home.account = serde_json::from_str::<Value>(&created).unwrap()["accounts"][0].clone();
        home
    }

    async fn ask(&self, token: &str, path: &str, body: Value) -> (StatusCode, String) {
        let request = test_browser_request("localhost:61180", "null")
            .method(if body.is_null() { "GET" } else { "POST" })
            .uri(path)
            .header("x-elastos-home-token", token)
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, String::from_utf8(bytes.to_vec()).unwrap())
    }

    async fn post(&self, path: &str, body: Value) -> (StatusCode, String) {
        let path = format!("/api/apps/wallet/wallet/{path}");
        self.ask(&self.token, &path, body).await
    }

    async fn get(&self, path: &str) -> (StatusCode, Value) {
        let (status, text) = self.post(path, Value::Null).await;
        (status, serde_json::from_str(&text).unwrap())
    }

    async fn activity(&self, index: usize) -> Value {
        let (_, summary) = self.get("summary").await;
        summary["wallet_approvals"]["approval_requests"][index].clone()
    }

    fn payment(&self, amount: &str) -> Value {
        json!({"account_id": self.account["account_id"], "chain_namespace": "eip155:20",
            "to": self.to, "amount": amount})
    }

    async fn review(&self, amount: &str) -> Value {
        let (status, shown) = self.post("send/review", self.payment(amount)).await;
        assert_eq!(status, StatusCode::OK, "{shown}");
        serde_json::from_str(&shown).unwrap()
    }

    /// A payment that `origin` asks for on the front page of `site`.
    async fn asks_as_site(&self, browser: &str, site: &str, origin: &str) -> (StatusCode, String) {
        let payment =
            json!([{"from": self.account["address"], "to": self.to, "value": "0x1", "data": "0x"}]);
        self.asks_from_page(
            browser,
            site,
            origin,
            ("transaction", "eth_sendTransaction", payment),
        )
        .await
    }

    /// A message that `origin` asks to sign on the front page of `site`.
    async fn signs_as_site(&self, browser: &str, site: &str, origin: &str) -> (StatusCode, String) {
        let message = json!(["Sign in", self.account["address"]]);
        self.asks_from_page(
            browser,
            site,
            origin,
            ("signature", "personal_sign", message),
        )
        .await
    }

    async fn asks_from_page(
        &self,
        browser: &str,
        site: &str,
        origin: &str,
        (kind, method, params): (&str, &str, Value),
    ) -> (StatusCode, String) {
        let request = json!({"method": method, "params": params,
            "account_id": self.account["account_id"], "chain_namespace": "eip155:20",
            "address": self.account["address"], "page_url": format!("{site}/"), "origin": origin});
        let path = format!("/api/apps/browser/wallet/request-{kind}");
        self.ask(browser, &path, request).await
    }

    /// What the page posts after the passkey.
    fn signed(&self, amount: &str, shown: &Value) -> Value {
        let mut body = self.payment(amount);
        body["review_hash"] = shown["review_hash"].clone();
        body["step_up_token"] = json!(step_up_token_for_app_context(
            self.dir.path(),
            WALLET_CAPSULE_ID,
            &self.token,
            "wallet.send",
            &body,
        ));
        body
    }
}
