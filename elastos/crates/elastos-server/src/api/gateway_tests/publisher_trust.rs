//! Route-level tests use the real Home and signed step-up validators, without a socket.
#![cfg(unix)]
use super::*;

const BASE: &str = "/api/home/publisher-trust";
const OPERATION: &str = "home.publisher-trust.approve";
const SECRET: &str = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefg";

async fn post(app: &Router, action: &str, token: Option<&str>, body: Value) -> (StatusCode, Value) {
    post_from(app, action, token, body, "http://localhost:61180").await
}
async fn post_from(
    app: &Router,
    action: &str,
    token: Option<&str>,
    body: Value,
    origin: &'static str,
) -> (StatusCode, Value) {
    // Whoever asks the owner about a publisher does so on this computer.
    let here = std::net::SocketAddr::from(([127, 0, 0, 1], 50_000));
    let mut request = test_browser_request("localhost:61180", origin)
        .method("POST")
        .extension(axum::extract::ConnectInfo(here))
        .uri(format!("{BASE}/{action}"));
    if let Some(token) = token {
        request = request.header("x-elastos-home-token", token);
    }
    let response = app
        .clone()
        .oneshot(
            request
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(serde_json::to_vec(&body).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    // The gateway admission fence returns plain text; accepted routes return JSON.
    let body = if status == StatusCode::FORBIDDEN {
        json!({"error": String::from_utf8(bytes.to_vec()).unwrap()})
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    (status, body)
}
async fn register(app: &Router) -> Value {
    register_key(app, 37).await
}
async fn register_key(app: &Router, seed: u8) -> Value {
    let did = crate::crypto::encode_did_key(
        &ed25519_dalek::SigningKey::from_bytes(&[seed; 32]).verifying_key(),
    )
    .unwrap();
    let (status, record) = post(
        app,
        "request",
        None,
        json!({"requester_secret": SECRET, "did": did, "app_name": "My first capsule"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{record}");
    assert!(record.get("secret_hash").is_none());
    record
}
fn intent(record: &Value) -> Value {
    json!({"request_id": record["request_id"], "did": record["did"], "fingerprint": record["fingerprint"]})
}
fn proof(dir: &std::path::Path, token: &str, record: &Value) -> String {
    super::super::gateway_passkey_step_up::issue_passkey_step_up_token_for_test(
        dir,
        token,
        HOME_CAPSULE_ID,
        OPERATION,
        &intent(record),
    )
    .unwrap()
}
fn config(dir: &std::path::Path) -> toml::Table {
    std::fs::read_to_string(dir.join("config.toml"))
        .unwrap()
        .parse()
        .unwrap()
}
#[tokio::test]
async fn an_app_token_cannot_approve_a_publisher() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let app = gateway_router(test_state_without_source_mode(dir.path()));
    let record = register(&app).await;
    for (app_token, actor) in [
        (&owner.people_token, PEOPLE_CAPSULE_ID),
        (&owner.system_token, SYSTEM_CAPSULE_ID),
    ] {
        let token = super::super::gateway_passkey_step_up::issue_passkey_step_up_token_for_test(
            dir.path(),
            app_token,
            actor,
            OPERATION,
            &intent(&record),
        )
        .unwrap();
        let (status, _) = post_from(
            &app,
            "approve",
            Some(app_token),
            json!({"request_id": record["request_id"], "step_up_token": token}),
            "null",
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }
    // A guest with a valid Home session and fresh proof still lacks admin authority.
    let guest = passkey_authority_with_name_role(
        dir.path(),
        None,
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let token = proof(dir.path(), &guest.home_token, &record);
    let (status, _) = post(
        &app,
        "approve",
        Some(&guest.home_token),
        json!({"request_id": record["request_id"], "step_up_token": token}),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(!dir.path().join("config.toml").exists());
}
#[tokio::test]
async fn approval_requires_a_fresh_passkey_step() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let app = gateway_router(test_state_without_source_mode(dir.path()));
    let record = register(&app).await;
    let old = super::super::gateway_passkey_step_up::issue_passkey_step_up_token_at_for_test(
        dir.path(),
        &owner.home_token,
        HOME_CAPSULE_ID,
        OPERATION,
        &intent(&record),
        now_ts() - 61,
    )
    .unwrap();
    let other = register_key(&app, 38).await;
    let wrong_intent = proof(dir.path(), &owner.home_token, &other);
    for token in ["".to_string(), old, wrong_intent] {
        let (status, _) = post(
            &app,
            "approve",
            Some(&owner.home_token),
            json!({"request_id": record["request_id"], "step_up_token": token}),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert!(!dir.path().join("config.toml").exists());
    }
    let fresh = proof(dir.path(), &owner.home_token, &record);
    let (status, result) = post(
        &app,
        "approve",
        Some(&owner.home_token),
        json!({"request_id": record["request_id"], "step_up_token": fresh}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
}
#[tokio::test]
async fn revoking_through_a_home_alias_updates_the_original_config() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let alias = dir.path().join("alias");
    std::fs::create_dir(&home).unwrap();
    std::os::unix::fs::symlink(&home, &alias).unwrap();
    let owner = passkey_authority(&home);
    let app = gateway_router(test_state(&home));
    let record = register(&app).await;
    let token = proof(&home, &owner.home_token, &record);
    let (status, body) = post(
        &app,
        "approve",
        Some(&owner.home_token),
        json!({"request_id": record["request_id"], "step_up_token": token}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        config(&home)["trusted_publishers"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    let (status, body) = post(
        &gateway_router(test_state(&alias.join("."))),
        "revoke",
        Some(&owner.home_token),
        json!({"did": record["did"]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(config(&home)["trusted_publishers"]
        .as_array()
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn approving_writes_exactly_one_trust_row_and_undo_removes_it() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    std::fs::write(
        dir.path().join("config.toml"),
        "trusted_keys = ['existing-key']\ndeveloper_mode = false\n",
    )
    .unwrap();
    let app = gateway_router(test_state_without_source_mode(dir.path()));
    let record = register(&app).await;
    let token = proof(dir.path(), &owner.home_token, &record);
    let body = json!({"request_id": record["request_id"], "step_up_token": token});
    assert_eq!(
        post(&app, "approve", Some(&owner.home_token), body.clone())
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        post(&app, "approve", Some(&owner.home_token), body).await.0,
        StatusCode::FORBIDDEN
    );
    // Another request for the same key remains one saved trust row.
    let duplicate = register(&app).await;
    let duplicate_proof = proof(dir.path(), &owner.home_token, &duplicate);
    assert_eq!(
        post(
            &app,
            "approve",
            Some(&owner.home_token),
            json!({
                "request_id": duplicate["request_id"], "step_up_token": duplicate_proof
            })
        )
        .await
        .0,
        StatusCode::OK
    );
    let settings = config(dir.path());
    let rows = settings["trusted_publishers"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0]["did"].as_str().unwrap(),
        record["did"].as_str().unwrap()
    );
    assert_eq!(
        rows[0]["fingerprint"].as_str().unwrap(),
        record["fingerprint"].as_str().unwrap()
    );
    assert!(rows[0]["approved_at"].as_integer().unwrap() > 0);
    assert_eq!(
        settings["trusted_keys"].as_array().unwrap()[0].as_str(),
        Some("existing-key")
    );
    assert_eq!(settings["developer_mode"].as_bool(), Some(false));
    let claim = json!({"request_id": record["request_id"], "requester_secret": SECRET});
    let (status, result) = post(&app, "claim", None, claim.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(result["approved"], true);
    assert!(result.get("grant").is_none());
    assert_eq!(post(&app, "claim", None, json!({"request_id": record["request_id"], "requester_secret": "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRS"})).await.0, StatusCode::FORBIDDEN);
    assert_eq!(
        post(
            &app,
            "revoke",
            Some(&owner.people_token),
            json!({"did": record["did"]})
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post(
            &app,
            "revoke",
            Some(&owner.home_token),
            json!({"did": record["did"]})
        )
        .await
        .0,
        StatusCode::OK
    );
    assert!(config(dir.path())["trusted_publishers"]
        .as_array()
        .unwrap()
        .is_empty());
    assert_eq!(post(&app, "claim", None, claim).await.1["approved"], false);
}
#[tokio::test]
async fn publisher_trust_request_capacity_cancel_and_admin_waiting() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let app = gateway_router(test_state_without_source_mode(dir.path()));
    let first = register(&app).await;
    assert_eq!(
        post(&app, "waiting", Some(&owner.people_token), json!({}))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    let (status, waiting) = post(&app, "waiting", Some(&owner.home_token), json!({})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(waiting["requests"][0]["request_id"], first["request_id"]);
    for seed in 38..45 {
        register_key(&app, seed).await;
    }
    let overflow = crate::crypto::encode_did_key(
        &ed25519_dalek::SigningKey::from_bytes(&[45; 32]).verifying_key(),
    )
    .unwrap();
    assert_eq!(
        post(
            &app,
            "request",
            None,
            json!({"did": overflow, "app_name": "overflow", "requester_secret": SECRET})
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post(
            &app,
            "cancel",
            Some(&owner.home_token),
            json!({"request_id": first["request_id"]})
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        post(
            &app,
            "claim",
            None,
            json!({"request_id": first["request_id"], "requester_secret": SECRET})
        )
        .await
        .1["state"],
        "cancelled"
    );
}

#[tokio::test]
async fn publisher_trust_app_origin_cannot_request_or_claim() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let app = gateway_router(test_state_without_source_mode(dir.path()));
    let record = register(&app).await;
    for (action, body) in [
        (
            "request",
            json!({"did": record["did"], "app_name": "app", "requester_secret": SECRET}),
        ),
        (
            "claim",
            json!({"request_id": record["request_id"], "requester_secret": SECRET}),
        ),
    ] {
        assert_eq!(
            post_from(&app, action, Some(&owner.people_token), body, "null")
                .await
                .0,
            StatusCode::FORBIDDEN,
            "{action}"
        );
    }
}

#[tokio::test]
async fn publisher_trust_only_admin_can_wait_cancel_or_revoke() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let guest = passkey_authority_with_name_role(
        dir.path(),
        None,
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let app = gateway_router(test_state_without_source_mode(dir.path()));
    let record = register(&app).await;
    for token in [&guest.home_token, &owner.people_token] {
        for (action, body) in [
            ("waiting", json!({})),
            ("cancel", json!({"request_id": record["request_id"]})),
            ("revoke", json!({"did": record["did"]})),
        ] {
            assert_eq!(
                post(&app, action, Some(token), body).await.0,
                StatusCode::FORBIDDEN,
                "{action}"
            );
        }
    }
    assert_eq!(
        post(
            &app,
            "claim",
            None,
            json!({"request_id": record["request_id"], "requester_secret": SECRET})
        )
        .await
        .1["state"],
        "waiting"
    );
}

#[tokio::test]
async fn publisher_trust_expired_requests_are_unavailable_on_every_route() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let app = gateway_router(test_state_without_source_mode(dir.path()));
    let record = register(&app).await;
    let token = proof(dir.path(), &owner.home_token, &record);
    super::super::gateway_home_publisher_trust::expire_for_test(
        dir.path(),
        record["request_id"].as_str().unwrap(),
    );
    assert_eq!(
        post(&app, "waiting", Some(&owner.home_token), json!({}))
            .await
            .1["requests"],
        json!([])
    );
    for (action, body) in [
        (
            "claim",
            json!({"request_id": record["request_id"], "requester_secret": SECRET}),
        ),
        (
            "approve",
            json!({"request_id": record["request_id"], "step_up_token": token}),
        ),
        ("cancel", json!({"request_id": record["request_id"]})),
    ] {
        assert_eq!(
            post(&app, action, Some(&owner.home_token), body).await.0,
            StatusCode::FORBIDDEN,
            "{action}"
        );
    }
}

#[tokio::test]
async fn publisher_trust_cancelled_request_cannot_be_approved() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let app = gateway_router(test_state_without_source_mode(dir.path()));
    let record = register(&app).await;
    assert_eq!(
        post(
            &app,
            "cancel",
            Some(&owner.home_token),
            json!({"request_id": record["request_id"]})
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        post(&app, "waiting", Some(&owner.home_token), json!({}))
            .await
            .1["requests"],
        json!([])
    );
    let token = proof(dir.path(), &owner.home_token, &record);
    assert_eq!(
        post(
            &app,
            "approve",
            Some(&owner.home_token),
            json!({"request_id": record["request_id"], "step_up_token": token})
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert!(!dir.path().join("config.toml").exists());
    assert_eq!(
        post(
            &app,
            "cancel",
            Some(&owner.home_token),
            json!({"request_id": record["request_id"]})
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
}

#[tokio::test]
async fn publisher_trust_consumed_proof_stays_spent_after_write_failure_and_across_requests() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let app = gateway_router(test_state_without_source_mode(dir.path()));
    let record = register(&app).await;
    let other = register_key(&app, 38).await;
    let token = proof(dir.path(), &owner.home_token, &record);
    let body = json!({"request_id": record["request_id"], "step_up_token": token});
    std::fs::write(dir.path().join("config.toml"), "broken = [").unwrap();
    assert_eq!(
        post(&app, "approve", Some(&owner.home_token), body.clone())
            .await
            .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    std::fs::remove_file(dir.path().join("config.toml")).unwrap();
    assert_eq!(
        post(&app, "approve", Some(&owner.home_token), body).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        post(
            &app,
            "approve",
            Some(&owner.home_token),
            json!({"request_id": other["request_id"], "step_up_token": token})
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    assert!(!dir.path().join("config.toml").exists());
}

#[tokio::test]
async fn publisher_trust_concurrent_approvals_preserve_both_keys_and_undo_is_specific() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let app = gateway_router(test_state_without_source_mode(dir.path()));
    let first = register(&app).await;
    let did = crate::crypto::encode_did_key(
        &ed25519_dalek::SigningKey::from_bytes(&[38; 32]).verifying_key(),
    )
    .unwrap();
    let (status, second) = post(
        &app,
        "request",
        None,
        json!({"did": did, "app_name": "Second", "requester_secret": SECRET}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let a = json!({"request_id": first["request_id"], "step_up_token": proof(dir.path(), &owner.home_token, &first)});
    let b = json!({"request_id": second["request_id"], "step_up_token": proof(dir.path(), &owner.home_token, &second)});
    let (a, b) = tokio::join!(
        post(&app, "approve", Some(&owner.home_token), a),
        post(&app, "approve", Some(&owner.home_token), b)
    );
    assert_eq!(a.0, StatusCode::OK, "{a:?}");
    assert_eq!(b.0, StatusCode::OK, "{b:?}");
    assert_eq!(
        config(dir.path())["trusted_publishers"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        post(
            &app,
            "revoke",
            Some(&owner.home_token),
            json!({"did": first["did"]})
        )
        .await
        .0,
        StatusCode::OK
    );
    let saved = config(dir.path());
    let rows = saved["trusted_publishers"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["did"].as_str(), Some(did.as_str()));
}

#[tokio::test]
async fn publisher_trust_config_writer_refuses_a_competing_process_lock() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let app = gateway_router(test_state_without_source_mode(dir.path()));
    let record = register(&app).await;
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.path().join(".config.lock"))
        .unwrap();
    lock.lock().unwrap();
    let token = proof(dir.path(), &owner.home_token, &record);
    assert_eq!(
        post(
            &app,
            "approve",
            Some(&owner.home_token),
            json!({"request_id": record["request_id"], "step_up_token": token})
        )
        .await
        .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert!(crate::config_file::update(dir.path(), |config| {
        config.insert("developer_mode".into(), true.into());
        Ok(())
    })
    .is_err());
    assert!(!dir.path().join("config.toml").exists());
    lock.unlock().unwrap();
    crate::config_file::update(dir.path(), |config| {
        config.insert("developer_mode".into(), false.into());
        Ok(())
    })
    .unwrap();
    let token = proof(dir.path(), &owner.home_token, &record);
    assert_eq!(
        post(
            &app,
            "approve",
            Some(&owner.home_token),
            json!({"request_id": record["request_id"], "step_up_token": token})
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(config(dir.path())["developer_mode"].as_bool(), Some(false));
}

#[tokio::test]
async fn publisher_trust_waiting_refuses_malformed_or_oversize_config() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let app = gateway_router(test_state_without_source_mode(dir.path()));
    for text in [
        "trusted_publishers = 'bad'",
        "trusted_publishers = [1]",
        "[[trusted_publishers]]\ndid = 'bad'\nfingerprint = 'bad'\napproved_at = 1",
        "[[trusted_publishers]]\ndid = 'bad'",
        &" ".repeat(crate::config_file::MAX_CONFIG_BYTES as usize + 1),
    ] {
        std::fs::write(dir.path().join("config.toml"), text).unwrap();
        let (status, response) = post(&app, "waiting", Some(&owner.home_token), json!({})).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(response["error"], "Home could not read or save publisher approvals. Check config.toml and its lock, then try again.");
    }
    std::fs::remove_file(dir.path().join("config.toml")).unwrap();
    assert_eq!(
        post(&app, "waiting", Some(&owner.home_token), json!({}))
            .await
            .0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn publisher_trust_config_writer_respects_installed_writer() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let bin = std::fs::canonicalize(bin).unwrap();
    std::fs::write(
        dir.path().join("sources.json"),
        serde_json::to_vec(&json!({
            "schema": "elastos.trusted-sources/v1", "default_source": "fixture",
            "sources": [{"name": "fixture", "install_path": bin.join("elastos")}]
        }))
        .unwrap(),
    )
    .unwrap();
    let owner = passkey_authority(dir.path());
    let app = gateway_router(test_state_without_source_mode(dir.path()));
    let record = register(&app).await;
    let held = crate::install_transaction::InstallationGuard::acquire(&bin).unwrap();
    let token = proof(dir.path(), &owner.home_token, &record);
    assert_eq!(
        post(
            &app,
            "approve",
            Some(&owner.home_token),
            json!({"request_id": record["request_id"], "step_up_token": token})
        )
        .await
        .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert!(!dir.path().join("config.toml").exists());
    drop(held);
    let token = proof(dir.path(), &owner.home_token, &record);
    assert_eq!(
        post(
            &app,
            "approve",
            Some(&owner.home_token),
            json!({"request_id": record["request_id"], "step_up_token": token})
        )
        .await
        .0,
        StatusCode::OK
    );
}

/// An update holds the installation for as long as it downloads.
#[tokio::test]
async fn publisher_trust_can_be_undone_while_an_update_holds_the_installation() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let bin = std::fs::canonicalize(bin).unwrap();
    std::fs::write(
        dir.path().join("sources.json"),
        serde_json::to_vec(&json!({
            "schema": "elastos.trusted-sources/v1", "default_source": "fixture",
            "sources": [{"name": "fixture", "install_path": bin.join("elastos")}]
        }))
        .unwrap(),
    )
    .unwrap();
    let owner = passkey_authority(dir.path());
    let app = gateway_router(test_state_without_source_mode(dir.path()));
    let hold = || crate::install_transaction::InstallationGuard::acquire(&bin).unwrap();
    let record = register(&app).await;
    let token = proof(dir.path(), &owner.home_token, &record);
    let approval = json!({"request_id": record["request_id"], "step_up_token": token});

    // Trust waits, says why, and does not use up the passkey approval.
    let update = hold();
    let (status, answer) = post(&app, "approve", Some(&owner.home_token), approval.clone()).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        answer["error"],
        "An update of Home has not finished yet. Trust this publisher when it has finished."
    );
    assert!(!dir.path().join("config.toml").exists());
    drop(update);
    let (status, answer) = post(&app, "approve", Some(&owner.home_token), approval).await;
    assert_eq!(status, StatusCode::OK, "{answer}");

    // Undo does not wait.
    let _update = hold();
    let undo = json!({"did": record["did"]});
    let (status, answer) = post(&app, "revoke", Some(&owner.home_token), undo).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(config(dir.path())["trusted_publishers"]
        .as_array()
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn publisher_trust_expired_requests_release_capacity() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state_without_source_mode(dir.path()));
    for seed in 37..45 {
        let row = register_key(&app, seed).await;
        super::super::gateway_home_publisher_trust::expire_for_test(
            dir.path(),
            row["request_id"].as_str().unwrap(),
        );
    }
    register(&app).await;
}

#[tokio::test]
async fn publisher_trust_saved_rows_require_matching_fingerprint_and_positive_time() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let app = gateway_router(test_state_without_source_mode(dir.path()));
    let row = register(&app).await;
    let valid = format!(
        "[[trusted_publishers]]\ndid = '{}'\nfingerprint = '{}'\napproved_at = 1\n",
        row["did"].as_str().unwrap(),
        row["fingerprint"].as_str().unwrap()
    );
    for invalid in [
        valid.replace("approved_at = 1", "approved_at = 0"),
        valid.replace("approved_at = 1", "approved_at = 'yesterday'"),
        valid.replace(row["fingerprint"].as_str().unwrap(), "wrong"),
    ] {
        std::fs::write(dir.path().join("config.toml"), invalid).unwrap();
        assert_eq!(
            post(&app, "waiting", Some(&owner.home_token), json!({}))
                .await
                .0,
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }
    std::fs::write(dir.path().join("config.toml"), valid).unwrap();
    assert_eq!(
        post(&app, "waiting", Some(&owner.home_token), json!({}))
            .await
            .0,
        StatusCode::OK
    );
}

#[tokio::test]
async fn a_second_request_for_the_same_publisher_keeps_one_card() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let app = gateway_router(test_state_without_source_mode(dir.path()));
    let first = register(&app).await;
    let second = register(&app).await;
    assert_eq!(first["request_id"], second["request_id"]);
    let (status, waiting) = post(&app, "waiting", Some(&owner.home_token), json!({})).await;
    assert_eq!(status, StatusCode::OK, "{waiting}");
    assert_eq!(waiting["requests"].as_array().unwrap().len(), 1);
}

/// Taking an approval back stops the publisher's installed apps, so Home's list
/// names them beside each approved publisher.
#[tokio::test]
async fn the_list_of_approved_publishers_names_their_installed_apps() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let app = gateway_router(test_state_without_source_mode(dir.path()));
    let (theirs, other) = (register(&app).await, register_key(&app, 38).await);
    let trust = |row: &Value| {
        format!(
            "[[trusted_publishers]]\ndid = {}\nfingerprint = {}\napproved_at = 1\n",
            row["did"], row["fingerprint"]
        )
    };
    std::fs::write(
        dir.path().join("config.toml"),
        trust(&theirs) + &trust(&other),
    )
    .unwrap();
    let installed = serde_json::from_value(json!({
        "publisher_did": theirs["did"], "app_name": "notes",
        "active_cid": crate::bundle_admission::tests::CID_A, "active_version": "0.1.0",
        "approved_asks": [], "previous_cid": null, "pending_update": null, "updated_at": 1
    }));
    crate::app_install::list_app_for_test(dir.path(), installed.unwrap()).unwrap();
    let (status, waiting) = post(&app, "waiting", Some(&owner.home_token), json!({})).await;
    assert_eq!(status, StatusCode::OK, "{waiting}");
    let rows = waiting["trusted_publishers"].as_array().unwrap();
    let of = |did: &Value| rows.iter().find(|row| row["did"] == *did).unwrap();
    assert_eq!(of(&theirs["did"])["apps"], json!(["notes"]));
    assert_eq!(of(&other["did"])["apps"], json!([]));
}
