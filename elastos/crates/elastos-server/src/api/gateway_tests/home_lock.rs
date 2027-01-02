use super::{
    gateway_router, passkey_authority, passkey_authority_with_name,
    passkey_authority_with_name_role_credential, test_browser_request, test_state,
    wallet_test_state,
};
use crate::api::gateway::KeyCommand;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use serde_json::json;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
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

// Model a pre-migration Home. The production writer only accepts wrapped keys.
fn seed_legacy_key(path: &Path) {
    use std::io::Write;
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    crate::auth_state_files::open_new_secret_file(path)
        .unwrap()
        .write_all(&[9; 32])
        .unwrap();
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
    let bytes = axum::body::to_bytes(response.into_body(), 1 << 22)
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
        let (status, text) = send(dir, "POST", UNLOCK, Some(&owner.home_token), Some(body)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        // Page and terminal show this sentence, so it names the way back.
        assert_eq!(
            text,
            "Home unlock failed. If the passphrase is lost, Home cannot reset it. Stop Home and give its data folder (usually ~/Library/Application Support/elastos on a Mac, ~/.local/share/elastos on Linux) and the program ~/.local/bin/elastos other names. Then run the install command again and choose “I already have a Home” with your Recovery Kit."
        );
        assert!(crate::api::home_lock_gateway::is_displayable_home_lock_error(&text));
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
    seed_legacy_key(&plain);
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
    assert!(!crate::HomeKeyVault::is_unlocked(dir));
    assert_eq!(std::fs::read(&plain).unwrap(), [9; 32]);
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
    assert!(!crate::HomeKeyVault::is_unlocked(dir));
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
    assert_eq!(value.as_object().unwrap().len(), 5);
    let since_lock = || {
        crate::api::home_lock_gateway::home_lock_status(dir)
            .unwrap()
            .since_lock
            .expect("a Home always says it")
    };
    let first = since_lock();
    assert_eq!(value["since_lock"], first, "it stays while Home is open");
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
    // A page that was away learns of this lock also after Home is open again.
    let second = since_lock();
    assert_ne!(second, first);
    crate::HomeKeyVault::lock(dir);
    assert_eq!(since_lock(), second, "a closed Home has nothing to lock");
    unlock_phrase(dir);
    assert_eq!(since_lock(), second);
    let mut grant = crate::auth::reads::load_active_session_grant(
        dir,
        &owner.session_id,
        crate::auth::now_ts(),
    )
    .unwrap();
    grant.expires_at = crate::auth::now_ts();
    crate::auth::store_session_grant(dir, grant).unwrap();
    let idle = tokio::spawn(crate::home_key_custody::watch_sessions(
        dir.to_owned(),
        None,
    ));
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
    use crate::home_key_custody::watch_sessions;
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

    let watcher = tokio::spawn(watch_sessions(dir.to_owned(), None));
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
    crate::wallet_key_custody::lock_if_idle(dir, None, None)
        .await
        .unwrap();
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
    let command = KeyCommand::WrapKeys {
        without_recovery_kit: true,
        recovery_kit_saved: false,
    };
    let token = super::owner_key_command_grant(dir, &owner, command);
    let mut headers = axum::http::HeaderMap::new();
    headers.insert("x-elastos-home-token", token.parse().unwrap());
    let plain = plain_key(dir);
    seed_legacy_key(&plain);
    let authorize = || {
        crate::api::home_lock_gateway::owner_session(dir, &headers, true)
            .map(|session| session.principal_id().to_owned())
    };
    assert!(authorize().is_ok());
    let result = wrap(dir, Revoke(dir, &owner.session_id), authorize);
    assert!(authorize().is_err());
    assert!(result.is_err(), "wrap must recheck the signing session");
    assert!(!crate::HomeKeyVault::is_unlocked(dir));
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
    // Home's socket is open from here on: nobody else can take its port.
    let bound = super::super::gateway_server::bind_gateway("127.0.0.1:0")
        .await
        .unwrap();
    let addr = bound.addr.clone();
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let task_data = dir.to_path_buf();
    let task = tokio::spawn(async move {
        super::super::gateway_server::serve_gateway(
            bound,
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
const WITHOUT_KIT: &str = r#"{"passphrase":"test Home passphrase","without_recovery_kit":true}"#;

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

/// The page of a locked Home asks an owner for the passphrase, and tells a
/// guest whom to ask. It learns from the renewal which of the two is there.
#[tokio::test]
async fn a_locked_home_tells_its_page_who_is_signed_in() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    unlock_phrase(dir);
    let owner = passkey_authority(dir);
    let guest = passkey_authority_with_name_role_credential(
        dir,
        Some("Guest"),
        crate::auth::RuntimePrincipalRole::Guest,
        "guest-on-a-locked-home",
    );
    crate::HomeKeyVault::lock(dir);
    for (person, role) in [(&owner, "admin"), (&guest, "guest")] {
        let token = Some(person.home_token.as_str());
        let (status, text) = send(dir, "POST", "/api/auth/sessions/refresh", token, None).await;
        assert_eq!(status, StatusCode::OK, "{text}");
        let session: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(session["role"], role);
    }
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
    let plain = plain_key(dir);
    seed_legacy_key(&plain);
    // The owner approves each command for itself.
    for (action, approved, expected) in [
        ("wrap-keys", false, StatusCode::FORBIDDEN),
        ("wrap-keys", true, StatusCode::OK),
        ("wrap-keys", true, StatusCode::UNPROCESSABLE_ENTITY),
        ("wrap-keys", true, StatusCode::OK),
        ("unlock", true, StatusCode::OK),
        ("lock", true, StatusCode::OK),
    ] {
        let command = match action {
            "unlock" => KeyCommand::Unlock,
            "lock" => KeyCommand::Lock,
            _ => KeyCommand::WrapKeys {
                without_recovery_kit: true,
                recovery_kit_saved: false,
            },
        };
        let grant = match approved {
            true => super::owner_key_command_grant(dir, &owner, command),
            false => "unsigned".to_string(),
        };
        let response = gateway_router(test_state(dir))
            .oneshot(
                axum::http::Request::post(format!("/api/auth/home/{action}"))
                    .header("host", "localhost:61180")
                    .header("x-elastos-home-token", grant)
                    .header("content-type", "application/json")
                    .body(Body::from(if action == "wrap-keys" {
                        WITHOUT_KIT
                    } else {
                        GOOD
                    }))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), expected, "{action}");
        assert_eq!(crate::HomeKeyVault::is_unlocked(dir), action == "unlock");
        if expected == StatusCode::FORBIDDEN {
            assert_eq!(std::fs::read(&plain).unwrap(), [9; 32]);
            assert!(!plain.with_extension("key.enc").exists());
            continue;
        }
        assert!(!plain.try_exists().unwrap());
        assert!(plain.with_extension("key.enc").is_file());
        if expected == StatusCode::UNPROCESSABLE_ENTITY {
            let body = axum::body::to_bytes(response.into_body(), 256)
                .await
                .unwrap();
            assert_eq!(body, "This Home has no plaintext recovery key to wrap");
            // Repeat the signed wrap with a restored copy beside the envelope.
            seed_legacy_key(&plain);
            continue;
        }
        if action == "unlock" {
            assert_eq!(
                crate::HomeKeyVault::archive_key(dir).unwrap().as_ref(),
                &[9; 32]
            );
        }
        if expected.is_success() {
            let status = crate::api::home_lock_gateway::home_lock_status(dir).unwrap();
            if action == "wrap-keys" {
                let auth = crate::auth::load_auth_state(dir).unwrap();
                // Home opens once to move the wallet key, and closes again.
                let last = &auth.audit[auth.audit.len() - 3..];
                let types: Vec<_> = last.iter().map(|event| &event.event_type).collect();
                assert_eq!(
                    types,
                    [
                        "auth.home.keys_wrapped",
                        "auth.home.unlocked",
                        "auth.home.locked"
                    ]
                );
                assert!(last.iter().all(|event| event.signature.is_some()));
                crate::auth::verify_auth_audit_chain_ready(dir).unwrap();
            }
            assert_eq!(status.kek_backend, "passphrase-argon2id");
            assert_eq!(status.locked, action != "unlock");
            assert!(!status.legacy_plaintext_keys_present);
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
async fn a_locked_home_refuses_its_state_and_keeps_the_session() {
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
    let token = Some(owner.home_token.as_str());
    let change = Some(r#"{"layout":{"desktopIconsVisible":true}}"#);
    for (method, path, body) in [
        ("GET", "/api/apps/home/summary", None),
        ("GET", "/api/apps/home/state", None),
        ("POST", "/api/apps/home/state", change),
        ("GET", "/api/apps/home/events", None),
        ("POST", "/api/apps/home/appearance/preferences", change),
        ("GET", "/api/apps/people/summary", None),
        ("POST", "/api/provider/object/list", change),
        ("GET", "/api/apps/a-later-app/anything", None),
    ] {
        let (status, text) = send(dir, method, path, token, body).await;
        // A route may refuse the caller before it reaches the lock.
        assert!(
            matches!(status, StatusCode::LOCKED | StatusCode::FORBIDDEN),
            "{path} {status}"
        );
        assert!(!text.contains(&owner.principal_id), "{path} {text}");
    }
    let (status, text) = send(dir, "GET", "/api/apps/home/summary", token, None).await;
    assert_eq!(status, StatusCode::LOCKED);
    assert!(text.contains("home_locked"), "{text}");
    assert!(!crate::HomeKeyVault::is_unlocked(dir));
    // The same session opens the same state once Home is unlocked.
    unlock_phrase(dir);
    let (status, text) = send(dir, "GET", "/api/apps/home/summary", token, None).await;
    assert_eq!(status, StatusCode::OK);
    let summary: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(summary["authority"]["principal_id"], owner.principal_id);
    assert_eq!(
        summary["browser_state"]["layout"]["desktopIconsVisible"],
        false
    );
    crate::HomeKeyVault::lock(dir);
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
                app: None,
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
        crate::HomeKeyVault::open(dir, Zeroizing::new(PHRASE.to_string()), || {
            Ok("auth:owner-session".to_string())
        })
    };
    seed_legacy_key(&plain);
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

    seed_legacy_key(&plain);
    unlock_phrase(dir);
    crate::HomeKeyVault::lock(dir);
    assert!(enc.exists());
    open(dir).unwrap();
    assert!(crate::HomeKeyVault::is_unlocked(dir));
    assert_eq!(
        crate::HomeKeyVault::archive_key(dir).unwrap().as_ref(),
        &[9; 32]
    );
    assert!(!plain.try_exists().unwrap());
    crate::HomeKeyVault::lock(dir);
}

/// The audit record alone also says that a passphrase was in use, and the owner
/// reads what is missing on the page and at every try.
#[tokio::test]
async fn the_owner_reads_which_key_file_is_missing() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    unlock_phrase(dir);
    crate::HomeKeyVault::lock(dir);
    let owner = passkey_authority(dir);
    let token = Some(owner.home_token.as_str());
    let (status, text) = send(dir, "POST", UNLOCK, token, Some(GOOD)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    crate::HomeKeyVault::lock(dir);
    let plain = plain_key(dir);
    let enc = plain.with_extension("key.enc");
    std::fs::remove_file(&enc).unwrap();
    std::fs::remove_dir_all(dir.join("ElastOS/SystemServices/Wallet")).unwrap();
    seed_legacy_key(&plain);
    let lost = crate::auth::archive_custody::KEY_LOST;
    let (status, text) = send(dir, "GET", "/api/auth/home/lock-status", None, None).await;
    assert_eq!(
        (status, text.as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, lost)
    );
    for path in [UNLOCK, "/api/auth/home/wrap-keys"] {
        let (status, text) = send(dir, "POST", path, token, Some(GOOD)).await;
        assert_eq!(
            (status, text.as_str()),
            (StatusCode::CONFLICT, lost),
            "{path}"
        );
    }
    let (status, _) = send(dir, "GET", "/api/apps/home/summary", token, None).await;
    assert_eq!(status, StatusCode::LOCKED);
    assert!(!enc.exists() && plain.exists());
}

/// The key file goes while Home is open. Somebody can still lock it from another browser,
/// and a page that holds a kit for that very case hears of it in the refusal.
#[tokio::test]
async fn a_home_that_lost_its_key_names_its_last_lock_in_the_refusal() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    let owner = passkey_authority(dir);
    let token = Some(owner.home_token.as_str());
    for action in ["wrap-keys", "unlock"] {
        let uri = format!("/api/auth/home/{action}");
        let (status, text) = send(dir, "POST", &uri, token, Some(GOOD)).await;
        assert_eq!(status, StatusCode::OK, "{text}");
    }
    let refusal = async || {
        let request = test_browser_request("localhost:61180", "http://localhost:61180")
            .uri("/api/auth/home/lock-status")
            .body(Body::empty())
            .unwrap();
        let response = gateway_router(test_state(dir)).oneshot(request).await;
        let response = response.unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let last = response.headers()["x-elastos-since-lock"].to_str().unwrap();
        last.parse::<u32>().unwrap()
    };
    let (_, text) = send(dir, "GET", "/api/auth/home/lock-status", None, None).await;
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    std::fs::remove_file(plain_key(dir).with_extension("key.enc")).unwrap();
    let (_, text) = send(dir, "GET", "/api/auth/home/lock-status", None, None).await;
    assert_eq!(text, crate::auth::archive_custody::KEY_LOST);
    let first = refusal().await;
    assert_eq!(value["since_lock"], first, "nobody locked Home");
    assert_eq!(refusal().await, first);
    assert!(crate::HomeKeyVault::is_unlocked(dir));
    send(dir, "POST", "/api/auth/home/lock", token, None).await;
    assert!(!crate::HomeKeyVault::is_unlocked(dir));
    assert_ne!(refusal().await, first);
}

pub(super) fn one_worker() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap()
}

/// Send the owner's unlock and go away. On [`one_worker`] the only blocking
/// thread is busy until the caller releases it, so the change starts after that.
async fn unlock_and_leave(
    dir: &Path,
    token: &str,
    tasks: &crate::api::home_lock_gateway::KeyTasks,
) -> (
    tokio::sync::oneshot::Sender<()>,
    tokio::task::JoinHandle<()>,
) {
    let (app, _) = super::super::gateway_routes(
        test_state(dir),
        "http://localhost:61180".into(),
        tasks.clone(),
    );
    let request = test_browser_request("localhost:61180", "http://localhost:61180")
        .method("POST")
        .uri(UNLOCK)
        .header("x-elastos-home-token", token)
        .header("content-type", "application/json")
        .body(Body::from(GOOD))
        .unwrap();
    let slots = crate::wallet_key_custody::KDF
        .acquire_many(2)
        .await
        .unwrap();
    let (release, held) = tokio::sync::oneshot::channel();
    let blocker = tokio::task::spawn_blocking(move || held.blocking_recv().unwrap());
    use crate::api::home_lock_gateway::test_hooks::{admitted, detach};
    detach(app.oneshot(request), slots, || admitted(tasks)).await;
    (release, blocker)
}

#[test]
fn shutdown_waits_for_a_detached_unlock_before_the_final_lock() {
    let runtime = one_worker();
    let _entered = runtime.enter();
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    unlock_phrase(dir);
    let owner = passkey_authority(dir);
    crate::HomeKeyVault::lock(dir);
    let tasks = crate::api::home_lock_gateway::KeyTasks::default();
    runtime.block_on(async {
        let (release, blocker) = unlock_and_leave(dir, &owner.home_token, &tasks).await;
        let mut shutdown = Box::pin(tasks.lock_on_shutdown(dir, None));
        let finished_early = futures_util::poll!(&mut shutdown).is_ready();
        release.send(()).unwrap();
        blocker.await.unwrap();
        if !finished_early {
            shutdown.await.unwrap();
        }
        // A barrier on the same single worker also settles the old implementation.
        tokio::task::spawn_blocking(|| ()).await.unwrap();
        let audit = crate::auth::load_auth_state(dir).unwrap().audit;
        assert!(
            !crate::HomeKeyVault::is_unlocked(dir),
            "late unlock survived shutdown"
        );
        let events: Vec<_> = audit.iter().map(|row| row.event_type.as_str()).collect();
        assert!(
            events.ends_with(&["auth.home.unlocked", "auth.home.locked"]),
            "the unlock and then the final lock: {events:?}"
        );
        assert!(!finished_early);
        crate::auth::verify_auth_audit_chain_ready(dir).unwrap();
    });
}

/// The owner closed the page before the unlock began: a stopped protection run
/// waits as it is, and the next unlock finishes it.
#[test]
fn an_owner_unlock_that_nobody_waits_for_leaves_a_stopped_run() {
    let runtime = one_worker();
    let _entered = runtime.enter();
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    unlock_phrase(dir);
    let owner = passkey_authority(dir);
    crate::HomeKeyVault::lock(dir);
    let note = crate::auth::auth_state_path(dir)
        .unwrap()
        .with_file_name("principal-root-protection-started");
    std::fs::write(&note, b"").unwrap();
    runtime.block_on(async {
        let tasks = crate::api::home_lock_gateway::KeyTasks::default();
        let (release, blocker) = unlock_and_leave(dir, &owner.home_token, &tasks).await;
        release.send(()).unwrap();
        blocker.await.unwrap();
        // The same single worker comes to this after the unlock.
        tokio::task::spawn_blocking(|| ()).await.unwrap();
        assert!(!crate::HomeKeyVault::is_unlocked(dir));
        assert!(note.exists(), "nobody waited for this unlock");
        let (status, text) = send(dir, "POST", UNLOCK, Some(&owner.home_token), Some(GOOD)).await;
        assert_eq!(status, StatusCode::OK, "{text}");
        assert!(!note.exists());
        crate::HomeKeyVault::lock(dir);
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
            seed_legacy_key(&plain);
        } else if backend == "unsupported" {
            crate::auth_state_files::write_secret_bytes_atomic(&enc, b"unsupported").unwrap();
        }
        let (status, body) = send(dir, "GET", "/api/auth/home/lock-status", None, None).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&body).unwrap(),
            serde_json::json!({
                "locked": locked, "kek_backend": backend,
                "legacy_plaintext_keys_present": legacy, "later": false,
                "since_lock": crate::api::home_lock_gateway::home_lock_status(dir).unwrap().since_lock
            })
        );
        let state = crate::auth::reads::archive_key_state(dir);
        if backend == "unsupported" {
            let error = state.err().expect("invalid envelope must refuse reads");
            assert!(error.is::<crate::home_key_custody::CustodyError>());
            assert_eq!(error.to_string(), "invalid wrapped key");
        } else {
            assert_eq!(state.unwrap().locked, locked);
        }
        assert!(!crate::HomeKeyVault::is_unlocked(dir));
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
    let plain = plain_key(dir);
    seed_legacy_key(&plain);
    let wrap = KeyCommand::WrapKeys {
        without_recovery_kit: false,
        recovery_kit_saved: false,
    };
    let approved = |command| super::owner_key_command_grant(dir, &owner, command);
    let commands = [
        ("wrap-keys", approved(wrap)),
        ("lock", approved(KeyCommand::Lock)),
        ("unlock", approved(KeyCommand::Unlock)),
    ];
    let tasks = crate::api::home_lock_gateway::KeyTasks::default();
    let (app, _) = super::super::gateway_routes(
        test_state(dir),
        "http://localhost:61180".into(),
        tasks.clone(),
    );
    tasks.lock_on_shutdown(dir, None).await.unwrap();
    let before = crate::auth::load_auth_state(dir).unwrap().audit.len();
    for (action, token) in commands {
        if action == "lock" {
            assert!(!plain.with_extension("key.enc").exists());
            assert_eq!(std::fs::read(&plain).unwrap(), [9; 32]);
            assert!(!crate::HomeKeyVault::is_unlocked(dir));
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
        assert_eq!(crate::HomeKeyVault::is_unlocked(dir), action != "wrap-keys");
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
    seed_legacy_key(&plain);
    let wrap = "/api/auth/home/wrap-keys";
    let (status, body) = send(
        dir,
        "POST",
        wrap,
        Some(&owner.home_token),
        Some(WITHOUT_KIT),
    )
    .await;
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

#[tokio::test]
async fn browser_setup_gives_a_new_home_its_first_key() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    let owner = passkey_authority(dir);
    let token = Some(owner.home_token.as_str());
    let enc = plain_key(dir).with_extension("key.enc");
    let post = |action: &'static str| send(dir, "POST", action, token, Some(GOOD));
    let (status, _) = post("/api/auth/home/unlock").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(!enc.exists(), "unlock made a key");
    let (status, text) = post("/api/auth/home/wrap-keys").await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(enc.is_file() && !plain_key(dir).exists());
    assert!(!crate::HomeKeyVault::is_unlocked(dir));
    let first = std::fs::read(&enc).unwrap();
    let (status, text) = post("/api/auth/home/wrap-keys").await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{text}");
    assert_eq!(std::fs::read(&enc).unwrap(), first);
    let (status, text) = post("/api/auth/home/unlock").await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(crate::HomeKeyVault::is_unlocked(dir));
    crate::HomeKeyVault::lock(dir);
}

/// A new Home has nothing to lock yet, so from its owner's sign-in on it starts
/// an app for its owner, and for nobody else. The passphrase ends that app, and
/// from then on a start needs the passphrase too.
#[tokio::test]
async fn before_its_passphrase_a_home_starts_an_app_for_its_owner_without_the_page() {
    use crate::runtime::tests::{connected_people_runtime, wait_v2_status};
    let (runtime, home, _providers) = connected_people_runtime().await;
    let runtime = Arc::new(runtime);
    let dir = home.path();
    prepare(dir);
    let owner = passkey_authority(dir);
    let token = Some(owner.home_token.as_str());
    assert!(!crate::home_key_custody::has_passphrase(dir));
    let launch = |token| {
        let body = Some(r#"{"target":"people"}"#);
        send(dir, "POST", "/api/apps/home/launch", token, body)
    };
    assert_eq!(launch(None).await.0, StatusCode::FORBIDDEN);
    let (status, text) = launch(token).await;
    assert!(
        status != StatusCode::FORBIDDEN && status != StatusCode::LOCKED,
        "{status} {text}"
    );

    let folder = dir.join("people");
    let person = || crate::resource_bridge::BridgePrincipal::for_test(&owner.principal_id);
    let start =
        || runtime.start_local_with_signer(&folder, vec![], Some(person()), Some("people"), None);
    let id = start().await.unwrap().0.id;
    let row = wait_v2_status(&runtime, id.as_str(), true).await;
    assert_eq!(row.status, "running");
    assert!(!plain_key(dir).exists(), "the start left a readable key");

    crate::api::agent_plane::plant_retiring_runtime(dir, runtime.clone());
    let (status, text) = send(dir, "POST", "/api/auth/home/wrap-keys", token, Some(GOOD)).await;
    let row = runtime.get_capsule(id.as_str()).await.unwrap();
    runtime.stop_capsule_by_id(id.as_str()).await.unwrap();
    crate::api::agent_plane::release_idle_retiring(dir).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(row.cause.as_deref(), Some("stopped: Home locked"));
    assert!(start()
        .await
        .is_err_and(|error| error.to_string().contains("home_locked")));
    assert_eq!(launch(token).await.0, StatusCode::LOCKED);
}

#[tokio::test]
async fn a_locked_home_refuses_an_app_start_inside_the_runtime() {
    let (runtime, home, _providers) = crate::runtime::tests::connected_people_runtime().await;
    let dir = home.path();
    prepare(dir);
    unlock_phrase(dir);
    let folder = dir.join("people");
    let person = || crate::resource_bridge::BridgePrincipal::for_test("person:local:owner");
    let start =
        || runtime.start_local_with_signer(&folder, vec![], Some(person()), Some("people"), None);
    crate::HomeKeyVault::lock(dir);
    let refused = start().await.err().unwrap().to_string();
    assert!(refused.contains("home_locked"), "{refused}");
    assert!(runtime.list_capsules().await.is_empty());
    unlock_phrase(dir);
    let id = start().await.unwrap().0.id;
    assert!(runtime.lock_active_home_state().await);
    let row = runtime.get_capsule(id.as_str()).await.unwrap();
    assert_eq!(row.cause.as_deref(), Some("stopped: Home locked"));
    crate::HomeKeyVault::lock(dir);
}

/// The key file is gone while Home runs. A lock still looks after the apps.
#[tokio::test]
async fn a_lock_without_its_key_file_still_stops_the_apps() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    let owner = passkey_authority(dir);
    let token = Some(owner.home_token.as_str());
    for action in ["wrap-keys", "unlock"] {
        let uri = format!("/api/auth/home/{action}");
        let (status, text) = send(dir, "POST", &uri, token, Some(GOOD)).await;
        assert_eq!(status, StatusCode::OK, "{text}");
    }
    std::fs::remove_file(plain_key(dir).with_extension("key.enc")).unwrap();
    let coords = crate::runtime_control::home_runtime_coord_path(dir);
    std::fs::write(&coords, b"{}").unwrap();
    let (status, text) = send(dir, "POST", "/api/auth/home/lock", token, None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{text}");
    assert!(text.contains("all apps stopped"), "{text}");
    assert!(!crate::HomeKeyVault::is_unlocked(dir));
}

/// The owner opens Home before an unfinished lock has held. Nothing of it is
/// left for the next lock.
#[tokio::test]
async fn an_unlock_ends_an_unfinished_lock() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    unlock_phrase(dir);
    let owner = passkey_authority(dir);
    let coords = crate::runtime_control::home_runtime_coord_path(dir);
    std::fs::write(&coords, b"{}").unwrap();
    let token = Some(owner.home_token.as_str());
    let (status, _) = send(dir, "POST", "/api/auth/home/lock", token, None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(crate::wallet_key_custody::lock_is_unfinished(dir));
    std::fs::remove_file(&coords).unwrap();
    let (status, text) = send(dir, "POST", "/api/auth/home/unlock", token, Some(GOOD)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(!crate::wallet_key_custody::lock_is_unfinished(dir));
    crate::HomeKeyVault::lock(dir);
}

/// A lock that could not confirm that all apps stopped says so, and goes on by
/// itself until it can. It leaves one row at the start and one at the end.
#[tokio::test]
async fn an_unconfirmed_lock_goes_on_until_it_holds() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    unlock_phrase(dir);
    let owner = passkey_authority(dir);
    let coords = crate::runtime_control::home_runtime_coord_path(dir);
    std::fs::write(&coords, b"{}").unwrap();
    let token = Some(owner.home_token.as_str());
    let (status, _) = send(dir, "POST", "/api/auth/home/lock", token, None).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let unfinished = || {
        let status = crate::api::home_lock_gateway::home_lock_status(dir).unwrap();
        assert!(status.locked);
        status.lock_unfinished
    };
    let rows = |event: &str| {
        let audit = crate::auth::load_auth_state(dir).unwrap().audit;
        audit.iter().filter(|row| row.event_type == event).count()
    };
    assert!(unfinished().unwrap().contains("may still be running"));
    let watcher = crate::home_key_custody::watch_sessions(dir.to_owned(), None);
    tokio::select! {
        () = watcher => panic!("watcher exited"),
        () = async {
            // The first try finds the same trouble.
            tokio::time::sleep(std::time::Duration::from_secs(4)).await;
            assert!(unfinished().is_some());
            assert_eq!(rows("auth.home.lock_confirmed"), 0);
            std::fs::remove_file(&coords).unwrap();
            let done = async {
                while unfinished().is_some() {
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
            };
            let bound = std::time::Duration::from_secs(20);
            tokio::time::timeout(bound, done).await.expect("the lock goes on");
        } => {}
    }
    let (started, held) = (rows("auth.home.locked"), rows("auth.home.lock_confirmed"));
    assert_eq!((started, held), (1, 1));
}

/// Nobody is signed in, so Home locks by itself, and an app does not confirm
/// that it stopped. An owner opens Home while that failed lock ends, and Home
/// stays open for them. Without an owner it stays closed.
#[tokio::test]
async fn a_failed_idle_lock_leaves_home_open_for_who_opened_it_meanwhile() {
    use std::sync::atomic::Ordering::SeqCst;
    for owner_comes in [true, false] {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        prepare(dir);
        unlock_phrase(dir);
        let (answer, now) = tokio::sync::watch::channel(false);
        let refused = StatusCode::SERVICE_UNAVAILABLE;
        let calls = managed_runtime_that_waits(dir, StatusCode::NO_CONTENT, refused, now).await;
        let watcher = tokio::spawn(crate::home_key_custody::watch_sessions(dir.into(), None));
        let soon = || tokio::time::sleep(std::time::Duration::from_millis(20));
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            while calls.lock.load(SeqCst) == 0 {
                soon().await;
            }
        })
        .await
        .expect("the idle lock asks the apps to stop");
        assert!(!crate::HomeKeyVault::is_unlocked(dir));
        if owner_comes {
            passkey_authority(dir);
            unlock_phrase(dir);
        }
        answer.send_replace(true);
        // The failed lock ends, and the next look of the watcher follows.
        let gate = crate::wallet_key_custody::operation(dir);
        drop(gate.lock().await);
        for _ in 0..75 {
            soon().await;
            assert_eq!(crate::HomeKeyVault::is_unlocked(dir), owner_comes);
        }
        watcher.abort();
        crate::HomeKeyVault::lock(dir);
    }
}

/// An app that breaks off its stop has ended all the same, so it cannot make
/// the lock say that apps may still run.
#[tokio::test]
async fn an_app_that_breaks_off_its_stop_does_not_fail_the_lock() {
    let (runtime, home, _providers) = crate::runtime::tests::connected_people_runtime().await;
    let dir = home.path();
    prepare(dir);
    unlock_phrase(dir);
    let folder = dir.join("people");
    let start = runtime.start_local_with_signer(&folder, vec![], None, None, None);
    let id = start.await.unwrap().0.id;
    runtime.arm_failing_capsule_stop(id.as_str());
    crate::HomeKeyVault::lock(dir);
    assert!(runtime.lock_active_home_state().await);
    let row = runtime.get_capsule(id.as_str()).await.unwrap();
    assert!(row.ended_at.is_some());
}

/// The lock asks nobody who started an app. One without a person, as a program
/// beside Home starts it, is refused and is stopped like any other.
#[tokio::test]
async fn a_locked_home_refuses_and_stops_an_app_that_runs_for_nobody() {
    let (runtime, home, _providers) = crate::runtime::tests::connected_people_runtime().await;
    let dir = home.path();
    prepare(dir);
    unlock_phrase(dir);
    let folder = dir.join("people");
    let start = || runtime.start_local_with_signer(&folder, vec![], None, None, None);
    let id = start().await.unwrap().0.id;
    crate::HomeKeyVault::lock(dir);
    assert!(runtime.lock_active_home_state().await);
    let row = runtime.get_capsule(id.as_str()).await.unwrap();
    assert_eq!(row.cause.as_deref(), Some("stopped: Home locked"));
    let refused = start().await.err().unwrap().to_string();
    assert!(refused.contains("home_locked"), "{refused}");
    let live = runtime.list_capsules().await;
    assert!(live.iter().all(|row| row.ended_at.is_some()));
}

#[tokio::test]
async fn the_managed_runtime_opens_only_with_the_key_of_the_wrapped_file() {
    use crate::api::home_lock_gateway::unlock_residents;
    use axum::{body::Bytes, Extension};
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    unlock_phrase(dir);
    let key = crate::HomeKeyVault::passphrase_kek(dir).unwrap();
    let ask = |body: String| unlock_residents(Extension(Some(dir.to_owned())), Bytes::from(body));
    crate::HomeKeyVault::lock(dir);
    assert_eq!(ask("zz".into()).await, StatusCode::BAD_REQUEST);
    assert_eq!(ask("11".repeat(32)).await, StatusCode::CONFLICT);
    assert!(!crate::HomeKeyVault::is_unlocked(dir));
    assert_eq!(ask(hex::encode(&key[..])).await, StatusCode::NO_CONTENT);
    assert!(crate::HomeKeyVault::is_unlocked(dir));
    crate::HomeKeyVault::lock(dir);
}

/// SECURITY.md says what the process that starts the apps holds while Home is
/// unlocked: this one key opens the files of every person and the Wallet key.
#[tokio::test]
async fn the_key_of_the_managed_runtime_opens_everybodys_files_and_the_wallet_key() {
    use crate::api::home_lock_gateway::unlock_residents;
    use crate::auth::{read_principal_root_object, write_principal_root_object};
    use crate::wallet_key_custody::load_or_create_wallet_storage_key as wallet_key;
    use axum::{body::Bytes, Extension};
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    unlock_phrase(dir);
    let people = ["person:local:owner", "person:local:guest"].map(|person| {
        let root = crate::auth::store_test_principal_root_protection(dir, person).localhost_root;
        let uri = format!("{root}/Documents/private.txt");
        let path = elastos_common::localhost::rooted_localhost_fs_path(dir, &uri).unwrap();
        write_principal_root_object(dir, person, &root, &uri, &path, person.as_bytes()).unwrap();
        (person, root, uri, path)
    });
    let wallet = wallet_key(dir).unwrap();
    let key = crate::HomeKeyVault::passphrase_kek(dir).unwrap();
    crate::HomeKeyVault::lock(dir);
    for (person, root, uri, path) in &people {
        assert!(read_principal_root_object(dir, person, root, uri, path).is_err());
    }
    let body = Bytes::from(hex::encode(&key[..]));
    let given = unlock_residents(Extension(Some(dir.to_owned())), body).await;
    assert_eq!(given, StatusCode::NO_CONTENT);
    for (person, root, uri, path) in &people {
        let file = read_principal_root_object(dir, person, root, uri, path).unwrap();
        assert_eq!(file, person.as_bytes());
    }
    assert!(wallet_key(dir).unwrap() == wallet);
    crate::HomeKeyVault::lock(dir);
}

/// What a managed Runtime in its own process was asked.
#[derive(Default)]
pub(super) struct ManagedCalls {
    pub(super) unlock: std::sync::atomic::AtomicUsize,
    pub(super) lock: std::sync::atomic::AtomicUsize,
    /// Who came to sign in, which is before each of the others.
    came: std::sync::atomic::AtomicUsize,
    /// Nobody is signed in while a test writes here.
    door: tokio::sync::RwLock<()>,
}

/// A live managed Runtime for `dir` that answers key changes with these codes.
/// Without a code for the unlock it takes the call and drops the connection.
pub(super) async fn managed_runtime(
    dir: &Path,
    unlock: impl Into<Option<StatusCode>>,
    lock: StatusCode,
) -> std::sync::Arc<ManagedCalls> {
    let (_go, now) = tokio::sync::watch::channel(true);
    managed_runtime_that_waits(dir, unlock, lock, now).await
}

/// The same, and it answers the lock only once `go` says so.
pub(super) async fn managed_runtime_that_waits(
    dir: &Path,
    unlock: impl Into<Option<StatusCode>>,
    lock: StatusCode,
    go: tokio::sync::watch::Receiver<bool>,
) -> std::sync::Arc<ManagedCalls> {
    use axum::routing::{get, post};
    use std::sync::atomic::Ordering::SeqCst;
    let unlock = unlock.into();
    let calls = std::sync::Arc::new(ManagedCalls::default());
    let (opened, closed, door) = (calls.clone(), calls.clone(), calls.clone());
    let app = axum::Router::new()
        .route("/api/health", get(|| async { StatusCode::OK }))
        .route(
            "/api/auth/attach",
            post(move || async move {
                door.came.fetch_add(1, SeqCst);
                drop(door.door.read().await);
                axum::Json(serde_json::json!({"token": "shell"}))
            }),
        )
        .route(
            "/api/capsules/unlock-home",
            post(move || async move {
                opened.unlock.fetch_add(1, SeqCst);
                unlock.expect("this process drops the connection")
            }),
        )
        .route(
            "/api/capsules/lock-home",
            post(move || async move {
                closed.lock.fetch_add(1, SeqCst);
                let mut go = go;
                go.wait_for(|go| *go).await.expect("the test ended");
                lock
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let coords = serde_json::json!({
        "api_url": format!("http://{}", listener.local_addr().unwrap()),
        "attach_secret": "fixture", "pid": std::process::id(),
        "runtime_kind": crate::runtime_control::RUNTIME_KIND_MANAGED_HOME
    });
    crate::runtime_control::write_runtime_coords(
        &crate::runtime_control::home_runtime_coord_path(dir),
        &serde_json::from_value(coords).unwrap(),
    )
    .unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await });
    calls
}

#[tokio::test]
async fn an_unlock_the_apps_process_refuses_closes_every_part_again() {
    use std::sync::atomic::Ordering::SeqCst;
    let failed = "Home locked, but Runtime could not confirm that all apps stopped.";
    let unready = "Home could not open its files for apps. Try again.";
    for (unlock, lock, message) in [
        (Some(StatusCode::CONFLICT), StatusCode::NO_CONTENT, unready),
        (None, StatusCode::NO_CONTENT, unready),
        (
            Some(StatusCode::CONFLICT),
            StatusCode::SERVICE_UNAVAILABLE,
            failed,
        ),
    ] {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        prepare(dir);
        unlock_phrase(dir);
        crate::HomeKeyVault::lock(dir);
        let owner = passkey_authority(dir);
        let token = Some(owner.home_token.as_str());
        let calls = managed_runtime(dir, unlock, lock).await;
        let (status, text) = send(dir, "POST", UNLOCK, token, Some(GOOD)).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(text, message);
        assert!(!crate::HomeKeyVault::is_unlocked(dir), "{message}");
        assert_eq!(calls.unlock.load(SeqCst), 1);
        assert_eq!(calls.lock.load(SeqCst), 1);
    }
}

#[tokio::test]
async fn lock_and_unlock_reach_the_apps_process_once_each() {
    use std::sync::atomic::Ordering::SeqCst;
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    unlock_phrase(dir);
    crate::HomeKeyVault::lock(dir);
    let owner = passkey_authority(dir);
    let token = Some(owner.home_token.as_str());
    let done = StatusCode::NO_CONTENT;
    let calls = managed_runtime(dir, done, done).await;
    let (status, text) = send(dir, "POST", UNLOCK, token, Some(GOOD)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let (status, text) = send(dir, "POST", "/api/auth/home/lock", token, None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(calls.unlock.load(SeqCst), 1);
    assert_eq!(calls.lock.load(SeqCst), 1);
}

/// What everybody reads from Home about a lock that has not ended yet.
async fn lock_goes_on(dir: &Path) -> Option<String> {
    let (status, text) = send(dir, "GET", "/api/auth/home/lock-status", None, None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let status: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(status["locked"], true, "{text}");
    status["lock_unfinished"].as_str().map(str::to_owned)
}

/// The owner locks Home by hand and an app hangs. Another window, or the same
/// one after a reload, reads that before the lock has its answer.
#[tokio::test]
async fn a_lock_by_hand_says_meanwhile_that_an_app_may_still_run() {
    let bound = std::time::Duration::from_secs(30);
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    unlock_phrase(dir);
    let owner = passkey_authority(dir);
    let done = StatusCode::NO_CONTENT;
    let (go, held) = tokio::sync::watch::channel(false);
    let _calls = managed_runtime_that_waits(dir, done, done, held).await;
    let token = Some(owner.home_token.as_str());
    let lock = send(dir, "POST", "/api/auth/home/lock", token, None);
    let look = async {
        while !crate::wallet_key_custody::lock_is_unfinished(dir) {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        let sentence = lock_goes_on(dir).await.unwrap();
        assert!(sentence.contains("may still be running"), "{sentence}");
        go.send_replace(true);
    };
    let both = async { tokio::join!(lock, look) };
    let ((status, text), ()) = tokio::time::timeout(bound, both)
        .await
        .expect("nobody could read that the lock goes on");
    assert_eq!(status, StatusCode::OK, "{text}");
    assert_eq!(lock_goes_on(dir).await, None);
}

/// An owner locks Home by hand just before its keys go to the process of the apps.
/// It gets none any more: not when it starts at that moment, not when it is slow to
/// answer and the owner has read that Home is locked, and not at the end of an unlock.
#[tokio::test(flavor = "multi_thread")]
async fn a_lock_by_hand_comes_before_the_apps_process_gets_a_key() {
    use crate::api::home_lock_gateway::open_started_runtime;
    use crate::wallet_key_custody as wallet;
    use std::sync::atomic::Ordering::SeqCst;
    let bound = std::time::Duration::from_secs(30);
    let done = StatusCode::NO_CONTENT;
    for what in ["it starts", "it is slow", "an unlock ends"] {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().canonicalize().unwrap();
        prepare(&dir);
        unlock_phrase(&dir);
        let calls = managed_runtime(&dir, done, done).await;
        let coords = crate::api::gateway::load_live_runtime_coords(&dir).await;
        let coords = coords.unwrap();
        let locked = dir.clone();
        let lock = async move { wallet::lock_for_sign_out(&locked, None, None, true).await };
        let pressed = |dir: &Path| wallet::no_lock_by_hand_waits(dir).is_err();
        let soon = || tokio::time::sleep(std::time::Duration::from_millis(10));
        let all = async {
            match what {
                "it starts" => {
                    // It is the first who waits for the gate, and the lock comes next.
                    let gate = wallet::operation(&dir).lock_owned().await;
                    let mut start = Box::pin(open_started_runtime(&dir, &coords));
                    assert!(futures_util::poll!(start.as_mut()).is_pending());
                    let lock = tokio::spawn(lock);
                    while !pressed(&dir) {
                        soon().await;
                    }
                    drop(gate);
                    start.await.unwrap();
                    lock.await.unwrap().unwrap();
                }
                "it is slow" => {
                    let door = calls.door.write().await;
                    let before = calls.came.load(SeqCst);
                    let started = dir.clone();
                    let start =
                        tokio::spawn(async move { open_started_runtime(&started, &coords).await });
                    while calls.came.load(SeqCst) == before {
                        soon().await;
                    }
                    lock.await.unwrap();
                    assert!(!crate::HomeKeyVault::is_unlocked(&dir));
                    drop(door);
                    start.await.unwrap().unwrap_err();
                }
                _ => {
                    crate::HomeKeyVault::lock(&dir);
                    let gate = wallet::operation(&dir).lock_owned().await;
                    let opened = dir.clone();
                    let work = tokio::task::spawn_blocking(move || {
                        let _gate = gate;
                        let lock = std::cell::Cell::new(Some(lock));
                        let asked = std::cell::Cell::new(0);
                        let owner = || {
                            asked.set(asked.get() + 1);
                            // The last look at the owner: Home opens in this step.
                            if asked.get() == 3 {
                                let lock = lock.take().unwrap();
                                tokio::runtime::Handle::current().spawn(lock);
                                while !pressed(&opened) {
                                    std::thread::sleep(std::time::Duration::from_millis(1));
                                }
                            }
                            Ok(("an owner".into(), "a session".into()))
                        };
                        let phrase = Zeroizing::new(PHRASE.to_string());
                        let go_on = || Ok(());
                        let result =
                            wallet::open_home_wallet(&opened, None, phrase, None, &go_on, owner);
                        assert_eq!(asked.get(), 3);
                        result
                    });
                    let refused = work.await.unwrap().unwrap_err().to_string();
                    assert_eq!(refused, crate::key_keeper::token::STALE);
                }
            }
            drop(wallet::operation(&dir).lock().await);
        };
        tokio::time::timeout(bound, all).await.expect(what);
        assert_eq!(calls.unlock.load(SeqCst), 0, "{what}: the apps got a key");
        assert!(calls.lock.load(SeqCst) > 0, "{what}");
        assert!(!crate::HomeKeyVault::is_unlocked(&dir), "{what}");
    }
}

const SIGN_OUT: &str = "/api/auth/sessions/sign-out";

fn session_lives(dir: &Path, person: &super::TestPasskeyAuthority) -> bool {
    let now = crate::auth::now_ts();
    crate::auth::load_active_session_grant(dir, &person.session_id, now).is_ok()
}

/// The process of the apps does not answer. The sign-in has ended and the keys
/// are closed, so the person hears that at once. The lock goes on without them.
#[tokio::test]
async fn a_sign_out_does_not_wait_for_an_app_that_hangs() {
    use std::sync::atomic::Ordering::SeqCst;
    let bound = std::time::Duration::from_secs(30);
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    unlock_phrase(dir);
    let owner = passkey_authority(dir);
    let done = StatusCode::NO_CONTENT;
    let (go, held) = tokio::sync::watch::channel(false);
    let calls = managed_runtime_that_waits(dir, done, done, held).await;
    let answer = send(dir, "POST", SIGN_OUT, Some(&owner.home_token), None);
    let (status, text) = tokio::time::timeout(bound, answer)
        .await
        .expect("the sign-out waited for the app");
    assert_eq!(status, StatusCode::OK, "{text}");
    let answer: serde_json::Value = serde_json::from_str(&text).unwrap();
    let sentence = answer["lock_unfinished"].as_str().unwrap();
    assert!(sentence.contains("may still be running"), "{sentence}");
    assert!(!crate::HomeKeyVault::is_unlocked(dir));
    assert!(!session_lives(dir, &owner));
    // Whoever signs in or reloads now reads the same sentence.
    assert_eq!(lock_goes_on(dir).await.as_deref(), Some(sentence));
    // The next change of the keys waits until the lock has ended.
    let gate = crate::wallet_key_custody::operation(dir);
    assert!(gate.try_lock().is_err(), "the lock was given up");
    go.send_replace(true);
    drop(tokio::time::timeout(bound, gate.lock()).await.unwrap());
    assert_eq!(calls.lock.load(SeqCst), 1);
    assert!(!crate::wallet_key_custody::lock_is_unfinished(dir));
    assert_eq!(lock_goes_on(dir).await, None);
}

/// The app stops just after the sign-out has stopped waiting for it. The one
/// worker finishes the lock first and looks after the sign-out then, so nothing
/// runs any more, and neither the answer nor Home says that something may.
#[test]
fn a_sign_out_whose_lock_has_just_ended_says_nothing_of_a_running_app() {
    let runtime = one_worker();
    let _entered = runtime.enter();
    let bound = std::time::Duration::from_secs(30);
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    unlock_phrase(dir);
    let owner = passkey_authority(dir);
    let done = StatusCode::NO_CONTENT;
    runtime.block_on(async {
        let (go, held) = tokio::sync::watch::channel(false);
        let calls = managed_runtime_that_waits(dir, done, done, held).await;
        let answer = send(dir, "POST", SIGN_OUT, Some(&owner.home_token), None);
        let look = async {
            // The lock notes this after it has waited as long as the sign-out,
            // and it began later. So the sign-out waits no more.
            while !crate::wallet_key_custody::lock_is_unfinished(dir) {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            go.send_replace(true);
        };
        let both = async { tokio::join!(answer, look) };
        let ((status, text), ()) = tokio::time::timeout(bound, both).await.unwrap();
        assert_eq!(status, StatusCode::OK, "{text}");
        assert_eq!(calls.lock.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(!crate::HomeKeyVault::is_unlocked(dir));
        assert_eq!(lock_goes_on(dir).await, None);
        let answer: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(answer["lock_unfinished"].as_str(), None, "{text}");
    });
}

/// Another change of the keys is under way, so the lock has not begun. The
/// sign-out closes the keys, and Home says what may still run from then on.
#[tokio::test]
async fn a_sign_out_that_waits_for_its_turn_leaves_the_same_sentence() {
    let bound = std::time::Duration::from_secs(30);
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    unlock_phrase(dir);
    let owner = passkey_authority(dir);
    let gate = crate::wallet_key_custody::operation(dir);
    let other = gate.lock().await;
    let (status, text) = send(dir, "POST", SIGN_OUT, Some(&owner.home_token), None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let answer: serde_json::Value = serde_json::from_str(&text).unwrap();
    let sentence = answer["lock_unfinished"].as_str().unwrap();
    assert_eq!(lock_goes_on(dir).await.as_deref(), Some(sentence));
    drop(other);
    drop(tokio::time::timeout(bound, gate.lock()).await.unwrap());
    assert_eq!(lock_goes_on(dir).await, None);
}

/// Home could not confirm that all apps stopped. The person is signed out all
/// the same, and reads that Home goes on with it.
#[tokio::test]
async fn a_sign_out_succeeds_while_home_still_stops_an_app() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    unlock_phrase(dir);
    let owner = passkey_authority(dir);
    std::fs::write(crate::runtime_control::home_runtime_coord_path(dir), b"{}").unwrap();
    let (status, text) = send(dir, "POST", SIGN_OUT, Some(&owner.home_token), None).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains("Home keeps trying to stop it."), "{text}");
    assert!(!crate::HomeKeyVault::is_unlocked(dir));
    assert!(!session_lives(dir, &owner));
    assert!(crate::wallet_key_custody::lock_is_unfinished(dir));
}

/// Nothing can be saved, so the sign-in goes on. The browser keeps it, and the
/// next try ends it. One that has ended leaves the browser, also when a later
/// step of the save failed.
#[tokio::test]
async fn a_sign_in_that_did_not_end_stays_in_the_browser() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    unlock_phrase(dir);
    let owner = passkey_authority(dir);
    let other = passkey_authority_with_name_role_credential(
        dir,
        Some("Other"),
        crate::auth::RuntimePrincipalRole::Admin,
        "owner-with-a-late-failure",
    );
    let sign_out = |token: String| async move {
        let request = test_browser_request("localhost:61180", "http://localhost:61180")
            .method("POST")
            .uri(SIGN_OUT)
            .header("x-elastos-home-token", token)
            .body(Body::empty())
            .unwrap();
        let answer = gateway_router(test_state(dir)).oneshot(request).await;
        let answer = answer.unwrap();
        let mut cookies = answer.headers().get_all("set-cookie").iter();
        let cleared = cookies.any(|cookie| cookie.to_str().unwrap().contains("Max-Age=0"));
        (answer.status(), cleared)
    };
    let failed = StatusCode::INTERNAL_SERVER_ERROR;
    let full = crate::auth::RecoveryReassignmentTestFault::AuthStateSave;
    crate::auth::inject_recovery_reassignment_test_fault(dir, full);
    assert_eq!(sign_out(owner.home_token.clone()).await, (failed, false));
    assert!(session_lives(dir, &owner));
    assert!(crate::HomeKeyVault::is_unlocked(dir));
    let done = (StatusCode::OK, true);
    assert_eq!(sign_out(owner.home_token.clone()).await, done);
    assert!(!session_lives(dir, &owner));
    // This one fails after the new state has replaced the old one.
    let late: crate::auth_state_files::AuthStateWriteHook =
        Box::new(|_| anyhow::bail!("the folder was not saved"));
    let hooks = crate::auth_state_files::AUTH_STATE_WRITE_HOOKS.get_or_init(Default::default);
    let state = crate::auth::auth_state_path(dir).unwrap();
    hooks.lock().unwrap().insert(state, late);
    assert_eq!(sign_out(other.home_token.clone()).await, (failed, true));
    assert!(!session_lives(dir, &other));
}

#[tokio::test]
async fn a_saved_recovery_kit_lets_an_updated_home_set_its_passphrase() {
    const SET: &str = "/api/auth/home/wrap-keys";
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    seed_legacy_key(&plain_key(dir));
    let owner = passkey_authority_with_name(dir, Some("owner"));
    let token = Some(owner.home_token.as_str());
    let principal =
        crate::auth::load_principal_for_proof_binding(dir, &owner.proof_binding_id).unwrap();
    let (status, text) = send(dir, "POST", SET, token, Some(GOOD)).await;
    assert_eq!(status, StatusCode::PRECONDITION_REQUIRED, "{text}");
    assert!(text.contains("lost for good"), "{text}");
    // Saying "saved" does not count before Home made one.
    let early = r#"{"passphrase":"test Home passphrase","recovery_kit_saved":true}"#;
    let (status, _) = send(dir, "POST", SET, token, Some(early)).await;
    assert_eq!(status, StatusCode::PRECONDITION_REQUIRED);
    // The Home works without a passphrase, so the owner can save a kit first.
    let app = gateway_router(wallet_test_state(dir).await);
    let export =
        super::recovery::save_full_recovery_bundle_response(&app, dir, &owner, &principal).await;
    assert_eq!(export.status(), StatusCode::OK);
    // Home made a kit. It cannot know whether the file was saved, so it asks.
    let (status, text) = send(dir, "POST", SET, token, Some(GOOD)).await;
    assert_eq!(status, StatusCode::PRECONDITION_REQUIRED, "{text}");
    assert!(
        text.contains("have their Recovery Kit file: owner"),
        "{text}"
    );
    // Whoever has a kit reads here, before the yes, what it does not bring back.
    assert!(
        text.contains("A kit does not contain documents and photos, so back them up separately."),
        "{text}"
    );
    let saved = r#"{"passphrase":"test Home passphrase","recovery_kit_saved":true}"#;
    let (status, text) = send(dir, "POST", SET, token, Some(saved)).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(plain_key(dir).with_extension("key.enc").exists() && !plain_key(dir).exists());
}

#[tokio::test]
async fn later_waits_a_week_before_the_first_reminder() {
    use crate::api::home_lock_gateway::weeks_waiting;
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    seed_legacy_key(&plain_key(dir));
    let owner = passkey_authority(dir);
    assert_eq!(weeks_waiting(dir), None);
    let token = Some(owner.home_token.as_str());
    let (status, text) = send(dir, "POST", "/api/auth/home/later", token, Some("{}")).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(text.contains("\"later\":true"), "{text}");
    assert_eq!(weeks_waiting(dir), None);
    let note = plain_key(dir).with_file_name("home-keys-later.json");
    let days = |count: u64| {
        let at = crate::auth::now_ts() - count * 24 * 60 * 60;
        std::fs::write(&note, format!("{{\"at\":{at}}}")).unwrap();
        weeks_waiting(dir)
    };
    assert_eq!((days(6), days(7), days(20)), (None, Some(1), Some(2)));
    // One reminder a week, and a dismissed one stays away for that week.
    let remind = |week| {
        crate::notifications::weekly_home_keys_reminder(dir, "did:key:owner", week, 1)
            .unwrap()
            .entries
    };
    let first = remind(1);
    assert_eq!((first.len(), remind(1).len()), (1, 1));
    crate::notifications::dismiss(dir, Some("did:key:owner"), true, &first[0].id, None).unwrap();
    assert!(remind(1).is_empty());
    assert_eq!(remind(2).len(), 1);
}

/// The person's sign-in outlasts the lock, and a file they chose for an app
/// does not.
#[tokio::test]
async fn a_file_that_a_person_chose_ends_when_home_locks() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    let owner = passkey_authority(dir);
    let sharer = crate::shared_files::Sharer {
        auth_dir: dir.to_path_buf(),
        person: owner.principal_id.clone(),
        session: owner.session_id.clone(),
    };
    unlock_phrase(dir);
    assert!(sharer.shares());
    crate::HomeKeyVault::lock(dir);
    assert!(!sharer.shares());
    unlock_phrase(dir);
    assert!(sharer.shares());
    crate::HomeKeyVault::lock(dir);
}

/// A program beside Home keeps its session while Home is locked. It gets no
/// grant and no file, and it can still look at what it has.
#[tokio::test]
async fn a_locked_home_gives_an_attached_program_no_grant_and_no_file() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    let mut config = crate::api::server::tests::server_config(&home).await;
    config.data_dir = Some(dir.to_path_buf());
    config.provider_registry = Some(Arc::new(elastos_runtime::provider::ProviderRegistry::new()));
    let session = config
        .session_registry
        .create_session(elastos_runtime::session::SessionType::Capsule, None)
        .await;
    let app = crate::api::server::build_router(config).unwrap();
    let ask = |method: &str, path: &str, body: serde_json::Value| {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("authorization", format!("Bearer {}", session.token))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let app = app.clone();
        async move { app.oneshot(request).await.unwrap().status() }
    };
    let wanted = json!({"resource": "localhost://Local/a.md", "action": "read", "reason": "x"});
    let routes = [
        ("POST", "/api/capability/request", wanted.clone()),
        ("GET", "/api/capability/request/none", json!(null)),
        ("GET", "/api/localhost/Local/a.md", json!(null)),
        (
            "POST",
            "/api/provider/localhost/read",
            json!({"path": "localhost://Local/a.md"}),
        ),
    ];
    unlock_phrase(dir);
    for (method, path, body) in &routes {
        let open = ask(method, path, body.clone()).await;
        assert_ne!(open, StatusCode::LOCKED, "{path}");
    }
    crate::HomeKeyVault::lock(dir);
    for (method, path, body) in routes {
        assert_eq!(ask(method, path, body).await, StatusCode::LOCKED, "{path}");
    }
    let list = ask("GET", "/api/capability/list", json!(null)).await;
    assert_eq!(list, StatusCode::OK);
    let taken_back = ask("DELETE", "/api/capability/request", json!(null)).await;
    assert_eq!(taken_back, StatusCode::NO_CONTENT);
    let taken_back = ask("DELETE", "/api/capability/request/none", json!(null)).await;
    assert_eq!(taken_back, StatusCode::NOT_FOUND);
}

/// What a person had open is kept in memory for its page. A lock empties that,
/// and the ways to read it or to open more are shut.
#[tokio::test]
async fn a_locked_home_opens_no_content_and_serves_none() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path();
    prepare(dir);
    let mut config = crate::api::server::tests::server_config(&home).await;
    config.data_dir = Some(dir.to_path_buf());
    let shell = config
        .session_registry
        .create_session(elastos_runtime::session::SessionType::Shell, None)
        .await;
    let app = crate::api::server::build_router(config).unwrap();
    let ask = |method: &str, path: &str| {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("authorization", format!("Bearer {}", shell.token))
            .header("content-type", "application/json")
            .body(Body::from("{}"))
            .unwrap();
        let app = app.clone();
        async move { app.oneshot(request).await.unwrap().status() }
    };
    let routes = [
        ("GET", "/api/launch/some/output/out.json"),
        ("GET", "/api/launch/some/content/a.md"),
        ("GET", "/api/launch/some/page/index.html"),
        ("POST", "/api/launch/open"),
        ("POST", "/api/launch/resident"),
        ("POST", "/api/capsules/prepare"),
    ];
    unlock_phrase(dir);
    for (method, path) in routes {
        assert_ne!(ask(method, path).await, StatusCode::LOCKED, "{path}");
    }
    crate::HomeKeyVault::lock(dir);
    for (method, path) in routes {
        assert_eq!(ask(method, path).await, StatusCode::LOCKED, "{path}");
    }
}

fn page_run() -> String {
    format!("run:sha256:{}", "a".repeat(64))
}

/// A model that answers until it is told to stop, and stops once it may.
#[derive(Debug, Default)]
struct Answering {
    may_stop: std::sync::atomic::AtomicBool,
    asked: tokio::sync::Mutex<Vec<serde_json::Value>>,
}

#[async_trait::async_trait]
impl elastos_runtime::provider::Provider for Answering {
    async fn handle(
        &self,
        _: elastos_runtime::provider::ResourceRequest,
    ) -> Result<elastos_runtime::provider::ResourceResponse, elastos_runtime::provider::ProviderError>
    {
        unreachable!("a page asks for a run as a raw request")
    }
    fn schemes(&self) -> Vec<&'static str> {
        vec!["model"]
    }
    fn name(&self) -> &'static str {
        "answering"
    }
    async fn send_raw(
        &self,
        request: &serde_json::Value,
    ) -> Result<serde_json::Value, elastos_runtime::provider::ProviderError> {
        self.asked.lock().await.push(request.clone());
        let stops = self.may_stop.load(std::sync::atomic::Ordering::SeqCst);
        let error = json!({"class": "cancelled", "code": "cancelled", "message": "Stopped."});
        let mut view = json!({"run_id": page_run(), "status": "running", "terminal": null});
        if stops && request["op"] != "runs_create" {
            view["status"] = json!("cancelled");
            view["terminal"] = json!({"status": "cancelled", "error": error});
        }
        if request["op"] == "runs_events" {
            let ended =
                json!({"sequence": 1, "kind": "cancelled", "terminal": true, "data": error});
            view = json!({"events": if stops { vec![ended] } else { vec![] }});
        }
        Ok(json!({"status": "ok", "data": view}))
    }
}

/// What a page asked a model for goes on when nothing locks Home. A lock ends
/// it, does not hold before it has ended, and the page reads why.
#[tokio::test]
async fn a_lock_ends_the_answers_of_a_page() {
    for page in ["assistant", "home-agent"] {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        prepare(dir);
        super::seed_source_browser_capsules(dir);
        unlock_phrase(dir);
        let owner = passkey_authority(dir);
        let token = super::app_token_for_authority(dir, page, &owner);
        let model = Arc::new(Answering::default());
        let registry = Arc::new(elastos_runtime::provider::ProviderRegistry::new());
        registry
            .register_sub_provider("model", model.clone())
            .await
            .unwrap();
        let mut state = test_state(dir);
        state.provider_registry = Some(registry);
        let app = gateway_router(state);
        let ask = async |op: &str, body: serde_json::Value| {
            let request = test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/provider/model/{op}"))
                .header("x-elastos-home-token", &token)
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))
                .unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            let status = response.status();
            let bytes = axum::body::to_bytes(response.into_body(), 1 << 20)
                .await
                .unwrap();
            let text = String::from_utf8_lossy(&bytes).into_owned();
            (
                status,
                serde_json::from_slice(&bytes).unwrap_or(json!(text)),
            )
        };
        let create = json!({
            "offer_id": "offer:local", "operation": "text.generate", "request_id": "request-1",
            "input": {"messages": [{"role": "user", "content": "hello"}]},
        });
        let (status, answer) = ask("runs_create", create.clone()).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(model.asked.lock().await.len(), 1, "nothing ends it yet");

        let lock = || {
            send(
                dir,
                "POST",
                "/api/auth/home/lock",
                Some(&owner.home_token),
                None,
            )
        };
        let (status, text) = lock().await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{text}");
        let (status, _) = ask("runs_create", create).await;
        assert_eq!(status, StatusCode::LOCKED);
        model
            .may_stop
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let (status, text) = lock().await;
        assert_eq!(status, StatusCode::OK, "{text}");
        let last = model.asked.lock().await.last().unwrap().clone();
        assert_eq!(last["op"], "runs_cancel");
        assert_eq!(last["runtime_binding"]["capsule_id"], page);
        assert_eq!(last["runtime_binding"]["principal_id"], owner.principal_id);

        unlock_phrase(dir);
        let why = "This answer ended because Home was locked.";
        let run = json!({"run_id": page_run(), "request_id": "request-2"});
        let (_, view) = ask("runs_get", run.clone()).await;
        assert_eq!(view["data"]["terminal"]["error"]["message"], why, "{view}");
        let mut events = run;
        events["after_sequence"] = json!(0);
        let (_, events) = ask("runs_events", events).await;
        let event = &events["data"]["events"][0]["data"];
        assert_eq!(event["message"], why, "{events}");
        assert_eq!(event["code"], "home_locked");
        crate::HomeKeyVault::lock(dir);
    }
}
