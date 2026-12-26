use super::super::*;

#[test]
fn test_wallet_prices_parse_coingecko_payload() {
    let payload = json!({
        "bitcoin": { "usd": 67800.12, "usd_24h_change": 1.84 },
        "ethereum": { "usd": 3650.40, "usd_24h_change": 0.92 },
        "elastos": { "usd": 2.50, "usd_24h_change": -0.31 },
        "usd-coin": { "usd": 1.0, "usd_24h_change": 0.01 }
    });
    let prices = wallet_prices_from_coingecko_payload(&payload, 1_731_000_000).unwrap();
    assert_eq!(prices["BTC"].usd, 67800.12);
    assert_eq!(prices["ETH"].change_24h, 0.92);
    assert_eq!(prices["ELA"].change_24h, -0.31);
    assert_eq!(prices["USDC"].usd, 1.0);
}

#[test]
fn test_wallet_price_source_is_the_one_home_knows() {
    for (source, approved, asked) in [
        (None, None, true),
        (Some("coingecko"), None, true),
        (Some("coingecko"), Some("1"), true),
        (Some("unknown"), None, false),
        // What approved prices in older versions does not change the source.
        (Some("unknown"), Some("1"), false),
    ] {
        let decision = wallet_price_source_decision(|name| {
            let value = match name {
                "ELASTOS_WALLET_PRICE_SOURCE" => source,
                "ELASTOS_WALLET_PRICE_HTTP_APPROVED" => approved,
                _ => None,
            };
            value.map(str::to_string)
        });
        assert_eq!(decision.is_ok(), asked, "{source:?} {approved:?}");
    }
}

/// Where versions up to 2.0.2 saved the answer from Inbox.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn older_price_answer(home: &std::path::Path) -> PathBuf {
    rooted_localhost_fs_path(home, "localhost://Local/Shared/System/Wallet")
        .unwrap()
        .join("price-policy.json")
}

/// The answer that an older version saved stays on the disk, and Home follows
/// neither its yes nor its no. The owner's web access list alone decides
/// whether prices are asked for.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
async fn test_wallet_price_answer_of_an_older_version_stays_and_opens_nothing() {
    use market_directory::{spawn_directory_server, DirectoryReply};
    use std::sync::atomic::Ordering::SeqCst;
    for approved in [true, false] {
        let answer = r#"{"bitcoin":{"usd":67800.12,"usd_24h_change":1.84}}"#;
        let (endpoint, accepted) =
            spawn_directory_server(vec![DirectoryReply::Answer(200, answer)]).await;
        let dir = tempfile::tempdir().unwrap();
        let file = older_price_answer(dir.path());
        let saved = json!({
            "schema": "elastos.wallet.price-policy/v1",
            "source": "coingecko",
            "external_http_approved": approved,
            "approved_by_principal_id": "person:local:admin",
            "approved_at": 42,
        })
        .to_string();
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, &saved).unwrap();
        let ask = || fetch_wallet_prices_at(dir.path(), 1, &endpoint);
        for list in [None, Some("other.example")] {
            if let Some(host) = list {
                crate::carrier_www::set_policy(dir.path(), true, Some(vec![host.into()])).unwrap();
            }
            let error = ask().await.map(drop).unwrap_err().to_string();
            assert!(
                error.contains("does not allow web access to 127.0.0.1"),
                "{approved} {list:?}: {error}"
            );
        }
        assert_eq!(accepted.load(SeqCst), 0, "{approved}");
        crate::carrier_www::set_policy(dir.path(), true, Some(vec!["127.0.0.1".into()])).unwrap();
        let prices = ask().await.map_err(|error| format!("{approved}: {error}"));
        assert_eq!(prices.unwrap()["BTC"].usd, 67800.12);
        assert_eq!(accepted.load(SeqCst), 1, "{approved}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), saved);
    }
}

#[cfg(unix)]
#[test]
fn test_wallet_price_fetch_audit_records_external_effect() {
    let dir = tempfile::tempdir().unwrap();
    let context = local_home_launch_token_context(dir.path()).unwrap();
    append_wallet_price_fetch_audit(
        dir.path(),
        &context,
        "wallet-prices:fetch:42",
        "requested",
        "Wallet requested approved external HTTP market-price fetch",
    )
    .unwrap();
    append_wallet_price_fetch_audit(
        dir.path(),
        &context,
        "wallet-prices:fetch:42",
        "completed",
        "Wallet completed approved external HTTP market-price fetch",
    )
    .unwrap();

    let auth_state = crate::auth::load_auth_state(dir.path()).unwrap();
    let requested = auth_state
        .audit
        .iter()
        .find(|event| {
            event.event_type == "wallet.price_source.fetch.requested"
                && event.challenge_id.as_deref() == Some("wallet-prices:fetch:42")
        })
        .expect("wallet price fetch requested audit event");
    let event = auth_state
        .audit
        .iter()
        .find(|event| {
            event.event_type == "wallet.price_source.fetch.completed"
                && event.challenge_id.as_deref() == Some("wallet-prices:fetch:42")
        })
        .expect("wallet price fetch audit event");
    assert_ne!(requested.event_id, event.event_id);
    assert_eq!(event.result, "completed");
    assert_eq!(event.principal_id.as_deref(), Some(context.principal_id()));
    assert_eq!(
        event.session_id.as_deref(),
        Some(context.session_id.as_str())
    );
    assert_eq!(event.capsule_id.as_deref(), Some(WALLET_CAPSULE_ID));
    assert!(!event.signature.as_deref().unwrap_or_default().is_empty());
}

#[test]
fn test_wallet_price_unavailable_response_is_not_an_http_error_shape() {
    let response = wallet_prices_unavailable_response(
        1_731_000_000,
        "external wallet price HTTP source is not approved".to_string(),
    );
    assert!(response.stale);
    assert!(response.unavailable);
    assert!(response.prices.is_empty());
    assert_eq!(
        response.note.as_deref(),
        Some("external wallet price HTTP source is not approved")
    );
}

#[test]
fn test_wallet_qr_svg_rejects_invalid_address_and_encodes_valid_address() {
    let svg = wallet_qr_svg("bc1qw4tn3ck5fvg4xx22dm7a8n7n8j7k4qp99f8r2d").unwrap();
    assert!(svg.starts_with("<svg "));
    assert!(svg.contains("<path d=\"M"));
    assert!(wallet_qr_svg("bad address with spaces").is_err());
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn price_questions(home: &std::path::Path) -> usize {
    let inbox = crate::notifications::load_summary(home).unwrap();
    let apps = inbox.entries.iter().map(|entry| &entry.source_app);
    apps.filter(|app| *app == WALLET_CAPSULE_ID).count()
}

/// Wallet asks for its price address itself. Inbox does not ask for it too.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
async fn test_wallet_prices_raise_no_inbox_question() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), WALLET_CAPSULE_ID, &authority);
    let app = gateway_router(test_state(dir.path()));

    for uri in [
        "/api/wallet/prices",
        "/api/wallet/prices?request_access=true",
    ] {
        let response = app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .uri(uri)
                    .header("x-elastos-home-token", &token)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(payload["unavailable"], true, "{uri}: {payload}");
        assert_eq!(price_questions(dir.path()), 0, "{uri}");
    }
    // Wallet's own window has the question, for exactly that address.
    let uri = "/api/apps/wallet/web-access";
    let read = super::super::home_system::home_test_get_json;
    let (status, asked) = read(&app, uri, &token, "null").await;
    assert_eq!(status, StatusCode::OK, "{asked}");
    let needs = json!([{"host": "api.coingecko.com", "purpose": "prices"}]);
    assert_eq!(asked["needs"], needs, "{asked}");
}

/// The question that an older version left in Inbox goes when Home starts.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn test_older_price_question_is_put_away_when_home_starts() {
    let dir = tempfile::tempdir().unwrap();
    let ask = |request_id: &str| {
        crate::notifications::upsert_external_http_request(
            dir.path(),
            request_id,
            WALLET_CAPSULE_ID,
            "Wallet requests market prices",
            "Wallet asks to fetch prices for BTC, ELA, ETH, USDC and USDT from api.coingecko.com.",
            WALLET_PRICE_HTTP_APPROVE_ACTION_ID,
            crate::auth::now_ts(),
        )
        .unwrap();
    };
    ask("wallet-prices");
    ask("another-question");
    assert_eq!(price_questions(dir.path()), 2);
    gateway_web_access::prepare(dir.path());
    assert_eq!(price_questions(dir.path()), 1, "only the older one goes");
}

/// A page from before an update can still send the older yes. It allows nothing.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
async fn inbox_wallet_price_approve_allows_nothing_and_audits_the_acting_principal_and_session() {
    let dir = tempfile::tempdir().unwrap();
    let mut authority = passkey_authority_with_name(dir.path(), Some("Alice"));
    // The acting session lives on the fixture grant itself, whose grant id the
    // launch-token verifier matches; only the Inbox app is added.
    let acting_session = format!("auth:{}", uuid_like_token());
    crate::auth::store_session_grant(
        dir.path(),
        AuthSessionGrantV1 {
            schema: AuthSessionGrantV1::SCHEMA.to_string(),
            grant_id: authority.grant_id.clone(),
            session_id: acting_session.clone(),
            principal_did: None,
            principal_id: authority.principal_id.clone(),
            proof_binding_id: authority.proof_binding_id.clone(),
            issued_at: crate::auth::now_ts(),
            expires_at: crate::auth::now_ts() + 12 * 60 * 60,
            apps: vec![INBOX_CAPSULE_ID.to_string()],
        },
    )
    .unwrap();
    authority.session_id = acting_session;
    let token = launch_token_for_authority_context(dir.path(), INBOX_CAPSULE_ID, &authority);
    let state = wallet_test_state(dir.path()).await;
    assert_ne!(authority.principal_id, authority.session_id);

    let request = test_browser_request("localhost:61180", "null")
        .method("POST")
        .uri("/api/apps/inbox/actions")
        .header("x-elastos-home-token", &token)
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({ "action_id": "wallet-price-http-approve:coingecko" }).to_string(),
        ))
        .unwrap();
    let (parts, body) = request.into_parts();
    let body = axum::body::to_bytes(body, usize::MAX).await.unwrap();
    let response = inbox_action(State(state), parts.headers, body).await;
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));

    let principal_id = authority.principal_id.clone();
    let session_id = authority.session_id.clone();
    assert!(!older_price_answer(dir.path()).exists());
    assert!(!crate::carrier_www::was_saved(dir.path()));
    assert!(!crate::carrier_www::allows_host(
        dir.path(),
        "api.coingecko.com"
    ));

    let auth_state = crate::auth::load_auth_state(dir.path()).unwrap();
    let event = auth_state
        .audit
        .iter()
        .find(|event| {
            event.event_type == "wallet.price_source.policy" && event.result == "dismissed"
        })
        .expect("wallet price policy audit event");
    assert_eq!(event.principal_id.as_deref(), Some(principal_id.as_str()));
    assert_eq!(event.session_id.as_deref(), Some(session_id.as_str()));
}
