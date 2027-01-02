use super::super::*;

const PACKETS: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../scripts/fixtures/wallet-connector-v2-messages.json"
));

async fn read_private(app: &Router, token: &str, route: &str) -> Value {
    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri(route)
                .header("x-elastos-home-token", token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    if route.ends_with("/review") {
        assert_eq!(response.headers()["cache-control"], "private, no-store");
    }
    serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap(),
    )
    .unwrap()
}

#[tokio::test]
async fn n7_browser_site_projection_all_surfaces_existing_routes() {
    let packets: Value = serde_json::from_str(PACKETS).unwrap();
    let expected_site = packets["n7PrivateSummaries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["id"] == "site-wallet")
        .unwrap()["summary"]["requesting_origin"]
        .clone();
    for connector in [
        Some(WALLET_METAMASK_CAPSULE_ID),
        Some(WALLET_WALLETCONNECT_CAPSULE_ID),
        None,
    ] {
        for (intent, method) in [
            ("browser_personal_sign", "personal_sign"),
            ("browser_typed_data_sign", "eth_signTypedData_v4"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            write_test_browser_capsule(
                dir.path(),
                BROWSER_CAPSULE_ID,
                "app",
                "Browser",
                Some("<!doctype html>"),
            );

            seed_walletconnect_connector_config(dir.path());
            let authority = passkey_authority(dir.path());
            let wallet = projection_launch_token_for_authority_context(
                dir.path(),
                WALLET_CAPSULE_ID,
                &authority,
            );
            let inbox = projection_launch_token_for_authority_context(
                dir.path(),
                INBOX_CAPSULE_ID,
                &authority,
            );
            let system = projection_launch_token_for_authority_context(
                dir.path(),
                SYSTEM_CAPSULE_ID,
                &authority,
            );
            let matching_actor = connector.unwrap_or(WALLET_METAMASK_CAPSULE_ID);
            let matching = projection_launch_token_for_authority_context(
                dir.path(),
                matching_actor,
                &authority,
            );
            let unisat = projection_launch_token_for_authority_context(
                dir.path(),
                WALLET_UNISAT_CAPSULE_ID,
                &authority,
            );
            let other = passkey_authority_with_name_role_credential(
                dir.path(),
                Some("other-site-reader"),
                crate::auth::RuntimePrincipalRole::Admin,
                "other-site-reader-credential",
            );
            let other_wallet = projection_launch_token_for_authority_context(
                dir.path(),
                WALLET_CAPSULE_ID,
                &other,
            );
            let record = json!({"schema":"elastos.wallet.approval_request/v1", "request_id":"request:site", "status":"pending", "intent":intent, "requested_by_actor":"browser",
            "principal_id":authority.principal_id, "session_id":authority.session_id, "account_id":"account:site", "chain_namespace":"eip155:20",
            "address":"0xabc", "resource":"elastos://wallet/sign", "reason":"Sign a message", "proof_type":if connector.is_some() { "siwe" } else { "managed_evm" }, "connector_id":connector,
            "created_at":now_ts(), "expires_at":now_ts()+600, "payload":{
                "schema":"elastos.browser.wallet-signature-request/v1", "requires_wallet_approval":true, "method":method, "origin":"https://Shop.Example:443",
                "page_url":"https://shop.example/private?secret=1", "principal_id":authority.principal_id, "session_id":authority.session_id,
                "account_id":"account:site", "chain_namespace":"eip155:20", "address":"0xabc"
            }});
            let provider = MockWalletProvider {
                challenges: TokioMutex::default(),
                bitcoin_challenges: TokioMutex::default(),
                accounts: TokioMutex::default(),
                approvals: TokioMutex::new(vec![record]),
                defaults: TokioMutex::default(),
                approvals_unavailable: TokioMutex::default(),
                reject_behaviour: TokioMutex::default(),
                ..Default::default()
            };
            let (state, _) = wallet_test_state_with_recording_provider(dir.path(), provider).await;
            let app = gateway_router(state);
            let body = read_private(&app, &wallet, "/api/apps/wallet/wallet/summary").await;
            assert_eq!(
                body["wallet_approvals"]["approval_requests"][0]["requesting_app_name"],
                "Browser"
            );

            assert_eq!(
                body["wallet_approvals"]["approval_requests"][0]["requesting_origin"],
                expected_site
            );
            let body = read_private(&app, &inbox, "/api/apps/inbox/summary").await;
            let entry = body["notifications"]["entries"]
                .as_array()
                .unwrap()
                .iter()
                .find(|e| e["kind"] == "wallet_approval_request")
                .unwrap();
            assert_eq!(entry["requesting_origin"], expected_site);
            assert_eq!(
                entry["action_ref"]["action_id"],
                if connector.is_some() {
                    "wallet-review-request:request:site"
                } else {
                    "wallet-approve-request:request:site"
                }
            );
            let body = read_private(
                &app,
                &matching,
                &format!("/api/apps/{matching_actor}/wallet/approvals"),
            )
            .await;
            if connector.is_some() {
                assert_eq!(
                    body["approval_requests"][0]["requesting_origin"],
                    expected_site
                );
            } else {
                assert!(body["approval_requests"].as_array().unwrap().is_empty());
            }
            let body =
                read_private(&app, &unisat, "/api/apps/wallet-unisat/wallet/approvals").await;
            assert!(body["approval_requests"].as_array().unwrap().is_empty());
            let body = read_private(&app, &system, "/api/apps/system/wallet/approvals").await;
            assert!(body["approval_requests"][0]
                .get("requesting_origin")
                .is_none());
            let body = read_private(&app, &other_wallet, "/api/apps/wallet/wallet/summary").await;
            assert!(body["wallet_approvals"]["approval_requests"]
                .as_array()
                .unwrap()
                .is_empty());
        }
    }
}

#[tokio::test]
async fn n3_direct_external_approve_refused_existing_routes() {
    for proof_type in ["siwe", "managed_evm"] {
        for (actor, route, reason) in [
            (
                WALLET_CAPSULE_ID,
                "/api/apps/wallet/wallet/managed-approvals/request:external/approve",
                "Approved in Wallet",
            ),
            (
                WALLET_CAPSULE_ID,
                "/api/apps/wallet/wallet/approvals/request:external/approve",
                "Approved in Wallet",
            ),
            (
                INBOX_CAPSULE_ID,
                "/api/apps/inbox/actions",
                "Approved in Inbox",
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let authority = passkey_authority(dir.path());
            let token =
                projection_launch_token_for_authority_context(dir.path(), actor, &authority);
            let record = json!({"request_id":"request:external", "status":"pending", "intent":"credential", "requested_by_actor":"documents",
            "principal_id":authority.principal_id, "session_id":authority.session_id, "account_id":"account:external", "address":"0xabc",
            "chain_namespace":"eip155:20", "resource":"elastos://wallet/sign", "reason":"Sign a credential", "proof_type":proof_type,
            "connector_id":"wallet-metamask", "created_at":now_ts(), "expires_at":now_ts()+600});
            let provider = MockWalletProvider {
                challenges: TokioMutex::default(),
                bitcoin_challenges: TokioMutex::default(),
                accounts: TokioMutex::default(),
                approvals: TokioMutex::new(vec![record.clone()]),
                defaults: TokioMutex::default(),
                approvals_unavailable: TokioMutex::default(),
                reject_behaviour: TokioMutex::default(),
                ..Default::default()
            };
            let (state, recorder) =
                wallet_test_state_with_recording_provider(dir.path(), provider).await;
            if proof_type == "managed_evm" {
                let runtime_authority =
                    runtime_wallet_authority_for_app_token(dir.path(), actor, &token);
                let context = runtime_authority.home_launch_context();
                let result = gateway_wallet::approve_pending_managed_wallet_request(
                    &state,
                    dir.path(),
                    &context,
                    &runtime_authority,
                    gateway_wallet::system_wallet_approval_summary(&record).unwrap(),
                    reason,
                    actor,
                )
                .await;
                assert!(result
                    .err()
                    .unwrap()
                    .to_string()
                    .contains("approval method"));
            }
            let app = gateway_router(state);
            let proof = step_up_token_for_app_context(
                dir.path(),
                actor,
                &token,
                "wallet.approve",
                &json!({"request_id":"request:external", "reason":reason}),
            );
            let body = if actor == INBOX_CAPSULE_ID {
                json!({"action_id":"wallet-approve-request:request:external", "step_up_token":proof})
            } else {
                json!({"reason":reason, "step_up_token":proof})
            };
            let response = app
                .oneshot(
                    test_browser_request("localhost:61180", "null")
                        .uri(route)
                        .method("POST")
                        .header("x-elastos-home-token", token)
                        .header(CONTENT_TYPE, "application/json")
                        .body(Body::from(body.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_ne!(response.status(), StatusCode::OK);
            let bytes = axum::body::to_bytes(response.into_body(), 8192)
                .await
                .unwrap();
            let message = String::from_utf8(bytes.to_vec()).unwrap();
            if proof_type == "siwe" {
                assert!(
                    message.contains("approval method") || message.contains("different connector"),
                    "{message}"
                );
            }
            // The contradictory managed+connector record also has the direct
            // guard assertion above; legacy routes may refuse it earlier.
            assert_eq!(recorder.provider.approvals.lock().await[0], record);
        }
    }
}

#[derive(Default)]
struct HandoffProvider {
    recorder: RecordingWalletProvider,
    reply: TokioMutex<Option<Value>>,
    purchase_poll: Option<tokio::sync::Barrier>,
}

#[async_trait::async_trait]
impl Provider for HandoffProvider {
    async fn handle(&self, request: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        self.recorder.handle(request).await
    }

    fn schemes(&self) -> Vec<&'static str> {
        self.recorder.schemes()
    }

    fn name(&self) -> &'static str {
        self.recorder.name()
    }

    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        // Record once at entry, including approvals answered by the scripted reply.
        self.recorder.requests.lock().await.push(request.clone());
        if request["op"] == WALLET_BUS_OPERATION {
            let mut reply = self.reply.lock().await;
            if reply.is_some() {
                let req: WalletProviderRequestV2 =
                    serde_json::from_value(request["request"].clone()).unwrap();
                if req.operation.kind() == WalletOperationKind::ApproveConnectorHandoff {
                    let result = WalletResultV2::Ok {
                        data: reply.take().unwrap(),
                    };
                    return Ok(
                        json!({"status":"ok","data":WalletProviderResponseV2::for_request(&req, result)}),
                    );
                }
            }
        }
        let response = self.recorder.provider.send_raw(request).await?;
        if let Some(poll) = &self.purchase_poll {
            if response["data"]["result"]["data"]["handoff"].is_object() {
                poll.wait().await;
                poll.wait().await;
            }
        }
        Ok(response)
    }
}

#[tokio::test]
async fn marketplace_poll_after_approval_preserves_metamask_handoff() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let launch = |app| projection_launch_token_for_authority_context(dir.path(), app, &owner);
    let actor = WALLET_METAMASK_CAPSULE_ID;
    let market = runtime_wallet_authority_for_app_token(
        dir.path(),
        MARKETPLACE_CAPSULE_ID,
        &launch(MARKETPLACE_CAPSULE_ID),
    );
    let bus = Arc::new(HandoffProvider {
        purchase_poll: Some(tokio::sync::Barrier::new(2)),
        ..Default::default()
    });
    let address = "0x1111111111111111111111111111111111111111";
    let account_id = format!("wallet:eip155:20:{address}");
    bus.recorder.provider.accounts.lock().await.push(json!({
        "account_id":account_id, "principal_id":owner.principal_id, "proof_binding_id":"proof:purchase",
        "chain_namespace":"eip155:20", "address":address, "proof_type":"siwe", "connector_id":actor,
        "linked_at":now_ts()
    }));
    let state = wallet_chain_test_state_with_shared_wallet_provider(dir.path(), bus.clone()).await;
    let mut request = RuntimeTransactionRequest {
        source: NATIVE_TRANSACTION_SOURCE,
        effect_id: String::new(),
        request_sha256: "a".repeat(64),
        account_id,
        address: address.into(),
        chain_namespace: "eip155:20".into(),
        network: "esc-mainnet".into(),
        to: "0x2222222222222222222222222222222222222222".into(),
        value: "0x1".into(),
        data: "0x".into(),
        approval_reason: "Buy protected content access".into(),
        metadata: json!({"product_operation":"protected_content_purchase_buy"}),
    };
    request.effect_id = exact_runtime_transaction_effect_id(
        request.source,
        &owner.principal_id,
        &request.request_sha256,
        &transaction_request_binding(&request),
    )
    .unwrap();
    let poll = async || {
        ensure_exact_runtime_transaction_approval(&state, &market, request.clone())
            .await
            .unwrap()
            .approval_request
    };
    let pending = poll().await;
    let id = pending["request_id"].as_str().unwrap();
    let app = gateway_router(state.clone());
    let post = async |action: &str, body: Value| {
        let req = test_browser_request("localhost:61180", "http://localhost:61180")
            .method("POST")
            .uri(format!(
                "/api/apps/home/wallet-connector/approvals/{id}/{action}"
            ))
            .header("x-elastos-home-token", &owner.home_token)
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = app.clone().oneshot(req).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 65536)
            .await
            .unwrap();
        assert_eq!(status, StatusCode::OK, "{action}: {bytes:?}");
        serde_json::from_slice::<Value>(&bytes).unwrap()
    };
    let mut input =
        json!({"wallet_token":launch(WALLET_CAPSULE_ID),"payload_hash":pending["payload_hash"]});
    input["review_id"] = post("review", input.clone()).await["review_id"].clone();
    post("confirm", input).await;
    let handoff = post(
        "handoff",
        json!({"schema":"elastos.home.wallet-connector.effect.request/v1",
        "connector_id":actor,"connector_token":launch(actor)}),
    );
    // Wallet has persisted approval. Let the real purchase poll refresh the effect
    // before the gateway receives the handoff reply.
    let refresh = async {
        let barrier = bus.purchase_poll.as_ref().unwrap();
        barrier.wait().await;
        assert_eq!(poll().await["status"], "approved");
        barrier.wait().await;
    };
    let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        tokio::join!(handoff, refresh)
    })
    .await
    .unwrap();
    assert_eq!(result["handoff"]["payload_hash"], pending["payload_hash"]);
    assert_eq!(result["handoff"]["transaction"]["value"], request.value);
    // The chain fixture supplied no public address for this payment.
    assert_eq!(result["evm_chains"], json!([]));
}

#[tokio::test]
async fn n7_browser_site_projection_all_surfaces_transactions() {
    for connector in [
        Some(WALLET_METAMASK_CAPSULE_ID),
        Some(WALLET_WALLETCONNECT_CAPSULE_ID),
        None,
    ] {
        let dir = tempfile::tempdir().unwrap();
        seed_walletconnect_connector_config(dir.path());
        let authority = passkey_authority(dir.path());
        let browser = projection_launch_token_for_authority_context(
            dir.path(),
            BROWSER_CAPSULE_ID,
            &authority,
        );
        let wallet = projection_launch_token_for_authority_context(
            dir.path(),
            WALLET_CAPSULE_ID,
            &authority,
        );
        let inbox =
            projection_launch_token_for_authority_context(dir.path(), INBOX_CAPSULE_ID, &authority);
        let address = "0x1111111111111111111111111111111111111111";
        let account_id = format!("wallet:eip155:20:{address}");
        let bus = Arc::new(HandoffProvider::default());
        let provider = &bus.recorder.provider;
        provider.accounts.lock().await.push(
            json!({"account_id":account_id, "principal_id":authority.principal_id,
                "proof_binding_id":"proof:site-transaction", "chain_namespace":"eip155:20", "address":address,
                "proof_type":if connector.is_some() { "siwe" } else { "managed_evm" }, "connector_id":connector, "linked_at":now_ts() }),
        );
        let app = gateway_router(
            wallet_chain_test_state_with_shared_wallet_provider(dir.path(), bus.clone()).await,
        );
        let response = app.clone().oneshot(test_browser_request("localhost:61180", "null").uri("/api/apps/browser/wallet/request-transaction").method("POST")
            .header("x-elastos-home-token", browser).header(CONTENT_TYPE, "application/json")
            .body(Body::from(json!({"method":"eth_sendTransaction", "params":[{"from":address,"to":"0x2222222222222222222222222222222222222222","value":"0x1","data":"0x"}],
                "account_id":account_id, "chain_namespace":"eip155:20", "address":address, "page_url":"https://shop.example/private?keep=private", "origin":"https://shop.example"}).to_string())).unwrap()).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = read_private(&app, &wallet, "/api/apps/wallet/wallet/summary").await;
        assert_eq!(
            body["wallet_approvals"]["approval_requests"][0]["requesting_origin"],
            "https://shop.example"
        );
        assert!(!body.to_string().contains("payload"));
        let body = read_private(&app, &inbox, "/api/apps/inbox/summary").await;
        let entry = body["notifications"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["kind"] == "wallet_approval_request")
            .unwrap();
        assert_eq!(entry["requesting_origin"], "https://shop.example");
        if let Some(actor) = connector {
            let token =
                projection_launch_token_for_authority_context(dir.path(), actor, &authority);
            let body =
                read_private(&app, &token, &format!("/api/apps/{actor}/wallet/approvals")).await;
            assert_eq!(
                body["approval_requests"][0]["requesting_origin"],
                "https://shop.example"
            );
        }
        // A valid local Browser payload alone cannot prove its Runtime effect binding.
        let original = provider.approvals.lock().await[0].clone();
        for field in ["wallet_request_sha256", "launch_id", "resource"] {
            provider.approvals.lock().await[0][field] = json!("mismatched-binding");
            let body = read_private(&app, &wallet, "/api/apps/wallet/wallet/summary").await;
            assert!(
                body["wallet_approvals"]["approval_requests"][0]
                    .get("requesting_origin")
                    .is_none(),
                "{field}"
            );
            provider.approvals.lock().await[0] = original.clone();
        }
        let Some(actor @ WALLET_METAMASK_CAPSULE_ID) = connector else {
            continue;
        };
        let id = original["request_id"].as_str().unwrap();
        let action = format!("wallet-review-request:{id}");
        assert_eq!(entry["action_ref"]["action_id"], action);
        assert!(!body.to_string().contains("payload"));
        let url = format!("/api/apps/wallet/wallet/approvals/{id}/review");
        let view = read_private(&app, &wallet, &url).await;
        assert_eq!(view["requesting_app"], "browser");
        assert_eq!(view["payload_hash"], original["payload_hash"]);
        assert_eq!(view["transaction"].as_object().unwrap().len(), 8);
        for (key, value) in view["transaction"].as_object().unwrap() {
            assert_eq!(value, &original["payload"][key]);
        }
        let send = async |token: &str, action: &str, value: Value| {
            let base = format!("/api/apps/home/wallet-connector/approvals/{id}");
            let req = if action.is_empty() {
                test_browser_request("localhost:61180", "null").uri(&url)
            } else if action == "reject" {
                test_browser_request("localhost:61180", "null")
                    .method("POST")
                    .uri(url.replace("/review", "/reject"))
            } else if action == "inbox-reject" {
                test_browser_request("localhost:61180", "null")
                    .method("POST")
                    .uri("/api/apps/inbox/actions")
            } else {
                test_browser_request("localhost:61180", "http://localhost:61180")
                    .method("POST")
                    .uri(format!("{base}/{action}"))
            };
            let req = req
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(value.to_string()))
                .unwrap();
            let r = app.clone().oneshot(req).await.unwrap();
            let status = r.status();
            let bytes = axum::body::to_bytes(r.into_body(), 65536).await.unwrap();
            if !status.is_success() {
                return Err((status, bytes));
            }
            Ok(serde_json::from_slice::<Value>(&bytes).unwrap())
        };
        let handoff_count = async || {
            bus.recorder
                .recorded_v2_operation_kinds()
                .await
                .iter()
                .filter(|&&op| op == WalletOperationKind::ApproveConnectorHandoff)
                .count()
        };
        let call = async |token: &str, action: &str, value: Value| {
            let r = send(token, action, value).await;
            assert_eq!(
                handoff_count().await,
                0,
                "unexpected approval during {action}"
            );
            r.map_err(|(status, _)| status)
        };
        let denied = async |token: &str| assert!(call(token, "", Value::Null).await.is_err());
        let stale = passkey_authority(dir.path());
        let other = passkey_authority_with_name_role_credential(
            dir.path(),
            None,
            crate::auth::RuntimePrincipalRole::Admin,
            "other-wallet",
        );
        assert_eq!(authority.principal_id, stale.principal_id);
        assert_ne!(authority.session_id, stale.session_id);
        assert_ne!(authority.principal_id, other.principal_id);
        let post = |action, value| call(&authority.home_token, action, value);
        let token = projection_launch_token_for_authority_context(dir.path(), actor, &authority);
        let args = json!({"schema":"elastos.home.wallet-connector.effect.request/v1",
            "connector_id":actor,"connector_token":token});
        let handoff = async || post("handoff", args.clone()).await;
        let input = json!({"wallet_token":wallet,"payload_hash":view["payload_hash"]});
        let challenge = async || {
            let r = post("review", input.clone()).await.unwrap();
            assert_eq!(r["review"], view);
            let mut body = input.clone();
            body["review_id"] = r["review_id"].clone();
            body
        };
        let confirm = async || {
            let body = challenge().await;
            assert_eq!(post("confirm", body.clone()).await.unwrap()["review"], view);
            body
        };
        assert!(handoff().await.is_err());
        assert_eq!(
            post("check", args.clone()).await.unwrap()["intent"],
            "transaction_intent"
        );
        let body = challenge().await;
        assert!(
            handoff().await.is_err(),
            "review alone cannot authorize a send"
        );
        let mut wrong = body.clone();
        wrong["payload_hash"] = json!(format!("0x{}", "0".repeat(64)));
        for step in ["review", "confirm"] {
            assert_eq!(
                post(step, wrong.clone()).await,
                Err(StatusCode::CONFLICT),
                "{step}"
            );
        }
        assert!(handoff().await.is_err());
        let refuse_launches = async |app, field: &str, mut attempt: Value, steps: [&str; 2]| {
            let launch = |who| projection_launch_token_for_authority_context(dir.path(), app, who);
            // A matching pair passes the launch check but belongs to another session.
            attempt[field] = json!(launch(&stale));
            for step in steps {
                let result = call(&stale.home_token, step, attempt.clone()).await;
                if step == "handoff" {
                    assert!(result.is_err(), "{step}");
                } else {
                    assert_eq!(result, Err(StatusCode::CONFLICT), "{step}");
                }
            }
            for bad in [inbox.clone(), launch(&stale), launch(&other)] {
                if app == "wallet" {
                    denied(&bad).await;
                }
                attempt[field] = json!(bad);
                for step in steps {
                    let result = call(&authority.home_token, step, attempt.clone()).await;
                    assert_eq!(result, Err(StatusCode::FORBIDDEN), "{step}");
                }
            }
        };
        refuse_launches(
            "wallet",
            "wallet_token",
            body.clone(),
            ["review", "confirm"],
        )
        .await;
        // Vary one binding at a time. Wallet still lists the request for this session.
        let grant =
            crate::auth::load_active_session_grant(dir.path(), &authority.session_id, now_ts())
                .unwrap();
        add_second_active_passkey(
            dir.path(),
            &authority.principal_id,
            crate::auth::RuntimePrincipalRole::Admin,
        );
        let second = crate::auth::active_passkey_principals(dir.path())
            .unwrap()
            .into_iter()
            .find(|p| {
                p.principal_id == grant.principal_id && p.proof_binding_id != grant.proof_binding_id
            })
            .unwrap();
        let mut new_grant = grant.clone();
        new_grant.grant_id = format!("grant:{}", uuid_like_token());
        let mut new_proof = grant.clone();
        new_proof.proof_binding_id = second.proof_binding_id;
        for replacement in [new_grant, new_proof] {
            crate::auth::store_session_grant(dir.path(), replacement.clone()).unwrap();
            let home =
                issue_home_launch_token_for_auth_grant(dir.path(), HOME_CAPSULE_ID, &replacement)
                    .unwrap();
            let context = home_launch_token_context_from_parts(
                dir.path(),
                &replacement.principal_id,
                &replacement.session_id,
                Some(&replacement.proof_binding_id),
                &replacement.grant_id,
            )
            .unwrap();
            let mut attempt = body.clone();
            attempt["wallet_token"] = json!(issue_home_projection_launch_token_with_context(
                dir.path(),
                WALLET_CAPSULE_ID,
                WALLET_CAPSULE_ID,
                &context
            )
            .unwrap());
            for step in ["review", "confirm"] {
                assert_eq!(
                    call(&home, step, attempt.clone()).await,
                    Err(StatusCode::CONFLICT),
                    "{step} with changed authority"
                );
            }
        }
        crate::auth::store_session_grant(dir.path(), grant).unwrap();
        assert_eq!(post("confirm", body).await.unwrap()["review"], view);
        refuse_launches(actor, "connector_token", args.clone(), ["check", "handoff"]).await;
        // Restore the pending row before either retry so a list mismatch cannot clear consent.
        confirm().await;
        call(&wallet, "reject", json!({})).await.unwrap();
        assert_eq!(provider.approvals.lock().await[0]["status"], "rejected");
        provider.approvals.lock().await[0] = original.clone();
        assert!(
            handoff().await.is_err(),
            "Wallet rejection must clear consent"
        );
        confirm().await;
        call(
            &inbox,
            "inbox-reject",
            json!({"action_id":format!("wallet-reject-request:{id}")}),
        )
        .await
        .unwrap();
        assert_eq!(provider.approvals.lock().await[0]["status"], "rejected");
        provider.approvals.lock().await[0] = original.clone();
        assert!(
            handoff().await.is_err(),
            "Inbox rejection must clear consent"
        );
        let changes = json!({"/payload/value":"0x2","/payload_hash":"0x00","/expires_at":1});
        for (path, value) in changes.as_object().unwrap() {
            let old = confirm().await;
            let mut rows = provider.approvals.lock().await;
            *rows[0].pointer_mut(path).unwrap() = value.clone();
            drop(rows);
            assert!(handoff().await.is_err());
            provider.approvals.lock().await[0] = original.clone();
            assert!(post("confirm", old).await.is_err());
            assert!(handoff().await.is_err());
        }
        let account = provider.accounts.lock().await.pop().unwrap();
        denied(&wallet).await;
        provider.accounts.lock().await.push(account);
        provider.approvals.lock().await.push(original.clone());
        denied(&wallet).await;
        provider.approvals.lock().await.pop();
        let old = confirm().await;
        assert!(post("confirm", old.clone()).await.is_err());
        assert!(post("review", wrong).await.is_err());
        let request_handoff = async || send(&authority.home_token, "handoff", args.clone()).await;
        let (one, two) = tokio::join!(request_handoff(), request_handoff());
        assert_ne!(one.is_ok(), two.is_ok());
        assert_eq!(handoff_count().await, 1);
        bus.recorder.clear_requests().await;
        let success = one.or(two).unwrap();
        assert!(success["handoff"].is_object());
        let approved = provider.approvals.lock().await[0].clone();
        assert!(post("confirm", old).await.is_err());
        assert!(handoff().await.is_err());

        // Without fresh consent, even a scripted approval must stay queued.
        let refuse_without_consent = async |reply: Value| {
            *bus.reply.lock().await = Some(reply);
            let result = request_handoff().await;
            assert_eq!(handoff_count().await, 0, "approval without consent");
            assert!(bus.reply.lock().await.is_some());
            let (status, message) = result.unwrap_err();
            assert_eq!(message, "Confirm in Home first");
            assert_eq!(status, StatusCode::CONFLICT);
        };
        // Checking a changed reply requires exactly one approval call.
        let reject_changed_reply = async |error: &str| {
            let (_, message) = request_handoff().await.unwrap_err();
            assert!(bus.reply.lock().await.is_none(), "{error}");
            assert_eq!(handoff_count().await, 1, "{error}");
            assert_eq!(message, error);
            bus.recorder.clear_requests().await;
        };
        provider.approvals.lock().await[0] = original.clone();
        let reply = json!({"approval_request":approved, "handoff":success["handoff"]});
        let mut changed = reply.clone();
        changed["handoff"]["transaction"]["value"] = json!("0x2");
        refuse_without_consent(changed).await;
        confirm().await;
        reject_changed_reply("Changed value").await;

        refuse_without_consent(reply).await;
        assert_eq!(
            post("check", args.clone()).await.unwrap()["intent"],
            "transaction_intent"
        );
        provider.approvals.lock().await[0]["intent"] = json!("browser_personal_sign");
        reject_changed_reply("Unreviewed transaction").await;
    }
}

#[tokio::test]
async fn n4_pending_requests_current_session_only_existing_routes() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let wallet =
        projection_launch_token_for_authority_context(dir.path(), WALLET_CAPSULE_ID, &owner);
    let inbox = projection_launch_token_for_authority_context(dir.path(), INBOX_CAPSULE_ID, &owner);
    // A second session of the same person: the root is the one their stored
    // record names, never one derived from the principal id.
    let other_context = HomeLaunchTokenContext::resolved(
        crate::auth::ResolvedPrincipalRoot::resolve(
            dir.path(),
            &crate::api::gateway::home_launch_auth_data_dir(dir.path()),
            &owner.principal_id,
        )
        .unwrap(),
        format!("auth:{}", uuid_like_token()),
        Some(owner.proof_binding_id.clone()),
        format!("grant:{}", uuid_like_token()),
    );
    crate::auth::store_session_grant(
        dir.path(),
        AuthSessionGrantV1 {
            schema: AuthSessionGrantV1::SCHEMA.to_string(),
            grant_id: other_context.grant_id.clone(),
            session_id: other_context.session_id.clone(),
            principal_did: None,
            principal_id: owner.principal_id.clone(),
            proof_binding_id: owner.proof_binding_id.clone(),
            issued_at: now_ts(),
            expires_at: now_ts() + 3600,
            apps: vec![HOME_CAPSULE_ID.to_string()],
        },
    )
    .unwrap();
    let other_wallet = issue_home_projection_launch_token_with_context(
        dir.path(),
        WALLET_CAPSULE_ID,
        WALLET_CAPSULE_ID,
        &other_context,
    )
    .unwrap();
    let other_inbox = issue_home_projection_launch_token_with_context(
        dir.path(),
        INBOX_CAPSULE_ID,
        INBOX_CAPSULE_ID,
        &other_context,
    )
    .unwrap();
    let other =
        runtime_wallet_authority_for_app_token(dir.path(), WALLET_CAPSULE_ID, &other_wallet);
    assert_eq!(other.verified_context().principal_id(), owner.principal_id);
    assert_ne!(other.verified_context().session_id(), owner.session_id);
    let record = json!({"schema":"elastos.wallet.approval_request/v1", "request_id":"request:session-fixture", "status":"pending",
        "intent":"publish_envelope", "requested_by_actor":"documents", "principal_id":owner.principal_id, "session_id":owner.session_id,
        "account_id":"account:session-fixture", "chain_namespace":"eip155:20", "address":"0xabc", "proof_type":"siwe", "connector_id":"wallet-metamask",
        "resource":"elastos://content/publish", "reason":"Publish document revision", "created_at":now_ts(), "expires_at":now_ts()+600});
    let provider = MockWalletProvider {
        challenges: TokioMutex::default(),
        bitcoin_challenges: TokioMutex::default(),
        accounts: TokioMutex::default(),
        approvals: TokioMutex::new(vec![record.clone()]),
        defaults: TokioMutex::default(),
        approvals_unavailable: TokioMutex::default(),
        reject_behaviour: TokioMutex::default(),
        ..Default::default()
    };
    let (state, recorder) = wallet_test_state_with_recording_provider(dir.path(), provider).await;
    let app = gateway_router(state);
    let own = read_private(&app, &wallet, "/api/apps/wallet/wallet/summary").await;
    assert_eq!(own["wallet_approvals"]["pending_count"], 1);
    let own = read_private(&app, &inbox, "/api/apps/inbox/summary").await;
    assert_eq!(
        own["notifications"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["kind"] == "wallet_approval_request")
            .count(),
        1
    );
    let foreign = read_private(&app, &other_wallet, "/api/apps/wallet/wallet/summary").await;
    assert_eq!(
        foreign["wallet_approvals"]["approval_requests"],
        json!([]),
        "the fixture must enforce the real provider session rule"
    );
    assert_eq!(foreign["wallet_approvals"]["pending_count"], 0);
    let foreign = read_private(&app, &other_inbox, "/api/apps/inbox/summary").await;
    assert!(!foreign["notifications"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["kind"] == "wallet_approval_request"));
    assert_eq!(recorder.provider.approvals.lock().await[0], record);
    recorder.provider.approvals.lock().await[0]
        .as_object_mut()
        .unwrap()
        .remove("session_id");
    let legacy = read_private(&app, &wallet, "/api/apps/wallet/wallet/summary").await;
    assert_eq!(
        legacy["wallet_approvals"]["approval_requests"],
        json!([]),
        "an unbound pending request stays hidden"
    );
}
