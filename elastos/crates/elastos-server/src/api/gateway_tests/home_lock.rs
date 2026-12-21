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
    let owner = passkey_authority(dir);
    crate::HomeKeyVault::lock(dir);
    let body = r#"{"passphrase":"wrong passphrase!!"}"#;
    for _ in 0..4 {
        let (status, _) = send(dir, "POST", UNLOCK, Some(&owner.home_token), Some(body)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
    }
    let (status, text) = send(dir, "POST", UNLOCK, Some(&owner.home_token), Some(body)).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert!(text.contains("Home unlock"), "{text}");
}

#[tokio::test]
async fn wrap_keys_preserves_the_object_provider_key() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    let owner = passkey_authority(dir);
    let plain = plain_key(dir);
    crate::auth_state_files::write_secret_bytes_atomic(&plain, &[9u8; 32]).unwrap();
    let (status, text) = send(
        dir,
        "POST",
        UNLOCK,
        Some(&owner.home_token),
        Some(r#"{"passphrase":"test Home passphrase"}"#),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(text.contains("wrap-keys"), "{text}");
    assert!(!plain.with_extension("key.enc").exists());
    let grant =
        crate::auth::load_active_session_grant(dir, &owner.session_id, crate::auth::now_ts())
            .unwrap();
    let wallet = crate::auth::wallet_signin::tests::enabled_session_for_actor(dir, &grant);
    let token = super::issue_home_launch_token_for_auth_grant(dir, "home", &wallet).unwrap();
    let (status, _) = send(
        dir,
        "POST",
        "/api/auth/home/wrap-keys",
        Some(&token),
        Some(GOOD),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(std::fs::read(&plain).unwrap(), [9u8; 32]);
    assert!(!plain.with_extension("key.enc").exists());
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
    let idle = tokio::spawn(crate::home_key_custody::watch_sessions(dir.to_owned()));
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while crate::HomeKeyVault::is_unlocked(dir) {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("idle lock without a status request");
    idle.abort();
    assert!(!crate::HomeKeyVault::is_unlocked(dir));
}

#[tokio::test]
async fn idle_lock_then_owner_unlock_starts_a_fresh_idle_window() {
    use crate::home_key_custody::{check_sessions, watch_sessions};
    use std::time::Duration;
    if !crate::binaries::run_isolated(std::thread::current().name().unwrap()) {
        return;
    }
    let _idle = super::home_system::EnvRestore::set("ELASTOS_HOME_LOCK_IDLE_SECS", "5".into());
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    unlock_phrase(dir);
    let owner = passkey_authority(dir);
    let load = || {
        crate::auth::load_active_session_grant(dir, &owner.session_id, crate::auth::now_ts())
            .unwrap()
    };
    let mut grant = load();
    grant.issued_at -= 60;
    grant.expires_at -= 60;
    let expiry = grant.expires_at;
    crate::auth::store_session_grant(dir, grant).unwrap();

    let watcher = tokio::spawn(watch_sessions(dir.to_owned()));
    let wait_for_lock = || async {
        tokio::time::timeout(Duration::from_secs(10), async {
            while crate::HomeKeyVault::is_unlocked(dir) {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("the idle watcher locks Home");
    };
    wait_for_lock().await;
    let (status, text) = send(dir, "POST", UNLOCK, Some(&owner.home_token), Some(GOOD)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    check_sessions(dir, None);
    assert!(
        crate::HomeKeyVault::is_unlocked(dir),
        "unlock counts as owner activity"
    );
    assert_eq!(load().expires_at, expiry);
    wait_for_lock().await;
    watcher.abort();
}

#[test]
fn wrap_refuses_an_owner_revoked_during_derivation() {
    use crate::home_key_custody::{wrap, HomeKekBackend, Key};
    struct Revoke<'a>(&'a Path, &'a str);
    impl HomeKekBackend for Revoke<'_> {
        fn derive_passphrase_kek(self, _: &[u8; 16]) -> anyhow::Result<Key> {
            crate::auth::revoke_session_grant(self.0, self.1, crate::auth::now_ts())?;
            Ok(Key::new([3; 32]))
        }
    }
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    let owner = passkey_authority(dir);
    let token = super::owner_cli_home_launch_grant(dir, &owner);
    let mut headers = axum::http::HeaderMap::new();
    headers.insert("x-elastos-home-token", token.parse().unwrap());
    let plain = plain_key(dir);
    crate::auth_state_files::write_secret_bytes_atomic(&plain, &[9; 32]).unwrap();
    let authorize = || {
        crate::api::home_lock_gateway::owner_session(dir, &headers, true)
            .map(|session| session.principal_id().to_owned())
    };
    assert!(authorize().is_ok());
    let result = wrap(dir, Revoke(dir, &owner.session_id), authorize);
    assert!(authorize().is_err());
    assert!(result.is_err(), "wrap must recheck the signing session");
    assert!(!plain.with_extension("key.enc").exists());
    assert_eq!(std::fs::read(plain).unwrap(), [9; 32]);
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
    let owner = passkey_authority(dir);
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
    assert!(
        crate::auth::is_auth_session_active(dir, &owner.session_id, crate::auth::now_ts()).unwrap()
    );
    drop(stop_tx);
    task.await.unwrap().unwrap();
    assert!(!crate::HomeKeyVault::is_unlocked(dir));
    assert_eq!(
        crate::auth::load_auth_state(dir)
            .unwrap()
            .audit
            .last()
            .unwrap()
            .event_type,
        "auth.home.locked"
    );
}

const UNLOCK: &str = "/api/auth/home/unlock";
const GOOD: &str = r#"{"passphrase":"test Home passphrase"}"#;

#[tokio::test]
async fn only_owner_can_spend_unlock_attempts_and_changes_are_signed() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    unlock_phrase(dir);
    crate::HomeKeyVault::lock(dir);
    assert_eq!(
        send(dir, "POST", UNLOCK, None, Some(GOOD)).await.0,
        StatusCode::FORBIDDEN
    );
    let owner = passkey_authority(dir);
    let guest = passkey_authority_with_name_role_credential(
        dir,
        Some("Guest"),
        crate::auth::RuntimePrincipalRole::Guest,
        "guest-unlock",
    );
    for token in [None, Some(guest.home_token.as_str())]
        .into_iter()
        .cycle()
        .take(6)
    {
        assert_eq!(
            send(dir, "POST", UNLOCK, token, Some(GOOD)).await.0,
            StatusCode::FORBIDDEN
        );
        assert!(!crate::HomeKeyVault::is_unlocked(dir));
    }
    for (path, body, event) in [
        (UNLOCK, Some(GOOD), "auth.home.unlocked"),
        ("/api/auth/home/lock", None, "auth.home.locked"),
    ] {
        let (status, text) = send(dir, "POST", path, Some(&owner.home_token), body).await;
        assert_eq!(status, StatusCode::OK, "{text}");
        assert_eq!(crate::HomeKeyVault::is_unlocked(dir), body.is_some());
        let state = crate::auth::load_auth_state(dir).unwrap();
        let row = state.audit.last().unwrap();
        assert_eq!(row.event_type, event);
        assert_eq!(row.principal_id.as_ref(), Some(&owner.principal_id));
        assert!(row.signature.is_some());
        crate::auth::verify_auth_audit_chain_ready(dir).unwrap();
    }
}

#[tokio::test]
async fn guest_cannot_keep_home_open_after_last_owner_signs_out() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    unlock_phrase(dir);
    let owner = passkey_authority(dir);
    let _guest = passkey_authority_with_name_role_credential(
        dir,
        Some("Guest"),
        crate::auth::RuntimePrincipalRole::Guest,
        "guest-stays",
    );
    assert_eq!(
        send(
            dir,
            "POST",
            "/api/auth/sessions/sign-out",
            Some(&owner.home_token),
            None
        )
        .await
        .0,
        StatusCode::OK
    );
    assert!(!crate::HomeKeyVault::is_unlocked(dir));
}

#[tokio::test]
async fn wallet_owner_keeps_home_open_until_last_session_revoke() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    unlock_phrase(dir);
    let owner = passkey_authority(dir);
    let grant =
        crate::auth::load_active_session_grant(dir, &owner.session_id, crate::auth::now_ts())
            .unwrap();
    let wallet = crate::auth::wallet_signin::tests::enabled_session_for_actor(dir, &grant);
    let token = super::issue_home_launch_token_for_auth_grant(dir, "home", &wallet).unwrap();
    assert_eq!(
        send(
            dir,
            "POST",
            "/api/auth/sessions/sign-out",
            Some(&owner.home_token),
            None
        )
        .await
        .0,
        StatusCode::OK
    );
    assert!(crate::HomeKeyVault::is_unlocked(dir));
    assert_eq!(
        send(
            dir,
            "POST",
            &format!("/api/auth/sessions/{}/revoke", wallet.session_id),
            Some(&token),
            None
        )
        .await
        .0,
        StatusCode::OK
    );
    assert!(!crate::HomeKeyVault::is_unlocked(dir));
}

#[tokio::test]
async fn failed_unlock_audit_preserves_deferred_startup_for_retry() {
    use crate::home_key_custody::{HomeLockedError, StartupTask};
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    unlock_phrase(dir);
    let owner = passkey_authority(dir);
    crate::HomeKeyVault::lock(dir);
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    crate::HomeKeyVault::run_startup(dir, StartupTask::CommunityProfiles, move |d| {
        if !crate::HomeKeyVault::is_unlocked(d) {
            return Err(HomeLockedError.into());
        }
        count.fetch_add(1, Ordering::SeqCst);
        Ok(())
    })
    .unwrap();
    let observed = dir.to_owned();
    crate::auth_state_files::AUTH_STATE_WRITE_HOOKS
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .insert(
            crate::auth::auth_state_path(dir).unwrap(),
            Box::new(move |_| {
                assert!(!crate::HomeKeyVault::is_unlocked(&observed));
                anyhow::bail!("audit interrupted")
            }),
        );
    let unlock = || send(dir, "POST", UNLOCK, Some(&owner.home_token), Some(GOOD));
    assert_eq!(unlock().await.0, StatusCode::SERVICE_UNAVAILABLE);
    assert!(!crate::HomeKeyVault::is_unlocked(dir));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(unlock().await.0, StatusCode::OK);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    crate::HomeKeyVault::lock(dir);
}

#[tokio::test]
async fn status_only_observes_the_vault() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    unlock_phrase(dir);
    let (status, _) = send(dir, "GET", "/api/auth/home/lock-status", None, None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(crate::HomeKeyVault::is_unlocked(dir));
    crate::HomeKeyVault::lock(dir);
}

#[tokio::test]
async fn signed_cli_grant_operates_the_gateway_vault() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    let owner = passkey_authority(dir);
    let context = super::HomeLaunchTokenContext::for_test(
        owner.principal_id,
        owner.session_id,
        Some(owner.proof_binding_id),
        owner.grant_id,
        crate::auth::PrincipalKind::Human,
    );
    let token = super::issue_home_cli_launch_grant_for_context(dir, &context).unwrap();
    let plain = plain_key(dir);
    crate::auth_state_files::write_secret_bytes_atomic(&plain, &[9; 32]).unwrap();
    for (action, grant, expected) in [
        ("wrap-keys", "unsigned", StatusCode::FORBIDDEN),
        ("wrap-keys", &token, StatusCode::OK),
        ("wrap-keys", &token, StatusCode::OK),
        ("unlock", &token, StatusCode::OK),
        ("lock", &token, StatusCode::OK),
    ] {
        let response = gateway_router(test_state(dir))
            .oneshot(
                axum::http::Request::post(format!("/api/auth/home/{action}"))
                    .header("host", "localhost:61180")
                    .header("x-elastos-home-token", grant)
                    .header("content-type", "application/json")
                    .body(Body::from(GOOD))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), expected, "{action}");
        assert_eq!(crate::HomeKeyVault::is_unlocked(dir), action == "unlock");
        assert_eq!(std::fs::read(&plain).unwrap(), [9u8; 32]);
        if expected.is_success() {
            let status = crate::api::home_lock_gateway::home_lock_status(dir).unwrap();
            if action == "wrap-keys" {
                let auth = crate::auth::load_auth_state(dir).unwrap();
                let event = auth.audit.last().unwrap();
                assert_eq!(event.event_type, "auth.home.keys_wrapped");
                assert!(event.signature.is_some());
                crate::auth::verify_auth_audit_chain_ready(dir).unwrap();
            }
            assert_eq!(status.kek_backend, "passphrase-argon2id");
            assert!(status.legacy_plaintext_keys_present);
        }
    }
}

#[tokio::test]
async fn unsafe_key_permissions_return_service_unavailable() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    unlock_phrase(dir);
    let owner = passkey_authority(dir);
    crate::HomeKeyVault::lock(dir);
    std::fs::set_permissions(
        plain_key(dir).with_extension("key.enc"),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    let (status, text) = send(dir, "POST", UNLOCK, Some(&owner.home_token), Some(GOOD)).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(!text.contains("key.enc"));
    assert!(!crate::HomeKeyVault::is_unlocked(dir));
}

#[tokio::test]
async fn key_status_and_refusals_are_never_cached() {
    let home = tempfile::tempdir().unwrap();
    prepare(home.path());
    for (method, path) in [
        ("GET", "/api/auth/home/lock-status"),
        ("POST", UNLOCK),
        ("POST", "/api/auth/home/lock"),
        ("POST", "/api/auth/home/wrap-keys"),
    ] {
        let response = gateway_router(test_state(home.path()))
            .oneshot(
                test_browser_request("localhost:61180", "http://localhost:61180")
                    .method(method)
                    .uri(path)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.headers().get("cache-control").unwrap(), "no-store");
    }
}

#[tokio::test]
async fn locked_summary_keeps_the_session_and_withholds_protected_layout() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    unlock_phrase(dir);
    let owner = passkey_authority(dir);
    crate::auth::store_test_principal_root_protection(dir, &owner.principal_id);
    let (status, _) = send(
        dir,
        "POST",
        "/api/apps/home/state",
        Some(&owner.home_token),
        Some(r#"{"layout":{"desktopIconsVisible":false}}"#),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    crate::HomeKeyVault::lock(dir);
    let response = gateway_router(test_state(dir))
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/apps/home/summary")
                .header("x-elastos-home-token", &owner.home_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 22)
        .await
        .unwrap();
    let summary: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(summary["authority"]["principal_id"], owner.principal_id);
    assert!(summary["browser_state"]["layout"].is_null());
    assert!(!crate::HomeKeyVault::is_unlocked(dir));
}

#[tokio::test]
async fn owned_frame_attach_requires_the_matching_live_frame_grant() {
    use crate::api::handlers::attach::{attach, AttachRequest, AttachState};
    use axum::{extract::State, response::IntoResponse, Json};
    use elastos_runtime::{primitives::audit::AuditLog, session::SessionRegistry};
    use std::sync::Arc;
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    let owner = passkey_authority(dir);
    let guest = passkey_authority_with_name_role_credential(
        dir,
        Some("Guest"),
        crate::auth::RuntimePrincipalRole::Guest,
        "guest-frame",
    );
    let state = AttachState {
        data_dir: Some(dir.into()),
        session_registry: Arc::new(SessionRegistry::new(Arc::new(AuditLog::new()))),
        secret: "fixture".into(),
        shells: Default::default(),
    };
    let request = |scope: &str, token: &str, principal: &str| {
        attach(
            State(state.clone()),
            Json(AttachRequest {
                secret: state.secret.clone(),
                principal: principal.into(),
                scope: scope.into(),
                home_token: Some(token.into()),
            }),
        )
    };
    for (scope, token, principal) in [
        ("client", guest.home_token.as_str(), ""),
        ("shell", guest.system_token.as_str(), ""),
        (
            "shell",
            guest.home_token.as_str(),
            guest.principal_id.as_str(),
        ),
        ("shell", guest.home_token.as_str(), "person:other"),
        (
            "shell",
            owner.home_token.as_str(),
            guest.principal_id.as_str(),
        ),
    ] {
        assert_eq!(
            request(scope, token, principal)
                .await
                .into_response()
                .status(),
            StatusCode::FORBIDDEN
        );
    }
    let frame = || request("shell", &guest.home_token, "");
    assert_eq!(frame().await.into_response().status(), StatusCode::OK);
    assert_eq!(
        state
            .shells
            .frame_principal(&state.shells.frame_tokens()[0]),
        Some(guest.principal_id.clone())
    );
    assert_eq!(
        send(
            dir,
            "POST",
            "/api/auth/sessions/sign-out",
            Some(&guest.home_token),
            None
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        frame().await.into_response().status(),
        StatusCode::FORBIDDEN
    );
}

/// Owner unlock (`HomeKeyVault::open` with a session check) is the path
/// `POST /api/auth/home/unlock` takes after it has seen an envelope. If that
/// envelope is gone before the directory lock, unlock must not wrap plaintext
/// or mint a new envelope.
#[tokio::test]
async fn gateway_unlock_refuses_to_mint_or_wrap_when_the_envelope_is_absent() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    let plain = plain_key(dir);
    crate::auth_state_files::ensure_regular_auth_parent(dir, plain.parent().unwrap()).unwrap();
    let enc = plain.with_extension("key.enc");
    let open = |dir: &Path| {
        crate::HomeKeyVault::open(
            dir,
            Zeroizing::new(PHRASE.to_string()),
            Some(&|| Ok("auth:owner-session".to_string())),
        )
    };
    crate::auth_state_files::write_secret_bytes_atomic(&plain, &[9u8; 32]).unwrap();
    let error = open(dir).unwrap_err();
    assert_eq!(
        error.to_string(),
        "Run elastos security wrap-keys to wrap this Home's recovery key."
    );
    assert!(!enc.exists(), "owner unlock wrote a wrapped key");
    assert_eq!(std::fs::read(&plain).unwrap(), [9u8; 32]);
    assert!(!crate::HomeKeyVault::is_unlocked(dir));

    std::fs::remove_file(&plain).unwrap();
    let error = open(dir).unwrap_err();
    assert_eq!(error.to_string(), "This Home has no wrapped recovery key");
    assert!(!enc.exists(), "owner unlock minted a wrapped key");
    assert!(!plain.exists(), "owner unlock created a plaintext key");
    assert!(!crate::HomeKeyVault::is_unlocked(dir));

    crate::auth_state_files::write_secret_bytes_atomic(&plain, &[9u8; 32]).unwrap();
    unlock_phrase(dir);
    crate::HomeKeyVault::lock(dir);
    assert!(enc.exists());
    open(dir).unwrap();
    assert!(crate::HomeKeyVault::is_unlocked(dir));
    assert_eq!(std::fs::read(&plain).unwrap(), [9u8; 32]);
    crate::HomeKeyVault::lock(dir);
}

#[test]
fn shutdown_waits_for_a_detached_unlock_before_the_final_lock() {
    // Keep the only blocking thread busy until the request future is gone.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    let _entered = runtime.enter();
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    unlock_phrase(dir);
    let owner = passkey_authority(dir);
    crate::HomeKeyVault::lock(dir);
    let tasks = crate::api::home_lock_gateway::KeyTasks::default();
    let app = super::super::gateway_routes(
        test_state(dir),
        "http://localhost:61180".into(),
        tasks.clone(),
    );
    let request = test_browser_request("localhost:61180", "http://localhost:61180")
        .method("POST")
        .uri(UNLOCK)
        .header("x-elastos-home-token", &owner.home_token)
        .header("content-type", "application/json")
        .body(Body::from(GOOD))
        .unwrap();

    runtime.block_on(async {
        let (release, held) = tokio::sync::oneshot::channel();
        let blocker = tokio::task::spawn_blocking(move || held.blocking_recv().unwrap());
        {
            let mut request = Box::pin(app.oneshot(request));
            assert!(futures_util::poll!(&mut request).is_pending());
        }
        let mut shutdown = Box::pin(tasks.lock_on_shutdown(dir));
        let finished_early = futures_util::poll!(&mut shutdown).is_ready();
        release.send(()).unwrap();
        blocker.await.unwrap();
        if !finished_early {
            shutdown.await;
        }
        // A barrier on the same single worker also settles the old implementation.
        tokio::task::spawn_blocking(|| ()).await.unwrap();
        let audit = crate::auth::load_auth_state(dir).unwrap().audit;
        assert!(
            !crate::HomeKeyVault::is_unlocked(dir),
            "late unlock survived shutdown"
        );
        assert_eq!(audit[audit.len() - 2].event_type, "auth.home.unlocked");
        assert_eq!(audit.last().unwrap().event_type, "auth.home.locked");
        assert!(!finished_early);
        crate::auth::verify_auth_audit_chain_ready(dir).unwrap();
    });
}

#[tokio::test]
async fn lock_status_matches_archive_reads_and_fails_closed_for_unsupported_keys() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    let plain = plain_key(dir);
    let enc = plain.with_extension("key.enc");
    crate::auth_state_files::ensure_regular_auth_parent(dir, plain.parent().unwrap()).unwrap();
    for (backend, legacy, locked) in [
        ("none", false, false),
        ("legacy-plaintext", true, false),
        ("unsupported", true, true),
    ] {
        if backend == "legacy-plaintext" {
            crate::auth_state_files::write_secret_bytes_atomic(&plain, &[9; 32]).unwrap();
        } else if backend == "unsupported" {
            crate::auth_state_files::write_secret_bytes_atomic(&enc, b"unsupported").unwrap();
        }
        let (status, body) = send(dir, "GET", "/api/auth/home/lock-status", None, None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&body).unwrap(),
            serde_json::json!({
                "locked": locked, "kek_backend": backend, "legacy_plaintext_keys_present": legacy
            })
        );
        assert_eq!(
            crate::auth::reads::archive_key_state(dir).unwrap().locked,
            locked
        );
    }
}

#[tokio::test]
async fn unsupported_envelope_never_reports_an_open_home() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    unlock_phrase(dir);
    let enc = plain_key(dir).with_extension("key.enc");
    let original = enc.with_extension("original");
    std::fs::rename(&enc, &original).unwrap();
    std::os::unix::fs::symlink(&original, &enc).unwrap();
    let (status, body) = send(dir, "GET", "/api/auth/home/lock-status", None, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let value: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(value["kek_backend"], "unsupported");
    assert_eq!(value["locked"], true);
    assert!(crate::HomeKeyVault::is_unlocked(dir), "status is read-only");
    crate::HomeKeyVault::lock(dir);
}

#[tokio::test]
async fn owner_lock_writes_the_audit_off_the_async_worker() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    unlock_phrase(dir);
    let owner = passkey_authority(dir);
    let (writer, mut observed) = tokio::sync::oneshot::channel();
    crate::auth_state_files::AUTH_STATE_WRITE_HOOKS
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .insert(
            crate::auth::auth_state_path(dir).unwrap(),
            Box::new(move |_| {
                writer.send(std::thread::current().id()).unwrap();
                Ok(())
            }),
        );
    let (status, body) = send(
        dir,
        "POST",
        "/api/auth/home/lock",
        Some(&owner.home_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!crate::HomeKeyVault::is_unlocked(dir));
    assert_ne!(observed.try_recv().unwrap(), std::thread::current().id());
}

#[tokio::test]
async fn owner_lock_keeps_the_vault_closed_if_the_audit_write_fails() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    unlock_phrase(dir);
    let owner = passkey_authority(dir);
    crate::auth_state_files::AUTH_STATE_WRITE_HOOKS
        .get_or_init(Default::default)
        .lock()
        .unwrap()
        .insert(
            crate::auth::auth_state_path(dir).unwrap(),
            Box::new(|_| anyhow::bail!("audit interrupted")),
        );
    let (status, body) = send(
        dir,
        "POST",
        "/api/auth/home/lock",
        Some(&owner.home_token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body, "Home locked, but its audit record could not be saved");
    assert!(crate::api::home_lock_gateway::is_displayable_home_lock_error(&body));
    assert!(!crate::HomeKeyVault::is_unlocked(dir));
}

#[tokio::test]
async fn stopped_gateway_refuses_all_key_changes_without_touching_the_next_vault() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    let owner = passkey_authority(dir);
    let token = super::owner_cli_home_launch_grant(dir, &owner);
    let plain = plain_key(dir);
    crate::auth_state_files::write_secret_bytes_atomic(&plain, &[9; 32]).unwrap();
    let tasks = crate::api::home_lock_gateway::KeyTasks::default();
    let app = super::super::gateway_routes(
        test_state(dir),
        "http://localhost:61180".into(),
        tasks.clone(),
    );
    tasks.lock_on_shutdown(dir).await;
    let before = crate::auth::load_auth_state(dir).unwrap().audit.len();
    for action in ["wrap-keys", "lock", "unlock"] {
        if action == "lock" {
            assert!(!plain.with_extension("key.enc").exists());
            unlock_phrase(dir);
        }
        let response = app
            .clone()
            .oneshot(
                axum::http::Request::post(format!("/api/auth/home/{action}"))
                    .header("host", "localhost:61180")
                    .header("x-elastos-home-token", &token)
                    .header("content-type", "application/json")
                    .body(Body::from(GOOD))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::SERVICE_UNAVAILABLE,
            "{action}"
        );
        let body = axum::body::to_bytes(response.into_body(), 256)
            .await
            .unwrap();
        assert_eq!(body, "The Home gateway is shutting down");
        assert!(
            crate::api::home_lock_gateway::is_displayable_home_lock_error(
                std::str::from_utf8(&body).unwrap()
            )
        );
        assert_eq!(
            crate::auth::load_auth_state(dir).unwrap().audit.len(),
            before
        );
    }
    assert!(crate::HomeKeyVault::is_unlocked(dir));
    crate::HomeKeyVault::lock(dir);
}

#[tokio::test]
async fn wire_u10_browser_wrap_requires_the_owner_passkey() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    let owner = passkey_authority(dir);
    let plain = plain_key(dir);
    crate::auth_state_files::write_secret_bytes_atomic(&plain, &[9; 32]).unwrap();
    let wrap = "/api/auth/home/wrap-keys";
    let (status, body) = send(dir, "POST", wrap, Some(&owner.home_token), Some(GOOD)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(plain.with_extension("key.enc").is_file());
    assert!(!crate::HomeKeyVault::is_unlocked(dir));
}

#[tokio::test]
async fn wire_u10_lock_and_last_sign_out_stop_the_resident() {
    use crate::runtime::tests::{people_runtime, wait_v2_status};
    for action in ["/api/auth/home/lock", "/api/auth/sessions/sign-out"] {
        let (runtime, home) = people_runtime().await;
        let runtime = std::sync::Arc::new(runtime);
        let dir = home.path();
        prepare(dir);
        unlock_phrase(dir);
        let owner = passkey_authority(dir);
        let folder = dir.join("people");
        let person = crate::resource_bridge::BridgePrincipal::for_test(&owner.principal_id);
        let id = runtime
            .start_local_with_signer(&folder, vec![], Some(person), Some("people"), None)
            .await
            .unwrap()
            .0
            .id;
        assert_eq!(
            wait_v2_status(&runtime, id.as_str(), true).await.status,
            "running"
        );
        crate::api::agent_plane::plant_retiring_runtime(dir, runtime.clone());
        let (status, text) = send(dir, "POST", action, Some(&owner.home_token), None).await;
        let row = runtime.get_capsule(id.as_str()).await.unwrap();
        runtime.stop_capsule_by_id(id.as_str()).await.unwrap();
        crate::api::agent_plane::release_idle_retiring(dir).await;
        assert_eq!(status, StatusCode::OK, "{text}");
        assert_eq!(row.status, "stopped", "{action}");
        assert_eq!(row.cause.as_deref(), Some("stopped: Home locked"));
        assert!(!crate::HomeKeyVault::is_unlocked(dir));
    }
}

#[tokio::test]
async fn wire_u10_unconfirmed_stop_stays_locked_and_refuses_launch() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    unlock_phrase(dir);
    let owner = passkey_authority(dir);
    std::fs::write(crate::runtime_control::home_runtime_coord_path(dir), b"{}").unwrap();
    let token = Some(owner.home_token.as_str());
    let (status, text) = send(dir, "POST", "/api/auth/home/lock", token, None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        text,
        "Home locked, but Runtime could not confirm that all apps stopped."
    );
    assert!(!crate::HomeKeyVault::is_unlocked(dir));
    for uri in [
        "/api/apps/home/launch",
        "/api/home/launch/content",
        "/api/apps/home/launch/open",
        "/api/apps/home/launch/resident",
    ] {
        let (status, text) = send(dir, "POST", uri, token, Some(r#"{"target":"people"}"#)).await;
        assert_eq!(status, StatusCode::LOCKED, "{uri} {text}");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&text).unwrap()["code"],
            "home_locked"
        );
    }
}
