//! Slice 3 exercises the production router and the private install store.
use super::*;
use crate::provider_install::{self as install, InstallRequest};

struct Home {
    dir: tempfile::TempDir,
    owner: TestPasskeyAuthority,
    token: String,
    app: Router,
    registry: Arc<elastos_runtime::provider::ProviderRegistry>,
}
impl Home {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let owner = passkey_authority(dir.path());
        let token = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &owner);
        let registry = Arc::new(elastos_runtime::provider::ProviderRegistry::new());
        let state = GatewayState {
            provider_registry: Some(registry.clone()),
            collaboration_chat_product_port: None,
            collaboration_presence_product_port: None,
            carrier_endpoint: None,
            collaboration_discovery_service: None,
            browser_internet: Default::default(),
            walletconnect: Default::default(),
            identity_manager: Arc::new(std::sync::OnceLock::new()),
            cache_dir: dir.path().join("cache"),
            data_dir: dir.path().to_path_buf(),
        };
        Self {
            dir,
            owner,
            token,
            app: gateway_router(state),
            registry,
        }
    }
    fn plant(&self) -> Value {
        let request = InstallRequest {
            bundle_cid: TEST_CIDV1.into(),
            publisher_did: "did:key:publisher".into(),
            scheme: "example".into(),
            operations: vec!["get".into()],
            asks: vec!["elastos://network/photos/* (read)".into()],
            rights: vec!["storage".into()],
        };
        install::plant_pending_install_for_test(self.dir.path(), request.clone());
        serde_json::to_value(request).unwrap()
    }
    fn stage(&self) -> Value {
        let surface = crate::bundle_admission::BundleAuthoritySurface {
            provides: Some("elastos://example/*".into()),
            needs: serde_json::from_value(json!([{"resource":"elastos://network/photos/*", "actions":["read"]}])).unwrap(),
            authority: Some(serde_json::from_value(json!({
                "reason":"Serve photos", "capabilities":[{"resource":"elastos://example/*", "actions":["read"], "operations":["get"]}],
                "rights":[{"id":"storage", "rules":["Store photos"]}], "audit_events":["example.read"]
            })).unwrap()),
        };
        install::record_staged_provider(self.dir.path(), TEST_CIDV1, "did:key:publisher", &surface)
            .unwrap();
        serde_json::to_value(install::pending(self.dir.path()).unwrap().pop().unwrap()).unwrap()
    }
    fn step(&self, request: &Value) -> String {
        step_up_token_for_app_context(
            self.dir.path(),
            INBOX_CAPSULE_ID,
            &self.token,
            install::APPROVE,
            request,
        )
    }
    async fn call(
        &self,
        token: &str,
        decision: Option<(&str, Option<&str>)>,
    ) -> (StatusCode, Value) {
        self.call_cid(token, TEST_CIDV1, decision).await
    }
    async fn call_cid(
        &self,
        token: &str,
        cid: &str,
        decision: Option<(&str, Option<&str>)>,
    ) -> (StatusCode, Value) {
        let mut request =
            test_browser_request("localhost:61180", "null").header("x-elastos-home-token", token);
        let body = if let Some((action, step)) = decision {
            request = request
                .method("POST")
                .uri("/api/apps/inbox/actions")
                .header(CONTENT_TYPE, "application/json");
            Body::from(
                json!({"action_id":format!("provider-install-{action}:{cid}"), "step_up_token":step})
                    .to_string(),
            )
        } else {
            request = request.uri("/api/apps/inbox/summary");
            Body::empty()
        };
        let response = self
            .app
            .clone()
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (
            status,
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| json!(String::from_utf8_lossy(&bytes))),
        )
    }
    fn counts(&self) -> (usize, usize) {
        install::with_store(self.dir.path(), false, |s| {
            Ok(((s.pending.len(), s.grants.len()), false))
        })
        .unwrap()
    }
    fn audit(&self, decision: &str) -> usize {
        self.audit_for(TEST_CIDV1, decision)
    }
    fn audit_for(&self, cid: &str, decision: &str) -> usize {
        let auth = crate::auth::load_auth_state(self.dir.path()).unwrap();
        auth.audit
            .iter()
            .filter(|event| {
                event.event_type == format!("provider.install.{decision}")
                    && event.signature.is_some()
                    && event.signer_did.is_some()
                    && event.challenge_id.as_deref() == Some(cid)
            })
            .count()
    }
}

#[tokio::test]
async fn provider_install_inbox_card_uses_human_readable_capability_summary() {
    let home = Home::new();
    install::plant_pending_install_for_test(
        home.dir.path(),
        InstallRequest {
            bundle_cid: "bafy-acme-notes".into(),
            publisher_did: "did:key:publisher".into(),
            scheme: "acme-notes".into(),
            operations: vec!["get".into(), "put".into()],
            asks: vec!["localhost://Users/me/Notes (read)".into()],
            rights: vec!["storage".into()],
        },
    );
    let (status, summary) = home.call(&home.token, None).await;
    assert_eq!(status, StatusCode::OK, "{summary}");
    let cards = home_entries_of_kind(&summary["notifications"], "provider_install_request");
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0]["body"], "This provider offers the acme-notes service.\nSupported operations: get, put.\nRead the exact personal item Notes for me.\nKeep files in its own isolated storage.\nBundle CID: bafy-acme-notes\nPublisher: did:key:publisher");
}

#[tokio::test]
async fn provider_install_approve_saves_bound_grant_and_spends_step_up() {
    let home = Home::new();
    let request = home.stage();
    let (status, summary) = home.call(&home.token, None).await;
    assert_eq!(status, StatusCode::OK, "{summary}");
    let cards = home_entries_of_kind(&summary["notifications"], "provider_install_request");
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0]["title"], "Install example");
    assert_eq!(cards[0]["body"], format!("This provider offers the example service.\nSupported operations: get.\nRead all of the network/photos service.\nKeep files in its own isolated storage.\nBundle CID: {TEST_CIDV1}\nPublisher: did:key:publisher"));
    assert_eq!(cards[0]["request_binding"], request);
    assert_eq!(cards[0]["source_app"], "inbox");
    assert_eq!(cards[0]["read"], false);
    let token = home.step(&request);
    let (status, body) = home
        .call(&home.token, Some(("approve", Some(&token))))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(home.counts(), (0, 1));
    install::with_store(home.dir.path(), false, |s| {
        let grant = &s.grants[TEST_CIDV1];
        assert_eq!(serde_json::to_value(&grant.request).unwrap(), request);
        assert_eq!(grant.granted_by_principal_id, home.owner.principal_id);
        assert_eq!(grant.proof_binding_id, home.owner.proof_binding_id);
        assert!(grant.granted_at > 0);
        Ok(((), false))
    })
    .unwrap();
    assert_eq!(home.audit("approved"), 1);
    assert!(home
        .registry
        .registration_for_uri("elastos://example/*")
        .await
        .is_none());
    let (_, summary) = home.call(&home.token, None).await;
    assert!(home_entries_of_kind(&summary["notifications"], "provider_install_request").is_empty());
    // A missing pending CID refuses before spending; even if re-planted the proof is spent.
    assert_eq!(
        home.call(&home.token, Some(("approve", Some(&token))))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    home.plant();
    assert_eq!(
        home.call(&home.token, Some(("approve", Some(&token))))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(home.audit("approved"), 1);
}

#[tokio::test]
async fn provider_install_deny_audits_without_a_grant() {
    let home = Home::new();
    home.plant();
    let (status, body) = home.call(&home.token, Some(("deny", None))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(home.counts(), (0, 0));
    assert_eq!(home.audit("denied"), 1);
    assert_eq!(
        home.call(&home.token, Some(("deny", None))).await.0,
        StatusCode::BAD_REQUEST
    );
}

#[tokio::test]
async fn provider_install_refuses_missing_tampered_wrong_intent_and_stale_proofs() {
    let home = Home::new();
    let request = home.plant();
    let mut wrong = request.clone();
    wrong["scheme"] = "other".into();
    let mut tampered = home.step(&request);
    tampered.push('x');
    let stale = stale_step_up_token_for_app_context(
        home.dir.path(),
        INBOX_CAPSULE_ID,
        &home.token,
        install::APPROVE,
        &request,
    );
    for token in [None, Some(tampered), Some(home.step(&wrong)), Some(stale)] {
        let (status, body) = home
            .call(&home.token, Some(("approve", token.as_deref())))
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(home.counts(), (1, 0));
    }
    assert_eq!(home.audit("approved"), 0);
}

#[tokio::test]
async fn provider_install_guest_and_agent_cannot_read_or_decide() {
    let home = Home::new();
    home.plant();
    let guest = passkey_authority_with_name_role_credential(
        home.dir.path(),
        Some("Guest"),
        crate::auth::RuntimePrincipalRole::Guest,
        "install-guest",
    );
    let guest_token = app_token_for_authority(home.dir.path(), INBOX_CAPSULE_ID, &guest);
    let agent = agent_home_token(home.dir.path());
    for token in [&guest_token, &agent] {
        let (status, summary) = home.call(token, None).await;
        if status == StatusCode::OK {
            assert!(
                home_entries_of_kind(&summary["notifications"], "provider_install_request")
                    .is_empty()
            );
        } else {
            assert_eq!(status, StatusCode::FORBIDDEN, "{summary}");
        }
        for action in ["approve", "deny"] {
            let (status, body) = home.call(token, Some((action, None))).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        }
    }
    assert_eq!(home.counts(), (1, 0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn provider_install_audit_fault_preserves_pending_and_concurrent_approval_is_single() {
    let home = Arc::new(Home::new());
    let request = home.plant();
    super::seams::arm_grant_fault(home.dir.path(), false);
    let token = home.step(&request);
    let (status, body) = home
        .call(&home.token, Some(("approve", Some(&token))))
        .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert!(body.to_string().contains("Nothing ran."));
    assert_eq!(home.counts(), (1, 0));
    assert_eq!(home.audit("approved"), 0);
    let one = home.step(&request);
    let two = home.step(&request);
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let spawn = |token: String| {
        let home = home.clone();
        let barrier = barrier.clone();
        tokio::spawn(async move {
            barrier.wait().await;
            home.call(&home.token, Some(("approve", Some(&token))))
                .await
        })
    };
    let (a, b) = tokio::join!(spawn(one), spawn(two));
    let (a, b) = (a.unwrap(), b.unwrap());
    assert!([a.0, b.0].contains(&StatusCode::OK), "{a:?} {b:?}");
    assert!([a.0, b.0].contains(&StatusCode::BAD_REQUEST), "{a:?} {b:?}");
    assert_eq!(home.counts(), (0, 1));
    assert_eq!(home.audit("approved"), 1);
}

#[test]
fn provider_install_owner_gate_checks_actor_human_and_current_admin() {
    let home = Home::new();
    let mut launch =
        require_carried_home_launch_token(home.dir.path(), &home.token, &[INBOX_CAPSULE_ID])
            .unwrap();
    super::super::gateway_inbox::provider_install_owner(home.dir.path(), &launch).unwrap();
    launch.launch_context.executable_actor = SYSTEM_CAPSULE_ID.into();
    assert!(super::super::gateway_inbox::provider_install_owner(home.dir.path(), &launch).is_err());
    launch.launch_context.executable_actor = INBOX_CAPSULE_ID.into();
    launch.context = HomeLaunchTokenContext::for_test(
        &home.owner.principal_id,
        &home.owner.session_id,
        Some(home.owner.proof_binding_id.clone()),
        &home.owner.grant_id,
        crate::auth::PrincipalKind::Agent,
    );
    assert!(super::super::gateway_inbox::provider_install_owner(home.dir.path(), &launch).is_err());
}

#[tokio::test]
async fn provider_install_revocation_and_demotion_remove_cards_and_refuse_decisions() {
    for revoke in [false, true] {
        let home = Home::new();
        let request = home.plant();
        let token = home.step(&request);
        if revoke {
            crate::auth::revoke_passkey_binding(
                home.dir.path(),
                &home.owner.proof_binding_id,
                now_ts(),
            )
            .unwrap();
        } else {
            let _second = passkey_authority_with_name_role_credential(
                home.dir.path(),
                Some("Other owner"),
                crate::auth::RuntimePrincipalRole::Admin,
                "install-other-owner",
            );
            crate::agents::demote_passkey_and_stop_owner(
                home.dir.path(),
                &home.owner.proof_binding_id,
                now_ts(),
            )
            .unwrap();
        }
        let (status, summary) = home.call(&home.token, None).await;
        if status == StatusCode::OK {
            assert!(
                home_entries_of_kind(&summary["notifications"], "provider_install_request")
                    .is_empty()
            );
        } else {
            assert_eq!(status, StatusCode::FORBIDDEN, "{summary}");
        }
        for action in ["approve", "deny"] {
            let (status, body) = home.call(&home.token, Some((action, Some(&token)))).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        }
        assert_eq!(home.counts(), (1, 0));
    }
}

#[tokio::test]
async fn provider_install_missing_pending_refuses_before_spending_the_proof() {
    let home = Home::new();
    let request = home.plant();
    let token = home.step(&request);
    assert_eq!(
        home.call(&home.token, Some(("deny", None))).await.0,
        StatusCode::OK
    );
    let (status, body) = home
        .call(&home.token, Some(("approve", Some(&token))))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert!(body
        .to_string()
        .contains("provider install request is not pending"));
    home.plant();
    assert_eq!(
        home.call(&home.token, Some(("approve", Some(&token))))
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(home.counts(), (0, 1));
}

#[tokio::test]
async fn provider_install_full_grant_store_keeps_pending_and_does_not_spend_proof() {
    let home = Home::new();
    let request = home.plant();
    let token = home.step(&request);
    install::with_store(home.dir.path(), false, |s| {
        for i in 0..128 {
            let mut occupied = s.pending[TEST_CIDV1].clone();
            occupied.bundle_cid = format!("occupied-{i}");
            occupied.scheme = format!("occupied-{i}");
            s.grants.insert(
                occupied.bundle_cid.clone(),
                install::Grant {
                    request: occupied,
                    granted_by_principal_id: home.owner.principal_id.clone(),
                    proof_binding_id: home.owner.proof_binding_id.clone(),
                    granted_at: 1,
                    signed_approval: None,
                },
            );
        }
        Ok(((), true))
    })
    .unwrap();
    assert_eq!(
        home.call(&home.token, Some(("approve", Some(&token))))
            .await
            .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(home.counts(), (1, 128));
    assert_eq!(home.audit("approved"), 0);
    install::with_store(home.dir.path(), false, |s| {
        s.grants.remove("occupied-0");
        Ok(((), true))
    })
    .unwrap();
    assert_eq!(
        home.call(&home.token, Some(("approve", Some(&token))))
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(home.counts(), (0, 128));
}

#[tokio::test]
async fn provider_install_operations_cannot_create_extra_fact_labels() {
    let home = Home::new();
    let mut request: InstallRequest = serde_json::from_value(home.plant()).unwrap();
    let operation = "get\nRights: none\r\nPublisher: attacker";
    request.operations = vec![operation.into()];
    install::plant_pending_install_for_test(home.dir.path(), request);
    let (status, summary) = home.call(&home.token, None).await;
    assert_eq!(status, StatusCode::OK, "{summary}");
    let cards = home_entries_of_kind(&summary["notifications"], "provider_install_request");
    assert_eq!(cards.len(), 1);
    let body = cards[0]["body"].as_str().unwrap();
    assert_eq!(
        body.lines().count(),
        6,
        "An operation created a false authority fact: {body}"
    );
    assert!(body.contains("Supported operations: get\\nRights: none\\r\\nPublisher: attacker."));
    let forged = |l: &str| l.starts_with("Rights:") || l.starts_with("Publisher: attacker");
    assert!(!body.lines().any(forged), "forged fact label: {body}");
    assert_eq!(cards[0]["request_binding"]["operations"][0], operation);
}

#[tokio::test]
async fn provider_install_post_grant_bytes_refuse_before_proof_or_any_write() {
    let home = Home::new();
    let request = home.plant();
    let token = home.step(&request);
    install::with_store(home.dir.path(), false, |s| {
        for i in 0..5 {
            let mut filler = s.pending[TEST_CIDV1].clone();
            filler.bundle_cid = format!("filler-{i}");
            filler.operations = vec!["x".repeat(50_000)];
            s.pending.insert(filler.bundle_cid.clone(), filler);
        }
        let size = serde_json::to_vec_pretty(s)?.len();
        s.pending.get_mut("filler-0").unwrap().operations[0]
            .push_str(&"x".repeat(install::MAX_BYTES - size - 10));
        Ok(((), true))
    })
    .unwrap();
    let path = home
        .dir
        .path()
        .join("ElastOS/System/Auth/provider-install-grants.json");
    let before = std::fs::read(&path).unwrap();
    let auth_before =
        serde_json::to_value(crate::auth::load_auth_state(home.dir.path()).unwrap()).unwrap();
    let (status, body) = home
        .call(&home.token, Some(("approve", Some(&token))))
        .await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    assert_eq!(std::fs::read(&path).unwrap(), before);
    assert_eq!(
        serde_json::to_value(crate::auth::load_auth_state(home.dir.path()).unwrap()).unwrap(),
        auth_before
    );
    assert_eq!(home.audit("approved"), 0);
    install::with_store(home.dir.path(), false, |s| {
        s.pending.retain(|cid, _| cid == TEST_CIDV1);
        Ok(((), true))
    })
    .unwrap();
    assert_eq!(
        home.call(&home.token, Some(("approve", Some(&token))))
            .await
            .0,
        StatusCode::OK,
        "proof was spent by the over-limit candidate"
    );
}

#[tokio::test]
async fn provider_install_crash_before_audit_feed_keeps_grant_and_signed_approval_together() {
    let home = Home::new();
    let request = home.plant();
    let token = home.step(&request);
    super::seams::arm_grant_fault(home.dir.path(), true);
    assert_eq!(
        home.call(&home.token, Some(("approve", Some(&token))))
            .await
            .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(
        home.audit("approved"),
        0,
        "interruption must precede the feed copy"
    );
    // Reopen custody as a new process would. The authoritative signed row and
    // grant share the same rename, even when the secondary feed was never written.
    install::with_store(home.dir.path(), false, |s| {
        assert!(s.pending.is_empty());
        let grant = &s.grants[TEST_CIDV1];
        let row = grant
            .signed_approval
            .as_ref()
            .expect("durable grant lost its audit");
        assert_eq!(row.event_type, "provider.install.approved");
        assert_eq!(row.challenge_id.as_deref(), Some(TEST_CIDV1));
        assert_eq!(
            row.principal_id.as_deref(),
            Some(grant.granted_by_principal_id.as_str())
        );
        assert_eq!(
            row.proof_binding_id.as_deref(),
            Some(grant.proof_binding_id.as_str())
        );
        assert_eq!(serde_json::from_str::<Value>(&row.reason).unwrap(), request);
        assert!(row.signature.is_some() && row.signer_did.is_some());
        assert_eq!(
            serde_json::to_value(
                crate::auth::sign_audit_event(home.dir.path(), row.clone()).unwrap()
            )
            .unwrap(),
            serde_json::to_value(row).unwrap()
        );
        Ok(((), false))
    })
    .unwrap();
    assert!(home
        .registry
        .registration_for_uri("elastos://example/*")
        .await
        .is_none());
}

/// The startup journey uses the same passkey and Inbox route as an owner.
pub(crate) async fn approve_bundle_for_start_test(data: &std::path::Path, cid: &str) {
    decide_bundle_for_start_test(data, cid, true).await;
}

pub(crate) async fn decide_bundle_for_start_test(data: &std::path::Path, cid: &str, approve: bool) {
    let owner = passkey_authority(data);
    let token = app_token_for_authority(data, INBOX_CAPSULE_ID, &owner);
    let request = install::pending_step_up_request(data, cid).unwrap();
    let step =
        step_up_token_for_app_context(data, INBOX_CAPSULE_ID, &token, install::APPROVE, &request);
    let state = GatewayState {
        provider_registry: None,
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        carrier_endpoint: None,
        collaboration_discovery_service: None,
        browser_internet: Default::default(),
        walletconnect: Default::default(),
        identity_manager: Arc::new(std::sync::OnceLock::new()),
        cache_dir: data.join("cache"),
        data_dir: data.to_path_buf(),
    };
    let request = test_browser_request("localhost:61180", "null")
        .method("POST")
        .uri("/api/apps/inbox/actions")
        .header("x-elastos-home-token", token)
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({"action_id": format!("provider-install-{}:{cid}", if approve { "approve" } else { "deny" }), "step_up_token": step})
                .to_string(),
        ))
        .unwrap();
    let response = gateway_router(state).oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
}

pub(crate) async fn bundle_card_for_start_test(data: &std::path::Path) -> Value {
    let owner = passkey_authority(data);
    let token = app_token_for_authority(data, INBOX_CAPSULE_ID, &owner);
    let home = Home::new();
    let state = GatewayState {
        provider_registry: Some(home.registry.clone()),
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        carrier_endpoint: None,
        collaboration_discovery_service: None,
        browser_internet: Default::default(),
        walletconnect: Default::default(),
        identity_manager: Arc::new(std::sync::OnceLock::new()),
        cache_dir: data.join("cache"),
        data_dir: data.to_path_buf(),
    };
    let response = gateway_router(state)
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/inbox/summary")
                .header("x-elastos-home-token", token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let summary: Value = serde_json::from_slice(&bytes).unwrap();
    let cards = home_entries_of_kind(&summary["notifications"], "provider_install_request");
    assert_eq!(cards.len(), 1, "{summary}");
    cards[0].clone()
}

#[tokio::test]
async fn provider_update_unreadable_bundle_keeps_full_card_and_denial() {
    let home = Home::new();
    let request = home.plant();
    install::with_store(home.dir.path(), false, |s| {
        let mut old = s.pending[TEST_CIDV1].clone();
        old.bundle_cid = "missing-predecessor".into();
        s.grants.insert(
            old.bundle_cid.clone(),
            install::Grant {
                request: old,
                granted_by_principal_id: "owner".into(),
                proof_binding_id: "proof".into(),
                granted_at: 1,
                signed_approval: None,
            },
        );
        s.replacements
            .insert(TEST_CIDV1.into(), "missing-predecessor".into());
        Ok(((), true))
    })
    .unwrap();
    let (status, summary) = home.call(&home.token, None).await;
    assert_eq!(status, StatusCode::OK);
    let cards = home_entries_of_kind(&summary["notifications"], "provider_install_request");
    assert_eq!(cards.len(), 1, "{summary}");
    assert_eq!(cards[0]["title"], "Update example");
    assert!(cards[0]["body"]
        .as_str()
        .unwrap()
        .contains("Update details could not be read"));
    assert_eq!(cards[0]["request_binding"], request);
    let (status, body) = home.call(&home.token, Some(("deny", None))).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    install::with_store(home.dir.path(), false, |s| {
        assert!(s.pending.is_empty());
        assert!(s.replacements.is_empty());
        assert!(s.grants.contains_key("missing-predecessor"));
        Ok(((), false))
    })
    .unwrap();
}

/// Exercise removal through the same authenticated Home routes as the owner.
pub(crate) async fn provider_lifecycle_for_start_test(
    data: &std::path::Path,
    action: &str,
    body: Value,
) {
    let owner = passkey_authority(data);
    let request = test_browser_request("localhost:61180", "http://localhost:61180")
        .method("POST")
        .uri(format!("/api/home/{action}"))
        .header("x-elastos-home-token", owner.home_token)
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = gateway_router(test_state(data))
        .oneshot(request)
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(
        status,
        StatusCode::OK,
        "{}",
        String::from_utf8_lossy(&bytes)
    );
}

#[tokio::test]
async fn uninstall_requires_the_home_owner_and_is_idempotent() {
    let home = Home::new();
    home.plant();
    let request = test_browser_request("localhost:61180", "http://localhost:61180")
        .method("POST")
        .uri("/api/home/provider-bundles/uninstall")
        .header("x-elastos-home-token", &home.token)
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(json!({"cid":TEST_CIDV1}).to_string()))
        .unwrap();
    assert_eq!(
        home.app.clone().oneshot(request).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(install::pending(home.dir.path()).unwrap().len(), 1);
    for _ in 0..2 {
        provider_lifecycle_for_start_test(
            home.dir.path(),
            "provider-bundles/uninstall",
            json!({"cid":TEST_CIDV1}),
        )
        .await;
        assert!(install::pending(home.dir.path()).unwrap().is_empty());
    }
}

#[tokio::test]
async fn second_claim_approval_is_refused_preserving_holder_grant_and_pending_card() {
    const CONTENDER_CID: &str = "bafybeihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku";
    let home = Home::new();
    let req_a = home.stage();
    let contender = InstallRequest {
        bundle_cid: CONTENDER_CID.into(),
        publisher_did: "did:key:contender".into(),
        scheme: "example".into(),
        operations: vec!["get".into()],
        asks: vec![],
        rights: vec!["storage".into()],
    };
    install::plant_pending_install_for_test(home.dir.path(), contender.clone());
    let req_b = serde_json::to_value(&contender).unwrap();
    let token_a = home.step(&req_a);
    let token_b = home.step(&req_b);

    let (status, body) = home
        .call_cid(&home.token, TEST_CIDV1, Some(("approve", Some(&token_a))))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let store_path = home
        .dir
        .path()
        .join("ElastOS/System/Auth/provider-install-grants.json");
    let store_before = std::fs::read(&store_path).unwrap();
    let holder_before = install::with_store(home.dir.path(), false, |s| {
        Ok((serde_json::to_vec(&s.grants[TEST_CIDV1])?, false))
    })
    .unwrap();

    let (status, body) = home
        .call_cid(
            &home.token,
            CONTENDER_CID,
            Some(("approve", Some(&token_b))),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body.to_string().contains("provider_scheme_held"), "{body}");
    assert_eq!(home.counts(), (1, 1));
    assert_eq!(home.audit_for(CONTENDER_CID, "approved"), 0);
    assert_eq!(std::fs::read(&store_path).unwrap(), store_before);
    let holder_after = install::with_store(home.dir.path(), false, |s| {
        Ok((serde_json::to_vec(&s.grants[TEST_CIDV1])?, false))
    })
    .unwrap();
    assert_eq!(holder_after, holder_before);

    // The refused contender card stays pending in Inbox and can still be denied.
    let (status, deny_body) = home
        .call_cid(&home.token, CONTENDER_CID, Some(("deny", None)))
        .await;
    assert_eq!(status, StatusCode::OK, "{deny_body}");
    assert_eq!(home.counts(), (0, 1));
    assert_eq!(home.audit_for(CONTENDER_CID, "denied"), 1);
    let holder_final = install::with_store(home.dir.path(), false, |s| {
        Ok((serde_json::to_vec(&s.grants[TEST_CIDV1])?, false))
    })
    .unwrap();
    assert_eq!(holder_final, holder_before);
}

#[tokio::test]
async fn revoke_then_reclaim_allowed() {
    const CONTENDER_CID: &str = "bafybeihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku";
    let home = Home::new();
    let req_a = home.stage();
    let contender = InstallRequest {
        bundle_cid: CONTENDER_CID.into(),
        publisher_did: "did:key:contender".into(),
        scheme: "example".into(),
        operations: vec!["get".into()],
        asks: vec![],
        rights: vec!["storage".into()],
    };
    install::plant_pending_install_for_test(home.dir.path(), contender.clone());
    let req_b = serde_json::to_value(&contender).unwrap();
    let token_a = home.step(&req_a);
    let token_b = home.step(&req_b);

    assert_eq!(
        home.call_cid(&home.token, TEST_CIDV1, Some(("approve", Some(&token_a))))
            .await
            .0,
        StatusCode::OK
    );
    let (status, body) = home
        .call_cid(
            &home.token,
            CONTENDER_CID,
            Some(("approve", Some(&token_b))),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(body.to_string().contains("provider_scheme_held"), "{body}");
    assert_eq!(home.counts(), (1, 1));

    provider_lifecycle_for_start_test(
        home.dir.path(),
        "provider-bundles/uninstall",
        json!({"cid":TEST_CIDV1}),
    )
    .await;
    assert_eq!(home.counts(), (1, 0));

    let (status, body) = home
        .call_cid(
            &home.token,
            CONTENDER_CID,
            Some(("approve", Some(&token_b))),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(home.counts(), (0, 1));
    assert_eq!(home.audit_for(CONTENDER_CID, "approved"), 1);
    install::with_store(home.dir.path(), false, |s| {
        assert!(!s.grants.contains_key(TEST_CIDV1));
        assert_eq!(s.grants[CONTENDER_CID].request, contender);
        Ok(((), false))
    })
    .unwrap();
}
