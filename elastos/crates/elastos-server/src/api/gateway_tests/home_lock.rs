use super::{
    gateway_router, passkey_authority, passkey_authority_with_name_role_credential,
    test_browser_request, test_state,
};
use axum::body::Body;
use axum::http::StatusCode;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use tower::ServiceExt;
use zeroize::Zeroizing;

const PHRASE: &str = "test Home passphrase";

fn prepare(dir: &Path) {
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    elastos_identity::load_or_create_did(dir).unwrap();
}

fn unlock_phrase(dir: &Path) {
    crate::HomeKeyVault::unlock_with_kek(dir, Zeroizing::new(PHRASE.to_string())).unwrap();
}

fn plain_key(dir: &Path) -> std::path::PathBuf {
    elastos_common::localhost::rooted_localhost_fs_path(dir, "ElastOS/System/Auth")
        .unwrap()
        .join("recovery-archive.key")
}

async fn send(
    dir: &Path,
    method: &str,
    uri: &str,
    token: Option<&str>,
    body: Option<&str>,
) -> (StatusCode, String) {
    let mut request = test_browser_request("localhost:61180", "http://localhost:61180")
        .method(method)
        .uri(uri);
    if let Some(token) = token {
        request = request.header("x-elastos-home-token", token);
    }
    if body.is_some() {
        request = request.header("content-type", "application/json");
    }
    let response = gateway_router(test_state(dir))
        .oneshot(
            request
                .body(Body::from(body.unwrap_or("").to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

#[tokio::test]
async fn sign_out_locks_home_vault_and_refuses_principal_root_key() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    unlock_phrase(dir);
    let owner = passkey_authority(dir);
    let protection = crate::auth::store_test_principal_root_protection(dir, &owner.principal_id);
    assert!(crate::auth::principal_root_data_key_from_protection(dir, &protection).is_ok());
    let (status, _) = send(
        dir,
        "POST",
        "/api/auth/sessions/sign-out",
        Some(&owner.home_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(!crate::HomeKeyVault::is_unlocked(dir));
    let error = crate::auth::principal_root_data_key_from_protection(dir, &protection).unwrap_err();
    assert!(error.is::<crate::home_key_custody::HomeLockedError>());
}

#[tokio::test]
async fn a_remaining_human_session_keeps_the_home_unlocked() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    unlock_phrase(dir);
    let owner = passkey_authority(dir);
    let other = passkey_authority_with_name_role_credential(
        dir,
        Some("Other"),
        crate::auth::RuntimePrincipalRole::Admin,
        "second-owner-passkey",
    );
    let (status, _) = send(
        dir,
        "POST",
        "/api/auth/sessions/sign-out",
        Some(&owner.home_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(crate::HomeKeyVault::is_unlocked(dir));
    let (status, _) = send(
        dir,
        "POST",
        "/api/auth/sessions/sign-out",
        Some(&other.home_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(!crate::HomeKeyVault::is_unlocked(dir));
}

#[tokio::test]
async fn home_unlock_allows_four_failures_then_refuses() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    unlock_phrase(dir);
    let _owner = passkey_authority(dir);
    crate::HomeKeyVault::lock(dir);
    let body = r#"{"passphrase":"wrong passphrase!!"}"#;
    for _ in 0..4 {
        let (status, _) = send(dir, "POST", "/api/auth/home/unlock", None, Some(body)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    let (status, text) = send(dir, "POST", "/api/auth/home/unlock", None, Some(body)).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert!(text.contains("Home unlock"), "{text}");
}

#[tokio::test]
async fn unlock_refuses_plaintext_and_wrap_keys_removes_it() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    let owner = passkey_authority(dir);
    let plain = plain_key(dir);
    crate::auth_state_files::write_secret_bytes_atomic(&plain, &[9u8; 32]).unwrap();
    let (status, text) = send(
        dir,
        "POST",
        "/api/auth/home/unlock",
        None,
        Some(r#"{"passphrase":"test Home passphrase"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(text.contains("wrap-keys"), "{text}");
    assert!(!plain.with_extension("key.enc").exists());
    let missing = crate::api::home_lock_gateway::authorize_cli_mutation(dir, None).unwrap_err();
    assert_eq!(
        missing.to_string(),
        crate::api::home_lock_gateway::CLI_GRANT_REQUIRED
    );
    crate::api::home_lock_gateway::authorize_cli_mutation(
        dir,
        Some(&crate::api::home_lock_gateway::SecurityCliGrant {
            principal_id: owner.principal_id,
            session_id: owner.session_id,
            proof_binding_id: owner.proof_binding_id,
            grant_id: owner.grant_id,
        }),
    )
    .unwrap();
    let wrapped =
        crate::api::home_lock_gateway::wrap_legacy_keys(dir, Zeroizing::new(PHRASE.to_string()))
            .unwrap();
    assert!(!plain.exists());
    assert_eq!(wrapped.kek_backend, "passphrase-argon2id");
    assert!(!wrapped.legacy_plaintext_keys_present);
}

#[tokio::test]
async fn owner_lock_and_expired_status_zeroize_the_vault() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    unlock_phrase(dir);
    let owner = passkey_authority(dir);
    let (status, text) = send(dir, "GET", "/api/auth/home/lock-status", None, None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(value.as_object().unwrap().len(), 3);
    assert_eq!(value["kek_backend"], "passphrase-argon2id");
    assert_eq!(value["locked"], false);
    let guest = passkey_authority_with_name_role_credential(
        dir,
        Some("Guest"),
        crate::auth::RuntimePrincipalRole::Guest,
        "guest-lock-passkey",
    );
    let (status, _) = send(
        dir,
        "POST",
        "/api/auth/home/lock",
        Some(&guest.home_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(crate::HomeKeyVault::is_unlocked(dir));
    let (status, _) = send(
        dir,
        "POST",
        "/api/auth/sessions/sign-out",
        Some(&guest.home_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(crate::HomeKeyVault::is_unlocked(dir));
    let (status, _) = send(dir, "POST", "/api/auth/home/lock", None, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = send(
        dir,
        "POST",
        "/api/auth/home/lock",
        Some(&owner.home_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(!crate::HomeKeyVault::is_unlocked(dir));
    unlock_phrase(dir);
    let mut grant = crate::auth::reads::load_active_session_grant(
        dir,
        &owner.session_id,
        crate::auth::now_ts(),
    )
    .unwrap();
    grant.expires_at = crate::auth::now_ts();
    crate::auth::store_session_grant(dir, grant).unwrap();
    let (status, _) = send(dir, "GET", "/api/auth/home/lock-status", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!crate::HomeKeyVault::is_unlocked(dir));
}

#[tokio::test]
async fn agent_key_open_uses_the_unlocked_vault_without_a_plaintext_file() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    unlock_phrase(dir);
    let owner = passkey_authority(dir);
    let agent_id =
        crate::agents::tests::plant_for_dispatch(dir, &owner.principal_id, &owner.principal_id);
    let plain = plain_key(dir);
    if plain.exists() {
        std::fs::remove_file(&plain).unwrap();
    }
    let root =
        crate::auth::principal_kind_localhost_root(&agent_id, crate::auth::PrincipalKind::Agent);
    let protection = crate::agents::stored_protection(dir, &agent_id, &root)
        .unwrap()
        .expect("stored agent protection");
    assert!(!plain.exists());
    assert_eq!(
        crate::api::auth_gateway::agent_key_open(dir, &owner.principal_id, &protection),
        Some(true)
    );
}

#[tokio::test]
async fn gateway_shutdown_locks_the_home_vault() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    unlock_phrase(dir);
    let _owner = passkey_authority(dir);
    assert!(crate::HomeKeyVault::is_unlocked(dir));
    std::fs::create_dir_all(dir.join("cache")).unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let addr = format!("127.0.0.1:{port}");
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let task_addr = addr.clone();
    let task_data = dir.to_path_buf();
    let task = tokio::spawn(async move {
        super::super::gateway_server::start_gateway_server_with_shutdown(
            &task_addr,
            Some(std::sync::Arc::new(
                elastos_runtime::provider::ProviderRegistry::new(),
            )),
            super::super::gateway_server::GatewayCollaborationContext::default(),
            task_data.join("cache"),
            task_data,
            None,
            async move {
                let _ = stop_rx.await;
            },
        )
        .await
    });
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(2))
        .build()
        .unwrap();
    let health = format!("http://{addr}/healthz");
    let mut up = false;
    for _ in 0..200 {
        if task.is_finished() {
            panic!("gateway exited: {:?}", task.await);
        }
        if client
            .get(&health)
            .send()
            .await
            .ok()
            .is_some_and(|response| response.status().is_success())
        {
            up = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(up, "gateway did not answer {health}");
    drop(stop_tx);
    task.await.unwrap().unwrap();
    assert!(!crate::HomeKeyVault::is_unlocked(dir));
}
