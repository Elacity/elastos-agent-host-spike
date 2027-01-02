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
    // An amount of its own: broadcasts are counted by the signed payment, for all
    // tests of this program together.
    let expected_signed_transaction = mock_sign_eip155_transaction(&json!({
        "from": account_address,
        "to": "0x2222222222222222222222222222222222222222",
        "value": "0x47",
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
        "amount": "0.000000000000000071",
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
        json!({"chain_id": 20, "from": account_address, "nonce": "0x1", "value": "0x47",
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
        r#"{{"account_id":"{account_id}","chain_namespace":"eip155:20","to":"0x2222222222222222222222222222222222222222","amount":"0.000000000000000071","step_up_token":"{}","review_hash":{}}}"#,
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
            // Activity names the receiver and the amount of a finished payment.
            && request["review"]["transaction"]["to"] == send_intent["to"]
            && request["review"]["transaction"]["value"]
                == shown["review"]["transaction"]["value"]
            && request["review_hash"].is_null()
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

    // Two windows, each with its own payment and number. Each signs what it
    // showed, and neither signs what the other one shows.
    let older = review("1").await;
    let newer = review("2").await;
    assert_ne!(
        older["review"]["transaction"]["gas_price"],
        newer["review"]["transaction"]["gas_price"]
    );
    for (amount, shown) in [("2", &older), ("1", &newer)] {
        let (status, text) = sign(amount, shown).await;
        assert!(
            status == StatusCode::BAD_REQUEST && text.contains("not the one Wallet showed"),
            "{text}"
        );
    }
    assert!(signed().await.is_empty());
    for (count, amount, shown) in [(1, "1", &older), (2, "2", &newer)] {
        let (status, text) = sign(amount, shown).await;
        assert_eq!(status, StatusCode::OK, "{text}");
        assert_eq!(signed().await.len(), count);
        is_shown(&signed().await[count - 1], shown);
        // A shown payment is signed once.
        let (status, _) = sign(amount, shown).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(signed().await.len(), count);
    }

    let before_restart = review("3").await;
    forget_shown_payments(dir.path());
    let (status, _) = sign("3", &before_restart).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(signed().await.len(), 2);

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
    assert_eq!(signed().await.len(), 2);
    lock(false).await;
    let (status, text) = sign("4", &before_lock).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(signed().await.len(), 3);
    is_shown(&signed().await[2], &before_lock);

    // Eight payments can lie open. The ninth takes the place of the first.
    let mut open = Vec::new();
    for amount in 11..=19 {
        open.push((amount.to_string(), review(&amount.to_string()).await));
    }
    let (status, _) = sign(&open[0].0, &open[0].1).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, text) = sign(&open[1].0, &open[1].1).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(signed().await.len(), 4);
    is_shown(&signed().await[3], &open[1].1);
}

/// The chain takes one payment for each number of an address. When a second
/// window shows a payment with the number that the first one used, it signs
/// nothing, says why, and can be reviewed again.
#[cfg(unix)]
#[tokio::test]
async fn test_a_second_wallet_window_reviews_again_when_its_number_was_used() {
    let home = SendHome::new().await;
    let first = home.review("0.61").await;
    let second = home.review("0.62").await;
    let number = |shown: &Value| shown["review"]["transaction"]["nonce"].clone();
    assert_eq!(number(&first), number(&second));
    let (status, text) = home.post("send", home.signed("0.61", &first)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    for _ in 0..2 {
        let (status, text) = home.post("send", home.signed("0.62", &second)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            text,
            "Another payment from this address went first. Review this one again."
        );
    }
    assert_eq!(home.wallet.provider.approvals.lock().await.len(), 1);
    let anew = home.review("0.62").await;
    let (status, text) = home.post("send", home.signed("0.62", &anew)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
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

/// Upper and lower case together in an address are its own check: Home prepares
/// no payment to an address that fails it, and takes one without such a check.
#[cfg(unix)]
#[tokio::test]
async fn test_wallet_send_checks_upper_and_lower_case_of_an_address() {
    let mut home = SendHome::new().await;
    let right = "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed";
    let lower = "0x5aaeb6053f3e94c9b9a09f33669435e7ef1beaed";
    let upper = "0x5AAEB6053F3E94C9B9A09F33669435E7EF1BEAED";
    for to in [right, lower, upper] {
        home.to = to;
        let shown = home.review("0.5").await;
        let sent_to = shown["review"]["transaction"]["to"].as_str().unwrap();
        assert!(sent_to.eq_ignore_ascii_case(to), "{sent_to}");
    }
    // Two times a wrong letter, a letter in the wrong case, and a wrong digit.
    for to in [
        "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAee",
        "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeBed",
        "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1Beaed",
        "0x6aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed",
    ] {
        home.to = to;
        let (status, text) = home.post("send/review", home.payment("0.5")).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{to}: {text}");
        assert!(text.contains("may be wrong"), "{text}");
    }
    // The step after the passkey asks the same.
    home.to = right;
    let shown = home.review("0.5").await;
    home.to = "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAee";
    let (status, text) = home.post("send", home.signed("0.5", &shown)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{text}");
    assert!(text.contains("may be wrong"), "{text}");
    assert!(home.wallet.provider.approvals.lock().await.is_empty());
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

/// A site asks for the same payment again. While the request is open, or signed
/// and not sent yet, the site gets that one. After it was rejected, ran out of
/// time or was sent, Wallet asks the person anew, and says that it was sent.
#[cfg(unix)]
#[tokio::test]
async fn test_a_site_can_ask_for_the_same_payment_again() {
    let home = SendHome::new().await;
    let browser = app_token_for_authority(home.dir.path(), BROWSER_CAPSULE_ID, &home.authority);
    let ask = async || home.site_payment(&browser).await;
    let approvals = &home.wallet.provider.approvals;
    let mut seen = Vec::new();
    let mut anew = |request: &Value| {
        assert_eq!(request["status"], "pending", "{request}");
        assert!(!seen.contains(&request["request_id"]), "{request}");
        seen.push(request["request_id"].clone());
    };
    let reject = async |request: &Value| {
        let path = format!(
            "approvals/{}/reject",
            request["request_id"].as_str().unwrap()
        );
        let (status, text) = home.post(&path, json!({})).await;
        assert_eq!(status, StatusCode::OK, "{text}");
    };

    let first = ask().await;
    anew(&first);
    assert_eq!(ask().await["request_id"], first["request_id"]);
    reject(&first).await;
    let second = ask().await;
    anew(&second);
    assert_eq!(ask().await["request_id"], second["request_id"]);
    approvals.lock().await[1]["status"] = json!("expired");
    let third = ask().await;
    anew(&third);
    assert_eq!(third["reason"], first["reason"]);
    assert_eq!(approvals.lock().await.len(), 3);

    // Signed, and the page went away before it was sent: nothing is signed twice.
    let hash = home
        .wallet
        .provider
        .complete_latest_transaction_approval()
        .await;
    let again = ask().await;
    assert_eq!(again["request_id"], third["request_id"]);
    assert_eq!(again["status"], "completed");
    let (status, sent) = home.site_sends(&browser, &third).await;
    assert_eq!(status, StatusCode::OK, "{sent}");
    let sent: Value = serde_json::from_str(&sent).unwrap();
    assert_eq!(sent["transaction_hash"], hash.as_str());
    assert_eq!(sent["completion_status"], "complete", "{sent}");

    let fourth = ask().await;
    anew(&fourth);
    let said = "It asked for the same before, and that one was sent.";
    assert!(fourth["reason"].as_str().unwrap().ends_with(said));
    assert_eq!(ask().await["request_id"], fourth["request_id"]);
    reject(&fourth).await;
    let fifth = ask().await;
    anew(&fifth);
    assert!(fifth["reason"].as_str().unwrap().ends_with(said));

    // Another wallet may have sent what it got and did not answer, so that stays.
    let mut other = approvals.lock().await;
    let last = other.last_mut().unwrap();
    last["connector_id"] = json!("wallet-metamask");
    last["approved_at"] = json!(crate::auth::now_ts());
    last["status"] = json!("expired");
    drop(other);
    // Such a request names its wallet from the start, so Home's copy does too.
    let mut effects = home.list();
    effects.last_mut().unwrap()["approval_snapshot"]["connector_id"] = json!("wallet-metamask");
    home.put_list(effects);
    let kept = ask().await;
    assert_eq!(kept["request_id"], fifth["request_id"]);
    assert_eq!(kept["status"], "expired", "{kept}");

    // Another window of Browser has a request of its own, with the same words.
    let window = app_token_for_authority(home.dir.path(), BROWSER_CAPSULE_ID, &home.authority);
    let sixth = home.site_payment(&window).await;
    anew(&sixth);
    assert!(sixth["reason"].as_str().unwrap().ends_with(said));
}

/// A site's payment left Home. Whatever Home still has to do or to learn about
/// it, the same window asks for no second one, and another window's request says
/// what is known. Only one that can never be made is not spoken of.
#[cfg(unix)]
#[tokio::test]
async fn test_a_site_payment_that_left_home_is_told_in_every_window() {
    const SENT: &str = " It asked for the same before, and that one was sent.";
    const UNKNOWN: &str =
        " It asked for the same before, and nobody knows whether that one was sent.";
    let home = SendHome::new().await;
    let browser = app_token_for_authority(home.dir.path(), BROWSER_CAPSULE_ID, &home.authority);
    let first = home.site_payment(&browser).await;
    let wallet = &home.wallet.provider;
    wallet.complete_latest_transaction_approval().await;
    let (status, text) = home.site_sends(&browser, &first).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let sent = home.list().pop().unwrap();
    assert_eq!(sent["state"], "complete");
    for (state, says, asks_anew) in [
        // The chain has it, and Wallet's record or the audit is not written yet.
        ("completion_pending", SENT, false),
        ("receipt_confirmed", SENT, false),
        // It went out, and the chain has not said what became of it.
        ("broadcast_in_flight", UNKNOWN, false),
        ("indeterminate", UNKNOWN, false),
        // Its number went to another payment.
        ("never made", "", true),
    ] {
        let mut left = sent.clone();
        let fields = left.as_object_mut().unwrap();
        fields.insert("projection_completed".into(), json!(false));
        fields.insert("completion_audit_completed".into(), json!(false));
        if says != SENT {
            fields.remove("receipt");
        }
        if asks_anew {
            fields.insert("stale_nonce_retired".into(), json!(true));
        }
        let state = if asks_anew { "indeterminate" } else { state };
        fields.insert("state".into(), json!(state));
        home.put_list(vec![left]);
        let window = app_token_for_authority(home.dir.path(), BROWSER_CAPSULE_ID, &home.authority);
        let other = home.site_payment(&window).await;
        assert_ne!(other["request_id"], first["request_id"], "{state}");
        assert_eq!(other["status"], "pending", "{state}: {other}");
        let reason = format!("{}{says}", first["reason"].as_str().unwrap());
        assert_eq!(other["reason"], reason, "{state}");
        let again = home.site_payment(&browser).await;
        let anew = again["request_id"] != first["request_id"];
        assert_eq!(anew, asks_anew, "{state}");
    }
}

/// Another wallet may have sent a site's payment, and neither Wallet nor Home's
/// list holds the request any more. The page that asked gets no new request for
/// it. Another window has one of its own, and it says that nobody knows.
#[cfg(unix)]
#[tokio::test]
async fn test_a_site_payment_that_another_wallet_may_have_sent_is_not_asked_anew() {
    let home = SendHome::new().await;
    let browser = app_token_for_authority(home.dir.path(), BROWSER_CAPSULE_ID, &home.authority);
    let approvals = &home.wallet.provider.approvals;
    for (got_it, status) in [(false, StatusCode::OK), (true, StatusCode::CONFLICT)] {
        let first = home.site_payment(&browser).await;
        approvals.lock().await.clear();
        let mut listed = home.list().into_iter();
        let effect = listed.find(|one| one["approval_request_id"] == first["request_id"]);
        let mut effect = effect.unwrap();
        let over = crate::auth::now_ts() - 1;
        effect["approval_expires_at"] = json!(over);
        let copy = &mut effect["approval_snapshot"];
        copy["connector_id"] = json!("wallet-metamask");
        copy["status"] = json!("expired");
        copy["approved_at"] = if got_it { json!(over) } else { Value::Null };
        home.fill_list(&effect);
        let (sent, text) = home.send("0.25").await;
        assert_eq!(sent, StatusCode::OK, "{text}");
        let mut listed = home.list().into_iter();
        assert!(!listed.any(|one| one["effect_id"] == effect["effect_id"]));

        let before = approvals.lock().await.len();
        let (again, text) = home.site_asks(&browser).await;
        assert_eq!(again, status, "{text}");
        if got_it {
            assert_eq!(text, "This payment may already have been sent. Check your wallet. To pay again, open this page in a new Browser window.");
            assert_eq!(approvals.lock().await.len(), before);
        }
        let window = app_token_for_authority(home.dir.path(), BROWSER_CAPSULE_ID, &home.authority);
        let other = home.site_payment(&window).await;
        assert_eq!(other["status"], "pending");
        let known = if got_it {
            " It asked for the same before, and nobody knows whether that one was sent."
        } else {
            ""
        };
        let says = format!("{}{known}", first["reason"].as_str().unwrap());
        assert_eq!(other["reason"], says, "given to the other wallet: {got_it}");
    }
}

/// Home asked Wallet for a site's payment and stopped before it copied the
/// answer, and Wallet holds the request no more. While there is time the page
/// gets the same request. After that nobody knows, unless Wallet was never asked.
#[cfg(unix)]
#[tokio::test]
async fn test_a_site_payment_that_home_has_no_copy_of_may_have_been_sent() {
    const UNKNOWN: &str =
        " It asked for the same before, and nobody knows whether that one was sent.";
    for (asked, over, status, says) in [
        (true, false, StatusCode::OK, ""),
        (true, true, StatusCode::CONFLICT, UNKNOWN),
        (false, true, StatusCode::OK, ""),
    ] {
        let case = format!("Wallet was asked: {asked}, out of time: {over}");
        let home = SendHome::new().await;
        let browser = app_token_for_authority(home.dir.path(), BROWSER_CAPSULE_ID, &home.authority);
        let first = home.site_payment(&browser).await;
        let approvals = &home.wallet.provider.approvals;
        approvals.lock().await.clear();
        let mut effect = home.list().pop().unwrap();
        effect.as_object_mut().unwrap().remove("approval_snapshot");
        effect["state"] = json!("prepared");
        effect["requested_audit_completed"] = json!(asked);
        if over {
            effect["approval_expires_at"] = json!(crate::auth::now_ts() - 1);
        }
        home.put_list(vec![effect]);

        let (again, text) = home.site_asks(&browser).await;
        assert_eq!(again, status, "{case}: {text}");
        if status == StatusCode::OK {
            let again: Value = serde_json::from_str(&text).unwrap();
            let again = &again["approval_request"];
            let same = again["request_id"] == first["request_id"];
            assert_eq!(same, !over, "{case}: {again}");
            assert_eq!(again["reason"], first["reason"], "{case}");
        } else {
            assert_eq!(text, "This payment may already have been sent. Check your wallet. To pay again, open this page in a new Browser window.");
            assert!(approvals.lock().await.is_empty(), "{case}");
        }
        let window = app_token_for_authority(home.dir.path(), BROWSER_CAPSULE_ID, &home.authority);
        let other = home.site_payment(&window).await;
        assert_eq!(other["status"], "pending", "{case}");
        let reason = format!("{}{says}", first["reason"].as_str().unwrap());
        assert_eq!(other["reason"], reason, "{case}");
    }
}

/// A chain that counts `0` payments of the address, or does not answer.
#[cfg(unix)]
struct CountedPayments(Option<&'static str>);

#[cfg(unix)]
#[async_trait::async_trait]
impl Provider for CountedPayments {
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
        if request["op"] != "transaction_count" {
            return MockChainProvider.send_raw(request).await;
        }
        let Some(made) = self.0 else {
            return Err(ProviderError::Provider("no source answers".into()));
        };
        let mut answer = MockChainProvider.send_raw(request).await?;
        answer["data"]["nonce"] = json!(made);
        Ok(answer)
    }
}

/// A site's payment goes to MetaMask, and the site asks for it again. Wallet
/// asks the person anew when it is known that nothing was sent: MetaMask said
/// no, or Home never asked it. It also does when its owner looked there and says
/// so, and then the new question says that nobody knows. In every other case the
/// site gets the same request, so nobody pays twice.
#[cfg(unix)]
#[tokio::test]
async fn test_a_payment_that_went_to_metamask_is_asked_anew_only_when_nothing_was_sent() {
    const HASH: &str = "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    for (ends, free, says) in [
        (&["no answer"][..], false, Value::Null),
        (&["expires"], false, Value::Null),
        (&["chain has none"], false, Value::Null),
        (&["chain has one"], false, Value::Null),
        (&["chain is silent"], false, Value::Null),
        (&["ordinary reject"], false, Value::Null),
        (&["said by System"], false, Value::Null),
        (&["hash"], false, Value::Null),
        (&["expires", "hash"], false, Value::Null),
        (&["wallet says no"], true, json!("declined")),
        (&["expires", "wallet says no"], true, json!("declined")),
        (&["not asked"], true, json!("not_asked")),
        (&["owner"], true, json!("owner_not_sent")),
        (
            &["expires", "chain has none", "owner"],
            true,
            json!("owner_not_sent"),
        ),
        (
            &["expires", "chain has none", "owner in the app"],
            true,
            json!("owner_not_sent"),
        ),
        // The owner was wrong, and MetaMask says so later.
        (&["owner", "hash"], false, json!("owner_not_sent")),
    ] {
        let home = SendHome::new().await;
        {
            let mut accounts = home.wallet.provider.accounts.lock().await;
            accounts[0]["connector_id"] = json!(WALLET_METAMASK_CAPSULE_ID);
            accounts[0]["proof_type"] = json!("siwe");
        }
        let launch = |app| {
            projection_launch_token_for_authority_context(home.dir.path(), app, &home.authority)
        };
        let browser = launch(BROWSER_CAPSULE_ID);
        let first = home.site_payment(&browser).await;
        let id = first["request_id"].as_str().unwrap().to_string();
        let with = |body: Value, more: Value| {
            let mut body = body;
            let more = more.as_object().unwrap().clone();
            body.as_object_mut().unwrap().extend(more);
            body
        };
        let step = async |action: &str, body: Value| {
            let request = test_browser_request("localhost:61180", "http://localhost:61180")
                .method("POST")
                .uri(format!(
                    "/api/apps/home/wallet-connector/approvals/{id}/{action}"
                ))
                .header("x-elastos-home-token", &home.authority.home_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap();
            let response = home.app.clone().oneshot(request).await.unwrap();
            let status = response.status();
            let bytes = axum::body::to_bytes(response.into_body(), 65536)
                .await
                .unwrap();
            assert_eq!(status, StatusCode::OK, "{ends:?} {action}: {bytes:?}");
            serde_json::from_slice::<Value>(&bytes).unwrap()
        };
        let connector = json!({"schema": "elastos.home.wallet-connector.effect.request/v1",
            "connector_id": WALLET_METAMASK_CAPSULE_ID,
            "connector_token": launch(WALLET_METAMASK_CAPSULE_ID)});
        assert_eq!(step("check", connector.clone()).await["confirmed"], false);
        // The sealed Wallet asks the same handlers through Home's service.
        let wallet = launch(WALLET_CAPSULE_ID);
        let sealed = async |operation: &str, params: Value| {
            let launch =
                require_carried_home_launch_token(home.dir.path(), &wallet, &[WALLET_CAPSULE_ID]);
            let context = launch.unwrap().context;
            gateway_wallet_service::answer(&home.state, &context, operation, params)
                .await
                .unwrap()
        };
        let mut seen = json!({"wallet_token": launch(WALLET_CAPSULE_ID), "payload_hash": first["payload_hash"]});
        seen["review_id"] = step("review", seen.clone()).await["review_id"].clone();
        assert_eq!(step("check", connector.clone()).await["confirmed"], false);
        step("confirm", seen).await;
        // A look uses nothing up.
        for _ in 0..2 {
            assert_eq!(step("check", connector.clone()).await["confirmed"], true);
        }
        let handoff = step("handoff", connector.clone()).await["handoff"].clone();
        let answer = with(
            connector.clone(),
            json!({"payload_hash": handoff["payload_hash"], "signer": handoff["signer"]}),
        );
        for end in ends {
            match *end {
                "no answer" => {}
                "expires" => {
                    let mut approvals = home.wallet.provider.approvals.lock().await;
                    approvals[0]["status"] = json!("expired");
                }
                "chain has none" | "chain has one" | "chain is silent" => {
                    // The payment has number 1, so the address made one before it.
                    let (made, says) = match *end {
                        "chain has none" => (Some("0x1"), json!(false)),
                        "chain has one" => (Some("0x2"), json!(true)),
                        _ => (None, Value::Null),
                    };
                    let registry = home.state.provider_registry.as_ref().unwrap();
                    registry.unregister_sub_provider("chain").await.unwrap();
                    let chain = Arc::new(CountedPayments(made));
                    registry
                        .register_sub_provider("chain", chain)
                        .await
                        .unwrap();
                    let (status, text) =
                        home.post("activity/check", json!({"request_id": id})).await;
                    assert_eq!(status, StatusCode::OK, "{text}");
                    let looked: Value = serde_json::from_str(&text).unwrap();
                    assert_eq!(looked["number_used"], says, "{ends:?}: {text}");
                    let looked = sealed("check-activity", json!({"id": id})).await;
                    assert_eq!(looked, json!({"number_used": says}), "{ends:?}");
                }
                "ordinary reject" => {
                    let path = format!("approvals/{id}/reject");
                    let (status, text) = home.post(&path, json!({"reason": "No"})).await;
                    assert_ne!(status, StatusCode::OK, "{text}");
                }
                "said by System" => {
                    let path = format!("/api/apps/system/wallet/approvals/{id}/reject");
                    let body = json!({"not_sent": true});
                    let (status, text) = home.ask(&launch(SYSTEM_CAPSULE_ID), &path, body).await;
                    assert_ne!(status, StatusCode::OK, "{text}");
                }
                "owner" => {
                    // Wallet was opened anew since then.
                    let path = format!("/api/apps/wallet/wallet/approvals/{id}/reject");
                    let body = json!({"not_sent": true});
                    let (status, text) = home.ask(&launch(WALLET_CAPSULE_ID), &path, body).await;
                    assert_eq!(status, StatusCode::OK, "{text}");
                    let summary: Value = serde_json::from_str(&text).unwrap();
                    assert_eq!(summary["receipt_status"], "not_sent");
                }
                "owner in the app" => {
                    let said = sealed("reject", json!({"id": id, "not_sent": true})).await;
                    assert_eq!(said, json!({"outcome": "not_sent"}));
                }
                "wallet says no" => {
                    step("complete", with(answer.clone(), json!({"declined": true}))).await;
                }
                "not asked" => {
                    let more = json!({"declined": true, "not_asked": true});
                    step("complete", with(answer.clone(), more)).await;
                }
                "hash" => {
                    step(
                        "complete",
                        with(answer.clone(), json!({"transaction_hash": HASH})),
                    )
                    .await;
                }
                other => unreachable!("{other}"),
            }
        }
        let row = home.activity(0).await;
        assert_eq!(row["wallet_outcome"], says, "{ends:?}: {row}");
        let asked = &row["review"]["transaction"];
        assert_eq!(asked["value"], "0x1", "Activity says how much: {row}");
        assert_eq!(asked["to"], home.to, "and to whom: {row}");
        let told = sealed("requests", json!({})).await["requests"][0].clone();
        let (open, sent) = (says.is_null(), ends.contains(&"hash"));
        assert_eq!(
            told["unanswered"] == true,
            open && !sent,
            "{ends:?}: {told}"
        );
        let paid = format!(
            "0.000000000000000001 ELA on Elastos Smart Chain to {}",
            home.to
        );
        // Also when its owner gave it up: the wallet can still have sent it.
        let given_up = says == "owner_not_sent";
        let paid = (open || sent || given_up).then_some(paid);
        assert_eq!(told["paid"].as_str(), paid.as_deref(), "{ends:?}: {told}");
        assert!(told["review"].is_null());
        assert_eq!(row["review_hash"], Value::Null, "nothing to approve: {row}");
        // The person's word is no proof: MetaMask can still say that it sent it.
        let by_owner = told["wallet_outcome"] == "owner_not_sent";
        let known = if ends.contains(&"hash") {
            " It asked for the same before, and that one was sent."
        } else if free && !by_owner {
            ""
        } else {
            " It asked for the same before, and nobody knows whether that one was sent."
        };
        let says = format!("{}{known}", first["reason"].as_str().unwrap());
        for _ in 0..2 {
            let again = home.site_payment(&browser).await;
            assert_eq!(again["request_id"] != first["request_id"], free, "{ends:?}");
            if free {
                assert_eq!(again["status"], "pending", "{ends:?}");
                assert_eq!(again["reason"], says, "{ends:?}");
            }
        }
        let asked = home.wallet.provider.approvals.lock().await.len();
        assert_eq!(asked, if free { 2 } else { 1 }, "{ends:?}");
        // Another window gets a request of its own, and the person reads there
        // what is known about the first one.
        let window = home.site_payment(&launch(BROWSER_CAPSULE_ID)).await;
        assert_ne!(window["request_id"], first["request_id"], "{ends:?}");
        assert_eq!(window["reason"], says, "{ends:?}");
        if by_owner && !ends.contains(&"hash") {
            // Wallet let go of the first request. Home's own copy still says it:
            // no new question here, and one with the same words elsewhere.
            let mut effects = home.list();
            let only = effects
                .iter()
                .position(|one| one["approval_request_id"] == id);
            let mut only = effects.swap_remove(only.unwrap());
            let approvals = std::mem::take(&mut *home.wallet.provider.approvals.lock().await);
            only["approval_snapshot"] = approvals[0].clone();
            home.put_list(vec![only]);
            let (status, text) = home.site_asks(&browser).await;
            assert_eq!(status, StatusCode::CONFLICT, "{ends:?}: {text}");
            assert!(home.wallet.provider.approvals.lock().await.is_empty());
            let window = home.site_payment(&launch(BROWSER_CAPSULE_ID)).await;
            assert_eq!(window["reason"], says, "{ends:?}");
        }
    }
}

/// The number of a site's payment went to another one, so it can never be made.
/// Until Home knows that, the page gets the same request; then it may ask anew.
#[cfg(unix)]
#[tokio::test]
async fn test_a_site_can_ask_again_when_the_number_was_used() {
    let home = SendHome::new().await;
    let registry = home.state.provider_registry.as_ref().unwrap();
    registry.unregister_sub_provider("chain").await.unwrap();
    let chain = Arc::new(super::super::library::UsedNumberChain);
    registry
        .register_sub_provider("chain", chain)
        .await
        .unwrap();
    let browser = app_token_for_authority(home.dir.path(), BROWSER_CAPSULE_ID, &home.authority);
    let first = home.site_payment(&browser).await;
    let wallet = &home.wallet.provider;
    wallet.complete_latest_transaction_approval().await;
    // The refused payment, one look that finds nothing, and the answer.
    for _ in 0..3 {
        let again = home.site_payment(&browser).await;
        assert_eq!(again["request_id"], first["request_id"]);
        let (status, text) = home.site_sends(&browser, &first).await;
        assert_ne!(status, StatusCode::OK, "{text}");
    }
    let anew = home.site_payment(&browser).await;
    assert_ne!(anew["request_id"], first["request_id"]);
    assert_eq!(anew["status"], "pending");
    assert_eq!(anew["reason"], first["reason"], "that one was not sent");
}

/// Home lists 128 payments and Wallet keeps 100 finished requests. When a site
/// asks for a payment that one of them let go of, Wallet asks the person anew,
/// and still says when the same payment was sent.
#[cfg(unix)]
#[tokio::test]
async fn test_a_site_payment_that_left_the_list_is_asked_anew() {
    let home = SendHome::new().await;
    let browser = app_token_for_authority(home.dir.path(), BROWSER_CAPSULE_ID, &home.authority);
    let approvals = &home.wallet.provider.approvals;
    let reject = async |request: &Value| {
        let id = request["request_id"].as_str().unwrap();
        let (status, text) = home
            .post(&format!("approvals/{id}/reject"), json!({}))
            .await;
        assert_eq!(status, StatusCode::OK, "{text}");
    };

    // Home's list let go of a rejected one, and Wallet still has it.
    let first = home.site_payment(&browser).await;
    reject(&first).await;
    home.put_list(vec![]);
    let second = home.site_payment(&browser).await;
    assert_ne!(second["request_id"], first["request_id"]);
    assert_eq!(second["status"], "pending", "{second}");
    assert_eq!(second["reason"], first["reason"]);

    // Wallet let go of a rejected one, and Home still lists it.
    reject(&second).await;
    approvals.lock().await.clear();
    let mut effects = home.list();
    effects[0]["approval_expires_at"] = json!(crate::auth::now_ts() - 1);
    home.put_list(effects);
    let third = home.site_payment(&browser).await;
    assert_ne!(third["request_id"], second["request_id"]);
    assert_eq!(third["status"], "pending", "{third}");
    assert_eq!(third["reason"], first["reason"]);

    // Sent, and 128 payments later Home's list has let go of it.
    let wallet = &home.wallet.provider;
    wallet.complete_latest_transaction_approval().await;
    let (status, sent) = home.site_sends(&browser, &third).await;
    assert_eq!(status, StatusCode::OK, "{sent}");
    let sent = home.list().pop().unwrap();
    assert_eq!(sent["state"], "complete");
    home.fill_list(&sent);
    let (status, text) = home.send("0.25").await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let listed = |id: &Value| home.list().iter().any(|effect| &effect["effect_id"] == id);
    assert!(!listed(&sent["effect_id"]));
    let fourth = home.site_payment(&browser).await;
    assert_ne!(fourth["request_id"], third["request_id"]);
    assert_eq!(fourth["status"], "pending", "{fourth}");
    let said = "It asked for the same before, and that one was sent.";
    let reason = fourth["reason"].as_str().unwrap();
    assert!(reason.ends_with(said), "{reason}");

    // While Home cannot read what was sent, a site gets no request without
    // these words, and the person's own Send goes on.
    reject(&fourth).await;
    let root = crate::auth::principal_localhost_root(&home.authority.principal_id);
    let file = format!("{root}/.AppData/ElastOS/Runtime/sent-site-payments.json");
    let file = rooted_localhost_fs_path(home.dir.path(), &file).unwrap();
    std::fs::write(&file, "not a list").unwrap();
    let before = approvals.lock().await.len();
    let (status, text) = home.site_asks(&browser).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{text}");
    assert_eq!(approvals.lock().await.len(), before);
    home.fill_list(&sent);
    let (status, text) = home.send("0.35").await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(!listed(&sent["effect_id"]));
    assert_eq!(std::fs::read(&file).unwrap(), b"not a list");
}

/// A site's payment that was sent is always in Home's list or in one of the two
/// files beside it. So Wallet says that it was sent, also after a file could not
/// be read for a while, and after any number of later payments.
#[cfg(unix)]
#[tokio::test]
async fn test_home_forgets_no_sent_payment_of_a_site() {
    let home = SendHome::new().await;
    let browser = app_token_for_authority(home.dir.path(), BROWSER_CAPSULE_ID, &home.authority);
    let request = home.site_payment(&browser).await;
    let wallet = &home.wallet.provider;
    wallet.complete_latest_transaction_approval().await;
    let (status, text) = home.site_sends(&browser, &request).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let sent = home.list().pop().unwrap();
    assert_eq!(sent["state"], "complete");
    let listed = || {
        let mut list = home.list().into_iter();
        list.any(|effect| effect["request_sha256"] == sent["request_sha256"])
    };
    let dir = home.dir.path();
    let root = crate::auth::principal_localhost_root(&home.authority.principal_id);
    let protected = crate::api::auth_gateway::principal_root_protected_object_inventory(dir, &root);
    let [first, second] = ["", "-2"].map(|name| {
        let file = format!("{root}/.AppData/ElastOS/Runtime/sent-site-payments{name}.json");
        assert!(protected.iter().any(|one| one.uri() == file), "{file}");
        rooted_localhost_fs_path(dir, &file).unwrap()
    });
    // The payment left the list. The site asks for it again, and the words say
    // that it was sent.
    let asked_again = async |case: &str| {
        assert!(!listed(), "{case}");
        let again = home.site_payment(&browser).await;
        assert_eq!(again["status"], "pending", "{case}: {again}");
        let said = "It asked for the same before, and that one was sent.";
        let reason = again["reason"].as_str().unwrap();
        assert!(reason.ends_with(said), "{case}: {reason}");
        let path = format!("approvals/{}/reject", again["request_id"].as_str().unwrap());
        let (status, text) = home.post(&path, json!({})).await;
        assert_eq!(status, StatusCode::OK, "{case}: {text}");
    };

    // The first file cannot be read while the payment leaves the list, and is
    // gone later.
    for case in ["not a list", "a folder"] {
        if case == "a folder" {
            std::fs::remove_file(&first).unwrap();
            std::fs::remove_file(&second).unwrap();
            std::fs::create_dir(&first).unwrap();
        } else {
            std::fs::write(&first, case).unwrap();
        }
        home.fill_list(&sent);
        let (status, text) = home.send("0.25").await;
        assert_eq!(status, StatusCode::OK, "{case}: {text}");
        assert!(!listed(), "{case}");
        let before = wallet.approvals.lock().await.len();
        let (status, text) = home.site_asks(&browser).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{case}: {text}");
        assert_eq!(wallet.approvals.lock().await.len(), before, "{case}");
        if case == "a folder" {
            std::fs::remove_dir(&first).unwrap();
        } else {
            assert_eq!(std::fs::read(&first).unwrap(), case.as_bytes());
            std::fs::remove_file(&first).unwrap();
        }
        asked_again(case).await;
    }

    // 5000 later payments of sites left the list too.
    std::fs::remove_file(&second).unwrap();
    let later = (1000..6000).map(|index| format!("{index:064x}"));
    let all: Vec<String> = std::iter::once(sent["request_sha256"].as_str().unwrap().to_string())
        .chain(later)
        .collect();
    std::fs::write(&first, serde_json::to_vec(&all).unwrap()).unwrap();
    let mut other = sent.clone();
    other["request_sha256"] = json!("f".repeat(64));
    home.fill_list(&other);
    let (status, text) = home.send("0.35").await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let kept: Vec<String> = serde_json::from_slice(&std::fs::read(&first).unwrap()).unwrap();
    assert_eq!(kept.len(), all.len() + 1);
    asked_again("many later payments").await;

    // Neither file can be read: the payment stays in the list.
    std::fs::write(&first, "not a list").unwrap();
    std::fs::write(&second, "not a list").unwrap();
    home.fill_list(&sent);
    let (status, text) = home.send("0.45").await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{text}");
    assert!(listed());
    assert_eq!(home.list().len(), 128);
}

/// Home stopped after it noted the signature of a site's payment, and the page never
/// came back. When the list is full, that one makes room for Send.
#[cfg(unix)]
#[tokio::test]
async fn test_a_signed_payment_that_its_site_left_makes_room_for_send() {
    let home = SendHome::new().await;
    let browser = app_token_for_authority(home.dir.path(), BROWSER_CAPSULE_ID, &home.authority);
    let request = home.site_payment(&browser).await;
    home.wallet
        .provider
        .complete_latest_transaction_approval()
        .await;
    let (status, text) = home.site_sends(&browser, &request).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let sent = home.list().pop().unwrap();
    assert_eq!(sent["state"], "complete");
    // Every other place is taken by a payment that the chain has not confirmed.
    let mut waits = left_signed(&sent, true);
    waits.as_object_mut().unwrap().remove("signed_transaction");
    waits["state"] = json!("broadcast_in_flight");
    home.fill_list(&waits);
    let mut list = home.list();
    list[0] = left_signed(&sent, true);
    // Until its time is over, the page can come back, and nothing makes room.
    list[0]["approval_expires_at"] = json!(crate::auth::now_ts() + 600);
    home.put_list(list.clone());
    let (status, text) = home.send("0.25").await;
    assert_eq!(status, StatusCode::CONFLICT, "{text}");
    assert_eq!(home.list(), list);
    list[0]["approval_expires_at"] = json!(crate::auth::now_ts() - 1);
    home.put_list(list);
    let (status, text) = home.send("0.35").await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let left = &sent["effect_id"];
    assert!(!home.list().iter().any(|one| &one["effect_id"] == left));
    assert_eq!(home.list().len(), 128);
}

/// Payments that can never be made, because their number went to other ones,
/// leave the list like finished ones, so Send goes on. A purchase goes too, and
/// may be asked anew: the payment that it made can never be mined.
#[cfg(unix)]
#[tokio::test]
async fn test_payments_whose_number_was_used_leave_room_for_send() {
    let home = SendHome::new().await;
    let registry = home.state.provider_registry.as_ref().unwrap();
    registry.unregister_sub_provider("chain").await.unwrap();
    let used = Arc::new(super::super::library::UsedNumberChain);
    registry.register_sub_provider("chain", used).await.unwrap();
    let browser = app_token_for_authority(home.dir.path(), BROWSER_CAPSULE_ID, &home.authority);
    let approvals = &home.wallet.provider.approvals;
    let first = home.site_payment(&browser).await;
    let wallet = &home.wallet.provider;
    wallet.complete_latest_transaction_approval().await;
    // The refused payment, one look that finds nothing, and the answer.
    for _ in 0..3 {
        assert_eq!(approvals.lock().await[0]["rejection_reason"], Value::Null);
        let (status, text) = home.site_sends(&browser, &first).await;
        assert_ne!(status, StatusCode::OK, "{text}");
    }
    let record = approvals.lock().await[0].clone();
    assert_eq!(approvals.lock().await.len(), 1);
    assert_eq!(record["status"], "completed");
    let over = elastos_wallet_contract::TRANSACTION_NUMBER_USED_REASON;
    assert_eq!(record["rejection_reason"], over, "Wallet was told");
    let used = home.list().pop().unwrap();
    assert_eq!(used["completion_error"], over);
    let anew = home.site_payment(&browser).await;
    assert_ne!(anew["request_id"], first["request_id"]);
    assert_eq!(anew["reason"], first["reason"], "that one was not sent");

    registry.unregister_sub_provider("chain").await.unwrap();
    registry
        .register_sub_provider("chain", Arc::new(MockChainProvider))
        .await
        .unwrap();
    for actor in ["library", BROWSER_CAPSULE_ID] {
        let mut one = used.clone();
        one["authority"]["actor"] = json!(actor);
        home.fill_list(&one);
        let (status, text) = home.send("0.25").await;
        assert_eq!(status, StatusCode::OK, "{actor}: {text}");
        let mut listed = home.list().into_iter();
        let stays = listed.any(|effect| effect["effect_id"] == one["effect_id"]);
        assert!(!stays, "{actor}");
    }
    // Activity says so from Wallet's own record then.
    let (_, summary) = home.get("summary").await;
    let rows = summary["wallet_approvals"]["approval_requests"]
        .as_array()
        .unwrap();
    let mut rows = rows.iter();
    let row = rows.find(|row| row["request_id"] == first["request_id"]);
    let row = row.expect("the payment is in Activity");
    assert_eq!(row["wallet_outcome"], "number_used", "{row}");
    assert_eq!(row["transaction_hash"], Value::Null, "{row}");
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
        assert_eq!(
            text,
            gateway_transaction_effects::TRANSACTION_EFFECT_CANNOT_LAND
        );
    }
    let row = home.activity(0).await;
    assert_eq!(row["wallet_outcome"], "number_used", "{row}");
    assert_eq!(row["transaction_hash"], Value::Null, "{row}");
}

/// Activity asks the chain again about a payment that Send could not confirm,
/// also from a Wallet that was opened later, and it sends nothing.
#[cfg(unix)]
#[tokio::test]
async fn test_wallet_activity_asks_again_about_an_unconfirmed_payment() {
    let home = SendHome::new().await;
    let shown = home.review("0.55").await;
    let signed = mock_sign_eip155_transaction(&shown["review"]["transaction"]).unwrap();
    let hash = signed_evm_transaction_hash_for_test(&signed);
    reset_mock_chain_broadcast_count(&signed);
    mark_mock_chain_broadcast_uncertain(&signed, false);
    let (status, text) = home.post("send", home.signed("0.55", &shown)).await;
    assert_eq!(status, StatusCode::OK, "{text}");

    let later = app_token_for_authority(home.dir.path(), WALLET_CAPSULE_ID, &home.authority);
    assert_ne!(later, home.token);
    let check = "/api/apps/wallet/wallet/activity/check";
    let looked = async || {
        let (status, text) = home.ask(&later, check, json!({})).await;
        assert_eq!(status, StatusCode::OK, "{text}");
        home.activity(0).await
    };
    let row = looked().await;
    assert_eq!(row["transaction_hash"], Value::Null, "{row}");
    assert_eq!(row["signed_transaction_hash"], hash.as_str(), "{row}");

    // The chain has it now. Reading Activity alone asks nothing.
    hide_mock_chain_transaction(&hash, false);
    let row = home.activity(0).await;
    assert_eq!(row["transaction_hash"], Value::Null, "{row}");
    let browser = app_token_for_authority(home.dir.path(), BROWSER_CAPSULE_ID, &home.authority);
    let (status, _) = home.ask(&browser, check, json!({})).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let row = looked().await;
    assert_eq!(row["transaction_hash"], hash.as_str(), "{row}");
    assert_eq!(row["signed_transaction_hash"], Value::Null, "{row}");
    assert_eq!(mock_chain_broadcast_count(&signed), 1);
}

/// Home stopped after Wallet signed and before Home noted that. Nothing went out, so
/// Activity says so after one look, nothing sends it later, and the same payment can
/// be made anew. A site's payment that is signed and waits for its page stays.
#[cfg(unix)]
#[tokio::test]
async fn test_wallet_activity_says_that_a_signed_payment_was_never_sent() {
    activity_ends_a_payment_left_signed(false).await;
}

/// The same when Home had noted the signature, and not yet that it begins to send.
#[cfg(unix)]
#[tokio::test]
async fn test_wallet_activity_says_that_a_payment_noted_as_signed_was_never_sent() {
    activity_ends_a_payment_left_signed(true).await;
}

/// The time of such a payment is over, and the list is full. A new payment gets the
/// place of one that was never signed, and Activity still says what became of this one.
#[cfg(unix)]
#[tokio::test]
async fn test_a_full_list_keeps_a_signed_payment_until_activity_has_ended_it() {
    let home = SendHome::new().await;
    let (status, text) = home.send("0.5573").await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let sent = home.list().pop().unwrap();
    let mut left = left_signed(&sent, false);
    let over = json!(crate::auth::now_ts() - 1);
    left["approval_expires_at"] = over.clone();
    left["approval_snapshot"]["status"] = json!("pending");
    // Home knows the request by all that it says, its end too.
    left["approval_snapshot"]["expires_at"] = over.clone();
    {
        let mut records = home.wallet.provider.approvals.lock().await;
        let record = records[0].as_object_mut().unwrap();
        record.remove("validated_chain_outcome");
        record.insert("expires_at".into(), over);
    }
    // It is the oldest one. Wallet does not hold the others any more.
    home.fill_list(&left);
    let id = &left["approval_request_id"];
    let listed = || {
        let mut list = home.list().into_iter();
        list.any(|one| &one["approval_request_id"] == id)
    };
    let (status, text) = home.send("0.5574").await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(home.list().len(), 128);
    assert!(listed(), "nobody could say any more what became of it");
    let (status, text) = home.post("activity/check", json!({})).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(!listed());
    let (_, summary) = home.get("summary").await;
    let rows = &summary["wallet_approvals"]["approval_requests"];
    let mut rows = rows.as_array().unwrap().iter();
    let row = rows.find(|row| &row["request_id"] == id).unwrap();
    assert_eq!(row["wallet_outcome"], "not_sent", "{row}");
}

/// `sent` as Home's list had it before Home noted that it begins to send: with the
/// signature, or (`noted` is false) before Home noted that either.
#[cfg(unix)]
fn left_signed(sent: &Value, noted: bool) -> Value {
    let mut left = sent.clone();
    let fields = left.as_object_mut().unwrap();
    for field in ["receipt", "completion_error"] {
        fields.remove(field);
    }
    if noted {
        let signed = sent["signed_result"]["signed_transaction"].clone();
        fields.insert("signed_transaction".into(), signed);
    } else {
        for field in ["wallet_binding", "wallet_transaction_hash", "signed_result"] {
            fields.remove(field);
        }
    }
    left["state"] = json!(if noted { "signed" } else { "approval_pending" });
    left["projection_completed"] = json!(false);
    left["completion_audit_completed"] = json!(false);
    left
}

#[cfg(unix)]
async fn activity_ends_a_payment_left_signed(noted: bool) {
    let home = SendHome::new().await;
    let wallet = &home.wallet.provider;
    // The chain of the tests counts by payment, so each test has its own amount.
    let amount = if noted { "0.5572" } else { "0.5571" };
    let shown = home.review(amount).await;
    let signed = mock_sign_eip155_transaction(&shown["review"]["transaction"]).unwrap();
    reset_mock_chain_broadcast_count(&signed);
    let body = home.signed(amount, &shown);
    let (status, text) = home.post("send", body.clone()).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(mock_chain_broadcast_count(&signed), 1);
    let sent = home.list().pop().unwrap();
    // The list as it was when Wallet had signed.
    let left = left_signed(&sent, noted);
    home.put_list(vec![left.clone()]);
    let own = |record: &mut Value| {
        let record = record.as_object_mut().unwrap();
        record.remove("validated_chain_outcome");
    };
    own(&mut wallet.approvals.lock().await[0]);
    reset_mock_chain_broadcast_count(&signed);
    let browser = app_token_for_authority(home.dir.path(), BROWSER_CAPSULE_ID, &home.authority);
    let site = home.site_payment(&browser).await;
    wallet.complete_latest_transaction_approval().await;
    let of = async |id: &Value| {
        let (_, summary) = home.get("summary").await;
        let rows = summary["wallet_approvals"]["approval_requests"].clone();
        let mut rows = rows.as_array().unwrap().clone().into_iter();
        rows.find(|row| &row["request_id"] == id).unwrap()
    };
    let id = &left["approval_request_id"];
    assert_eq!(of(id).await["wallet_outcome"], Value::Null);

    // Wallet is not reached: nobody says that it is over.
    *wallet.reject_behaviour.lock().await = MockRejectBehaviour::Refuse;
    let look = async || {
        let (status, text) = home.post("activity/check", json!({})).await;
        assert_eq!(status, StatusCode::OK, "{text}");
    };
    look().await;
    assert_eq!(of(id).await["wallet_outcome"], Value::Null);
    assert_eq!(home.list().len(), 2);
    *wallet.reject_behaviour.lock().await = MockRejectBehaviour::Decline;
    look().await;
    let row = of(id).await;
    assert_eq!(row["wallet_outcome"], "not_sent", "{row}");
    assert_eq!(row["transaction_hash"], Value::Null, "{row}");
    let listed = home.list();
    assert_eq!(listed.len(), 1, "the site's payment still waits");
    assert_eq!(listed[0]["approval_request_id"], site["request_id"]);
    assert_eq!(of(&site["request_id"]).await["wallet_outcome"], Value::Null);

    // Home stopped once more before it left the list: the old Send sends nothing.
    home.put_list(vec![left.clone()]);
    let (status, text) = home.post("send", body).await;
    assert_ne!(status, StatusCode::OK, "{text}");
    assert_eq!(mock_chain_broadcast_count(&signed), 0);
    look().await;
    assert!(home.list().is_empty());
    // The same payment made anew is another one, and goes out.
    let (status, text) = home.send(amount).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(mock_chain_broadcast_count(&signed), 1);
}

#[cfg(unix)]
#[tokio::test]
async fn sealed_activity_finds_a_late_payment_without_sending_it_again() {
    let home = SendHome::new().await;
    let shown = home.review("0.5531").await;
    let signed = mock_sign_eip155_transaction(&shown["review"]["transaction"]).unwrap();
    let hash = signed_evm_transaction_hash_for_test(&signed);
    reset_mock_chain_broadcast_count(&signed);
    mark_mock_chain_broadcast_uncertain(&signed, false);
    let (status, text) = home.post("send", home.signed("0.5531", &shown)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(home.activity(0).await["transaction_hash"], Value::Null);
    hide_mock_chain_transaction(&hash, false);

    // As Home opens an app: with the sign-in of the person, not of one page.
    let opened = projection_launch_token_for_authority_context(
        home.dir.path(),
        WALLET_CAPSULE_ID,
        &home.authority,
    );
    let launch = require_carried_home_launch_token(home.dir.path(), &opened, &[WALLET_CAPSULE_ID]);
    let context = launch.unwrap().context;
    let ask = |name| gateway_wallet_service::answer(&home.state, &context, name, json!({}));
    ask("check-activity").await.unwrap();
    let rows = ask("requests").await.unwrap();
    assert_eq!(rows["requests"][0]["transaction_hash"], hash.as_str());
    assert_eq!(mock_chain_broadcast_count(&signed), 1);
}

/// A chain that says what the address holds, or nothing about it.
#[cfg(unix)]
struct HeldCoins(Option<Value>);

#[cfg(unix)]
#[async_trait::async_trait]
impl Provider for HeldCoins {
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
        if let Some(data) = answer["data"].as_object_mut() {
            data.remove("funds");
            if let Some(funds) = &self.0 {
                data.insert("funds".to_string(), funds.clone());
            }
        }
        Ok(answer)
    }
}

/// A payment that the address cannot pay with its fee is not kept for a
/// signature. Send says how much would go, and that amount can be sent.
#[cfg(unix)]
#[tokio::test]
async fn test_wallet_send_keeps_only_payments_that_the_address_can_pay() {
    let home = SendHome::new().await;
    let registry = home.state.provider_registry.as_ref().unwrap();
    let holds = async |funds: Option<Value>| {
        registry.unregister_sub_provider("chain").await.unwrap();
        let chain = Arc::new(HeldCoins(funds));
        registry
            .register_sub_provider("chain", chain)
            .await
            .unwrap();
    };
    // One coin. The fee is 21000 units at 1 gwei, and on Base a little more.
    let mut hashes = std::collections::BTreeSet::new();
    for (data_fee, fee, most, most_text) in [
        (
            json!("0x0"),
            "0x1319718a5000",
            "0xde0a39a35d9b000",
            "0.999979",
        ),
        (
            json!("0x2540be400"),
            "0x131bc5963400",
            "0xde0a397e1cdcc00",
            "0.99997899",
        ),
        // Base did not say what it takes. That is said, and never counted as nothing.
        (
            Value::Null,
            "0x1319718a5000",
            "0xde0a39a35d9b000",
            "0.999979",
        ),
    ] {
        holds(Some(
            json!({"balance": "0xde0b6b3a7640000", "data_fee": data_fee}),
        ))
        .await;
        for amount in ["1", "2.5"] {
            let shown = home.review(amount).await;
            assert_eq!(
                shown["short"],
                json!({"balance": "0xde0b6b3a7640000", "highest_fee": fee, "most": most,
                    "extra_fee_unknown": data_fee.is_null()})
            );
            assert_eq!(shown["review_hash"], Value::Null);
            // A page that asks for a signature all the same gets none.
            let guess = json!({"review_hash": format!("0x{}", "ab".repeat(32))});
            let (status, text) = home.post("send", home.signed(amount, &guess)).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{text}");
        }
        let shown = home.review(most_text).await;
        assert_eq!(shown["review"]["transaction"]["value"], most, "{shown}");
        assert_eq!(shown["review"]["transaction"]["funds"], Value::Null);
        // The page shows that part too, and the person confirms what it shows.
        let extra = shown["review"].get("extra_fee");
        assert_eq!(extra, (data_fee != "0x0").then_some(&data_fee), "{shown}");
        hashes.insert(shown["review_hash"].to_string());
    }
    assert_eq!(
        hashes.len(),
        3,
        "a review with another fee is another review"
    );
    // An answer that leaves it out is no answer.
    holds(Some(json!({"balance": "0xde0b6b3a7640000"}))).await;
    let (status, text) = home.post("send/review", home.payment("0.1")).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{text}");
    holds(None).await;
    let (status, text) = home.post("send/review", home.payment("0.1")).await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{text}");
    assert!(home.wallet.provider.approvals.lock().await.is_empty());
}

/// A site's transaction is taken over whole or refused, for a payment and for
/// the reads before it: nothing of it is left out without a word.
#[cfg(unix)]
#[tokio::test]
async fn test_a_site_transaction_is_taken_whole_or_refused() {
    // Others clear the list of what the chain was asked while they hold this.
    let _turn = library::mock_chain_turn().lock().await;
    let home = SendHome::new().await;
    let browser = app_token_for_authority(home.dir.path(), BROWSER_CAPSULE_ID, &home.authority);
    let from = home.account["address"].clone();
    let ask = async |path: &str, method: &str, fields: &Value| {
        let mut transaction = json!({"from": from, "to": home.to});
        for (field, value) in fields.as_object().unwrap() {
            transaction[field] = value.clone();
        }
        let mut request = json!({"method": method, "params": [transaction],
            "chain_namespace": "eip155:20", "address": from,
            "page_url": "https://shop.example/pay", "origin": "https://shop.example"});
        if path == "request-transaction" {
            request["account_id"] = home.account["account_id"].clone();
        }
        let path = format!("/api/apps/browser/wallet/{path}");
        home.ask(&browser, &path, request).await
    };
    let all = [
        ("request-transaction", "eth_sendTransaction"),
        ("read", "eth_estimateGas"),
        ("read", "eth_call"),
    ];
    for (index, (fields, value, chain)) in [
        (json!({"input": "0x5e0001", "value": "0x1"}), "0x1", 20),
        (json!({"data": "0x5e0002", "input": "0x5E0002"}), "0x0", 20),
        (json!({"data": "0x5e0003", "chainId": "0x14"}), "0x0", 20),
        (
            json!({"input": "0x5e0004", "data": null, "chainId": 20}),
            "0x0",
            20,
        ),
    ]
    .iter()
    .enumerate()
    {
        let data = format!("0x5e000{}", index + 1);
        for (path, method) in all {
            let (status, text) = ask(path, method, fields).await;
            assert_eq!(status, StatusCode::OK, "{method} {fields}: {text}");
            if method == "eth_sendTransaction" {
                let answer: Value = serde_json::from_str(&text).unwrap();
                let payload = &answer["approval_request"]["payload"];
                assert_eq!(payload["data"], data.as_str(), "{answer}");
                assert_eq!(payload["value"], *value, "{answer}");
                assert_eq!(payload["chain_id"], *chain, "{answer}");
            } else {
                let op = if method == "eth_call" {
                    "contract_call"
                } else {
                    "estimate_gas"
                };
                let asked = mock_chain_raw_requests().lock().unwrap().clone();
                let same =
                    |request: &&Value| request["op"] == op && request["data"] == data.as_str();
                assert_eq!(asked.iter().filter(same).count(), 1, "{method} {fields}");
            }
        }
    }
    let kept = home.wallet.provider.approvals.lock().await.len();
    for fields in [
        json!({"data": "0x5e0005", "input": "0x5e0006"}),
        json!({"data": "0x5e0005", "chainId": "0x2105"}),
        json!({"data": "0x5e0005", "chainId": 8453}),
        json!({"data": "0x5e0005", "chainId": "Base"}),
        json!({"data": "0x5e0005", "value": 5}),
        json!({"input": ["0x5e0005"]}),
    ] {
        for (path, method) in all {
            let (status, text) = ask(path, method, &fields).await;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{method} {fields}: {text}");
        }
    }
    assert_eq!(home.wallet.provider.approvals.lock().await.len(), kept);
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

    /// Reviews and sends one payment of the person's own.
    async fn send(&self, amount: &str) -> (StatusCode, String) {
        let shown = self.review(amount).await;
        self.post("send", self.signed(amount, &shown)).await
    }

    /// The payments that Home lists.
    fn list(&self) -> Vec<Value> {
        let mut store =
            transaction_effect_store_for_test(&self.state, &self.authority.principal_id);
        store["effects"].as_array_mut().map(std::mem::take).unwrap()
    }

    fn put_list(&self, effects: Vec<Value>) {
        put_transaction_effects_for_test(&self.state, &self.authority.principal_id, effects);
    }

    /// Fills Home's list with `effect` as the oldest one, and others like it.
    fn fill_list(&self, effect: &Value) {
        let others = (1..128).map(|index| {
            let mut other = effect.clone();
            other["effect_id"] = json!(format!("transaction-effect:sha256:{index:064x}"));
            other["approval_request_id"] = json!(format!("wallet-request:{index}"));
            other["request_sha256"] = json!(format!("{index:064x}"));
            let own = json!(format!("0x{index:064x}"));
            if other["wallet_transaction_hash"].is_string() {
                other["wallet_transaction_hash"] = own.clone();
            }
            if other["receipt"]["transaction_hash"].is_string() {
                other["receipt"]["transaction_hash"] = own;
            }
            other
        });
        self.put_list(std::iter::once(effect.clone()).chain(others).collect());
    }

    /// A page asks for a payment, always the same one, and gets the request.
    async fn site_payment(&self, browser: &str) -> Value {
        let (status, text) = self.site_asks(browser).await;
        assert_eq!(status, StatusCode::OK, "{text}");
        serde_json::from_str::<Value>(&text).unwrap()["approval_request"].clone()
    }

    async fn site_asks(&self, browser: &str) -> (StatusCode, String) {
        let from = &self.account["address"];
        let body = json!({"method": "eth_sendTransaction",
            "params": [{"from": from, "to": self.to, "value": "0x1", "data": "0x"}],
            "account_id": self.account["account_id"], "chain_namespace": "eip155:20", "address": from,
            "page_url": "https://shop.example/pay", "origin": "https://shop.example"});
        let path = "/api/apps/browser/wallet/request-transaction";
        self.ask(browser, path, body).await
    }

    /// The page sends what was signed for its request.
    async fn site_sends(&self, browser: &str, request: &Value) -> (StatusCode, String) {
        let path = "/api/apps/browser/wallet/broadcast-transaction";
        let body = json!({"request_id": request["request_id"]});
        self.ask(browser, path, body).await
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

#[tokio::test]
async fn test_wallet_send_oversized_amount_rejects_before_consuming_step_up() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), WALLET_CAPSULE_ID, &authority);
    let (state, _) = wallet_chain_test_state_with_observer(dir.path()).await;
    let app = gateway_router(state);
    let oversized_amount = "340282366920938463464";
    let send_intent = json!({
        "account_id": "wallet-account:oversized",
        "chain_namespace": "eip155:20",
        "to": "0x2222222222222222222222222222222222222222",
        "amount": oversized_amount,
    });
    let send_token = step_up_token_for_app_context(
        dir.path(),
        WALLET_CAPSULE_ID,
        &token,
        "wallet.send",
        &send_intent,
    );
    let send_body = format!(
        r#"{{"account_id":"wallet-account:oversized","chain_namespace":"eip155:20","to":"0x2222222222222222222222222222222222222222","amount":"{oversized_amount}","step_up_token":"{send_token}"}}"#
    );

    for attempt in 0..2 {
        let res = app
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
        let status = res.status();
        let body = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(status, StatusCode::BAD_REQUEST, "attempt {attempt}");
        assert_eq!(String::from_utf8_lossy(&body), "Amount is too large.");
    }

    let auth_state = crate::auth::load_auth_state(dir.path()).unwrap();
    assert!(!auth_state
        .audit
        .iter()
        .any(|event| event.event_type == "wallet.transaction.requested"));
}
