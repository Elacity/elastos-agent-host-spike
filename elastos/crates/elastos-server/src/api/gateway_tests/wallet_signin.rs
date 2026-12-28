use super::*;
use crate::auth::wallet_signin::{self as auth, tests as wallet_fixture};
const ORIGIN: &str = "http://localhost:61180";
const BROWSER: &str = "1111111111111111111111111111111111111111111111111111111111111111";
async fn relay_state(f: &wallet_fixture::Fixture) -> GatewayState {
    grant_state(f.data.path(), &f.actor).await
}
async fn grant_state(data: &std::path::Path, actor: &AuthSessionGrantV1) -> GatewayState {
    use elastos_runtime::capability::{CapabilityManager, CapabilityStore};
    use elastos_runtime::primitives::{audit::AuditLog, metrics::MetricsManager};
    let mut state = test_state(data);
    let store = Arc::new(
        CapabilityStore::with_persistence(data.join("capability_store"))
            .await
            .unwrap(),
    );
    let manager = Arc::new(
        CapabilityManager::load_or_generate(
            data,
            store,
            Arc::new(AuditLog::new()),
            Arc::new(MetricsManager::new()),
        )
        .unwrap(),
    );
    state.browser_internet = Arc::new(BrowserInternetService::new(Some(manager)));
    allow_relay(&state, actor);
    state
}
fn allow_relay(state: &GatewayState, actor: &AuthSessionGrantV1) {
    use elastos_runtime::capability::{Action, ResourceId, TokenConstraints};
    let manager = state.browser_internet.capability_manager().unwrap();
    let capability = manager.grant(
        &actor.principal_id,
        ResourceId::new("elastos://wallet/walletconnect/internet"),
        Action::Execute,
        TokenConstraints::default(),
        None,
    );
    let data = &state.data_dir;
    let path = data.join("ElastOS/SystemServices/WalletConnect/internet.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, serde_json::to_vec(&json!({"status":"granted","id":"grant-fixture","at":now_ts(),"principal":actor.principal_id,"proof":actor.proof_binding_id,"capability":capability.to_base64().unwrap(),"cleanup_pending":false})).unwrap()).unwrap();
}

async fn call(
    app: &Router,
    path: &str,
    token: Option<&str>,
    input: Option<Value>,
) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .uri(path)
        .extension(axum::extract::ConnectInfo(
            "127.0.0.1:49152".parse::<std::net::SocketAddr>().unwrap(),
        ))
        .header(HOST, "localhost:61180")
        .header(
            "origin",
            if path.starts_with("/api/apps/inbox/")
                || path.starts_with("/api/apps/chat-room/")
                || path == "/api/apps/wallet-walletconnect/internet"
            {
                "null"
            } else {
                ORIGIN
            },
        );
    if let Some(token) = token {
        request = request.header("x-elastos-home-token", token);
    }
    let body = if let Some(input) = input {
        request = request
            .method("POST")
            .header(CONTENT_TYPE, "application/json");
        Body::from(input.to_string())
    } else {
        Body::empty()
    };
    let response = app
        .clone()
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&body)
            .unwrap_or_else(|_| json!({"text":String::from_utf8_lossy(&body)})),
    )
}
async fn begin(
    app: &Router,
    token: &str,
    f: &wallet_fixture::Fixture,
    action: &str,
    id: &str,
    connector: &str,
) -> auth::BeginResult {
    let (status,out)=call(app,"/api/auth/wallet-methods/begin",Some(token),Some(json!({"action":action,"proof_binding_id":id,"connector":connector,"address":f.address,"chain_id":20,"browser_secret":BROWSER,"allow_temporary_internet":connector=="wallet-walletconnect"}))).await;
    assert_eq!(status, StatusCode::OK, "{out}");
    serde_json::from_value(out).unwrap()
}
async fn change(
    app: &Router,
    token: &str,
    f: &wallet_fixture::Fixture,
    action: &str,
    id: &str,
    connector: &str,
) -> Value {
    let b = begin(app, token, f, action, id, connector).await;
    let intent = b.approval.as_ref().unwrap();
    let approval = issue_passkey_step_up_token_for_test(
        f.data.path(),
        token,
        HOME_CAPSULE_ID,
        auth::OPERATION,
        &intent["request"],
    )
    .unwrap();
    let c = wallet_fixture::completion(f, &b);
    let (status,result)=call(app,"/api/auth/wallet-methods/complete",Some(token),Some(json!({"ceremony_id":c.ceremony_id,"browser_secret":c.browser_secret,"signature":c.signature,"signature_type":c.signature_type,"step_up_token":approval}))).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    result
}
#[tokio::test(start_paused = true)]
async fn wallet_signin_relay_ticket_is_monotonic_and_single_use() {
    let data = tempfile::tempdir().unwrap();
    let state = test_state(data.path());
    for _ in 0..2 {
        gateway_walletconnect::install_admission_for_test(&state, "live").await;
        gateway_walletconnect::install_admission_for_test(&state, "expiring").await;
        assert!(gateway_walletconnect::take_admission(&state, "live")
            .await
            .is_ok());
        assert!(
            gateway_walletconnect::take_admission(&state, "live")
                .await
                .is_err(),
            "tickets are single use"
        );
        tokio::time::advance(Duration::from_secs(15)).await;
        assert!(gateway_walletconnect::take_admission(&state, "expiring")
            .await
            .is_err());
    }
}

#[tokio::test(start_paused = true)]
async fn wallet_signin_connector_admission_is_monotonic_and_single_use() {
    let f = wallet_fixture::fixture();
    let state = relay_state(&f).await;
    seed_walletconnect_connector_config(f.data.path());
    let connector = wallet_app_token(f.data.path(), WALLET_WALLETCONNECT_CAPSULE_ID, &f.actor);
    let mut headers = HeaderMap::new();
    headers.insert(HOST, "localhost:61180".parse().unwrap());
    headers.insert("origin", "null".parse().unwrap());
    headers.insert("x-elastos-home-token", connector.parse().unwrap());
    headers.insert("if-match", "\"0\"".parse().unwrap());
    let mut tickets = Vec::new();
    for _ in 0..2 {
        let response =
            gateway_walletconnect::admission(AxumState(state.clone()), headers.clone()).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        tickets.push(body["token"].as_str().unwrap().to_string());
    }
    tokio::time::advance(Duration::from_secs(14)).await;
    assert!(gateway_walletconnect::take_admission(&state, &tickets[0])
        .await
        .is_ok());
    assert!(gateway_walletconnect::take_admission(&state, &tickets[0])
        .await
        .is_err());
    tokio::time::advance(Duration::from_secs(1)).await;
    let error = gateway_walletconnect::take_admission(&state, &tickets[1])
        .await
        .unwrap_err();
    assert!(error.to_string().contains("expired"), "{error}");
}

#[tokio::test(start_paused = true)]
async fn wallet_signin_attempt_admission_caps_ticket_at_attempt_deadline() {
    let f = wallet_fixture::fixture();
    let state = relay_state(&f).await;
    seed_walletconnect_connector_config(f.data.path());
    let pending = auth::begin(
        f.data.path(), ORIGIN, "home-test",
        serde_json::from_value(json!({"action":"add","connector":"wallet-walletconnect","address":"","chain_id":20,"browser_secret":BROWSER})).unwrap(),
        Some(f.actor.clone()),
    ).unwrap();
    gateway_walletconnect::install_confirmation(&state, &pending, &f.actor.session_id)
        .await
        .unwrap();
    let deadline = gateway_walletconnect::attempt_deadline_for_test(&state, &pending.ceremony_id)
        .await
        .unwrap();
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-elastos-wallet-attempt",
        pending.attempt_token.as_ref().unwrap().parse().unwrap(),
    );
    headers.insert(
        "x-elastos-wallet-instance",
        pending.instance_id.parse().unwrap(),
    );
    headers.insert(
        "if-match",
        format!("\"{}\"", pending.storage_revision).parse().unwrap(),
    );
    for advance in [15, 11] {
        if advance == 11 {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            assert!(
                remaining > Duration::from_secs(10),
                "remaining={remaining:?}"
            );
            tokio::time::advance(remaining - Duration::from_secs(10)).await;
        }
        let response =
            gateway_walletconnect::admission(AxumState(state.clone()), headers.clone()).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        let ticket = body["token"].as_str().unwrap();
        // Block the expiry task: ticket expiry must come from admission's cap.
        let _issue = gateway_walletconnect::issue_lock(&state).await;
        tokio::time::advance(Duration::from_secs(advance)).await;
        let error = gateway_walletconnect::take_admission(&state, ticket)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("expired"), "{error}");
    }
    gateway_walletconnect::retire_attempt(&state, &pending.ceremony_id)
        .await
        .unwrap();
}

#[tokio::test]
async fn wallet_signin_http_clock_step_boundaries() {
    for offset in [-40, -60, -61, 40, 179, 180] {
        let f = wallet_fixture::fixture();
        let token =
            issue_home_launch_token_for_auth_grant(f.data.path(), HOME_CAPSULE_ID, &f.actor)
                .unwrap();
        let app = gateway_router(relay_state(&f).await);
        let payment_path = f
            .data
            .path()
            .join("ElastOS/SystemServices/WalletConnect/internet.json");
        let payment = std::fs::read(&payment_path).unwrap();
        let b = begin(&app, &token, &f, "add", "", "wallet-metamask").await;
        let approval = issue_passkey_step_up_token_for_test(
            f.data.path(),
            &token,
            HOME_CAPSULE_ID,
            auth::OPERATION,
            &b.approval.as_ref().unwrap()["request"],
        )
        .unwrap();
        let c = wallet_fixture::completion(&f, &b);
        auth::set_wallet_clock_for_test(
            f.data.path(),
            Some((b.expires_at - 180).saturating_add_signed(offset)),
        );
        let (status, out) = call(&app, "/api/auth/wallet-methods/complete", Some(&token), Some(json!({"ceremony_id":c.ceremony_id,"browser_secret":c.browser_secret,"signature":c.signature,"signature_type":c.signature_type,"step_up_token":approval}))).await;
        auth::set_wallet_clock_for_test(f.data.path(), None);
        let expected = if (-60..180).contains(&offset) {
            StatusCode::OK
        } else {
            StatusCode::FORBIDDEN
        };
        assert_eq!(status, expected, "add offset {offset}: {out}");
        assert_eq!(std::fs::read(&payment_path).unwrap(), payment);
        if !(-60..180).contains(&offset) {
            continue;
        }
        for offset in [-40, -60, -61, 40, 179, 180] {
            let (status, out) = call(&app, "/api/auth/wallet/signin/begin", None, Some(json!({"connector":"wallet-metamask","address":f.address,"chain_id":20,"browser_secret":BROWSER}))).await;
            assert_eq!(status, StatusCode::OK, "{out}");
            let b: auth::BeginResult = serde_json::from_value(out).unwrap();
            let c = wallet_fixture::completion(&f, &b);
            auth::set_wallet_clock_for_test(
                f.data.path(),
                Some((b.expires_at - 180).saturating_add_signed(offset)),
            );
            let (status, out) = call(&app, "/api/auth/wallet/signin/complete", None, Some(json!({"ceremony_id":c.ceremony_id,"browser_secret":c.browser_secret,"signature":c.signature,"signature_type":c.signature_type}))).await;
            auth::set_wallet_clock_for_test(f.data.path(), None);
            let expected = if (-60..180).contains(&offset) {
                StatusCode::OK
            } else {
                StatusCode::FORBIDDEN
            };
            assert_eq!(status, expected, "signin offset {offset}: {out}");
            assert_eq!(std::fs::read(&payment_path).unwrap(), payment);
        }
    }
}

#[tokio::test]
async fn round7_ten_cancelled_wallet_signins_keep_real_passkey_begin_available() {
    for connector in ["wallet-metamask", "wallet-walletconnect"] {
        for source in ["127.0.0.1:49152", "203.0.113.7:49152"] {
            let f = wallet_fixture::fixture();
            install_real_approver(f.data.path(), &f.actor.principal_id, b"round7-passkey");
            let state = relay_state(&f).await;
            let token =
                issue_home_launch_token_for_auth_grant(f.data.path(), HOME_CAPSULE_ID, &f.actor)
                    .unwrap();
            let app = gateway_router(state);
            change(&app, &token, &f, "add", "", connector).await;
            for cycle in 0..10 {
                let input = json!({"connector":connector,"address":if connector=="wallet-walletconnect" {""} else {&f.address},"chain_id":20,"browser_secret":BROWSER,"allow_temporary_internet":true});
                let request = Request::builder()
                    .uri("/api/auth/wallet/signin/begin")
                    .method("POST")
                    .header(HOST, "localhost:61180")
                    .header("origin", ORIGIN)
                    .header(CONTENT_TYPE, "application/json")
                    .extension(axum::extract::ConnectInfo(
                        source.parse::<std::net::SocketAddr>().unwrap(),
                    ))
                    .body(Body::from(input.to_string()))
                    .unwrap();
                let response = app.clone().oneshot(request).await.unwrap();
                let status = response.status();
                let bytes = axum::body::to_bytes(response.into_body(), 8192)
                    .await
                    .unwrap();
                assert_eq!(
                    status,
                    StatusCode::OK,
                    "{connector} {source} retry {cycle}: {}",
                    String::from_utf8_lossy(&bytes)
                );
                let begin: Value = serde_json::from_slice(&bytes).unwrap();
                let (status, result) = call(
                    &app,
                    "/api/auth/wallet/cancel",
                    None,
                    Some(json!({"ceremony_id":begin["ceremony_id"],"browser_secret":BROWSER})),
                )
                .await;
                assert_eq!(status, StatusCode::OK, "{result}");
            }
            let request = Request::builder()
                .uri("/api/auth/passkey/authenticate/begin")
                .method("POST")
                .header(HOST, "localhost:61180")
                .header("origin", ORIGIN)
                .extension(axum::extract::ConnectInfo(
                    source.parse::<std::net::SocketAddr>().unwrap(),
                ))
                .body(Body::empty())
                .unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            let status = response.status();
            let bytes = axum::body::to_bytes(response.into_body(), 8192)
                .await
                .unwrap();
            assert_eq!(
                status,
                StatusCode::OK,
                "passkey after {connector} retries: {}",
                String::from_utf8_lossy(&bytes)
            );
            let begin: Value = serde_json::from_slice(&bytes).unwrap();
            assert!(begin["options"]["publicKey"]["challenge"].is_string());
        }
    }
}

#[tokio::test]
async fn wallet_signin_http_add_signin_remove_journey() {
    let f = wallet_fixture::fixture();
    let state = test_state(f.data.path());
    let token =
        issue_home_launch_token_for_auth_grant(f.data.path(), HOME_CAPSULE_ID, &f.actor).unwrap();
    let app = gateway_router(state);
    let method = change(&app, &token, &f, "add", "", "wallet-metamask").await;
    assert_eq!(method["sign_in_enabled"], true);
    let id = method["proof_binding_id"].as_str().unwrap();
    let (status,b)=call(&app,"/api/auth/wallet/signin/begin",None,Some(json!({"connector":"wallet-metamask","address":f.address,"chain_id":20,"browser_secret":BROWSER}))).await;
    assert_eq!(status, StatusCode::OK, "{b}");
    let b: auth::BeginResult = serde_json::from_value(b).unwrap();
    let c = wallet_fixture::completion(&f, &b);
    let request = json!({"ceremony_id":c.ceremony_id,"browser_secret":c.browser_secret,"signature":c.signature,"signature_type":c.signature_type});
    let (status, session) = call(
        &app,
        "/api/auth/wallet/signin/complete",
        None,
        Some(request.clone()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{session}");
    assert_eq!(session["principal_id"], f.actor.principal_id);
    let wallet_token = session["home_token"].as_str().unwrap();
    let (status, list) = call(&app, "/api/auth/wallet-methods", Some(wallet_token), None).await;
    assert_eq!(status, StatusCode::OK, "{list}");
    assert_eq!(list["methods"][0]["sign_in_enabled"], true);
    let b = begin(&app, wallet_token, &f, "remove", id, "wallet-metamask").await;
    let c = wallet_fixture::completion(&f, &b);
    let (status, _) = call(
        &app,
        "/api/auth/wallet-methods/complete",
        Some(wallet_token),
        Some(json!({"ceremony_id":c.ceremony_id,"browser_secret":c.browser_secret})),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "wallet session alone cannot remove a method"
    );
    // Same wallet session can obtain a token issued only after its account's
    // passkey ceremony. The test issuer models that completed WebAuthn proof.
    change(&app, wallet_token, &f, "remove", id, "wallet-metamask").await;
    assert_eq!(
        call(&app, "/api/auth/wallet-methods", Some(wallet_token), None)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        call(
            &app,
            "/api/auth/wallet/signin/complete",
            None,
            Some(request)
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
}
#[tokio::test]
async fn wallet_signin_returns_v1_body_and_legacy_session_cookie() {
    let f = wallet_fixture::fixture();
    let token =
        issue_home_launch_token_for_auth_grant(f.data.path(), HOME_CAPSULE_ID, &f.actor).unwrap();
    let app = gateway_router(test_state(f.data.path()));
    change(&app, &token, &f, "add", "", "wallet-metamask").await;
    let (status, begin) = call(
        &app,
        "/api/auth/wallet/signin/begin",
        None,
        Some(json!({"connector":"wallet-metamask","address":f.address,"chain_id":20,"browser_secret":BROWSER})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{begin}");
    let begin: auth::BeginResult = serde_json::from_value(begin).unwrap();
    let completion = wallet_fixture::completion(&f, &begin);
    let response = app
        .oneshot(
            Request::builder()
                .uri("/api/auth/wallet/signin/complete")
                .method("POST")
                .header(HOST, "localhost:61180")
                .header("origin", ORIGIN)
                .header(CONTENT_TYPE, "application/json")
                .extension(axum::extract::ConnectInfo(
                    "127.0.0.1:49152".parse::<std::net::SocketAddr>().unwrap(),
                ))
                .body(Body::from(serde_json::to_vec(&json!({"ceremony_id":completion.ceremony_id,"browser_secret":completion.browser_secret,"signature":completion.signature,"signature_type":completion.signature_type})).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let cookie = response.headers()[SET_COOKIE].to_str().unwrap().to_string();
    let cookie_pair = cookie.split(';').next().unwrap();
    let cookie_token = cookie_pair.split_once('=').unwrap().1;
    let codec = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let legacy: Value = serde_json::from_slice(&codec.decode(cookie_token).unwrap()).unwrap();
    let fields = legacy.as_object().unwrap();
    assert_eq!(fields.len(), 3);
    for field in ["payload", "signature", "signer_did"] {
        assert!(fields.contains_key(field), "missing {field}");
    }
    assert!(legacy["payload"].get("renewal_nonce").is_none());
    let did = legacy["signer_did"].as_str().unwrap().to_string();
    crate::crypto::verify_signed_json_envelope_against_dids(
        &codec.decode(cookie_token).unwrap(),
        HOME_LAUNCH_TOKEN_DOMAIN,
        &[did],
    )
    .unwrap();
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let session: Value = serde_json::from_slice(&bytes).unwrap();
    let body_token = session["home_token"].as_str().unwrap();
    let envelope: crate::signature_envelope::EnvelopeV1 =
        serde_json::from_slice(&codec.decode(body_token).unwrap()).unwrap();
    assert_eq!(envelope.v, 1);
    let mut headers = HeaderMap::new();
    headers.insert(HOST, "localhost:61180".parse().unwrap());
    headers.insert("origin", ORIGIN.parse().unwrap());
    headers.insert(COOKIE, cookie_pair.parse().unwrap());
    let context = require_home_token_context(f.data.path(), &headers).unwrap();
    let from_body =
        require_carried_home_launch_token(f.data.path(), body_token, &[HOME_CAPSULE_ID]).unwrap();
    assert_eq!(context, from_body.context);
    assert_eq!(context.principal_id(), f.actor.principal_id);
}
#[tokio::test]
async fn wallet_one_state_http_refuses_retired_actions() {
    let f = wallet_fixture::fixture();
    let token =
        issue_home_launch_token_for_auth_grant(f.data.path(), HOME_CAPSULE_ID, &f.actor).unwrap();
    let app = gateway_router(test_state(f.data.path()));
    for action in ["add_signin", "enable", "disable"] {
        let (status, out) = call(&app, "/api/auth/wallet-methods/begin", Some(&token), Some(json!({
            "action":action, "connector":"wallet-metamask", "address":f.address, "chain_id":20, "browser_secret":BROWSER
        }))).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{out}");
        assert_eq!(out["error"], "wallet_signin_refused");
    }
}

#[tokio::test]
async fn wallet_one_state_http_remove_ends_pairing_and_preserves_payment_permission() {
    let f = wallet_fixture::fixture();
    let token =
        issue_home_launch_token_for_auth_grant(f.data.path(), HOME_CAPSULE_ID, &f.actor).unwrap();
    let state = relay_state(&f).await;
    let app = gateway_router(state.clone());
    let payment_path = f
        .data
        .path()
        .join("ElastOS/SystemServices/WalletConnect/internet.json");
    assert!(payment_path.exists());
    let added = change(&app, &token, &f, "add", "", "wallet-walletconnect").await;
    assert_eq!(added["sign_in_enabled"], true);
    assert!(
        payment_path.exists(),
        "enrollment uses the existing Inbox grant"
    );
    let id = added["proof_binding_id"].as_str().unwrap();
    // Existing payment permissions remain byte-identical across sign-in method removal.
    let mut payment: Value =
        serde_json::from_slice(&std::fs::read(&payment_path).unwrap()).unwrap();
    payment["id"] = json!("payment-fixture");
    std::fs::create_dir_all(payment_path.parent().unwrap()).unwrap();
    std::fs::write(&payment_path, serde_json::to_vec(&payment).unwrap()).unwrap();
    let granted_bytes = std::fs::read(&payment_path).unwrap();
    change(&app, &token, &f, "remove", id, "wallet-walletconnect").await;
    assert_eq!(
        std::fs::read(&payment_path).unwrap(),
        granted_bytes,
        "method removal preserves a granted payment permission"
    );
    let replacement = change(&app, &token, &f, "add", "", "wallet-walletconnect").await;
    let id = replacement["proof_binding_id"].as_str().unwrap();
    let inbox = wallet_app_token(f.data.path(), INBOX_CAPSULE_ID, &f.actor);
    let mut headers = HeaderMap::new();
    headers.insert(HOST, "localhost:61180".parse().unwrap());
    headers.insert("origin", "null".parse().unwrap());
    headers.insert("x-elastos-home-token", inbox.parse().unwrap());
    let launch =
        require_home_launch_token_binding(f.data.path(), &headers, &[INBOX_CAPSULE_ID]).unwrap();
    let request =
        gateway_walletconnect::step_up_request(&state, &launch, gateway_walletconnect::REVOKE)
            .await
            .unwrap();
    let approval = issue_passkey_step_up_token_for_test(
        f.data.path(),
        &inbox,
        INBOX_CAPSULE_ID,
        gateway_walletconnect::REVOKE,
        &request,
    )
    .unwrap();
    let (status, out) = call(
        &app,
        "/api/apps/inbox/actions",
        Some(&inbox),
        Some(json!({
            "action_id":"walletconnect-internet-turn-off:payment-fixture", "step_up_token":approval
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(
        auth::list(f.data.path(), &f.actor).unwrap()["methods"][0]["proof_binding_id"],
        id,
        "ending payment permission preserves sign-in authority"
    );
    let revoked_bytes = std::fs::read(&payment_path).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&revoked_bytes).unwrap()["status"],
        "revoked"
    );
    // Re-enable the one grant before testing method-removal cleanup.
    allow_relay(&state, &f.actor);
    let payment_bytes = std::fs::read(&payment_path).unwrap();
    let pair = auth::begin(
        f.data.path(),
        ORIGIN,
        "home-test",
        serde_json::from_value(json!({
            "connector":"wallet-walletconnect", "address":"", "chain_id":0,
            "browser_secret":BROWSER, "allow_temporary_internet":true
        }))
        .unwrap(),
        None,
    )
    .unwrap();
    gateway_walletconnect::install_attempt(&state, &pair, true, None)
        .await
        .unwrap();
    let cancel =
        gateway_walletconnect::watch_attempt_socket_for_test(&state, &pair.ceremony_id).await;
    assert!(!*cancel.borrow());
    change(&app, &token, &f, "remove", id, "wallet-walletconnect").await;
    assert!(
        *cancel.borrow(),
        "the removal response follows anonymous relay retirement"
    );
    let (status, _) = call(&app, "/api/auth/wallet/signin/select", None, Some(json!({
        "ceremony_id":pair.ceremony_id, "browser_secret":BROWSER, "address":f.address, "chain_id":20
    }))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(std::fs::read(payment_path).unwrap(), payment_bytes);
}

#[tokio::test]
async fn wallet_creation_recovery_approval_have_no_routes() {
    let f = wallet_fixture::fixture();
    let app = gateway_router(test_state(f.data.path()));
    for operation in ["register", "recover", "approve"] {
        for phase in ["begin", "complete"] {
            let (status, _) = call(
                &app,
                &format!("/api/auth/wallet/{operation}/{phase}"),
                None,
                Some(json!({})),
            )
            .await;
            assert_eq!(status, StatusCode::FORBIDDEN);
        }
    }
}
#[tokio::test]
async fn wallet_session_role_change_requires_exact_fresh_passkey_approval() {
    let f = wallet_fixture::fixture();
    wallet_fixture::enabled(&f);
    let wallet = wallet_fixture::signin(&f);
    let guest = passkey_authority_with_name_role_credential(
        f.data.path(),
        Some("Guest"),
        crate::auth::RuntimePrincipalRole::Guest,
        "guest-wallet-role",
    );
    let state = test_state(f.data.path());
    let token =
        issue_home_launch_token_for_auth_grant(f.data.path(), SYSTEM_CAPSULE_ID, &wallet).unwrap();
    let path = format!(
        "/api/auth/passkeys/{}/promote-admin",
        guest.proof_binding_id
    );
    let before =
        crate::auth::load_principal_for_proof_binding(f.data.path(), &guest.proof_binding_id)
            .unwrap();
    let app = gateway_router(state);
    assert_eq!(
        call(&app, &path, Some(&token), Some(json!({}))).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        crate::auth::load_principal_for_proof_binding(f.data.path(), &guest.proof_binding_id)
            .unwrap()
            .role,
        before.role
    );
}

pub(super) fn install_real_approver(
    data: &std::path::Path,
    account: &str,
    name: &[u8],
) -> (String, String) {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use elastos_identity::{IdentityStore, StoredCredential};
    let credential_id = URL_SAFE_NO_PAD.encode(name);
    let public_key = URL_SAFE_NO_PAD.encode(
        hex::decode(concat!(
            "a5010203262001215820",
            "6b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296",
            "225820",
            "4fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5"
        ))
        .unwrap(),
    );
    let mut store = IdentityStore::new(data).unwrap();
    store.load().unwrap();
    store.add_credential(StoredCredential {
        credential_id: credential_id.clone(),
        public_key: public_key.clone(),
        sign_count: 0,
        rp_id: "localhost".into(),
    });
    store.save().unwrap();
    let p = crate::auth::upsert_principal_for_binding_as_role(
        data,
        ProofBinding::passkey_webauthn(PasskeyWebAuthnBinding {
            credential_id: credential_id.clone(),
            public_key,
            sign_count: 0,
            user_verified: true,
            origin: ORIGIN.into(),
            rp_id: "localhost".into(),
            created_at: now_ts(),
            last_used_at: now_ts(),
            revoked_at: None,
        }),
        account.into(),
        crate::auth::RuntimePrincipalRole::Admin,
        now_ts(),
    )
    .unwrap();
    (p.proof_binding_id, credential_id)
}
async fn real_step_up(
    app: &Router,
    token: &str,
    operation: &str,
    request: &Value,
    approver: &str,
    credential: &str,
    count: u32,
) -> String {
    let key = PasskeyApproval {
        approver,
        credential,
        count,
    };
    real_step_up_for_launch(app, token, token, operation, request, key).await
}
/// The approving passkey for one step-up: its proof binding, its credential
/// id, and the signature counter the assertion carries.
pub(super) struct PasskeyApproval<'a> {
    pub(super) approver: &'a str,
    pub(super) credential: &'a str,
    pub(super) count: u32,
}
pub(super) async fn real_step_up_for_launch(
    app: &Router,
    token: &str,
    app_token: &str,
    operation: &str,
    request: &Value,
    key: PasskeyApproval<'_>,
) -> String {
    let PasskeyApproval {
        approver,
        credential,
        count,
    } = key;
    let (status,begin)=call(app,"/api/auth/passkey-step-up/begin",Some(token),Some(json!({"schema":"elastos.auth.passkey-step-up.begin.request/v1","app_token":app_token,"operation":operation,"request":request,"approving_passkey_id":approver}))).await;
    assert_eq!(status, StatusCode::OK, "{begin}");
    assert_eq!(
        begin["options"]["publicKey"]["allowCredentials"][0]["id"],
        credential
    );
    let response = signed_assertion(
        &begin["options"]["publicKey"]["challenge"],
        credential,
        count,
    );
    let (status,done)=call(app,"/api/auth/passkey-step-up/complete",Some(token),Some(json!({"schema":"elastos.auth.passkey-step-up.complete.request/v1","ceremony_id":begin["ceremony_id"],"response":response}))).await;
    assert_eq!(status, StatusCode::OK, "{done}");
    done["step_up_token"].as_str().unwrap().into()
}
/// What the browser sends when the passkey of `install_real_approver` answers.
pub(super) fn signed_assertion(challenge: &Value, credential: &str, count: u32) -> Value {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use p256::ecdsa::{signature::Signer, Signature, SigningKey};
    let client =
        json!({"type":"webauthn.get","challenge":challenge,"origin":ORIGIN,"crossOrigin":false})
            .to_string();
    let mut auth = Sha256::digest(b"localhost").to_vec();
    auth.push(0x05);
    auth.extend_from_slice(&count.to_be_bytes());
    let mut signed = auth.clone();
    signed.extend_from_slice(&Sha256::digest(client.as_bytes()));
    let mut key = [0u8; 32];
    key[31] = 1;
    let key = SigningKey::from_bytes((&key).into()).unwrap();
    let signature: Signature = key.sign(&signed);
    json!({"id":credential,"rawId":credential,"type":"public-key","response":{"clientDataJson":URL_SAFE_NO_PAD.encode(client),"authenticatorData":URL_SAFE_NO_PAD.encode(auth),"signature":URL_SAFE_NO_PAD.encode(signature.to_der().as_bytes())}})
}
#[tokio::test]
async fn wallet_step_up_defaults_to_the_accounts_matching_relying_party() {
    let f = wallet_fixture::fixture();
    let id = wallet_fixture::enabled(&f);
    let session = wallet_fixture::signin(&f);
    // The first active passkey belongs to the account but to another RP.
    crate::auth::mutate_auth_state_for_test(f.data.path(), |state| {
        let first = state
            .principals
            .iter_mut()
            .find(|p| p.proof_binding_id == f.actor.proof_binding_id)
            .unwrap();
        first.proof_binding.passkey.as_mut().unwrap().rp_id = "other.example".into();
    });
    let (_, credential) =
        install_real_approver(f.data.path(), &f.actor.principal_id, b"matching-rp");
    let token =
        issue_home_launch_token_for_auth_grant(f.data.path(), HOME_CAPSULE_ID, &session).unwrap();
    let app = gateway_router(test_state(f.data.path()));
    let b = begin(&app, &token, &f, "remove", &id, "wallet-metamask").await;
    let request = &b.approval.as_ref().unwrap()["request"];
    let (status, result) = call(
        &app,
        "/api/auth/passkey-step-up/begin",
        Some(&token),
        Some(json!({
            "schema":"elastos.auth.passkey-step-up.begin.request/v1", "app_token":token,
            "operation":auth::OPERATION, "request":request
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["options"]["publicKey"]["rpId"], "localhost");
    assert_eq!(
        result["options"]["publicKey"]["allowCredentials"][0]["id"],
        credential
    );
    let (status, _) = call(&app, "/api/auth/passkey-step-up/begin", Some(&token), Some(json!({
        "schema":"elastos.auth.passkey-step-up.begin.request/v1", "app_token":token,
        "operation":auth::OPERATION, "request":request, "approving_passkey_id":f.actor.proof_binding_id
    }))).await;
    assert_ne!(
        status,
        StatusCode::OK,
        "an explicit key still requires the request RP"
    );
}

#[tokio::test]
async fn wallet_session_real_webauthn_approves_only_same_account_and_exact_method_action() {
    let f = wallet_fixture::fixture();
    let id = wallet_fixture::enabled(&f);
    let (approver, credential) = install_real_approver(
        f.data.path(),
        &f.actor.principal_id,
        b"wallet-real-approver",
    );
    let (other, _) =
        install_real_approver(f.data.path(), "person:local:other", b"other-real-approver");
    let session = wallet_fixture::signin(&f);
    let token =
        issue_home_launch_token_for_auth_grant(f.data.path(), HOME_CAPSULE_ID, &session).unwrap();
    let app = gateway_router(test_state(f.data.path()));
    let b = begin(&app, &token, &f, "remove", &id, "wallet-metamask").await;
    let request = &b.approval.as_ref().unwrap()["request"];
    let (status,_)=call(&app,"/api/auth/passkey-step-up/begin",Some(&token),Some(json!({"schema":"elastos.auth.passkey-step-up.begin.request/v1","app_token":token,"operation":auth::OPERATION,"request":request,"approving_passkey_id":other}))).await;
    assert!(matches!(
        status,
        StatusCode::FORBIDDEN | StatusCode::CONFLICT
    ));
    let approval = real_step_up(
        &app,
        &token,
        auth::OPERATION,
        request,
        &approver,
        &credential,
        1,
    )
    .await;
    let (status, out) = call(
        &app,
        "/api/auth/wallet-methods/complete",
        Some(&token),
        Some(
            json!({"ceremony_id":b.ceremony_id,"browser_secret":BROWSER,"step_up_token":approval}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out["sign_in_enabled"], false);
    assert!(
        crate::auth::load_active_session_grant(f.data.path(), &session.session_id, now_ts())
            .is_err()
    );
}
#[tokio::test]
async fn wallet_session_guest_switch_requires_passkey_and_host_terminal_stays_with_passkey() {
    let f = wallet_fixture::fixture();
    wallet_fixture::enabled(&f);
    let session = wallet_fixture::signin(&f);
    let (approver, credential) = install_real_approver(
        f.data.path(),
        &f.actor.principal_id,
        b"guest-switch-approver",
    );
    let token =
        issue_home_launch_token_for_auth_grant(f.data.path(), HOME_CAPSULE_ID, &session).unwrap();
    let system = issue_home_projection_launch_token_with_context(
        f.data.path(),
        SYSTEM_CAPSULE_ID,
        SYSTEM_CAPSULE_ID,
        &wallet_session_context(f.data.path(), &session),
    )
    .unwrap();
    assert!(!acts_for_host(
        f.data.path(),
        Some(&session.proof_binding_id)
    ));
    let app = gateway_router(test_state(f.data.path()));
    let path = "/api/apps/system/access/guest-registration";
    assert_eq!(
        call(&app, path, Some(&system), Some(json!({"enabled":true})))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert!(!crate::auth::guest_registration_enabled(f.data.path()).unwrap());
    // Use the Home-hosted System launch as the carried token, while Home owns
    // the WebAuthn request. This mirrors the host bridge's approval flow.
    let request = json!({"enabled":true});
    let (status,begin)=call(&app,"/api/auth/passkey-step-up/begin",Some(&token),Some(json!({"schema":"elastos.auth.passkey-step-up.begin.request/v1","app_token":system,"operation":"auth.account.guest-registration","request":request,"approving_passkey_id":approver}))).await;
    assert_eq!(status, StatusCode::OK, "{begin}");
    // The full signed assertion path is exercised above; cancellation keeps this
    // test focused on the host/System authority boundary and the safe refusal.
    assert_eq!(call(&app,"/api/auth/passkey-step-up/cancel",Some(&token),Some(json!({"schema":"elastos.auth.passkey-step-up.cancel.request/v1","ceremony_id":begin["ceremony_id"]}))).await.0,StatusCode::OK);
    assert!(!credential.is_empty());
}

pub(super) fn new_passkey_response(challenge: &str, id: &[u8]) -> Value {
    let r = crate::auth::passkey_attestation_with_id_for_test(challenge, "localhost", ORIGIN, id);
    json!({"id":r._id,"rawId":r._raw_id,"type":r._type,"response":{"clientDataJson":r.response.client_data_json,"attestationObject":r.response.attestation_object}})
}
#[tokio::test]
async fn wallet_session_add_passkey_retains_the_exact_approving_key_until_completion() {
    let f = wallet_fixture::fixture();
    wallet_fixture::enabled(&f);
    let (approver, credential) = install_real_approver(
        f.data.path(),
        &f.actor.principal_id,
        b"add-passkey-approver",
    );
    let session = wallet_fixture::signin(&f);
    let home =
        issue_home_launch_token_for_auth_grant(f.data.path(), HOME_CAPSULE_ID, &session).unwrap();
    let system = issue_home_projection_launch_token_with_context(
        f.data.path(),
        SYSTEM_CAPSULE_ID,
        SYSTEM_CAPSULE_ID,
        &wallet_session_context(f.data.path(), &session),
    )
    .unwrap();
    let app = gateway_router(test_state(f.data.path()));
    for counter in 1..=2 {
        let approval = real_step_up_for_launch(
            &app,
            &home,
            &system,
            "auth.passkey.add",
            &json!({"schema":"elastos.auth.passkey.add.intent/v1"}),
            PasskeyApproval {
                approver: &approver,
                credential: &credential,
                count: counter,
            },
        )
        .await;
        let (status,begin)=call(&app,"/api/auth/passkey/add/begin",Some(&home),Some(json!({"schema":"elastos.auth.passkey.add.begin.request/v1","app_token":system,"step_up_token":approval}))).await;
        assert_eq!(status, StatusCode::OK, "{begin}");
        if counter == 2 {
            crate::auth::revoke_passkey_binding(f.data.path(), &approver, now_ts()).unwrap();
        }
        let id = if counter == 1 {
            b"wallet-added-passkey".as_slice()
        } else {
            b"revoked-approver-passkey".as_slice()
        };
        let (status,result)=call(&app,"/api/auth/passkey/add/complete",Some(&home),Some(json!({"schema":"elastos.auth.passkey.add.complete.request/v1","app_token":system,"ceremony_id":begin["ceremony_id"],"response":new_passkey_response(begin["options"]["publicKey"]["challenge"].as_str().unwrap(),id)}))).await;
        if counter == 1 {
            assert_eq!(status, StatusCode::OK, "{result}");
            let p = crate::auth::load_principal_for_proof_binding(
                f.data.path(),
                result["proof_binding_id"].as_str().unwrap(),
            )
            .unwrap();
            assert_eq!(p.principal_id, f.actor.principal_id);
            assert_eq!(
                p.localhost_root,
                crate::auth::principal_localhost_root(&f.actor.principal_id)
            );
        } else {
            assert!(
                !status.is_success(),
                "revoked approving key granted authority: {result}"
            );
        }
    }
}

#[tokio::test]
async fn wallet_signin_public_options_come_from_runtime_without_account_details() {
    let f = wallet_fixture::fixture();
    let app = gateway_router(relay_state(&f).await);
    assert_eq!(
        call(&app, "/api/auth/passkey/status", None, None).await.1["wallet_signin_available"],
        false
    );
    wallet_fixture::enabled_relay(&f);
    let (status, state) = call(&app, "/api/auth/passkey/status", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(state["wallet_signin_available"], true);
    assert_eq!(state["walletconnect_signin_available"], true);
    assert_eq!(
        state["wallet_signin_connectors"],
        json!(["wallet-metamask", "wallet-walletconnect"])
    );
    assert_eq!(
        state["wallet_signin_relay_notice"],
        crate::auth::wallet_signin::RELAY_NOTICE
    );
    assert!(state.get("methods").is_none());
    assert!(state.get("principal_id").is_none());
    assert!(state.get("address").is_none());
}
#[tokio::test]
async fn wallet_method_management_accepts_trusted_opaque_system_origin() {
    let f = wallet_fixture::fixture();
    let token =
        issue_home_launch_token_for_auth_grant(f.data.path(), SYSTEM_CAPSULE_ID, &f.actor).unwrap();
    let app = gateway_router(test_state(f.data.path()));
    let response=app.oneshot(Request::builder().uri("/api/auth/wallet-methods/begin").method("POST").header(HOST,"localhost:61180").header("origin","null").header("x-elastos-home-token",token).header(CONTENT_TYPE,"application/json").body(Body::from(json!({"action":"add","connector":"wallet-metamask","address":f.address,"chain_id":20,"browser_secret":BROWSER}).to_string())).unwrap()).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

#[test]
fn wallet_account_role_is_rechecked_inside_approved_mutation_after_demotion() {
    let f = wallet_fixture::fixture();
    wallet_fixture::enabled(&f);
    let session = wallet_fixture::signin(&f);
    let _other_admin = passkey_authority_with_name_role_credential(
        f.data.path(),
        Some("Other admin"),
        crate::auth::RuntimePrincipalRole::Admin,
        "role-race-admin",
    );
    let target = passkey_authority_with_name_role_credential(
        f.data.path(),
        Some("Guest"),
        crate::auth::RuntimePrincipalRole::Guest,
        "role-race-guest",
    );
    let token =
        issue_home_launch_token_for_auth_grant(f.data.path(), SYSTEM_CAPSULE_ID, &session).unwrap();
    let request = json!({"proof_binding_id":target.proof_binding_id});
    let approval = issue_passkey_step_up_token_for_test(
        f.data.path(),
        &token,
        SYSTEM_CAPSULE_ID,
        "auth.account.promote",
        &request,
    )
    .unwrap();
    let state = test_state(f.data.path());
    let mut headers = HeaderMap::new();
    headers.insert("x-elastos-home-token", token.parse().unwrap());
    headers.insert("x-elastos-step-up-token", approval.parse().unwrap());
    let context = runtime_wallet_authority_for_app_token(f.data.path(), SYSTEM_CAPSULE_ID, &token)
        .home_launch_context();
    // The initial HTTP Admin check won before this demotion. The callback must
    // verify current role again while the auth mutation lock is held.
    crate::agents::demote_passkey_and_stop_owner(
        f.data.path(),
        &f.actor.proof_binding_id,
        now_ts(),
    )
    .unwrap();
    let result = crate::auth::promote_passkey_to_admin_approved(
        f.data.path(),
        &target.proof_binding_id,
        now_ts(),
        || {
            crate::api::auth_gateway::wallet_session_approval(
                &state,
                &headers,
                &context,
                "auth.account.promote",
                &request,
            )
        },
    );
    assert!(
        result.is_err(),
        "stale Admin approval changed an account role"
    );
    assert_eq!(
        crate::auth::load_principal_for_proof_binding(f.data.path(), &target.proof_binding_id)
            .unwrap()
            .role,
        crate::auth::RuntimePrincipalRole::Guest
    );
}

/// The launch context a wallet sign-in session carries: the root its stored
/// record names, never one derived from the principal id.
fn wallet_session_context(
    data: &std::path::Path,
    session: &AuthSessionGrantV1,
) -> HomeLaunchTokenContext {
    let root = crate::auth::ResolvedPrincipalRoot::resolve(
        data,
        &crate::api::gateway::home_launch_auth_data_dir(data),
        &session.principal_id,
    )
    .expect("the signed-in person has a stored root");
    HomeLaunchTokenContext::resolved(
        root,
        session.session_id.clone(),
        Some(session.proof_binding_id.clone()),
        session.grant_id.clone(),
    )
}
pub(super) fn wallet_app_token(
    data: &std::path::Path,
    app: &str,
    session: &AuthSessionGrantV1,
) -> String {
    issue_home_projection_launch_token_with_context(
        data,
        app,
        app,
        &wallet_session_context(data, session),
    )
    .unwrap()
}

async fn call_approved(
    app: &Router,
    path: &str,
    token: &str,
    approval: &str,
    input: Value,
) -> (StatusCode, Value) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri(path)
                .header(HOST, "localhost:61180")
                .header(
                    "origin",
                    if path.starts_with("/api/apps/chat-room/") {
                        "null"
                    } else {
                        ORIGIN
                    },
                )
                .header("x-elastos-home-token", token)
                .header("x-elastos-step-up-token", approval)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(input.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| json!({"text":String::from_utf8_lossy(&bytes)})),
    )
}

#[tokio::test]
async fn wallet_inbox_positive_permissions_require_exact_fresh_passkey() {
    let f = wallet_fixture::fixture();
    wallet_fixture::enabled(&f);
    let session = wallet_fixture::signin(&f);
    let (approver, credential) =
        install_real_approver(f.data.path(), "person:local:alice", b"inbox-approver");
    let app = gateway_router(test_state(f.data.path()));
    let home =
        issue_home_launch_token_for_auth_grant(f.data.path(), HOME_CAPSULE_ID, &session).unwrap();
    let inbox = wallet_app_token(f.data.path(), INBOX_CAPSULE_ID, &session);
    let (status, summary) = call(&app, "/api/apps/inbox/summary", Some(&inbox), None).await;
    assert_eq!(status, StatusCode::OK, "{summary}");
    assert_eq!(summary["wallet_session"], true);
    let passkey_inbox = wallet_app_token(f.data.path(), INBOX_CAPSULE_ID, &f.actor);
    let (status, summary) = call(&app, "/api/apps/inbox/summary", Some(&passkey_inbox), None).await;
    assert_eq!(status, StatusCode::OK, "{summary}");
    assert_eq!(summary["wallet_session"], false);
    for action_id in [
        "community-presence-always:test",
        "community-presence-open:test",
        "contact-accept-request:test",
        "room-approve-request:test",
        "capability-approve-request:test",
        "service-approve-request:test",
        "model-egress-approve:test",
        "hosted-http-approve:test",
        WALLET_PRICE_HTTP_APPROVE_ACTION_ID,
        CREATOR_CHANNELS_HTTP_APPROVE_ACTION_ID,
        MARKETPLACE_DIRECTORY_HTTP_APPROVE_ACTION_ID,
    ] {
        let (status, result) = call(
            &app,
            "/api/apps/inbox/actions",
            Some(&inbox),
            Some(json!({"action_id":action_id})),
        )
        .await;
        assert!(
            !status.is_success(),
            "wallet alone approved {action_id}: {result}"
        );
        assert!(
            result.to_string().contains("passkey") || result.to_string().contains("step-up"),
            "{action_id}: {result}"
        );
    }
    let request = json!({"action_id":WALLET_PRICE_HTTP_APPROVE_ACTION_ID});
    let approval = real_step_up_for_launch(
        &app,
        &home,
        &inbox,
        "inbox.approve",
        &request,
        PasskeyApproval {
            approver: &approver,
            credential: &credential,
            count: 1,
        },
    )
    .await;
    let (status, result) = call(
        &app,
        "/api/apps/inbox/actions",
        Some(&inbox),
        Some(json!({"action_id":WALLET_PRICE_HTTP_APPROVE_ACTION_ID,"step_up_token":approval})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    let (status, _) = call(
        &app,
        "/api/apps/inbox/actions",
        Some(&inbox),
        Some(json!({"action_id":WALLET_PRICE_HTTP_APPROVE_ACTION_ID,"step_up_token":approval})),
    )
    .await;
    assert!(!status.is_success(), "consumed approval was reused");
    assert_eq!(
        call(
            &app,
            "/api/apps/inbox/actions",
            Some(&inbox),
            Some(json!({"action_id":"notification-read:missing"}))
        )
        .await
        .0,
        StatusCode::OK
    );
}

/// A wallet-signed-in admin approves a provider install with a passkey. The
/// durable grant and its signed receipt name that passkey, not the wallet
/// sign-in proof the session carries.
#[cfg(unix)]
#[tokio::test]
async fn wallet_session_provider_install_grant_names_the_approving_passkey() {
    use crate::provider_install::{self as install, InstallRequest};
    let f = wallet_fixture::fixture();
    wallet_fixture::enabled(&f);
    let session = wallet_fixture::signin(&f);
    let (approver, credential) =
        install_real_approver(f.data.path(), "person:local:alice", b"install-approver");
    assert_ne!(approver, session.proof_binding_id);
    let app = gateway_router(test_state(f.data.path()));
    let home =
        issue_home_launch_token_for_auth_grant(f.data.path(), HOME_CAPSULE_ID, &session).unwrap();
    let inbox = wallet_app_token(f.data.path(), INBOX_CAPSULE_ID, &session);
    let request = InstallRequest {
        bundle_cid: TEST_CIDV1.into(),
        publisher_did: "did:key:publisher".into(),
        scheme: "example".into(),
        operations: vec!["get".into()],
        asks: vec![],
        rights: vec![],
    };
    install::plant_pending_install_for_test(f.data.path(), request.clone());
    let request = serde_json::to_value(request).unwrap();
    let approval = real_step_up_for_launch(
        &app,
        &home,
        &inbox,
        install::APPROVE,
        &request,
        PasskeyApproval {
            approver: &approver,
            credential: &credential,
            count: 1,
        },
    )
    .await;
    let action = format!("provider-install-approve:{TEST_CIDV1}");
    let (status, result) = call(
        &app,
        "/api/apps/inbox/actions",
        Some(&inbox),
        Some(json!({"action_id":action,"step_up_token":approval})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    install::with_store(f.data.path(), false, |s| {
        let grant = &s.grants[TEST_CIDV1];
        assert_eq!(grant.proof_binding_id, approver);
        assert_eq!(grant.granted_by_principal_id, session.principal_id);
        let receipt = grant.signed_approval.as_ref().unwrap();
        assert_eq!(receipt.proof_binding_id.as_deref(), Some(approver.as_str()));
        assert!(receipt.signature.is_some());
        Ok(((), false))
    })
    .unwrap();
}

#[tokio::test]
async fn wallet_session_can_sign_out_but_other_session_revocation_needs_passkey() {
    let f = wallet_fixture::fixture();
    wallet_fixture::enabled_relay(&f);
    let session = wallet_fixture::signin(&f);
    let (approver, credential) =
        install_real_approver(f.data.path(), "person:local:alice", b"session-approver");
    let state = relay_state(&f).await;
    let pending = auth::begin(
        f.data.path(), ORIGIN, "home-test",
        serde_json::from_value(json!({"action":"add","connector":"wallet-walletconnect","address":"","chain_id":0,"browser_secret":BROWSER,"allow_temporary_internet":true})).unwrap(),
        Some(f.actor.clone()),
    ).unwrap();
    gateway_walletconnect::install_confirmation(&state, &pending, &f.actor.session_id)
        .await
        .unwrap();
    let relay_cancel =
        gateway_walletconnect::watch_attempt_socket_for_test(&state, &pending.ceremony_id).await;
    let app = gateway_router(state);

    let home =
        issue_home_launch_token_for_auth_grant(f.data.path(), HOME_CAPSULE_ID, &session).unwrap();
    let path = format!("/api/auth/sessions/{}/revoke", f.actor.session_id);
    assert!(!call(&app, &path, Some(&home), Some(json!({})))
        .await
        .0
        .is_success());
    assert!(
        crate::auth::load_active_session_grant(f.data.path(), &f.actor.session_id, now_ts())
            .is_ok()
    );
    let approval = real_step_up(
        &app,
        &home,
        "auth.session.revoke",
        &json!({"session_id":f.actor.session_id}),
        &approver,
        &credential,
        1,
    )
    .await;
    let (status, result) = call_approved(&app, &path, &home, &approval, json!({})).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert!(
        *relay_cancel.borrow(),
        "revoking the approving passkey session must retire its relay"
    );

    assert!(
        crate::auth::load_active_session_grant(f.data.path(), &f.actor.session_id, now_ts())
            .is_err()
    );
    let path = format!("/api/auth/sessions/{}/revoke", session.session_id);
    assert_eq!(
        call(&app, &path, Some(&home), Some(json!({}))).await.0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn wallet_explicit_account_removal_requires_exact_passkey_intent() {
    let f = wallet_fixture::fixture();
    wallet_fixture::enabled_relay(&f);
    let session = wallet_fixture::signin(&f);
    install_real_approver(f.data.path(), "person:local:bob", b"other-admin");
    let (approver, credential) =
        install_real_approver(f.data.path(), "person:local:alice", b"removal-approver");
    let state = relay_state(&f).await;
    let attempt = auth::begin(
        f.data.path(),
        ORIGIN,
        "home-test",
        serde_json::from_value(
            json!({"connector":"wallet-walletconnect","address":"","chain_id":0,
            "browser_secret":BROWSER,"allow_temporary_internet":true}),
        )
        .unwrap(),
        None,
    )
    .unwrap();
    gateway_walletconnect::install_attempt(&state, &attempt, true, None)
        .await
        .unwrap();
    let relay_cancel =
        gateway_walletconnect::watch_attempt_socket_for_test(&state, &attempt.ceremony_id).await;
    let app = gateway_router(state);

    let home =
        issue_home_launch_token_for_auth_grant(f.data.path(), HOME_CAPSULE_ID, &session).unwrap();
    let path = format!("/api/auth/passkeys/{}/revoke", f.actor.proof_binding_id);
    let (malformed, _) = call(
        &app,
        &path,
        Some(&home),
        Some(json!({"remove_acount":true})),
    )
    .await;
    assert_eq!(malformed, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(
        crate::auth::load_active_session_grant(f.data.path(), &session.session_id, now_ts())
            .is_ok()
    );
    let body = json!({"remove_account":true,"account_id":session.principal_id});
    assert!(!call(&app, &path, Some(&home), Some(body.clone()))
        .await
        .0
        .is_success());
    let request = json!({"proof_binding_id":f.actor.proof_binding_id,"account_id":session.principal_id,"remove_account":true});
    let approval = real_step_up(
        &app,
        &home,
        "auth.account.remove",
        &request,
        &approver,
        &credential,
        1,
    )
    .await;
    let (status, result) = call_approved(&app, &path, &home, &approval, body).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert!(auth::inactive_attempts(f.data.path())
        .unwrap()
        .contains(&attempt.ceremony_id));
    assert!(
        *relay_cancel.borrow(),
        "committed account removal must close the open relay"
    );

    assert!(
        crate::auth::load_active_session_grant(f.data.path(), &session.session_id, now_ts())
            .is_err()
    );
    assert!(crate::auth::active_passkey_principals(f.data.path())
        .unwrap()
        .iter()
        .all(|p| p.principal_id != session.principal_id));
    assert_eq!(
        call(&app, "/api/auth/wallet-methods", Some(&home), None)
            .await
            .0,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn wallet_guest_room_approval_stays_refused_with_a_valid_passkey() {
    let f = wallet_fixture::fixture();
    wallet_fixture::enabled(&f);
    let session = wallet_fixture::signin(&f);
    install_real_approver(f.data.path(), "person:local:bob", b"room-admin");
    let (approver, credential) =
        install_real_approver(f.data.path(), "person:local:alice", b"room-guest");
    crate::agents::demote_passkey_and_stop_owner(f.data.path(), &approver, now_ts()).unwrap();
    let app = gateway_router(test_state(f.data.path()));
    let home =
        issue_home_launch_token_for_auth_grant(f.data.path(), HOME_CAPSULE_ID, &session).unwrap();
    let chat = wallet_app_token(f.data.path(), CHAT_ROOM_CAPSULE_ID, &session);
    let request = json!({"action_id":"room-approve-request:missing"});
    let approval = real_step_up_for_launch(
        &app,
        &home,
        &chat,
        "inbox.approve",
        &request,
        PasskeyApproval {
            approver: &approver,
            credential: &credential,
            count: 1,
        },
    )
    .await;
    let (status, result) = call_approved(
        &app,
        "/api/apps/chat-room/requests/missing/approve",
        &chat,
        &approval,
        json!({}),
    )
    .await;
    assert!(!status.is_success());
    assert!(result.to_string().contains("admin"), "{result}");
}

#[cfg(unix)]
#[tokio::test]
async fn wallet_hosted_permission_can_be_approved_then_ended_or_denied() {
    use crate::api::model_provider_egress_decision as egress;
    let f = wallet_fixture::fixture();
    wallet_fixture::enabled(&f);
    let session = wallet_fixture::signin(&f);
    let (approver, credential) =
        install_real_approver(f.data.path(), "person:local:alice", b"egress-approver");
    crate::api::seed_model_provider_operator_offers_for_test(f.data.path(), vec![]).unwrap();
    let app = gateway_router(test_state(f.data.path()));
    let home =
        issue_home_launch_token_for_auth_grant(f.data.path(), HOME_CAPSULE_ID, &session).unwrap();
    let inbox = wallet_app_token(f.data.path(), INBOX_CAPSULE_ID, &session);
    let scope = egress::EgressScope {
        offer_id: "local:hosted:test".into(),
        effect: "model.http.request".into(),
        method: "POST".into(),
        url: "https://example.com/v1/chat".into(),
        origin: "https://example.com".into(),
        recipient: "example.com".into(),
        payer: "this Home".into(),
        provider: "test".into(),
        purpose: "test request".into(),
        configuration_id: "a".repeat(64),
    };
    let id = egress::request(f.data.path(), &scope, Some(&session.proof_binding_id)).unwrap();
    let action = format!("model-egress-approve:{id}");
    let approval = real_step_up_for_launch(
        &app,
        &home,
        &inbox,
        "inbox.approve",
        &json!({"action_id":action}),
        PasskeyApproval {
            approver: &approver,
            credential: &credential,
            count: 1,
        },
    )
    .await;
    let (status, result) = call(
        &app,
        "/api/apps/inbox/actions",
        Some(&inbox),
        Some(json!({"action_id":action,"step_up_token":approval})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert!(egress::active(f.data.path(), &scope, Some(&session.proof_binding_id)).is_ok());
    let (status, result) = call(
        &app,
        "/api/apps/inbox/actions",
        Some(&inbox),
        Some(json!({"action_id":format!("model-egress-end:{id}")})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert!(egress::active(f.data.path(), &scope, Some(&session.proof_binding_id)).is_err());
    let mut next = scope.clone();
    next.url.push_str("/next");
    let id = egress::request(f.data.path(), &next, Some(&session.proof_binding_id)).unwrap();
    let (status, result) = call(
        &app,
        "/api/apps/inbox/actions",
        Some(&inbox),
        Some(json!({"action_id":format!("model-egress-deny:{id}")})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert!(egress::active(f.data.path(), &next, Some(&session.proof_binding_id)).is_err());
    let (other, _) = install_real_approver(f.data.path(), "person:local:bob", b"egress-other");
    let mut third = scope;
    third.url.push_str("/other");
    let id = egress::request(f.data.path(), &third, Some(&session.proof_binding_id)).unwrap();
    assert!(
        egress::approve(f.data.path(), &id, &other).is_err(),
        "other account approved wallet-bound request"
    );
}

#[tokio::test]
async fn walletconnect_review_note_storage_post_advances_etag_and_fences_stale_writes() {
    let f = wallet_fixture::fixture();
    wallet_fixture::enabled_relay(&f);
    let state = relay_state(&f).await;
    let attempt = auth::begin(
        f.data.path(),
        ORIGIN,
        "home-test",
        serde_json::from_value(
            json!({"connector":"wallet-walletconnect","address":"","chain_id":0,
            "browser_secret":BROWSER,"allow_temporary_internet":true}),
        )
        .unwrap(),
        None,
    )
    .unwrap();
    gateway_walletconnect::install_attempt(&state, &attempt, true, None)
        .await
        .unwrap();
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-elastos-wallet-attempt",
        attempt.attempt_token.as_ref().unwrap().parse().unwrap(),
    );
    headers.insert(
        "x-elastos-wallet-instance",
        attempt.instance_id.parse().unwrap(),
    );
    headers.insert(
        "if-match",
        format!("\"{}\"", attempt.storage_revision).parse().unwrap(),
    );
    let write = || {
        Ok(AxumJson(
            serde_json::from_value(json!({"key":"pairing","value":"first"})).unwrap(),
        ))
    };
    let response = gateway_walletconnect::storage(
        AxumState(state.clone()),
        axum::http::Method::POST,
        headers.clone(),
        write(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let next = format!("\"{}\"", attempt.storage_revision + 1);
    assert_eq!(response.headers()["etag"], next);
    let response = gateway_walletconnect::storage(
        AxumState(state.clone()),
        axum::http::Method::POST,
        headers.clone(),
        write(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    headers.insert("if-match", next.parse().unwrap());
    let remove = Ok(AxumJson(
        serde_json::from_value(json!({"key":"pairing","value":null})).unwrap(),
    ));
    let response = gateway_walletconnect::storage(
        AxumState(state.clone()),
        axum::http::Method::POST,
        headers,
        remove,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers()["etag"],
        format!("\"{}\"", attempt.storage_revision + 2)
    );
    let body = axum::body::to_bytes(response.into_body(), 1024)
        .await
        .unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), json!({}));
    gateway_walletconnect::retire_attempt(&state, &attempt.ceremony_id)
        .await
        .unwrap();
}

#[tokio::test]
async fn walletconnect_live_relay_survives_its_own_storage_writes_but_retires_with_attempt() {
    let f = wallet_fixture::fixture();
    let state = relay_state(&f).await;
    let pending = auth::begin(
        f.data.path(), ORIGIN, "home-test",
        serde_json::from_value(json!({"action":"add","connector":"wallet-walletconnect","address":"","chain_id":20,"browser_secret":BROWSER,"allow_temporary_internet":true})).unwrap(),
        Some(f.actor.clone()),
    ).unwrap();
    gateway_walletconnect::install_confirmation(&state, &pending, &f.actor.session_id)
        .await
        .unwrap();
    let mut headers = HeaderMap::new();
    headers.insert(
        "x-elastos-wallet-attempt",
        pending.attempt_token.as_ref().unwrap().parse().unwrap(),
    );
    headers.insert(
        "x-elastos-wallet-instance",
        pending.instance_id.parse().unwrap(),
    );
    headers.insert(
        "if-match",
        format!("\"{}\"", pending.storage_revision).parse().unwrap(),
    );
    assert!(gateway_walletconnect::relay_owner_live_for_test(&state, &headers).await);
    let write = Ok(AxumJson(
        serde_json::from_value(json!({"key":"sdk-state","value":1})).unwrap(),
    ));
    let response = gateway_walletconnect::storage(
        AxumState(state.clone()),
        axum::http::Method::POST,
        headers.clone(),
        write,
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        gateway_walletconnect::relay_owner_live_for_test(&state, &headers).await,
        "an admitted relay retains authority after its SDK writes storage"
    );
    let stale_admission =
        gateway_walletconnect::admission(AxumState(state.clone()), headers.clone()).await;
    assert_eq!(
        stale_admission.status(),
        StatusCode::CONFLICT,
        "new admission requests still need the current revision"
    );
    let mut other_instance = headers.clone();
    other_instance.insert(
        "x-elastos-wallet-instance",
        "different-instance".parse().unwrap(),
    );
    assert!(!gateway_walletconnect::relay_owner_live_for_test(&state, &other_instance).await);
    gateway_walletconnect::retire_attempt(&state, &pending.ceremony_id)
        .await
        .unwrap();
    assert!(
        !gateway_walletconnect::relay_owner_live_for_test(&state, &headers).await,
        "retirement still ends relay authority"
    );
}

#[tokio::test]
async fn walletconnect_passkey_session_end_retires_confirmation_relay() {
    for sign_out in [false, true] {
        let f = wallet_fixture::fixture();
        let state = relay_state(&f).await;
        let pending = auth::begin(
            f.data.path(), ORIGIN, "home-test",
            serde_json::from_value(json!({"action":"add","connector":"wallet-walletconnect","address":"","chain_id":0,"browser_secret":BROWSER,"allow_temporary_internet":true})).unwrap(),
            Some(f.actor.clone()),
        ).unwrap();
        gateway_walletconnect::install_confirmation(&state, &pending, &f.actor.session_id)
            .await
            .unwrap();
        let relay_cancel =
            gateway_walletconnect::watch_attempt_socket_for_test(&state, &pending.ceremony_id)
                .await;
        let home = issue_home_launch_token_for_auth_grant(f.data.path(), HOME_CAPSULE_ID, &f.actor)
            .unwrap();
        let path = if sign_out {
            "/api/auth/sessions/sign-out".into()
        } else {
            format!("/api/auth/sessions/{}/revoke", f.actor.session_id)
        };
        let (status, out) = call(&gateway_router(state), &path, Some(&home), Some(json!({}))).await;
        assert_eq!(status, StatusCode::OK, "{out}");
        assert!(
            *relay_cancel.borrow(),
            "session end must retire its confirmation relay: {path}"
        );
    }
}

async fn open_passkey_confirmation_relay(
    state: &GatewayState,
    authority: &TestPasskeyAuthority,
) -> (String, tokio::sync::watch::Receiver<bool>) {
    let actor =
        crate::auth::load_active_session_grant(&state.data_dir, &authority.session_id, now_ts())
            .unwrap();
    let pending = auth::begin(
        &state.data_dir,
        ORIGIN,
        "home-test",
        serde_json::from_value(json!({
            "action":"add", "connector":"wallet-walletconnect", "address":"", "chain_id":0,
            "browser_secret":BROWSER, "allow_temporary_internet":true
        }))
        .unwrap(),
        Some(actor),
    )
    .unwrap();
    gateway_walletconnect::install_confirmation(state, &pending, &authority.session_id)
        .await
        .unwrap();
    let cancel =
        gateway_walletconnect::watch_attempt_socket_for_test(state, &pending.ceremony_id).await;
    assert!(!*cancel.borrow());
    assert!(!auth::inactive_attempts(&state.data_dir)
        .unwrap()
        .contains(&pending.ceremony_id));
    (pending.ceremony_id, cancel)
}

fn recovery_bundle_for_authority(
    data: &std::path::Path,
    authority: &TestPasskeyAuthority,
) -> Value {
    let protection =
        crate::auth::store_test_principal_root_protection(data, &authority.principal_id);
    let kit = crate::auth::recovery_kit_from_archive(
        data,
        protection.protectors[0].archive.as_ref().unwrap(),
    )
    .unwrap();
    json!({
        "schema":"elastos.full-recovery-bundle/v1", "bundle_id":"bundle:relay-retirement",
        "principal_id":kit.principal_id.clone(), "localhost_root":kit.localhost_root.clone(),
        "data_kit":kit, "wallet_recovery_keys":[]
    })
}

#[tokio::test]
async fn walletconnect_owner_recovery_retires_confirmation_relay() {
    let data = tempfile::tempdir().unwrap();
    let owner = passkey_authority_with_name(data.path(), Some("Owner"));
    // Recovery appends to the owner's existing encrypted credential history.
    install_real_approver(data.path(), &owner.principal_id, b"owner-before-recovery");
    let bundle = recovery_bundle_for_authority(data.path(), &owner);
    let state = grant_state(
        data.path(),
        &crate::auth::load_active_session_grant(data.path(), &owner.session_id, now_ts()).unwrap(),
    )
    .await;
    let (id, cancel) = open_passkey_confirmation_relay(&state, &owner).await;
    let code = crate::auth::arm_owner_recovery(data.path(), ORIGIN, "localhost", 300).unwrap();
    let app = gateway_router(state);
    let mut input = json!({});
    for phase in ["begin", "complete"] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/auth/owner-recovery/{phase}"))
                    .header(HOST, "localhost:61180")
                    .header("origin", ORIGIN)
                    .header("x-elastos-owner-recovery", code.as_str())
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(input.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        let out: Value = serde_json::from_slice(&body).unwrap();
        if phase == "begin" {
            assert!(
                !*cancel.borrow(),
                "starting recovery keeps the relay active"
            );
            input = json!({
                "ceremony_id":out["ceremony_id"], "bundle":bundle,
                "response":crate::auth::passkey_attestation_with_id_for_test(
                    out["options"]["publicKey"]["challenge"].as_str().unwrap(),
                    "localhost", ORIGIN, b"recovered-relay-owner"
                )
            });
        } else {
            assert_eq!(out["principal_id"], owner.principal_id);
            assert_ne!(out["proof_binding_id"], owner.proof_binding_id);
        }
    }
    assert!(auth::inactive_attempts(data.path()).unwrap().contains(&id));
    assert!(
        *cancel.borrow(),
        "owner recovery must cancel the open relay"
    );
}

#[tokio::test]
async fn walletconnect_recovery_kit_import_retires_confirmation_relay() {
    let data = tempfile::tempdir().unwrap();
    let owner = passkey_authority_with_name(data.path(), Some("Owner"));
    let bundle = recovery_bundle_for_authority(data.path(), &owner);
    let state = grant_state(
        data.path(),
        &crate::auth::load_active_session_grant(data.path(), &owner.session_id, now_ts()).unwrap(),
    )
    .await;
    let (id, cancel) = open_passkey_confirmation_relay(&state, &owner).await;
    let body_bytes = json!({
        "schema":"elastos.full-recovery-bundle.import.request/v1",
        "principal_id":owner.principal_id, "localhost_root":bundle["localhost_root"],
        "bundle":bundle, "reassign_to_current_principal":false
    })
    .to_string();
    let intent =
        crate::api::auth_gateway::full_recovery_bundle_import_intent(body_bytes.as_bytes());
    let approval = issue_passkey_step_up_token_for_test(
        data.path(),
        &owner.home_token,
        HOME_CAPSULE_ID,
        "auth.full-recovery-bundle.import",
        &intent,
    )
    .unwrap();
    let response = gateway_router(state)
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/auth/recovery/full-import")
                .extension(axum::extract::ConnectInfo(
                    "127.0.0.1:49152".parse::<std::net::SocketAddr>().unwrap(),
                ))
                .header(HOST, "localhost:61180")
                .header("origin", ORIGIN)
                .header("x-elastos-home-token", owner.home_token.as_str())
                .header("x-elastos-step-up-token", approval)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(body_bytes))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let raw = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    let out: Value = serde_json::from_slice(&raw)
        .unwrap_or_else(|_| json!({"text":String::from_utf8_lossy(&raw)}));
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out["status"], "imported");
    assert!(auth::inactive_attempts(data.path()).unwrap().contains(&id));
    assert!(
        *cancel.borrow(),
        "Recovery Kit import must cancel the open relay"
    );
}

#[tokio::test]
async fn walletconnect_passkey_demotion_retires_confirmation_relay() {
    let data = tempfile::tempdir().unwrap();
    let owner = passkey_authority_with_name(data.path(), Some("Owner"));
    let other = passkey_authority_with_name_role_credential(
        data.path(),
        Some("Other admin"),
        crate::auth::RuntimePrincipalRole::Admin,
        "demotion-admin",
    );
    let state = grant_state(
        data.path(),
        &crate::auth::load_active_session_grant(data.path(), &owner.session_id, now_ts()).unwrap(),
    )
    .await;
    let (id, cancel) = open_passkey_confirmation_relay(&state, &owner).await;
    let (status, out) = call(
        &gateway_router(state),
        &format!("/api/auth/passkeys/{}/demote-guest", owner.proof_binding_id),
        Some(&other.home_token),
        Some(json!({})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{out}");
    assert_eq!(out["role"], "guest");
    assert!(auth::inactive_attempts(data.path()).unwrap().contains(&id));
    assert!(
        *cancel.borrow(),
        "passkey demotion must cancel the open relay"
    );
}

#[tokio::test]
async fn wallet_guest_lists_its_own_passkeys_without_exposing_other_accounts() {
    let f = wallet_fixture::fixture();
    wallet_fixture::enabled(&f);
    let (first, _) =
        install_real_approver(f.data.path(), &f.actor.principal_id, b"guest-list-first");
    let (second, _) =
        install_real_approver(f.data.path(), &f.actor.principal_id, b"guest-list-second");
    install_real_approver(
        f.data.path(),
        "person:local:other",
        b"guest-list-other-admin",
    );
    crate::agents::demote_passkey_and_stop_owner(f.data.path(), &first, now_ts()).unwrap();
    let wallet = wallet_fixture::signin(&f);
    let app = gateway_router(test_state(f.data.path()));
    for capsule in [HOME_CAPSULE_ID, SYSTEM_CAPSULE_ID] {
        let (token, origin) = if capsule == HOME_CAPSULE_ID {
            (
                issue_home_launch_token_for_auth_grant(f.data.path(), capsule, &wallet).unwrap(),
                ORIGIN,
            )
        } else {
            (wallet_app_token(f.data.path(), capsule, &wallet), "null")
        };
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/auth/passkeys")
                    .header(HOST, "localhost:61180")
                    .header("origin", origin)
                    .header("x-elastos-home-token", token)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let list: Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), 1024 * 1024)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(status, StatusCode::OK, "{capsule}: {list}");
        let passkeys = list["passkeys"].as_array().unwrap();
        assert_eq!(
            passkeys.len(),
            2,
            "a Guest wallet session lists the account's own passkeys"
        );
        for passkey in passkeys {
            assert_eq!(passkey["principal_id"], f.actor.principal_id);
            assert_eq!(passkey["role"], "guest");
            assert_eq!(passkey["current"], false, "the current proof is the wallet");
            let proof = passkey["proof_binding_id"].as_str().unwrap();
            assert!(proof == first || proof == second);
        }
    }
}

// Behind the proxy that the operator named, each visitor has their own limit.
async fn one_visitor_leaves_the_others_theirs(path: &str, limit: usize, admitted: StatusCode) {
    let f = wallet_fixture::fixture();
    install_real_approver(f.data.path(), &f.actor.principal_id, b"proxy-passkey");
    wallet_fixture::enabled(&f);
    std::fs::write(
        f.data.path().join("config.toml"),
        "gateway_trusted_proxy = \"127.0.0.1\"\n",
    )
    .unwrap();
    let app = gateway_router(test_state(f.data.path()));
    let input = if path.contains("wallet") {
        json!({"connector":"wallet-metamask","address":&f.address,"chain_id":20,"browser_secret":BROWSER})
    } else {
        json!({})
    };
    let start = |visitor: Option<&str>| {
        let mut request = Request::builder()
            .uri(path)
            .method("POST")
            .header(HOST, "localhost:61180")
            .header("origin", ORIGIN)
            .header(CONTENT_TYPE, "application/json")
            .extension(axum::extract::ConnectInfo(
                "127.0.0.1:1234".parse::<std::net::SocketAddr>().unwrap(),
            ));
        if let Some(visitor) = visitor {
            request = request.header("x-forwarded-for", visitor);
        }
        let request = request.body(Body::from(input.to_string())).unwrap();
        let app = app.clone();
        async move { app.oneshot(request).await.unwrap().status() }
    };
    let visitor = Some("203.0.113.8");
    for index in 0..limit {
        assert_eq!(start(visitor).await, admitted, "start {index}");
    }
    let over = start(visitor).await;
    assert_eq!(over, StatusCode::TOO_MANY_REQUESTS, "one visitor's limit");
    for other in [Some("203.0.113.8, 198.51.100.7"), None] {
        assert_eq!(start(other).await, admitted, "start of {other:?}");
    }
}

#[tokio::test]
async fn each_visitor_behind_the_named_proxy_has_a_passkey_limit() {
    let path = "/api/auth/passkey/authenticate/begin";
    one_visitor_leaves_the_others_theirs(path, 8, StatusCode::OK).await;
}

#[tokio::test]
async fn each_visitor_behind_the_named_proxy_has_a_wallet_limit() {
    let path = "/api/auth/wallet/signin/begin";
    one_visitor_leaves_the_others_theirs(path, 8, StatusCode::OK).await;
}

// No code is armed, so an admitted start is refused. The limit answers before.
#[tokio::test]
async fn each_visitor_behind_the_named_proxy_has_a_recovery_limit() {
    let path = "/api/auth/owner-recovery/begin";
    one_visitor_leaves_the_others_theirs(path, 4, StatusCode::FORBIDDEN).await;
}

// Exercise the real signed-out routes, stores and front-door peer identity.
#[tokio::test]
async fn round9_pending_caps_and_owned_cancel_keep_other_peers_available() {
    let f = wallet_fixture::fixture();
    let (_, credential) =
        install_real_approver(f.data.path(), &f.actor.principal_id, b"round9-passkey");
    wallet_fixture::enabled(&f);
    let app = gateway_router(test_state(f.data.path()));
    for path in [
        "/api/auth/passkey/authenticate/begin",
        "/api/auth/wallet/signin/begin",
    ] {
        let mut first = Value::Null;
        for index in 0..9 {
            let input = if path.contains("wallet") {
                json!({"connector":"wallet-metamask","address":&f.address,"chain_id":20,"browser_secret":BROWSER})
            } else {
                json!({})
            };
            let request = Request::builder()
                .uri(path)
                .method("POST")
                .header(HOST, "localhost:61180")
                .header("origin", ORIGIN)
                .header(CONTENT_TYPE, "application/json")
                .header("x-elastos-passkey-secret", BROWSER)
                .extension(axum::extract::ConnectInfo(
                    format!("[2001:db8:1::{}]:1234", index + 1)
                        .parse::<std::net::SocketAddr>()
                        .unwrap(),
                ))
                .body(Body::from(input.to_string()))
                .unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            let status = response.status();
            let bytes = axum::body::to_bytes(response.into_body(), 8192)
                .await
                .unwrap();
            assert_eq!(
                status,
                if index < 8 {
                    StatusCode::OK
                } else {
                    StatusCode::TOO_MANY_REQUESTS
                },
                "{path} start {index}: {}",
                String::from_utf8_lossy(&bytes)
            );
            if index == 0 {
                first = serde_json::from_slice(&bytes).unwrap();
            }
        }
        // Other peers remain admitted while the first peer still holds all eight items.
        for (index, peer) in ["203.0.113.45:1234", "127.0.0.1:1234"]
            .into_iter()
            .enumerate()
        {
            let input = if path.contains("wallet") {
                json!({"connector":"wallet-metamask","address":&f.address,"chain_id":20,"browser_secret":BROWSER})
            } else {
                json!({})
            };
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(path)
                        .method("POST")
                        .header(HOST, "localhost:61180")
                        .header("origin", ORIGIN)
                        .header(CONTENT_TYPE, "application/json")
                        .extension(axum::extract::ConnectInfo(
                            peer.parse::<std::net::SocketAddr>().unwrap(),
                        ))
                        .body(Body::from(input.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                response.status(),
                StatusCode::OK,
                "{path} peer {peer} while attacker is capped"
            );
            let bytes = axum::body::to_bytes(response.into_body(), 8192)
                .await
                .unwrap();
            let begin: Value = serde_json::from_slice(&bytes).unwrap();
            let complete = if path.contains("wallet") {
                let complete =
                    wallet_fixture::completion(&f, &serde_json::from_value(begin).unwrap());
                json!({"ceremony_id":complete.ceremony_id,"browser_secret":complete.browser_secret,"signature":complete.signature,"signature_type":complete.signature_type,"public_key":complete.public_key})
            } else {
                use base64::engine::general_purpose::URL_SAFE_NO_PAD;
                use p256::ecdsa::{signature::Signer, Signature, SigningKey};
                let client=json!({"type":"webauthn.get","challenge":begin["options"]["publicKey"]["challenge"],"origin":ORIGIN,"crossOrigin":false}).to_string();
                let mut auth = Sha256::digest(b"localhost").to_vec();
                auth.push(0x05);
                auth.extend_from_slice(&(index as u32 + 1).to_be_bytes());
                let mut signed = auth.clone();
                signed.extend_from_slice(&Sha256::digest(client.as_bytes()));
                let mut key = [0u8; 32];
                key[31] = 1;
                let signature: Signature =
                    SigningKey::from_bytes((&key).into()).unwrap().sign(&signed);
                json!({"ceremony_id":begin["ceremony_id"],"response":{"id":credential,"rawId":credential,"type":"public-key","response":{"clientDataJson":URL_SAFE_NO_PAD.encode(client),"authenticatorData":URL_SAFE_NO_PAD.encode(auth),"signature":URL_SAFE_NO_PAD.encode(signature.to_der().as_bytes())}}})
            };
            let complete_path = path.replace("/begin", "/complete");
            let (status, granted) = call(&app, &complete_path, None, Some(complete)).await;
            assert_eq!(status, StatusCode::OK, "{complete_path} {peer}: {granted}");
            assert_eq!(granted["principal_id"], f.actor.principal_id);
            assert!(crate::auth::load_active_session_grant(
                f.data.path(),
                granted["session_id"].as_str().unwrap(),
                now_ts()
            )
            .is_ok());
        }
        let cancel = if path.contains("wallet") {
            "/api/auth/wallet/cancel"
        } else {
            "/api/auth/passkey/authenticate/cancel"
        };
        let (wrong, _) = call(
            &app,
            cancel,
            None,
            Some(json!({"ceremony_id":first["ceremony_id"],"browser_secret":"22".repeat(32)})),
        )
        .await;
        assert_eq!(wrong, StatusCode::FORBIDDEN);
        let (status, result) = call(
            &app,
            cancel,
            None,
            Some(json!({"ceremony_id":first["ceremony_id"],"browser_secret":BROWSER})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "cancel {path}: {result}");
        for peer in [
            "[2001:db8:1::99]:1234",
            "[2001:db8:2::1]:1234",
            "127.0.0.1:1234",
        ] {
            let input = if path.contains("wallet") {
                json!({"connector":"wallet-metamask","address":&f.address,"chain_id":20,"browser_secret":BROWSER})
            } else {
                json!({})
            };
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(path)
                        .method("POST")
                        .header(HOST, "localhost:61180")
                        .header("origin", ORIGIN)
                        .header(CONTENT_TYPE, "application/json")
                        .header("x-elastos-passkey-secret", BROWSER)
                        .extension(axum::extract::ConnectInfo(
                            peer.parse::<std::net::SocketAddr>().unwrap(),
                        ))
                        .body(Body::from(input.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                response.status(),
                StatusCode::OK,
                "{path} peer {peer} after cancel"
            );
        }
    }
}

#[tokio::test]
async fn round9_ten_cancelled_passkeys_release_pending_capacity() {
    let f = wallet_fixture::fixture();
    install_real_approver(f.data.path(), &f.actor.principal_id, b"round9-passkey");
    let app = gateway_router(test_state(f.data.path()));
    for _ in 0..10 {
        let request = Request::builder()
            .uri("/api/auth/passkey/authenticate/begin")
            .method("POST")
            .header(HOST, "localhost:61180")
            .header("origin", ORIGIN)
            .header("x-elastos-passkey-secret", BROWSER)
            .extension(axum::extract::ConnectInfo(
                "203.0.113.44:1234".parse::<std::net::SocketAddr>().unwrap(),
            ))
            .body(Body::empty())
            .unwrap();
        let response = app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), 8192)
            .await
            .unwrap();
        let begin: Value = serde_json::from_slice(&bytes).unwrap();
        let (status, result) = call(
            &app,
            "/api/auth/passkey/authenticate/cancel",
            None,
            Some(json!({"ceremony_id":begin["ceremony_id"],"browser_secret":BROWSER})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{result}");
    }
}

#[tokio::test]
async fn wallet_inventory_http_rejects_inbox_and_browser_and_survives_provider_down() {
    let f = wallet_fixture::fixture();
    wallet_fixture::enabled(&f);
    let app = gateway_router(test_state(f.data.path()));
    for capsule in [
        INBOX_CAPSULE_ID,
        BROWSER_CAPSULE_ID,
        HOME_CAPSULE_ID,
        SYSTEM_CAPSULE_ID,
        WALLET_CAPSULE_ID,
    ] {
        let (token, origin) = if capsule == HOME_CAPSULE_ID {
            (
                issue_home_launch_token_for_auth_grant(f.data.path(), capsule, &f.actor).unwrap(),
                ORIGIN,
            )
        } else {
            (wallet_app_token(f.data.path(), capsule, &f.actor), "null")
        };
        let response = app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", origin)
                    .uri("/api/apps/wallet/wallet/inventory")
                    .header("x-elastos-home-token", token)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        if [INBOX_CAPSULE_ID, BROWSER_CAPSULE_ID].contains(&capsule) {
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{capsule}");
            continue;
        }
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let out: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(status, StatusCode::OK, "{capsule}: {out}");
        assert_eq!(
            out["entries"][0]["sign_in"]["proof_binding_id"],
            auth::list(f.data.path(), &f.actor).unwrap()["methods"][0]["proof_binding_id"]
        );
        assert_eq!(out["apps_available"], false);
    }
}

#[tokio::test]
async fn walletconnect_one_grant_refuses_signin_without_inbox_allow() {
    let f = wallet_fixture::fixture();
    wallet_fixture::enabled_relay(&f);
    let app = gateway_router(test_state(f.data.path()));
    let (status, out) = call(&app, "/api/auth/wallet/signin/begin", None, Some(json!({"connector":"wallet-walletconnect","address":"","chain_id":20,"browser_secret":BROWSER,"allow_temporary_internet":true}))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(out["error"], "walletconnect_internet_off");
}

#[tokio::test]
async fn walletconnect_one_grant_refuses_add_without_inbox_allow() {
    let f = wallet_fixture::fixture();
    let token =
        issue_home_launch_token_for_auth_grant(f.data.path(), HOME_CAPSULE_ID, &f.actor).unwrap();
    let app = gateway_router(test_state(f.data.path()));
    let (status, out) = call(&app, "/api/auth/wallet-methods/begin", Some(&token), Some(json!({"action":"add","connector":"wallet-walletconnect","address":"","chain_id":20,"browser_secret":BROWSER,"allow_temporary_internet":true}))).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(out["error"], "walletconnect_internet_off");
}

#[tokio::test]
async fn walletconnect_one_grant_turn_off_ends_signin_and_add() {
    let f = wallet_fixture::fixture();
    wallet_fixture::enabled_relay(&f);
    let state = relay_state(&f).await;
    let token =
        issue_home_launch_token_for_auth_grant(f.data.path(), HOME_CAPSULE_ID, &f.actor).unwrap();
    let app = gateway_router(state.clone());
    let mut attempts = Vec::new();
    for action in ["signin", "add"] {
        let path = if action == "add" {
            "/api/auth/wallet-methods/begin"
        } else {
            "/api/auth/wallet/signin/begin"
        };
        let (status, out) = call(&app, path, if action == "add" {Some(&token)} else {None}, Some(json!({"action":action,"connector":"wallet-walletconnect","address":"","chain_id":20,"browser_secret":BROWSER,"allow_temporary_internet":true}))).await;
        assert_eq!(status, StatusCode::OK);
        let id = out["ceremony_id"].as_str().unwrap().to_string();
        let cancel = gateway_walletconnect::watch_attempt_socket_for_test(&state, &id).await;
        attempts.push((id, cancel));
    }
    let inbox = wallet_app_token(f.data.path(), INBOX_CAPSULE_ID, &f.actor);
    let (status, record) = call(
        &app,
        "/api/apps/wallet-walletconnect/internet",
        Some(&inbox),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let approval = issue_passkey_step_up_token_for_test(
        f.data.path(),
        &inbox,
        INBOX_CAPSULE_ID,
        gateway_walletconnect::REVOKE,
        &record["request"],
    )
    .unwrap();
    let (status, _out) = call(&app, "/api/apps/inbox/actions", Some(&inbox), Some(json!({"action_id":"walletconnect-internet-turn-off:grant-fixture","step_up_token":approval}))).await;
    assert_eq!(status, StatusCode::OK);
    for (id, cancel) in attempts {
        assert!(
            *cancel.borrow(),
            "Turn Off left sign-in/add relay open: {id}"
        );
    }
    for action in ["signin", "add"] {
        let path = if action == "add" {
            "/api/auth/wallet-methods/begin"
        } else {
            "/api/auth/wallet/signin/begin"
        };
        let (status, out) = call(&app, path, if action == "add" {Some(&token)} else {None}, Some(json!({"action":action,"connector":"wallet-walletconnect","address":"","chain_id":20,"browser_secret":BROWSER,"allow_temporary_internet":true}))).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(out["error"], "walletconnect_internet_off");
    }
}

#[tokio::test]
async fn walletconnect_one_grant_refuses_new_attempts_after_turn_off() {
    let f = wallet_fixture::fixture();
    wallet_fixture::enabled_relay(&f);
    let state = relay_state(&f).await;
    let app = gateway_router(state);
    let inbox = wallet_app_token(f.data.path(), INBOX_CAPSULE_ID, &f.actor);
    let home =
        issue_home_launch_token_for_auth_grant(f.data.path(), HOME_CAPSULE_ID, &f.actor).unwrap();
    let (status, record) = call(
        &app,
        "/api/apps/wallet-walletconnect/internet",
        Some(&inbox),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let approval = issue_passkey_step_up_token_for_test(
        f.data.path(),
        &inbox,
        INBOX_CAPSULE_ID,
        gateway_walletconnect::REVOKE,
        &record["request"],
    )
    .unwrap();
    assert_eq!(call(&app, "/api/apps/inbox/actions", Some(&inbox), Some(json!({"action_id":"walletconnect-internet-turn-off:grant-fixture","step_up_token":approval}))).await.0, StatusCode::OK);
    let mut outcomes = Vec::new();
    for action in ["signin", "add"] {
        for flag in [Some(true), Some(false), None] {
            let mut input = json!({"action":action,"connector":"wallet-walletconnect","address":"","chain_id":20,"browser_secret":BROWSER});
            if let Some(flag) = flag {
                input["allow_temporary_internet"] = json!(flag);
            }
            let path = if action == "add" {
                "/api/auth/wallet-methods/begin"
            } else {
                "/api/auth/wallet/signin/begin"
            };
            let (status, out) = call(
                &app,
                path,
                if action == "add" { Some(&home) } else { None },
                Some(input),
            )
            .await;
            let code = out["error"].as_str().unwrap_or("success").to_string();
            println!("GRANT MATRIX after_off {action} {flag:?}: {status} {code}");
            outcomes.push((action, flag, status, code));
        }
    }
    for (action, flag, status, code) in outcomes {
        assert_eq!(status, StatusCode::FORBIDDEN, "{action} {flag:?}");
        assert_eq!(code, "walletconnect_internet_off");
    }
}

#[tokio::test]
async fn walletconnect_one_grant_system_requests_and_only_inbox_allows() {
    let f = wallet_fixture::fixture();
    wallet_fixture::enabled_relay(&f);
    let state = relay_state(&f).await;
    let path = f
        .data
        .path()
        .join("ElastOS/SystemServices/WalletConnect/internet.json");
    let mut off: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    off["status"] = json!("revoked");
    std::fs::write(path, serde_json::to_vec(&off).unwrap()).unwrap();
    let app = gateway_router(state);
    let system = wallet_app_token(f.data.path(), SYSTEM_CAPSULE_ID, &f.actor);
    let inbox = wallet_app_token(f.data.path(), INBOX_CAPSULE_ID, &f.actor);
    let home =
        issue_home_launch_token_for_auth_grant(f.data.path(), HOME_CAPSULE_ID, &f.actor).unwrap();
    let (status, request) = call(
        &app,
        "/api/apps/wallet-walletconnect/internet",
        Some(&system),
        Some(json!({"action":"request"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{request}");
    assert_eq!(request["status"], "requested");
    let (_, same) = call(
        &app,
        "/api/apps/wallet-walletconnect/internet",
        Some(&inbox),
        None,
    )
    .await;
    assert_eq!(request, same, "System files the existing Inbox request");
    // The shared Add flow runs in Home, whose browser origin stays exact.
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/apps/wallet-walletconnect/internet")
                .header(HOST, "localhost:61180")
                .header("origin", ORIGIN)
                .header("x-elastos-home-token", home.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 8192)
        .await
        .unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&bytes).unwrap(), request);

    let id = request["request"]["id"].as_str().unwrap();
    let action = format!("walletconnect-internet-allow:{id}");
    assert!(!call(
        &app,
        "/api/apps/inbox/actions",
        Some(&inbox),
        Some(json!({"action_id":action})),
    )
    .await
    .0
    .is_success());
    let approval = issue_passkey_step_up_token_for_test(
        f.data.path(),
        &inbox,
        INBOX_CAPSULE_ID,
        gateway_walletconnect::GRANT,
        &request["request"],
    )
    .unwrap();
    assert_eq!(
        call(
            &app,
            "/api/apps/inbox/actions",
            Some(&inbox),
            Some(json!({"action_id":action,"step_up_token":approval})),
        )
        .await
        .0,
        StatusCode::OK
    );
    for action in ["signin", "add"] {
        let path = if action == "add" {
            "/api/auth/wallet-methods/begin"
        } else {
            "/api/auth/wallet/signin/begin"
        };
        let (status, _out) = call(&app, path, if action == "add" {Some(&home)} else {None}, Some(json!({"action":action,"connector":"wallet-walletconnect","address":"","chain_id":20,"browser_secret":BROWSER}))).await;
        assert_eq!(status, StatusCode::OK);
    }
}

/// Removing a wallet sign-in method revokes the sessions it signed in. The
/// person's cached frame shells must go with them.
#[tokio::test]
async fn removing_a_wallet_method_drops_the_persons_frame_shells() {
    let _frame_shells = super::home_system::FRAME_SHELL_TEST_LOCK.lock().await;
    let f = wallet_fixture::fixture();
    let token =
        issue_home_launch_token_for_auth_grant(f.data.path(), HOME_CAPSULE_ID, &f.actor).unwrap();
    let app = gateway_router(test_state(f.data.path()));
    let method = change(&app, &token, &f, "add", "", "wallet-metamask").await;
    let id = method["proof_binding_id"].as_str().unwrap().to_string();
    let key =
        super::super::gateway_home_system::seed_frame_shell_for_test(&f.actor.principal_id).await;
    let removed = change(&app, &token, &f, "remove", &id, "wallet-metamask").await;
    assert_eq!(removed["status"], "removed", "{removed}");
    assert!(
        !super::super::gateway_home_system::frame_shell_keys()
            .await
            .contains(&key),
        "the removed method's person kept a cached frame shell"
    );
}

/// Cancelling a committed wallet sign-in revokes its session. The person's
/// cached frame shells must go with it.
#[tokio::test]
async fn cancelling_a_committed_wallet_signin_drops_the_persons_frame_shells() {
    let _frame_shells = super::home_system::FRAME_SHELL_TEST_LOCK.lock().await;
    let f = wallet_fixture::fixture();
    let token =
        issue_home_launch_token_for_auth_grant(f.data.path(), HOME_CAPSULE_ID, &f.actor).unwrap();
    let app = gateway_router(test_state(f.data.path()));
    change(&app, &token, &f, "add", "", "wallet-metamask").await;
    let (status,b)=call(&app,"/api/auth/wallet/signin/begin",None,Some(json!({"connector":"wallet-metamask","address":f.address,"chain_id":20,"browser_secret":BROWSER}))).await;
    assert_eq!(status, StatusCode::OK, "{b}");
    let b: auth::BeginResult = serde_json::from_value(b).unwrap();
    let c = wallet_fixture::completion(&f, &b);
    let (status, session) = call(
        &app,
        "/api/auth/wallet/signin/complete",
        None,
        Some(json!({"ceremony_id":c.ceremony_id,"browser_secret":c.browser_secret,"signature":c.signature,"signature_type":c.signature_type})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{session}");
    let session_id = session["session_id"].as_str().unwrap().to_string();
    let key =
        super::super::gateway_home_system::seed_frame_shell_for_test(&f.actor.principal_id).await;
    let (status, result) = call(
        &app,
        "/api/auth/wallet/cancel",
        None,
        Some(json!({"ceremony_id":c.ceremony_id,"browser_secret":c.browser_secret})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert!(
        crate::auth::load_active_session_grant(f.data.path(), &session_id, now_ts()).is_err(),
        "the cancelled sign-in's session stayed active"
    );
    assert!(
        !super::super::gateway_home_system::frame_shell_keys()
            .await
            .contains(&key),
        "the cancelled sign-in's person kept a cached frame shell"
    );
}

#[cfg(all(unix, feature = "passphrase-unlock"))]
fn unlock_prepared_home(dir: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    elastos_identity::load_or_create_did(dir).unwrap();
    crate::HomeKeyVault::unlock_with_kek(
        dir,
        zeroize::Zeroizing::new("test Home passphrase".to_string()),
    )
    .unwrap();
    assert!(crate::HomeKeyVault::is_unlocked(dir));
}

#[cfg(all(unix, feature = "passphrase-unlock"))]
async fn sign_out_owner(app: &Router, token: &str) -> StatusCode {
    app.clone()
        .oneshot(
            super::test_browser_request("localhost:61180", "http://localhost:61180")
                .method("POST")
                .uri("/api/auth/sessions/sign-out")
                .header("x-elastos-home-token", token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
}

#[cfg(all(unix, feature = "passphrase-unlock"))]
async fn wallet_signin_completion(
    app: &Router,
    f: &wallet_fixture::Fixture,
) -> (String, String, String) {
    let (status, begun) = call(
        app,
        "/api/auth/wallet/signin/begin",
        None,
        Some(json!({
            "connector": "wallet-metamask",
            "address": f.address,
            "chain_id": 20,
            "browser_secret": BROWSER
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{begun}");
    let begun: auth::BeginResult = serde_json::from_value(begun).unwrap();
    let completion = wallet_fixture::completion(f, &begun);
    let (status, session) = call(
        app,
        "/api/auth/wallet/signin/complete",
        None,
        Some(json!({
            "ceremony_id": completion.ceremony_id,
            "browser_secret": completion.browser_secret,
            "signature": completion.signature,
            "signature_type": completion.signature_type
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{session}");
    (
        session["home_token"].as_str().unwrap().to_string(),
        session["session_id"].as_str().unwrap().to_string(),
        completion.ceremony_id,
    )
}

/// Removing the wallet method that holds the last owner session locks Home
/// in that request. The session watcher is not the lock.
#[cfg(all(unix, feature = "passphrase-unlock"))]
#[tokio::test]
async fn removing_the_last_wallet_method_locks_home_immediately() {
    let f = wallet_fixture::fixture();
    unlock_prepared_home(f.data.path());
    let token =
        issue_home_launch_token_for_auth_grant(f.data.path(), HOME_CAPSULE_ID, &f.actor).unwrap();
    let app = gateway_router(test_state(f.data.path()));
    let method = change(&app, &token, &f, "add", "", "wallet-metamask").await;
    let id = method["proof_binding_id"].as_str().unwrap().to_string();
    let (wallet_token, _, _) = wallet_signin_completion(&app, &f).await;
    assert_eq!(sign_out_owner(&app, &token).await, StatusCode::OK);
    assert!(
        crate::HomeKeyVault::is_unlocked(f.data.path()),
        "the wallet owner session keeps Home open after the passkey signs out"
    );
    let removed = change(&app, &wallet_token, &f, "remove", &id, "wallet-metamask").await;
    assert_eq!(removed["status"], "removed", "{removed}");
    assert!(
        !crate::HomeKeyVault::is_unlocked(f.data.path()),
        "removing the last wallet owner left Home unlocked"
    );
}

/// Cancelling a committed wallet sign-in that is the last owner session locks
/// Home in that request. The session watcher is not the lock.
#[cfg(all(unix, feature = "passphrase-unlock"))]
#[tokio::test]
async fn cancelling_the_last_wallet_signin_locks_home_immediately() {
    let f = wallet_fixture::fixture();
    unlock_prepared_home(f.data.path());
    let token =
        issue_home_launch_token_for_auth_grant(f.data.path(), HOME_CAPSULE_ID, &f.actor).unwrap();
    let app = gateway_router(test_state(f.data.path()));
    change(&app, &token, &f, "add", "", "wallet-metamask").await;
    let (_wallet_token, session_id, ceremony_id) = wallet_signin_completion(&app, &f).await;
    assert_eq!(sign_out_owner(&app, &token).await, StatusCode::OK);
    assert!(
        crate::HomeKeyVault::is_unlocked(f.data.path()),
        "the wallet owner session keeps Home open after the passkey signs out"
    );
    let (status, result) = call(
        &app,
        "/api/auth/wallet/cancel",
        None,
        Some(json!({
            "ceremony_id": ceremony_id,
            "browser_secret": BROWSER
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert!(crate::auth::load_active_session_grant(f.data.path(), &session_id, now_ts()).is_err());
    assert!(
        !crate::HomeKeyVault::is_unlocked(f.data.path()),
        "cancelling the last wallet owner left Home unlocked"
    );
}

/// The frame-shell drop sits at the auth commit, not in each route. A session
/// revoked by the bare auth call, with no gateway route around it, still takes
/// the cached frame shell it was handed, and a shell handed to a live session
/// stays. A future route that ends sessions through a commit is covered the
/// same way.
#[tokio::test]
async fn any_commit_that_ends_a_session_drops_the_persons_frame_shells() {
    let _frame_shells = super::home_system::FRAME_SHELL_TEST_LOCK.lock().await;
    let f = wallet_fixture::fixture();
    let session = fresh_passkey_session(&f);
    let seed = super::super::gateway_home_system::seed_frame_shell_served_for_test;
    let key = seed(&f.actor.principal_id, &session).await;
    let bystander = seed(
        "person:local:frame-shell-bystander",
        "auth:frame-shell-bystander",
    )
    .await;
    assert!(super::super::gateway_home_system::frame_shell_keys()
        .await
        .contains(&key));
    crate::auth::revoke_session_grant(f.data.path(), &session, now_ts()).unwrap();
    let keys = super::super::gateway_home_system::frame_shell_keys().await;
    assert!(
        !keys.contains(&key),
        "a revoked session's frame shell stayed cached"
    );
    assert!(
        keys.contains(&bystander),
        "another person's shell was dropped"
    );
}

/// A new passkey session of `f`'s person. Its id is unique, so no other
/// test's commit ends it.
fn fresh_passkey_session(f: &wallet_fixture::Fixture) -> String {
    let mut grant = f.actor.clone();
    grant.session_id = format!("auth:{}", uuid_like_token());
    grant.grant_id = format!("grant:{}", uuid_like_token());
    crate::auth::store_session_grant(f.data.path(), grant.clone()).unwrap();
    grant.session_id
}

/// Signs `f`'s wallet in through the gateway and returns the active session.
async fn wallet_signin_session(app: &Router, f: &wallet_fixture::Fixture) -> String {
    let (status,b)=call(app,"/api/auth/wallet/signin/begin",None,Some(json!({"connector":"wallet-metamask","address":f.address,"chain_id":20,"browser_secret":BROWSER}))).await;
    assert_eq!(status, StatusCode::OK, "{b}");
    let b: auth::BeginResult = serde_json::from_value(b).unwrap();
    let c = wallet_fixture::completion(f, &b);
    let (status, session) = call(
        app,
        "/api/auth/wallet/signin/complete",
        None,
        Some(json!({"ceremony_id":c.ceremony_id,"browser_secret":c.browser_secret,"signature":c.signature,"signature_type":c.signature_type})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{session}");
    let session_id = session["session_id"].as_str().unwrap().to_string();
    assert!(crate::auth::load_active_session_grant(f.data.path(), &session_id, now_ts()).is_ok());
    session_id
}

/// A wallet session revoked by the bare auth call commits through the wallet
/// store, not the auth file. That commit also takes the shell handed to it.
#[tokio::test]
async fn a_bare_wallet_session_revoke_drops_the_frame_shell_handed_to_it() {
    let _frame_shells = super::home_system::FRAME_SHELL_TEST_LOCK.lock().await;
    let f = wallet_fixture::fixture();
    let app = gateway_router(test_state(f.data.path()));
    let home =
        issue_home_launch_token_for_auth_grant(f.data.path(), HOME_CAPSULE_ID, &f.actor).unwrap();
    change(&app, &home, &f, "add", "", "wallet-metamask").await;
    let session_id = wallet_signin_session(&app, &f).await;
    let key = super::super::gateway_home_system::seed_frame_shell_served_for_test(
        &f.actor.principal_id,
        &session_id,
    )
    .await;
    crate::auth::revoke_session_grant(f.data.path(), &session_id, now_ts()).unwrap();
    assert!(crate::auth::load_active_session_grant(f.data.path(), &session_id, now_ts()).is_err());
    assert!(
        !super::super::gateway_home_system::frame_shell_keys()
            .await
            .contains(&key),
        "a revoked wallet session's frame shell stayed cached"
    );
}

/// The frame path itself records the sessions it hands a shell to, on a mint
/// and on a cache hit. A bare auth commit that ends either session forgets the
/// shell.
#[cfg(unix)]
#[tokio::test]
async fn a_minted_or_cached_frame_shell_goes_when_its_session_is_revoked() {
    let _frame_shells = super::home_system::FRAME_SHELL_TEST_LOCK.lock().await;
    let attach = Router::new().route(
        "/api/auth/attach",
        post(|| async { Json(json!({ "token": "shell-recorded" })) }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, attach).await.unwrap();
    });
    let shell = super::super::gateway_home_system::testing_frame_shell_for_session;
    let keys = super::super::gateway_home_system::frame_shell_keys;
    let held = |keys: &[String], principal: &str| keys.iter().any(|key| key.ends_with(principal));
    // Minted for the session that then ends.
    let f = wallet_fixture::fixture();
    let person = f.actor.principal_id.clone();
    let session = fresh_passkey_session(&f);
    let minted = shell(&api_url, "recorded-mint", &person, &session).await;
    assert_eq!(minted.as_deref(), Some("shell-recorded"));
    assert!(held(&keys().await, &person));
    crate::auth::revoke_session_grant(f.data.path(), &session, now_ts()).unwrap();
    assert!(
        !held(&keys().await, &person),
        "a minted shell outlived its revoked session"
    );
    // Minted for another window, then a cache hit for the session that ends.
    let session = fresh_passkey_session(&f);
    let other_window = format!("auth:{}", uuid_like_token());
    let first = shell(&api_url, "recorded-hit", &person, &other_window).await;
    assert_eq!(first.as_deref(), Some("shell-recorded"));
    let hit = shell(&api_url, "recorded-hit", &person, &session).await;
    assert_eq!(hit.as_deref(), Some("shell-recorded"));
    assert!(held(&keys().await, &person));
    crate::auth::revoke_session_grant(f.data.path(), &session, now_ts()).unwrap();
    assert!(
        !held(&keys().await, &person),
        "a shell handed out from the cache outlived its revoked session"
    );
}

/// An attach server whose first `held` requests each wait for their own
/// release. Returns its url, the armed flags and the releases.
async fn held_attach_server(
    held: usize,
) -> (
    String,
    Vec<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    Vec<std::sync::Arc<tokio::sync::Notify>>,
) {
    let armed: Vec<_> = (0..held)
        .map(|_| std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)))
        .collect();
    let releases: Vec<_> = (0..held)
        .map(|_| std::sync::Arc::new(tokio::sync::Notify::new()))
        .collect();
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (flags, holds) = (armed.clone(), releases.clone());
    let attach = Router::new().route(
        "/api/auth/attach",
        post(move || {
            let (hits, flags, holds) = (hits.clone(), flags.clone(), holds.clone());
            async move {
                let n = hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if n < holds.len() {
                    let wait = holds[n].notified();
                    tokio::pin!(wait);
                    wait.as_mut().enable();
                    flags[n].store(true, std::sync::atomic::Ordering::SeqCst);
                    wait.await;
                }
                Json(json!({ "token": format!("shell-{n}") }))
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, attach).await.unwrap();
    });
    (api_url, armed, releases)
}

async fn until(what: &str, done: impl Fn() -> bool) {
    let limit = std::time::Duration::from_secs(2);
    let done = comes_without_a_later_look(limit, async || done()).await;
    assert!(done, "{what}");
}

/// A window that waits on another window's mint in flight is recorded too:
/// revoking the waiting window's session drops the shared shell.
#[cfg(unix)]
#[tokio::test]
async fn a_waiter_on_a_mint_in_flight_is_recorded_for_the_commit_hook() {
    let _frame_shells = super::home_system::FRAME_SHELL_TEST_LOCK.lock().await;
    super::super::gateway_home_system::testing_clear_flights();
    super::super::gateway_home_system::reset_frame_flight_waits();
    let (api_url, armed, releases) = held_attach_server(1).await;
    let shell = super::super::gateway_home_system::testing_frame_shell_for_session;
    let f = wallet_fixture::fixture();
    let person = f.actor.principal_id.clone();
    let (minter, waiter) = (fresh_passkey_session(&f), fresh_passkey_session(&f));
    let (url, who) = (api_url.clone(), person.clone());
    let first = tokio::spawn(async move { shell(&url, "recorded-wait", &who, &minter).await });
    until("the mint did not reach its attach", || {
        armed[0].load(std::sync::atomic::Ordering::SeqCst)
    })
    .await;
    let (url, who, held) = (api_url.clone(), person.clone(), waiter.clone());
    let second = tokio::spawn(async move { shell(&url, "recorded-wait", &who, &held).await });
    until("the second window did not wait on the mint", || {
        super::super::gateway_home_system::frame_flight_waits() > 0
    })
    .await;
    releases[0].notify_waiters();
    assert_eq!(first.await.unwrap().as_deref(), Some("shell-0"));
    assert_eq!(second.await.unwrap().as_deref(), Some("shell-0"));
    let keys = super::super::gateway_home_system::frame_shell_keys;
    assert!(keys().await.iter().any(|key| key.ends_with(&person)));
    crate::auth::revoke_session_grant(f.data.path(), &waiter, now_ts()).unwrap();
    assert!(
        !keys().await.iter().any(|key| key.ends_with(&person)),
        "the waiting window's revoke left the shared shell cached"
    );
}

/// A flight that was cleared, then replaced by a new flight for the same
/// key, must not remove the new one when it finishes: the new flight's waiter
/// would never wake.
#[cfg(unix)]
#[tokio::test]
async fn an_old_flight_finishing_leaves_a_new_flight_for_the_same_key() {
    let _frame_shells = super::home_system::FRAME_SHELL_TEST_LOCK.lock().await;
    super::super::gateway_home_system::testing_clear_flights();
    super::super::gateway_home_system::reset_frame_flight_waits();
    let (api_url, armed, releases) = held_attach_server(2).await;
    let shell = super::super::gateway_home_system::testing_frame_shell_for_session;
    let person = "person:local:frame-overlap";
    let url = api_url.clone();
    let old = tokio::spawn(async move { shell(&url, "overlap", person, "auth:overlap-old").await });
    until("the old flight did not reach its attach", || {
        armed[0].load(std::sync::atomic::Ordering::SeqCst)
    })
    .await;
    super::super::gateway_home_system::testing_clear_flights();
    let url = api_url.clone();
    let new = tokio::spawn(async move { shell(&url, "overlap", person, "auth:overlap-new").await });
    until("the new flight did not reach its attach", || {
        armed[1].load(std::sync::atomic::Ordering::SeqCst)
    })
    .await;
    let url = api_url.clone();
    let waiter =
        tokio::spawn(async move { shell(&url, "overlap", person, "auth:overlap-waiter").await });
    until("the waiter did not wait on the new flight", || {
        super::super::gateway_home_system::frame_flight_waits() > 0
    })
    .await;
    releases[0].notify_waiters();
    assert_eq!(old.await.unwrap().as_deref(), Some("shell-0"));
    releases[1].notify_waiters();
    assert_eq!(new.await.unwrap().as_deref(), Some("shell-1"));
    let waited = tokio::time::timeout(std::time::Duration::from_secs(2), waiter)
        .await
        .expect("the new flight's waiter never woke")
        .unwrap();
    assert_eq!(waited.as_deref(), Some("shell-1"));
}

/// A cached shell records each session it is handed to, up to a cap. The
/// next session takes it out of the cache, so no cached shell is ever held by
/// a session the commit hook cannot see. Ending any recorded session drops it,
/// and a shell handed to a session that already ended is not cached.
#[tokio::test]
async fn a_frame_shell_handed_to_too_many_sessions_leaves_the_cache() {
    let _frame_shells = super::home_system::FRAME_SHELL_TEST_LOCK.lock().await;
    let seed = super::super::gateway_home_system::seed_frame_shell_served_for_test;
    let keys = super::super::gateway_home_system::frame_shell_keys;
    let person = "person:local:frame-shell-many-sessions";
    let mut key = String::new();
    for n in 0..64 {
        key = seed(person, &format!("auth:frame-shell-many-{n}")).await;
    }
    assert_eq!(
        keys().await.iter().filter(|saved| **saved == key).count(),
        1
    );
    seed(person, "auth:frame-shell-many-64").await;
    assert!(
        !keys().await.contains(&key),
        "the 65th session kept the shell cached"
    );
    seed(person, "auth:frame-shell-many-again").await;
    crate::api::gateway::drop_frame_shells_served_to(&["auth:frame-shell-many-again"]);
    assert!(
        !keys().await.contains(&key),
        "the ended session left the shell cached"
    );
    // A mint that raced that end hands the shell to an ended session: it is
    // not cached.
    seed(person, "auth:frame-shell-many-again").await;
    assert!(
        !keys().await.contains(&key),
        "a shell handed to an ended session stayed cached"
    );
}

/// A Recovery Kit made over an unarchived root key replaces that key. The
/// commit retires the account's wallet methods and so ends its wallet sign-in
/// sessions. The person's cached frame shells go at that commit, even when the
/// Kit's audit row then fails.
#[tokio::test]
async fn replacing_an_unarchived_root_key_drops_the_persons_frame_shells_when_its_audit_fails() {
    let _frame_shells = super::home_system::FRAME_SHELL_TEST_LOCK.lock().await;
    let f = wallet_fixture::fixture();
    let data = f.data.path();
    let principal =
        crate::auth::load_principal_for_proof_binding(data, &f.actor.proof_binding_id).unwrap();
    let mut stored =
        crate::auth::store_test_principal_root_protection(data, &principal.principal_id);
    let key_before = stored.data_key_id.clone();
    stored.protectors[0].archive = None;
    crate::auth::store_principal_root_protection(data, stored).unwrap();
    let app = gateway_router(wallet_test_state(data).await);
    let home = issue_home_launch_token_for_auth_grant(data, HOME_CAPSULE_ID, &f.actor).unwrap();
    change(&app, &home, &f, "add", "", "wallet-metamask").await;
    let session_id = wallet_signin_session(&app, &f).await;
    let key = super::super::gateway_home_system::seed_frame_shell_served_for_test(
        &principal.principal_id,
        &session_id,
    )
    .await;
    let system = issue_home_launch_token_for_auth_grant(data, SYSTEM_CAPSULE_ID, &f.actor).unwrap();
    let intent = json!({
        "principal_id": principal.principal_id,
        "localhost_root": principal.localhost_root,
        "label": "Kit",
        "download_password": null,
    });
    let step_up = issue_passkey_step_up_token_for_test(
        data,
        &system,
        SYSTEM_CAPSULE_ID,
        "auth.full-recovery-bundle.export",
        &intent,
    )
    .unwrap();
    let mut request = intent;
    request["schema"] = json!("elastos.full-recovery-bundle.export.request/v1");
    request["step_up_token"] = json!(step_up);
    crate::api::auth_gateway::fail_next_recovery_kit_created_audit(data);
    // The System app calls full-export from its own null origin.
    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/auth/recovery/full-export")
                .header("x-elastos-home-token", &system)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(request.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = String::from_utf8_lossy(&body);
    assert!(
        !status.is_success(),
        "the injected audit failure answered {status}: {body}"
    );
    let after = crate::auth::load_principal_root_protection(
        data,
        &principal.principal_id,
        &principal.localhost_root,
    )
    .unwrap()
    .unwrap();
    assert_ne!(
        after.data_key_id, key_before,
        "the new root key was not committed ({status}: {body})"
    );
    assert!(
        crate::auth::load_active_session_grant(data, &session_id, now_ts()).is_err(),
        "the wallet session outlived its retired method"
    );
    assert!(
        !super::super::gateway_home_system::frame_shell_keys()
            .await
            .contains(&key),
        "the person kept a cached frame shell after the root key replaced"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn only_inbox_can_approve_wider_app_permissions() -> anyhow::Result<()> {
    let f = wallet_fixture::fixture();
    wallet_fixture::enabled(&f);
    let session = wallet_fixture::signin(&f);
    let data = f.data.path();
    let (approver, credential) = install_real_approver(data, "person:local:alice", b"app-approver");
    let (old, wide) = crate::bundle_start_tests::stage_wallet_app_update(data).await?;
    let app = gateway_router(test_state(data));
    let home = issue_home_launch_token_for_auth_grant(data, HOME_CAPSULE_ID, &session)?;
    let inbox = wallet_app_token(data, INBOX_CAPSULE_ID, &session);
    let owner = issue_home_launch_token_for_auth_grant(data, HOME_CAPSULE_ID, &f.actor)?;
    let install_path = "/api/home/apps/install";
    let install = |body| call(&app, install_path, Some(&owner), Some(body));
    let current = || {
        crate::app_install::list_installed_apps(data)
            .unwrap()
            .remove(0)
    };
    let (status, result) = install(json!({"cid":old})).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    let staged = install(json!({"cid":wide})).await;
    assert_eq!(current().active_cid, old);
    assert_eq!(current().pending_update.unwrap().cid, wide);
    let direct = json!({"cid":wide,"approve_pending":true});
    let (status, _) = call(&app, install_path, Some(&home), Some(direct.clone())).await;
    assert!(status.is_client_error());
    assert_eq!(current().active_cid, old);
    let (status, _) = install(direct).await;
    assert_eq!(current().active_cid, old);
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(staged.0, StatusCode::FORBIDDEN);
    let path = "/api/apps/inbox/actions";
    let mut request = json!({"action_id":format!("app-update-approve:{wide}")});
    for token in [&home, &inbox] {
        let (status, result) = call(&app, path, Some(token), Some(request.clone())).await;
        assert!(status.is_client_error(), "{result}");
        if token == &inbox {
            assert!(
                result.to_string().contains("passkey") || result.to_string().contains("step-up"),
                "{result}"
            );
        }
        assert_eq!(current().active_cid, old);
    }
    let approval = real_step_up_for_launch(
        &app,
        &home,
        &inbox,
        "inbox.approve",
        &request,
        PasskeyApproval {
            approver: &approver,
            credential: &credential,
            count: 1,
        },
    )
    .await;
    request["step_up_token"] = approval.into();
    let (status, result) = call(&app, path, Some(&inbox), Some(request)).await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(current().active_cid, wide);
    assert!(current().pending_update.is_none());
    Ok(())
}
