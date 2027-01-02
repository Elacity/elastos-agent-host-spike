use super::wallet_migration::{
    home, phrase_body, post_json, posted, private_dir, register, router, status_body, wrap_home,
    write_legacy_hex, PHRASE,
};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use elastos_runtime::provider::{
    Provider, ProviderError, ProviderRegistry, ResourceRequest, ResourceResponse,
};
use serde_json::{json, Value};
use sha3::{Digest, Keccak256};
use tokio::sync::Notify;
use tower::ServiceExt;

use crate::home_key_custody::{HomeKekBackend, SecretKey32};

struct FailingLock;

/// Takes the lock and never answers.
struct SilentLock;

#[async_trait]
impl Provider for SilentLock {
    async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("raw only".into()))
    }
    fn schemes(&self) -> Vec<&'static str> {
        vec!["wallet"]
    }
    fn name(&self) -> &'static str {
        "silent-lock"
    }
    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        if request["op"] == "lock" {
            std::future::pending::<()>().await;
        }
        Ok(json!({"status":"ok"}))
    }
}

struct FailingUnlock;

// Arm the failure after the provider has confirmed the lock. This leaves
// sign-in or method revocation and all earlier audit writes intact.
struct InterruptLockAudit(PathBuf);

#[async_trait]
impl Provider for InterruptLockAudit {
    async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("raw only".into()))
    }
    fn schemes(&self) -> Vec<&'static str> {
        vec!["wallet"]
    }
    fn name(&self) -> &'static str {
        "interrupt-lock-audit"
    }
    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        if request["op"] == "lock" {
            crate::auth_state_files::AUTH_STATE_WRITE_HOOKS
                .get_or_init(Default::default)
                .lock()
                .unwrap()
                .insert(
                    crate::auth::auth_state_path(&self.0).unwrap(),
                    Box::new(|_| anyhow::bail!("audit interrupted")),
                );
        }
        Ok(json!({"status":"ok"}))
    }
}

#[async_trait]
impl Provider for FailingLock {
    async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("raw only".into()))
    }
    fn schemes(&self) -> Vec<&'static str> {
        vec!["wallet"]
    }
    fn name(&self) -> &'static str {
        "failing-lock"
    }
    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        match request.get("op").and_then(Value::as_str) {
            Some("unlock") => Ok(json!({"status": "ok"})),
            Some("lock") => Err(ProviderError::Provider("wallet provider is down".into())),
            _ => Err(ProviderError::Provider("unexpected wallet op".into())),
        }
    }
}

#[async_trait]
impl Provider for FailingUnlock {
    async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("raw only".into()))
    }
    fn schemes(&self) -> Vec<&'static str> {
        vec!["wallet"]
    }
    fn name(&self) -> &'static str {
        "failing-unlock"
    }
    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        match request.get("op").and_then(Value::as_str) {
            Some("unlock") => Err(ProviderError::Provider("wallet provider is down".into())),
            Some("lock") => Ok(json!({"status": "ok"})),
            _ => Err(ProviderError::Provider("unexpected wallet op".into())),
        }
    }
}

struct DeadAfterFailedLock {
    lock_failed: AtomicBool,
}

#[async_trait]
impl Provider for DeadAfterFailedLock {
    async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("raw only".into()))
    }
    fn schemes(&self) -> Vec<&'static str> {
        vec!["wallet"]
    }
    fn name(&self) -> &'static str {
        "dead-after-failed-lock"
    }
    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        match request.get("op").and_then(Value::as_str) {
            Some("unlock") if !self.lock_failed.load(Ordering::SeqCst) => {
                Ok(json!({"status": "ok"}))
            }
            Some("lock") => {
                self.lock_failed.store(true, Ordering::SeqCst);
                Err(ProviderError::Provider("wallet provider is down".into()))
            }
            _ => Err(ProviderError::Provider("wallet provider is down".into())),
        }
    }
}

struct BlockingUnlock {
    stopped: Notify,
    started: Arc<Notify>,
    release: Arc<Notify>,
    locked: AtomicBool,
}

#[async_trait]
impl Provider for BlockingUnlock {
    async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("raw only".into()))
    }
    fn schemes(&self) -> Vec<&'static str> {
        vec!["wallet"]
    }
    fn name(&self) -> &'static str {
        "blocking-unlock"
    }
    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        match request.get("op").and_then(Value::as_str) {
            Some("unlock") => {
                let wait = self.release.notified();
                tokio::pin!(wait);
                self.started.notify_one();
                wait.await;
                self.locked.store(false, Ordering::SeqCst);
                Ok(json!({"status": "ok"}))
            }
            Some("lock") => {
                self.locked.store(true, Ordering::SeqCst);
                self.stopped.notify_one();
                Ok(json!({"status": "ok"}))
            }
            _ => Err(ProviderError::Provider("unexpected wallet op".into())),
        }
    }
}

fn post_null(path: &str, body: &str, token: &str) -> Request<Body> {
    posted("null", path, body, Some(token))
}

fn archive_enc(root: &Path) -> PathBuf {
    root.join("ElastOS/System/Auth/recovery-archive.key.enc")
}

#[tokio::test]
async fn home_unlock_holds_at_most_two_kdf_permits() {
    use crate::wallet_key_custody::KDF;
    let (_dir, root) = home();
    wrap_home(&root, PHRASE);
    let owner = super::passkey_authority(&root);
    let (app, _) = router(&root);
    let mut held = tokio::time::timeout(Duration::from_secs(10), KDF.acquire_many(2))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(KDF.available_permits(), 0);
    let response = app.oneshot(post_json(
        "/api/auth/home/unlock",
        &phrase_body(),
        Some(&owner.home_token),
    ));
    tokio::pin!(response);
    assert!(
        tokio::time::timeout(Duration::from_millis(200), &mut response)
            .await
            .is_err()
    );
    assert!(!root
        .join("ElastOS/SystemServices/Wallet/wallet-key.enc")
        .exists());
    // A queued acquisition receives the released permit immediately.
    // A slow unbounded worker would leave the permit free instead.
    drop(held.split(1).unwrap());
    assert!(KDF.try_acquire().is_err());
    drop(held);
    let (status, body) = status_body(response.await.unwrap()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(archive_enc(&root).is_file());
    assert!(root
        .join("ElastOS/SystemServices/Wallet/wallet-key.enc")
        .is_file());
    crate::HomeKeyVault::lock(&root);
}

#[tokio::test]
async fn unauthenticated_same_origin_cannot_create_the_first_wallet_wrap() {
    let (_dir, root) = home();
    let hex_path = write_legacy_hex(&root, &format!("{}\n", "11".repeat(32)));
    let (app, _) = router(&root);
    let (status, body) = status_body(
        app.oneshot(post_json("/api/auth/home/unlock", &phrase_body(), None))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body, "Gateway request requires an admitted host and caller");
    assert!(hex_path.exists());
    assert!(!archive_enc(&root).exists());
    assert!(!root
        .join("ElastOS/SystemServices/Wallet/wallet-key.enc")
        .exists());
}

#[tokio::test]
async fn app_capsule_cannot_lock_or_unlock_the_home_wallet() {
    let (_dir, root) = home();
    let token = super::people_app_token(&root);
    let (app, _) = router(&root);
    let (status, body) = status_body(
        app.clone()
            .oneshot(post_null("/api/auth/home/unlock", &phrase_body(), &token))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(!archive_enc(&root).exists());
    let (status, body) = status_body(
        app.oneshot(post_null("/api/auth/home/lock", "{}", &token))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
}

#[tokio::test]
async fn guest_cannot_lock_the_home_wallet() {
    let (_dir, root) = home();
    wrap_home(&root, PHRASE);
    let owner = super::passkey_authority(&root);
    let guest = super::passkey_authority_with_name_role(
        &root,
        None,
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let (app, _) = router(&root);
    let (status, body) = status_body(
        app.clone()
            .oneshot(post_json(
                "/api/auth/home/unlock",
                &phrase_body(),
                Some(&owner.home_token),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(crate::home_key_custody::HomeKeyVault::is_unlocked(&root));
    let (status, body) = status_body(
        app.oneshot(post_json(
            "/api/auth/home/lock",
            "{}",
            Some(&guest.home_token),
        ))
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(crate::home_key_custody::HomeKeyVault::is_unlocked(&root));
}

#[tokio::test]
async fn passphrase_unlocks_again_after_the_owner_creates_the_wrap() {
    let (_dir, root) = home();
    wrap_home(&root, PHRASE);
    let owner = super::passkey_authority(&root);
    let (app, _) = router(&root);
    let (status, body) = status_body(
        app.clone()
            .oneshot(post_json(
                "/api/auth/home/unlock",
                &phrase_body(),
                Some(&owner.home_token),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = status_body(
        app.clone()
            .oneshot(post_json(
                "/api/auth/home/lock",
                "{}",
                Some(&owner.home_token),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!crate::home_key_custody::HomeKeyVault::is_unlocked(&root));
    let (status, body) = status_body(
        app.clone()
            .oneshot(post_json("/api/auth/home/unlock", &phrase_body(), None))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body, "Gateway request requires an admitted host and caller");
    assert!(!crate::HomeKeyVault::is_unlocked(&root));
    let (status, body) =
        status_body(app.oneshot(owner_unlock(&owner.home_token)).await.unwrap()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(crate::home_key_custody::HomeKeyVault::is_unlocked(&root));
}

#[tokio::test]
async fn sign_out_of_the_last_human_locks_the_wallet() {
    let (_dir, root) = home();
    wrap_home(&root, PHRASE);
    let owner = super::passkey_authority(&root);
    let _agent = super::agent_home_token(&root);
    let (app, _) = router(&root);
    let (status, body) = status_body(
        app.clone()
            .oneshot(post_json(
                "/api/auth/home/unlock",
                &phrase_body(),
                Some(&owner.home_token),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = status_body(
        app.oneshot(post_json(
            "/api/auth/sessions/sign-out",
            "{}",
            Some(&owner.home_token),
        ))
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("signed_out"), "{body}");
    // The apps of the person tell a sign-out from a removal by this row.
    let audit = crate::auth::load_auth_state(&root).unwrap().audit;
    assert!(audit
        .iter()
        .any(|row| row.event_type == "auth.session.signed_out" && row.session_id.is_some()));
    assert!(!crate::home_key_custody::HomeKeyVault::is_unlocked(&root));
    assert_signed_home_cycle(&root);
}

/// The clock was a day ahead at an earlier sign-in and is right again. That
/// sign-in opens no page, so Sign Out of the present one locks Home.
#[tokio::test]
async fn sign_out_locks_home_after_a_sign_in_from_before_the_clock_was_put_right() {
    use crate::auth::mutate_auth_state_for_test;
    let (_dir, root) = home();
    wrap_home(&root, PHRASE);
    let owner = super::passkey_authority(&root);
    let present = crate::auth::load_auth_state(&root).unwrap().sessions[0].clone();
    let earlier_ends = |seconds: u64| {
        mutate_auth_state_for_test(&root, |state| {
            state
                .sessions
                .retain(|session| session.grant.session_id != "auth:earlier");
            let mut earlier = present.clone();
            earlier.grant.session_id = "auth:earlier".into();
            earlier.grant.grant_id = "grant:earlier".into();
            earlier.grant.expires_at = crate::auth::now_ts() + seconds;
            state.sessions.push(earlier);
        })
    };
    let (app, _) = router(&root);
    let send = |path: &'static str, body: String| {
        let (app, token) = (app.clone(), owner.home_token.clone());
        async move {
            status_body(
                app.oneshot(post_json(path, &body, Some(&token)))
                    .await
                    .unwrap(),
            )
            .await
        }
    };
    earlier_ends(36 * 60 * 60);
    let (status, body) = send("/api/auth/home/unlock", phrase_body().to_string()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = send("/api/auth/sessions/sign-out", "{}".to_string()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!crate::HomeKeyVault::is_unlocked(&root));
    // A sign-in on another device that the clock allows still keeps Home open.
    let open = || crate::home_key_custody::active_session(&root, &root);
    assert!(!open());
    earlier_ends(crate::auth::AUTH_SESSION_TTL_SECS);
    assert!(open());
    earlier_ends(crate::auth::AUTH_SESSION_TTL_SECS + 3_600);
    assert!(!open());
}

#[test]
fn only_an_active_home_grant_with_its_own_owner_proof_keeps_custody() {
    use crate::auth::mutate_auth_state_for_test;
    let owner_session_remains = |root: &Path| crate::home_key_custody::active_session(root, root);
    let (_dir, root) = home();
    let _owner = super::passkey_authority(&root);
    assert!(owner_session_remains(&root));
    assert!(
        !crate::auth::reads::owner_session_remains(&root, |_, _| false),
        "an idle owner cannot keep Home open"
    );
    mutate_auth_state_for_test(&root, |state| {
        state.sessions[0].grant.apps.retain(|app| app != "home");
    });
    assert!(!owner_session_remains(&root));
    mutate_auth_state_for_test(&root, |state| {
        state.sessions[0].grant.apps.push("home".into());
        state.sessions[0].grant.proof_binding_id = "proof:retired".into();
    });
    assert!(!owner_session_remains(&root));
    mutate_auth_state_for_test(&root, |state| {
        state.sessions[0].grant.proof_binding_id = state.principals[0].proof_binding_id.clone();
        state.principals[0]
            .proof_binding
            .passkey
            .as_mut()
            .unwrap()
            .revoked_at = Some(1);
    });
    assert!(!owner_session_remains(&root));
    mutate_auth_state_for_test(&root, |state| {
        state.principals[0]
            .proof_binding
            .passkey
            .as_mut()
            .unwrap()
            .revoked_at = None;
        state.principals[0].retired_at = Some(1);
    });
    assert!(!owner_session_remains(&root));
}

/// A Recovery Kit gives the owner another person and another sign-in in one step.
/// Whoever looks in that moment sees the one or the other, never nobody: Home
/// would lock while it brings the Kit back.
#[test]
fn an_owner_whose_person_changes_never_looks_gone() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let (_dir, root) = home();
    let _owner = super::passkey_authority(&root);
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for round in 0..150 {
                crate::auth::mutate_auth_state_for_test(&root, |state| {
                    let person = format!("person:local:{round:032x}");
                    state.principals[0].principal_id = person.clone();
                    let mut next = state.sessions.last().unwrap().clone();
                    state.sessions.clear();
                    next.grant.principal_id = person;
                    next.grant.session_id = format!("auth:{round:032x}");
                    state.sessions.push(next);
                });
            }
            done.store(true, Ordering::Release);
        });
        let mut looked = 0;
        while !done.load(Ordering::Acquire) {
            assert!(
                crate::home_key_custody::active_session(&root, &root),
                "the owner looked gone at look {looked}"
            );
            looked += 1;
        }
        assert!(looked > 0);
    });
}

#[tokio::test]
async fn sign_out_of_last_owner_locks_even_with_a_live_guest() {
    let (_dir, root) = home();
    wrap_home(&root, PHRASE);
    let owner = super::passkey_authority(&root);
    let guest = super::passkey_authority_with_name_role(
        &root,
        None,
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let (app, registry) = router(&root);
    let wallet = Arc::new(TrackingWallet {
        locked: AtomicBool::new(true),
    });
    register(&registry, wallet.clone()).await;
    let (status, body) = status_body(
        app.clone()
            .oneshot(post_json(
                "/api/auth/home/unlock",
                &phrase_body(),
                Some(&owner.home_token),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!wallet.locked.load(Ordering::SeqCst));
    let (status, body) = status_body(
        app.clone()
            .oneshot(post_json(
                "/api/auth/sessions/sign-out",
                "{}",
                Some(&owner.home_token),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!crate::home_key_custody::HomeKeyVault::is_unlocked(&root));
    assert!(wallet.locked.load(Ordering::SeqCst));
    let (status, body) = status_body(
        app.oneshot(post_json(
            "/api/auth/sessions/sign-out",
            "{}",
            Some(&guest.home_token),
        ))
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!crate::home_key_custody::HomeKeyVault::is_unlocked(&root));
}

#[tokio::test]
async fn unconfirmed_provider_lock_signs_a_failed_result() {
    let (_dir, root) = home();
    crate::HomeKeyVault::unlock_for_test(&root).unwrap();
    let registry = ProviderRegistry::new();
    register(&registry, Arc::new(FailingLock)).await;
    let error = crate::lock_home_wallet(&root, Some(&registry))
        .await
        .unwrap_err();
    assert!(!crate::HomeKeyVault::is_unlocked(&root));
    assert_failed_lock(&root, &error.to_string());
}

fn assert_failed_lock(root: &Path, message: &str) {
    crate::auth::verify_auth_audit_chain_ready(root).unwrap();
    let state = crate::auth::load_auth_state(root).unwrap();
    let row = state
        .audit
        .iter()
        .rev()
        .find(|r| r.event_type == "auth.home.locked")
        .unwrap();
    assert!(row.signature.is_some() && row.signer_did.is_some());
    assert_eq!(row.result, "failed");
    assert_eq!(row.reason, message);
}

#[tokio::test]
async fn lock_failure_still_locks_the_home_vault() {
    let (_dir, root) = home();
    wrap_home(&root, PHRASE);
    let owner = super::passkey_authority(&root);
    let (app, registry) = router(&root);
    register(&registry, Arc::new(FailingLock)).await;
    let (status, body) = status_body(
        app.clone()
            .oneshot(post_json(
                "/api/auth/home/unlock",
                &phrase_body(),
                Some(&owner.home_token),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = status_body(
        app.oneshot(post_json(
            "/api/auth/home/lock",
            "{}",
            Some(&owner.home_token),
        ))
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(!crate::home_key_custody::HomeKeyVault::is_unlocked(&root));
    assert_eq!(body, "The wallet provider did not confirm the lock.");
    assert_signed_home_cycle(&root);
    assert_failed_lock(&root, &body);
}

fn assert_signed_home_cycle(root: &Path) {
    crate::auth::verify_auth_audit_chain_ready(root).unwrap();
    let state = crate::auth::load_auth_state(root).unwrap();
    let rows: Vec<_> = state
        .audit
        .iter()
        .filter(|row| row.event_type.starts_with("auth.home."))
        .map(|row| {
            assert!(row.signature.is_some() && row.signer_did.is_some());
            if row.event_type == "auth.home.unlocked" {
                assert!(row.principal_id.is_some());
            }
            row.event_type.as_str()
        })
        .collect();
    assert_eq!(rows, ["auth.home.unlocked", "auth.home.locked"]);
}

#[tokio::test]
async fn shared_wallet_provider_accepts_custody_operations() {
    let provider = super::MockWalletProvider::default();
    for request in [
        json!({"op":"unlock","storage_key_hex":"11".repeat(32)}),
        json!({"op":"lock"}),
    ] {
        assert_eq!(provider.send_raw(&request).await.unwrap()["status"], "ok");
    }
}

#[tokio::test]
async fn owner_unlock_accepts_128_characters_and_refuses_129_before_writing() {
    let (_dir, root) = home();
    let owner = super::passkey_authority(&root);
    let (app, _) = router(&root);
    for count in [129, 128] {
        if count == 128 {
            wrap_home(&root, &"🗝".repeat(count));
        }
        let body = json!({"passphrase": "🗝".repeat(count)}).to_string();
        let response = app
            .clone()
            .oneshot(post_json(
                "/api/auth/home/unlock",
                &body,
                Some(&owner.home_token),
            ))
            .await
            .unwrap();
        let (status, text) = status_body(response).await;
        if count == 129 {
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(text, "Use 12 to 128 characters");
            assert!(!archive_enc(&root).exists());
        } else {
            assert_eq!(status, StatusCode::OK, "{text}");
        }
    }
    crate::HomeKeyVault::lock(&root);
}

#[tokio::test]
async fn refused_legacy_key_stays_intact_until_the_provider_accepts_it() {
    let (_dir, root) = home();
    wrap_home(&root, PHRASE);
    let owner = super::passkey_authority(&root);
    let (app, registry) = router(&root);
    let legacy = "aB".repeat(32);
    let plain = write_legacy_hex(&root, &legacy);
    register(&registry, Arc::new(FailingUnlock)).await;
    let response = app
        .clone()
        .oneshot(owner_unlock(&owner.home_token))
        .await
        .unwrap();
    let (status, body) = status_body(response).await;
    // The files open. The wallet stays closed, says so, and keeps its key.
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("Wallet did not open"), "{body}");
    assert!(crate::HomeKeyVault::is_unlocked(&root));
    assert!(plain.exists());
    assert!(std::fs::read_to_string(&plain).unwrap() == legacy);
    assert!(!plain.with_extension("enc").exists());
    registry.unregister_sub_provider("wallet").await.unwrap();
    register(
        &registry,
        Arc::new(TrackingWallet {
            locked: AtomicBool::new(true),
        }),
    )
    .await;
    let response = app.oneshot(owner_unlock(&owner.home_token)).await.unwrap();
    let (status, body) = status_body(response).await;
    assert_eq!(status, StatusCode::OK);
    assert!(!body.contains("wallet_closed"), "{body}");
    assert!(!plain.exists() && plain.with_extension("enc").is_file());
    crate::HomeKeyVault::lock(&root);
}

#[tokio::test]
async fn startup_refusal_preserves_the_unverified_legacy_key() {
    let (_dir, root) = home();
    crate::HomeKeyVault::unlock_with_kek(&root, zeroize::Zeroizing::new(PHRASE.into())).unwrap();
    let legacy = "ff".repeat(32);
    let plain = write_legacy_hex(&root, &legacy);
    let replies = b"{\"status\":\"error\"}\n";
    let bridge =
        elastos_runtime::provider::ProviderBridge::from_io(&replies[..], tokio::io::sink());
    let err = crate::deliver_unlocked_home_key(&root, &bridge)
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "wallet provider refused the request");
    assert!(plain.exists());
    assert!(std::fs::read_to_string(&plain).unwrap() == legacy);
    assert!(!plain.with_extension("enc").exists());
    crate::HomeKeyVault::lock(&root);
}

async fn open_for_test(root: &Path, registry: Arc<ProviderRegistry>) -> anyhow::Result<()> {
    let gate = crate::wallet_key_custody::operation(root)
        .lock_owned()
        .await;
    let auth = crate::api::gateway::home_launch_auth_data_dir(root);
    let home = root.to_owned();
    tokio::task::spawn_blocking(move || {
        let _gate = gate;
        let _auth = crate::api::gateway::set_test_home_launch_auth_data_dir(&auth);
        crate::wallet_key_custody::open_home_wallet(
            &home,
            Some(&registry),
            zeroize::Zeroizing::new(PHRASE.into()),
            None,
            &|| Ok(()),
            || Ok(("test owner".into(), "test session".into())),
        )
    })
    .await?
}

#[tokio::test]
async fn audit_failures_leave_the_vault_and_provider_locked() {
    let (_dir, root) = home();
    let provider = Arc::new(TrackingWallet {
        locked: AtomicBool::new(true),
    });
    let registry = Arc::new(ProviderRegistry::new());
    register(&registry, provider.clone()).await;
    wrap_home(&root, PHRASE);
    let bad = tempfile::NamedTempFile::new().unwrap();
    let _auth = crate::api::gateway::set_test_home_launch_auth_data_dir(bad.path());
    let error = open_for_test(&root, registry.clone()).await.unwrap_err();
    assert_eq!(
        error.to_string(),
        "Home could not save the unlock audit record."
    );
    assert!(!crate::HomeKeyVault::is_unlocked(&root));
    assert!(provider.locked.load(Ordering::SeqCst));
    crate::HomeKeyVault::unlock_with_kek(&root, zeroize::Zeroizing::new(PHRASE.into())).unwrap();
    let error = crate::lock_home_wallet(&root, Some(&registry))
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Home locked, but its audit record could not be saved"
    );
    assert!(!crate::HomeKeyVault::is_unlocked(&root));
}

/// On a full disk the owner's passphrase opens Home, because Home gives up what
/// it kept for that. A wrong one costs nothing. With room again an unlock keeps
/// some for the next time.
#[tokio::test]
async fn a_full_disk_lets_the_owner_unlock_and_a_wrong_passphrase_costs_nothing() {
    use crate::disk_reserve::tests::{full, kept};
    let (_dir, root) = home();
    let root = root.canonicalize().unwrap();
    wrap_home(&root, PHRASE);
    let reserve = kept(&root);
    for (phrase, opens, no_room) in [
        ("some other passphrase", false, true),
        (PHRASE, true, true),
        (PHRASE, true, false),
    ] {
        crate::HomeKeyVault::lock(&root);
        let gate = crate::wallet_key_custody::operation(&root);
        let gate = gate.lock_owned().await;
        let dir = root.clone();
        let opened = tokio::task::spawn_blocking(move || {
            let _gate = gate;
            let _full = no_room.then(|| full(&dir));
            let phrase = zeroize::Zeroizing::new(phrase.to_owned());
            let owner = || Ok(("owner".to_owned(), "session".to_owned()));
            crate::wallet_key_custody::open_home_wallet(&dir, None, phrase, None, &|| Ok(()), owner)
        })
        .await
        .unwrap();
        assert_eq!(opened.is_ok(), opens, "{phrase}: {opened:?}");
        assert_eq!(reserve.exists(), !(opens && no_room), "{phrase}");
    }
    assert!(crate::HomeKeyVault::is_unlocked(&root));
    crate::HomeKeyVault::lock(&root);
}

#[tokio::test]
async fn startup_migrates_only_after_a_positive_reply() {
    let (_dir, root) = home();
    crate::HomeKeyVault::unlock_with_kek(&root, zeroize::Zeroizing::new(PHRASE.into())).unwrap();
    let plain = write_legacy_hex(&root, &"33".repeat(32));
    let replies = b"{\"status\":\"ok\"}\n";
    let bridge =
        elastos_runtime::provider::ProviderBridge::from_io(&replies[..], tokio::io::sink());
    crate::deliver_unlocked_home_key(&root, &bridge)
        .await
        .unwrap();
    assert!(!plain.exists() && plain.with_extension("enc").is_file());
    crate::HomeKeyVault::lock(&root);
}

fn owner_unlock(token: &str) -> Request<Body> {
    post_json("/api/auth/home/unlock", &phrase_body(), Some(token))
}

#[tokio::test]
async fn dropped_unlock_cannot_publish_from_the_blocking_worker() {
    use crate::wallet_key_custody::KDF;
    let (_dir, root) = home();
    wrap_home(&root, PHRASE);
    let owner = super::passkey_authority(&root);
    let (app, _) = router(&root);
    let directory = std::fs::File::open(archive_enc(&root).parent().unwrap()).unwrap();
    directory.lock().unwrap();
    // Park preparation in the existing Auth directory lock, then drop the HTTP future.
    let request = app.oneshot(owner_unlock(&owner.home_token));
    assert!(tokio::time::timeout(Duration::from_millis(100), request)
        .await
        .is_err());
    drop(directory);
    let _finished = tokio::time::timeout(Duration::from_secs(10), KDF.acquire_many(2))
        .await
        .unwrap()
        .unwrap();
    assert!(!crate::HomeKeyVault::is_unlocked(&root));
}

#[tokio::test]
async fn failed_provider_unlock_preserves_deferred_startup_until_success() {
    use crate::home_key_custody::{HomeKeyVault, StartupTask};
    let (_dir, root) = home();
    wrap_home(&root, PHRASE);
    let owner = super::passkey_authority(&root);
    let (app, registry) = router(&root);
    let ran = Arc::new(AtomicBool::new(false));
    let observed = ran.clone();
    HomeKeyVault::run_startup(&root, StartupTask::PublishedCids, move |dir| {
        HomeKeyVault::archive_key(dir)?;
        observed.store(true, Ordering::SeqCst);
        Ok(())
    })
    .unwrap();
    register(&registry, Arc::new(FailingUnlock)).await;
    let response = app
        .clone()
        .oneshot(owner_unlock(&owner.home_token))
        .await
        .unwrap();
    let (status, body) = status_body(response).await;
    // Work that waited for the files goes on without the wallet.
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(HomeKeyVault::is_unlocked(&root));
    assert!(ran.load(Ordering::SeqCst));
    HomeKeyVault::lock(&root);
}

#[tokio::test]
async fn revoked_owner_cannot_publish_after_provider_delivery() {
    let (_dir, root) = home();
    wrap_home(&root, PHRASE);
    let owner = super::passkey_authority(&root);
    let (app, registry) = router(&root);
    let provider = block_unlock(&registry).await;
    let legacy = write_legacy_hex(&root, &"11".repeat(32));
    let unlock = tokio::spawn(app.oneshot(owner_unlock(&owner.home_token)));
    tokio::time::timeout(Duration::from_secs(10), provider.started.notified())
        .await
        .unwrap();
    crate::auth::revoke_session_grant(&root, &owner.session_id, crate::auth::now_ts()).unwrap();
    provider.release.notify_one();
    let (status, body) = status_body(unlock.await.unwrap().unwrap()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body, "A signed-in Home owner is required");
    assert!(std::fs::read_to_string(&legacy).unwrap() == "11".repeat(32));
    assert!(!legacy.with_extension("enc").exists());
    assert!(provider.locked.load(Ordering::SeqCst));
    assert!(!crate::HomeKeyVault::is_unlocked(&root));
}

async fn block_unlock(registry: &ProviderRegistry) -> Arc<BlockingUnlock> {
    let provider = Arc::new(BlockingUnlock {
        stopped: Notify::new(),
        started: Arc::new(Notify::new()),
        release: Arc::new(Notify::new()),
        locked: AtomicBool::new(false),
    });
    register(registry, provider.clone()).await;
    provider
}

#[tokio::test]
async fn changed_legacy_key_after_ack_is_preserved_and_provider_relocks() {
    let (_dir, root) = home();
    wrap_home(&root, PHRASE);
    let owner = super::passkey_authority(&root);
    let (app, registry) = router(&root);
    let provider = block_unlock(&registry).await;
    let plain = write_legacy_hex(&root, &"11".repeat(32));
    let unlock = tokio::spawn(app.oneshot(owner_unlock(&owner.home_token)));
    tokio::time::timeout(Duration::from_secs(10), provider.started.notified())
        .await
        .unwrap();
    let other = "22".repeat(32);
    std::fs::write(&plain, &other).unwrap();
    provider.release.notify_one();
    let (status, body) = status_body(unlock.await.unwrap().unwrap()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("The wallet key changed during unlock. Try again."),
        "{body}"
    );
    assert!(provider.locked.load(Ordering::SeqCst));
    assert!(crate::HomeKeyVault::is_unlocked(&root));
    assert!(!plain.with_extension("enc").exists());
    assert!(std::fs::read_to_string(plain).unwrap() == other);
}

#[tokio::test]
async fn dropped_pending_provider_unlock_rolls_back_without_publishing() {
    let (_dir, root) = home();
    wrap_home(&root, PHRASE);
    let owner = super::passkey_authority(&root);
    let (app, registry) = router(&root);
    let provider = block_unlock(&registry).await;
    let legacy = write_legacy_hex(&root, &"11".repeat(32));
    let unlock = tokio::spawn(app.oneshot(owner_unlock(&owner.home_token)));
    tokio::time::timeout(Duration::from_secs(10), provider.started.notified())
        .await
        .unwrap();
    let visible = crate::HomeKeyVault::is_unlocked(&root);
    unlock.abort();
    assert!(unlock.await.unwrap_err().is_cancelled());
    provider.release.notify_one();
    tokio::time::timeout(Duration::from_secs(10), provider.stopped.notified())
        .await
        .expect("provider received lock after cancellation");
    assert!(provider.locked.load(Ordering::SeqCst));
    assert!(!visible && !crate::HomeKeyVault::is_unlocked(&root));
    assert!(std::fs::read_to_string(&legacy).unwrap() == "11".repeat(32));
    assert!(!legacy.with_extension("enc").exists());
}

#[tokio::test]
async fn a_wallet_that_refuses_its_key_does_not_close_the_home() {
    let (_dir, root) = home();
    crate::home_key_custody::HomeKeyVault::unlock_with_kek(
        &root,
        zeroize::Zeroizing::new(PHRASE.to_string()),
    )
    .unwrap();
    crate::wallet_key_custody::load_or_create_wallet_storage_key(&root).unwrap();
    let registry = Arc::new(ProviderRegistry::new());
    register(&registry, Arc::new(FailingUnlock)).await;
    open_for_test(&root, registry).await.unwrap();
    assert!(crate::home_key_custody::HomeKeyVault::is_unlocked(&root));
    let reason = crate::wallet_key_custody::closed_reason(&root).unwrap();
    assert!(reason.starts_with("Wallet did not open"), "{reason}");
    crate::HomeKeyVault::lock(&root);
}

#[tokio::test]
async fn unlock_and_lock_are_serialized() {
    let (_dir, root) = home();
    crate::home_key_custody::HomeKeyVault::unlock_with_kek(
        &root,
        zeroize::Zeroizing::new(PHRASE.into()),
    )
    .unwrap();
    crate::wallet_key_custody::load_or_create_wallet_storage_key(&root).unwrap();
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let provider = Arc::new(BlockingUnlock {
        stopped: Notify::new(),
        started: Arc::clone(&started),
        release: Arc::clone(&release),
        locked: AtomicBool::new(true),
    });
    let registry = Arc::new(ProviderRegistry::new());
    register(&registry, provider.clone()).await;
    let open_dir = root.clone();
    let open_registry = Arc::clone(&registry);
    let open = tokio::spawn(async move { open_for_test(&open_dir, open_registry).await });
    tokio::time::timeout(Duration::from_secs(5), started.notified())
        .await
        .expect("unlock reached the provider");
    let lock_dir = root.clone();
    let lock_registry = Arc::clone(&registry);
    let lock = tokio::spawn(async move {
        crate::wallet_key_custody::lock_home_wallet(&lock_dir, Some(lock_registry.as_ref())).await
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!lock.is_finished(), "lock ran while unlock held the Home");
    release.notify_one();
    open.await.unwrap().unwrap();
    lock.await.unwrap().unwrap();
    assert!(provider.locked.load(Ordering::SeqCst));
    assert!(!crate::home_key_custody::HomeKeyVault::is_unlocked(&root));
}

#[cfg(all(
    not(elastos_unsupported_os_check),
    any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "aarch64")
        )
    )
))]
mod confined {
    use super::super::wallet_migration::confined::{
        assert_locked, create_managed, invoke, pin, spawn_checked, spawn_wallet,
    };
    use super::{home, phrase_body, post_json, register, router, status_body, PHRASE};
    use crate::home_key_custody::HomeKeyVault;
    use crate::wallet_key_custody::{
        deliver_unlocked_home_key, lock_home_wallet, remember_wallet_bridge,
    };
    use axum::http::StatusCode;
    use elastos_runtime::provider::{CheckedExecutable, ProviderRegistry};
    use elastos_wallet_contract::WalletResultV2;
    use std::path::Path;
    use std::sync::Arc;
    use tower::ServiceExt;

    async fn assert_can_create(registry: &ProviderRegistry) {
        let created = invoke(registry, create_managed(true))
            .await
            .expect("create while unlocked");
        assert!(
            matches!(created.result, WalletResultV2::Ok { .. }),
            "{created:?}"
        );
    }

    async fn request_ok(app: &axum::Router, token: &str, path: &str, body: &str) {
        let response = app
            .clone()
            .oneshot(post_json(path, body, Some(token)))
            .await
            .unwrap();
        let (status, text) = status_body(response).await;
        assert_eq!(status, StatusCode::OK, "{path} {text}");
    }

    #[tokio::test]
    async fn unlocked_home_delivers_the_wallet_key_when_the_provider_starts() {
        let (_dir, root) = home();
        let mut running = spawn_wallet(&root).await;
        let registry = ProviderRegistry::new();
        register(&registry, running.provider.take().unwrap()).await;
        deliver_unlocked_home_key(&root, &running.bridge)
            .await
            .unwrap();
        assert_locked(&registry).await;
        assert!(!root
            .join("ElastOS/SystemServices/Wallet/wallet-key.enc")
            .exists());

        HomeKeyVault::unlock_with_kek(&root, zeroize::Zeroizing::new(PHRASE.to_string())).unwrap();
        deliver_unlocked_home_key(&root, &running.bridge)
            .await
            .unwrap();
        assert_can_create(&registry).await;
        lock_home_wallet(&root, Some(&registry)).await.unwrap();
        crate::test_support::on_provider_runtime(running.bridge.shutdown())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn lock_without_registry_after_a_prior_cycle_locks_the_provider() {
        let (_dir, root) = home();
        super::wrap_home(&root, PHRASE);
        let owner = super::super::passkey_authority(&root);
        let mut running = spawn_wallet(&root).await;
        remember_wallet_bridge(&root, Arc::clone(&running.bridge));
        let (app, registry) = router(&root);
        register(&registry, running.provider.take().unwrap()).await;
        request_ok(
            &app,
            &owner.home_token,
            "/api/auth/home/unlock",
            &phrase_body(),
        )
        .await;
        assert_can_create(&registry).await;
        request_ok(&app, &owner.home_token, "/api/auth/home/lock", "{}").await;
        assert_locked(&registry).await;
        request_ok(
            &app,
            &owner.home_token,
            "/api/auth/home/unlock",
            &phrase_body(),
        )
        .await;
        assert_can_create(&registry).await;
        lock_home_wallet(&root, None).await.unwrap();
        assert!(!HomeKeyVault::is_unlocked(&root));
        assert_locked(&registry).await;
        crate::test_support::on_provider_runtime(running.bridge.shutdown())
            .await
            .unwrap();
    }

    // Use a confined child with a fixed protocol transcript. Its exit watch
    // belongs to this bridge, even when other wallets run in parallel.
    fn stalled_wallet(data: &Path, prior_cycle: bool) -> CheckedExecutable {
        use elastos_common::test_process::TestCommand as _;
        let source = data.join("stalled.rs");
        let binary = data.join("stalled");
        let replies = if prior_cycle { "4" } else { "2" };
        std::fs::write(
            &source,
            r#"
            use std::io::{BufRead, Write};
            fn main() {
                let mut lines = std::io::stdin().lock().lines();
                // Init and unlock, optionally followed by lock and unlock.
                for _ in 0..REPLIES {
                    lines.next().unwrap().unwrap();
                    println!("{{\"status\":\"ok\",\"data\":{{}}}}");
                    std::io::stdout().flush().unwrap();
                }
                let lock = lines.next().unwrap().unwrap();
                assert!(lock.contains("\"op\":\"lock\""));
                // The wallet filter admits poll/ppoll on Linux.
                #[cfg(target_os = "macos")]
                type Count = u32;
                #[cfg(target_os = "linux")]
                type Count = std::os::raw::c_ulong;
                unsafe extern "C" { fn poll(fds: *mut std::ffi::c_void, n: Count, ms: i32) -> i32; }
                // SAFETY: zero descriptors, so poll accesses no array.
                unsafe { poll(std::ptr::null_mut(), 0, 30_000); }
            }
        "#
            .replace("REPLIES", replies),
        )
        .unwrap();
        let built = std::process::Command::new("rustc")
            .arg(&source)
            .arg("-o")
            .arg(&binary)
            .test_output()
            .unwrap();
        assert!(
            built.status.success(),
            "{}",
            String::from_utf8_lossy(&built.stderr)
        );
        pin(data, &binary)
    }

    async fn check_stalled_lock(prior_cycle: bool) {
        let (_dir, root) = home();
        super::wrap_home(&root, PHRASE);
        let owner = super::super::passkey_authority(&root);
        let mut running = spawn_checked(&root, &stalled_wallet(&root, prior_cycle)).await;
        let exit = running.bridge.clone_exit_watch().await.unwrap();
        remember_wallet_bridge(&root, Arc::clone(&running.bridge));
        let (app, registry) = router(&root);
        register(&registry, running.provider.take().unwrap()).await;
        request_ok(
            &app,
            &owner.home_token,
            "/api/auth/home/unlock",
            &phrase_body(),
        )
        .await;
        if prior_cycle {
            request_ok(&app, &owner.home_token, "/api/auth/home/lock", "{}").await;
            request_ok(
                &app,
                &owner.home_token,
                "/api/auth/home/unlock",
                &phrase_body(),
            )
            .await;
        }
        assert!(HomeKeyVault::is_unlocked(&root));
        assert!(exit.borrow().is_none());
        // The 5 s lock acknowledgement, 5 s shutdown and 5 s exit waits
        // are sequential. The fixture sleeps for 30 s unless force-reaped.
        request_ok(&app, &owner.home_token, "/api/auth/home/lock", "{}").await;
        assert!(!HomeKeyVault::is_unlocked(&root));
        let status = exit
            .borrow()
            .expect("the confined child was reaped before lock returned");
        assert!(libc::WIFSIGNALED(status), "unexpected exit status {status}");
        assert_eq!(libc::WTERMSIG(status), libc::SIGKILL);
        register(&registry, Arc::new(super::FailingUnlock)).await;
    }

    #[tokio::test]
    async fn hung_wallet_bridge_is_reaped_when_lock_is_not_acknowledged() {
        check_stalled_lock(false).await;
    }

    #[tokio::test]
    async fn lock_after_a_prior_cycle_still_reaps_a_hung_wallet_bridge() {
        check_stalled_lock(true).await;
    }
}

#[tokio::test]
async fn home_unlock_is_rate_limited() {
    let (_dir, root) = home();
    wrap_home(&root, PHRASE);
    let owner = super::passkey_authority(&root);
    let (app, _) = router(&root);
    let (status, body) = status_body(
        app.clone()
            .oneshot(post_json(
                "/api/auth/home/unlock",
                &phrase_body(),
                Some(&owner.home_token),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    for _ in 0..3 {
        let (status, body) = status_body(
            app.clone()
                .oneshot(owner_unlock(&owner.home_token))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    let (status, body) =
        status_body(app.oneshot(owner_unlock(&owner.home_token)).await.unwrap()).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert!(body.contains("Home unlock"), "{body}");
}

#[tokio::test]
async fn home_unlock_rejects_an_oversized_body() {
    let (_dir, root) = home();
    let (app, _) = router(&root);
    let owner = super::passkey_authority(&root);
    let huge = format!("{{\"passphrase\":\"{}\"}}", "a".repeat(2032));
    assert_eq!(huge.len(), 2049);
    let (status, _) = status_body(
        app.oneshot(post_json(
            "/api/auth/home/unlock",
            &huge,
            Some(&owner.home_token),
        ))
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn missing_hex_with_existing_wallet_state_does_not_write_a_fresh_wrap() {
    let (_dir, root) = home();
    wrap_home(&root, PHRASE);
    let owner = super::passkey_authority(&root);
    let (app, _) = router(&root);
    let (status, body) = status_body(
        app.clone()
            .oneshot(post_json(
                "/api/auth/home/unlock",
                &phrase_body(),
                Some(&owner.home_token),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = status_body(
        app.clone()
            .oneshot(post_json(
                "/api/auth/home/lock",
                "{}",
                Some(&owner.home_token),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let enc_path = root.join("ElastOS/SystemServices/Wallet/wallet-key.enc");
    std::fs::remove_file(&enc_path).unwrap();
    let wallet = root.join("ElastOS/SystemServices/Wallet");
    std::fs::write(
        wallet.join("wallet-state.json"),
        br#"{"managed_wallets":[{}],"recovery_check":{"nonce":[0,0,0,0,0,0,0,0,0,0,0,0],"tag":[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]}}"#,
    )
    .unwrap();
    let (status, body) =
        status_body(app.oneshot(owner_unlock(&owner.home_token)).await.unwrap()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("Your other files are open."), "{body}");
    assert!(!enc_path.exists());
    assert!(crate::home_key_custody::HomeKeyVault::is_unlocked(&root));
    crate::HomeKeyVault::lock(&root);
}

#[tokio::test]
async fn failed_lock_unregisters_a_dead_wallet_provider() {
    let (_dir, root) = home();
    wrap_home(&root, PHRASE);
    let owner = super::passkey_authority(&root);
    let (app, registry) = router(&root);
    register(
        &registry,
        Arc::new(DeadAfterFailedLock {
            lock_failed: AtomicBool::new(false),
        }),
    )
    .await;
    let (status, body) = status_body(
        app.clone()
            .oneshot(post_json(
                "/api/auth/home/unlock",
                &phrase_body(),
                Some(&owner.home_token),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = status_body(
        app.clone()
            .oneshot(post_json(
                "/api/auth/home/lock",
                "{}",
                Some(&owner.home_token),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert!(!crate::home_key_custody::HomeKeyVault::is_unlocked(&root));
    let (status, body) =
        status_body(app.oneshot(owner_unlock(&owner.home_token)).await.unwrap()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(crate::home_key_custody::HomeKeyVault::is_unlocked(&root));
}

#[tokio::test]
async fn revoke_session_of_the_last_human_locks_the_wallet() {
    let (_dir, root) = home();
    wrap_home(&root, PHRASE);
    let owner = super::passkey_authority(&root);
    let (app, _) = router(&root);
    let (status, body) = status_body(
        app.clone()
            .oneshot(post_json(
                "/api/auth/home/unlock",
                &phrase_body(),
                Some(&owner.home_token),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let path = format!("/api/auth/sessions/{}/revoke", owner.session_id);
    let (status, body) = status_body(
        app.oneshot(post_json(&path, "{}", Some(&owner.home_token)))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!crate::home_key_custody::HomeKeyVault::is_unlocked(&root));
}

#[tokio::test]
async fn passkey_revoke_of_the_last_human_locks_the_wallet() {
    let (_dir, root) = home();
    wrap_home(&root, PHRASE);
    let owner = super::passkey_authority(&root);
    super::add_second_active_passkey(
        &root,
        &owner.principal_id,
        crate::auth::RuntimePrincipalRole::Admin,
    );
    let (app, _) = router(&root);
    let (status, body) = status_body(
        app.clone()
            .oneshot(post_json(
                "/api/auth/home/unlock",
                &phrase_body(),
                Some(&owner.home_token),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let path = format!("/api/auth/passkeys/{}/revoke", owner.proof_binding_id);
    let (status, body) = status_body(
        app.oneshot(post_json(&path, "", Some(&owner.home_token)))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!crate::home_key_custody::HomeKeyVault::is_unlocked(&root));
}

#[tokio::test]
async fn unsupported_passphrase_settings_are_not_unauthorized() {
    let (_dir, root) = home();
    wrap_home(&root, PHRASE);
    let owner = super::passkey_authority(&root);
    let (app, _) = router(&root);
    let (status, body) = status_body(
        app.clone()
            .oneshot(post_json(
                "/api/auth/home/unlock",
                &phrase_body(),
                Some(&owner.home_token),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = status_body(
        app.clone()
            .oneshot(post_json(
                "/api/auth/home/lock",
                "{}",
                Some(&owner.home_token),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let enc = archive_enc(&root);
    let mut envelope: Value = serde_json::from_slice(&std::fs::read(&enc).unwrap()).unwrap();
    envelope["kdf_params"] = json!("argon2id:v=19,m=1,t=1,p=1,len=32");
    std::fs::write(&enc, serde_json::to_vec(&envelope).unwrap()).unwrap();
    let (status, body) =
        status_body(app.oneshot(owner_unlock(&owner.home_token)).await.unwrap()).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body, "unsupported Home passphrase settings");
}

#[tokio::test]
async fn empty_external_wallet_store_allows_the_first_home_unlock() {
    let (_dir, root) = home();
    wrap_home(&root, PHRASE);
    let owner = super::passkey_authority(&root);
    let wallet = root.join("ElastOS/SystemServices/Wallet");
    private_dir(&wallet);
    std::fs::write(
        wallet.join("wallet-state.json"),
        br#"{"accounts":[{"account_id":"wallet:ext"}],"managed_wallets":[],"challenges":[{"challenge_id":"c1"}]}"#,
    )
    .unwrap();
    let (app, _) = router(&root);
    let (status, body) = status_body(
        app.oneshot(post_json(
            "/api/auth/home/unlock",
            &phrase_body(),
            Some(&owner.home_token),
        ))
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(root
        .join("ElastOS/SystemServices/Wallet/wallet-key.enc")
        .exists());
    assert!(crate::home_key_custody::HomeKeyVault::is_unlocked(&root));
}

#[tokio::test]
async fn sign_out_leaves_the_wallet_open_while_an_owner_wallet_session_remains() {
    let (_dir, root) = home();
    wrap_home(&root, PHRASE);
    let owner = super::passkey_authority(&root);
    let grant =
        crate::auth::load_active_session_grant(&root, &owner.session_id, crate::auth::now_ts())
            .unwrap();
    let wallet_session =
        crate::auth::wallet_signin::tests::enabled_session_for_actor(&root, &grant);
    let wallet_token = super::issue_home_launch_token_for_auth_grant(
        &root,
        super::HOME_CAPSULE_ID,
        &wallet_session,
    )
    .unwrap();
    let (app, _) = router(&root);
    let (status, body) = status_body(
        app.clone()
            .oneshot(post_json(
                "/api/auth/home/unlock",
                &phrase_body(),
                Some(&owner.home_token),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = status_body(
        app.clone()
            .oneshot(post_json(
                "/api/auth/sessions/sign-out",
                "{}",
                Some(&owner.home_token),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(crate::home_key_custody::HomeKeyVault::is_unlocked(&root));
    let (status, body) = status_body(
        app.oneshot(post_json(
            "/api/auth/sessions/sign-out",
            "{}",
            Some(&wallet_token),
        ))
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!crate::home_key_custody::HomeKeyVault::is_unlocked(&root));
}

#[tokio::test]
async fn failed_lock_still_finishes_passkey_revoke_follow_up() {
    let (_dir, root) = home();
    wrap_home(&root, PHRASE);
    let owner = super::passkey_authority(&root);
    super::add_second_active_passkey(
        &root,
        &owner.principal_id,
        crate::auth::RuntimePrincipalRole::Admin,
    );
    let (app, registry) = router(&root);
    register(&registry, Arc::new(FailingLock)).await;
    let (status, body) = status_body(
        app.clone()
            .oneshot(post_json(
                "/api/auth/home/unlock",
                &phrase_body(),
                Some(&owner.home_token),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let path = format!("/api/auth/passkeys/{}/revoke", owner.proof_binding_id);
    let (status, body) = status_body(
        app.oneshot(post_json(&path, "", Some(&owner.home_token)))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body, "The wallet provider did not confirm the lock.");
    assert_failed_lock(&root, &body);
    assert!(!crate::home_key_custody::HomeKeyVault::is_unlocked(&root));
    let audit = crate::auth::load_auth_state(&root).unwrap().audit;
    assert!(
        audit
            .iter()
            .any(|event| event.event_type == "auth.passkey.revoked"),
        "{body} {audit:?}"
    );
}

#[tokio::test]
async fn failed_lock_still_retires_after_the_last_human_signs_out() {
    let (_dir, root) = home();
    wrap_home(&root, PHRASE);
    let owner = super::passkey_authority(&root);
    let (app, registry) = router(&root);
    register(&registry, Arc::new(FailingLock)).await;
    let (status, body) = status_body(
        app.clone()
            .oneshot(post_json(
                "/api/auth/home/unlock",
                &phrase_body(),
                Some(&owner.home_token),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = status_body(
        app.oneshot(post_json(
            "/api/auth/sessions/sign-out",
            "{}",
            Some(&owner.home_token),
        ))
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body, "The wallet provider did not confirm the lock.");
    assert_failed_lock(&root, &body);
    assert!(!crate::home_key_custody::HomeKeyVault::is_unlocked(&root));
    assert!(crate::auth::load_active_session_grant(
        &root,
        &owner.session_id,
        crate::auth::now_ts()
    )
    .is_err());
}

/// The wallet takes its time over the lock. The keys close without it, and the
/// person hears that Home goes on. The audit keeps both: closed, and not
/// confirmed by the wallet.
#[tokio::test]
async fn a_sign_out_does_not_wait_for_a_wallet_that_hangs() {
    let (_dir, root) = home();
    wrap_home(&root, PHRASE);
    let owner = super::passkey_authority(&root);
    let (app, registry) = router(&root);
    register(&registry, Arc::new(SilentLock)).await;
    let post = |uri: &'static str, body: String| {
        let request = post_json(uri, &body, Some(&owner.home_token));
        let app = app.clone();
        async move { status_body(app.oneshot(request).await.unwrap()).await }
    };
    let (status, body) = post("/api/auth/home/unlock", phrase_body()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = post("/api/auth/sessions/sign-out", "{}".into()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("may still be running"), "{body}");
    assert!(!crate::home_key_custody::HomeKeyVault::is_unlocked(&root));
    let closed = crate::auth::load_auth_state(&root).unwrap().audit;
    let closed = closed.last().unwrap();
    assert_eq!(closed.event_type, "auth.home.locked");
    assert_eq!(closed.result, "ok");
    assert_eq!(closed.principal_id.as_ref(), Some(&owner.principal_id));
    // The lock itself goes on and ends when the wallet has had its time.
    let gate = crate::wallet_key_custody::operation(&root);
    assert!(gate.try_lock().is_err(), "the lock was given up");
    let bound = std::time::Duration::from_secs(60);
    drop(tokio::time::timeout(bound, gate.lock()).await.unwrap());
    assert_failed_lock(&root, "The wallet provider did not confirm the lock.");
}

#[tokio::test]
async fn failed_lock_still_revokes_the_last_human_session() {
    let (_dir, root) = home();
    wrap_home(&root, PHRASE);
    let owner = super::passkey_authority(&root);
    let (app, registry) = router(&root);
    register(&registry, Arc::new(FailingLock)).await;
    let (status, body) = status_body(
        app.clone()
            .oneshot(post_json(
                "/api/auth/home/unlock",
                &phrase_body(),
                Some(&owner.home_token),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let path = format!("/api/auth/sessions/{}/revoke", owner.session_id);
    let (status, body) = status_body(
        app.oneshot(post_json(&path, "{}", Some(&owner.home_token)))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body, "The wallet provider did not confirm the lock.");
    assert_failed_lock(&root, &body);
    assert!(!crate::home_key_custody::HomeKeyVault::is_unlocked(&root));
    assert!(crate::auth::load_active_session_grant(
        &root,
        &owner.session_id,
        crate::auth::now_ts()
    )
    .is_err());
}

#[tokio::test]
async fn remembered_bridge_receives_the_second_lock_and_shutdown_after_refusal() {
    use crate::home_key_custody::HomeKeyVault;
    use crate::wallet_key_custody::{
        deliver_unlocked_home_key, lock_home_wallet, remember_wallet_bridge,
    };
    use elastos_runtime::provider::ProviderBridge;
    use tokio::io::AsyncBufReadExt;

    let (_dir, root) = home();
    // Two startup deliveries and two locks. The second lock is refused,
    // so the fifth request must be shutdown. All five lines fit in 1 KiB.
    let replies = b"{\"status\":\"ok\"}\n{\"status\":\"ok\"}\n{\"status\":\"ok\"}\n{\"status\":\"error\"}\n{\"status\":\"ok\"}\n";
    let (writer, reader) = tokio::io::duplex(1024);
    let bridge = Arc::new(ProviderBridge::from_io(&replies[..], writer));
    let owners = Arc::strong_count(&bridge);
    remember_wallet_bridge(&root, Arc::clone(&bridge));
    assert_eq!(
        Arc::strong_count(&bridge),
        owners,
        "BRIDGES must not keep a strong ProviderBridge"
    );
    let empty = ProviderRegistry::new();
    for registry in [None, Some(&empty)] {
        HomeKeyVault::unlock_with_kek(&root, zeroize::Zeroizing::new(PHRASE.to_string())).unwrap();
        deliver_unlocked_home_key(&root, &bridge).await.unwrap();
        lock_home_wallet(&root, registry).await.unwrap();
        assert!(!HomeKeyVault::is_unlocked(&root));
    }
    drop(bridge);
    let mut lines = tokio::io::BufReader::new(reader).lines();
    let mut first = None;
    for expected in ["unlock", "lock", "unlock", "lock", "shutdown"] {
        let line = lines
            .next_line()
            .await
            .unwrap()
            .unwrap_or_else(|| panic!("missing {expected}"));
        let request: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(request["op"], expected);
        if expected == "unlock" {
            let key = request["storage_key_hex"].as_str().unwrap();
            assert_eq!(key.len(), 64);
            assert!(first.get_or_insert_with(|| key.to_owned()) == key);
        }
    }
    assert!(lines.next_line().await.unwrap().is_none());
}

pub(super) struct TrackingWallet {
    pub(super) locked: AtomicBool,
}

#[async_trait]
impl Provider for TrackingWallet {
    async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("raw only".into()))
    }
    fn schemes(&self) -> Vec<&'static str> {
        vec!["wallet"]
    }
    fn name(&self) -> &'static str {
        "tracking-wallet"
    }
    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        match request.get("op").and_then(Value::as_str) {
            Some("unlock") => {
                self.locked.store(false, Ordering::SeqCst);
                Ok(json!({"status": "ok"}))
            }
            Some("lock") => {
                self.locked.store(true, Ordering::SeqCst);
                Ok(json!({"status": "ok"}))
            }
            _ => Err(ProviderError::Provider("unexpected wallet op".into())),
        }
    }
}

#[tokio::test]
async fn reunlock_load_failure_stops_the_wallet_provider() {
    let (_dir, root) = home();
    wrap_home(&root, PHRASE);
    let owner = super::passkey_authority(&root);
    let provider = Arc::new(TrackingWallet {
        locked: AtomicBool::new(true),
    });
    let (app, registry) = router(&root);
    register(&registry, provider.clone()).await;
    let (status, body) = status_body(
        app.clone()
            .oneshot(post_json(
                "/api/auth/home/unlock",
                &phrase_body(),
                Some(&owner.home_token),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!provider.locked.load(Ordering::SeqCst));
    let enc_path = root.join("ElastOS/SystemServices/Wallet/wallet-key.enc");
    let original = std::fs::read(&enc_path).unwrap();
    std::fs::set_permissions(&enc_path, std::fs::Permissions::from_mode(0o644)).unwrap();
    let (status, body) =
        status_body(app.oneshot(owner_unlock(&owner.home_token)).await.unwrap()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("Wallet did not open"), "{body}");
    assert_eq!(std::fs::read(enc_path).unwrap(), original);
    assert!(crate::home_key_custody::HomeKeyVault::is_unlocked(&root));
    assert!(
        provider.locked.load(Ordering::SeqCst),
        "a failed re-unlock must lock wallet-provider"
    );
}

#[tokio::test]
async fn sign_out_reads_remaining_owners_from_the_launch_auth_dir() {
    let (_dir, root) = home();
    let auth = tempfile::tempdir().unwrap();
    private_dir(&auth.path().join("identity"));
    std::fs::copy(
        root.join("identity/device.key"),
        auth.path().join("identity/device.key"),
    )
    .unwrap();
    let owner = super::passkey_authority(auth.path());
    let other = super::passkey_authority_with_name_role_credential(
        auth.path(),
        None,
        crate::auth::RuntimePrincipalRole::Admin,
        "second-owner",
    );
    let _launch = crate::api::gateway::set_test_home_launch_auth_data_dir(auth.path());
    let (app, _) = router(&root);
    crate::home_key_custody::HomeKeyVault::unlock_with_kek(
        &root,
        zeroize::Zeroizing::new(PHRASE.to_string()),
    )
    .unwrap();
    let (status, body) = status_body(
        app.clone()
            .oneshot(post_json(
                "/api/auth/sessions/sign-out",
                "{}",
                Some(&owner.home_token),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        crate::home_key_custody::HomeKeyVault::is_unlocked(&root),
        "the second owner session in the launch auth dir must keep the wallet open"
    );
    let (status, body) = status_body(
        app.oneshot(post_json(
            "/api/auth/sessions/sign-out",
            "{}",
            Some(&other.home_token),
        ))
        .await
        .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!crate::home_key_custody::HomeKeyVault::is_unlocked(&root));
}

struct LockedWalletRestore;

#[async_trait]
impl Provider for LockedWalletRestore {
    async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("raw only".into()))
    }
    fn schemes(&self) -> Vec<&'static str> {
        vec!["wallet"]
    }
    fn name(&self) -> &'static str {
        "locked-wallet-restore"
    }
    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        if request.get("op").and_then(Value::as_str) == Some("wallet_contract") {
            return Ok(json!({
                "status": "error",
                "code": "wallet_locked",
                "message": "Unlock the wallet first"
            }));
        }
        match request.get("op").and_then(Value::as_str) {
            Some("unlock") => Ok(json!({"status": "ok"})),
            Some("lock") => Ok(json!({"status": "ok"})),
            _ => Err(ProviderError::Provider("unexpected wallet op".into())),
        }
    }
}

#[tokio::test]
async fn locked_wallet_restore_reports_wallet_locked() {
    let (_dir, root) = home();
    let owner = super::passkey_authority(&root);
    let registry = Arc::new(ProviderRegistry::new());
    register(&registry, Arc::new(LockedWalletRestore)).await;
    let mut state = super::test_state(&root);
    state.provider_registry = Some(Arc::clone(&registry));
    let token = owner.home_token.clone();
    let authority = super::require_runtime_wallet_authority(
        &root,
        &{
            let mut headers = axum::http::HeaderMap::new();
            headers.insert(
                axum::http::header::HOST,
                axum::http::HeaderValue::from_static("localhost:61180"),
            );
            headers.insert(
                "origin",
                axum::http::HeaderValue::from_static("http://localhost:61180"),
            );
            headers.insert(
                "x-elastos-home-token",
                axum::http::HeaderValue::from_str(&token).unwrap(),
            );
            headers
        },
        &[super::HOME_CAPSULE_ID],
    )
    .unwrap();
    let (status, reason) = crate::api::auth_gateway::restore_managed_recovery_set_for_test(
        &state,
        &authority,
        elastos_wallet_contract::ManagedRecoverySetV1::new(Vec::new()).unwrap(),
    )
    .await;
    assert_eq!(reason, "wallet_locked");
    assert_eq!(status, "incomplete");
}

fn posted_origin(
    origin: &'static str,
    path: &str,
    body: &str,
    token: Option<&str>,
) -> Request<Body> {
    posted(origin, path, body, token)
}

fn wallet_sign(key: &k256::ecdsa::SigningKey, message: &str) -> String {
    let hash = elastos_runtime::auth::ethereum_signed_message_hash(message.as_bytes());
    let (sig, id) = key.sign_prehash_recoverable(&hash).unwrap();
    let mut bytes = sig.to_bytes().to_vec();
    bytes.push(id.to_byte() + 27);
    format!("0x{}", hex::encode(bytes))
}

async fn wallet_json(
    app: &axum::Router,
    origin: &'static str,
    path: &str,
    body: Value,
    token: Option<&str>,
) -> (StatusCode, Value) {
    let (status, text) = status_body(
        app.clone()
            .oneshot(posted_origin(origin, path, &body.to_string(), token))
            .await
            .unwrap(),
    )
    .await;
    (
        status,
        serde_json::from_str(&text).unwrap_or_else(|_| json!({"text": text})),
    )
}

const WALLET_ORIGIN: &str = "http://localhost:61180";
const WALLET_BROWSER: &str = "1111111111111111111111111111111111111111111111111111111111111111";

async fn add_and_signin_wallet(
    app: &axum::Router,
    root: &Path,
    owner: &super::TestPasskeyAuthority,
) -> (String, String) {
    let key = k256::ecdsa::SigningKey::from_bytes((&[7u8; 32]).into()).unwrap();
    let point = key.verifying_key().to_encoded_point(false);
    let address = format!(
        "0x{}",
        hex::encode(&Keccak256::digest(&point.as_bytes()[1..])[12..])
    );
    let (status, begin) = wallet_json(
        app,
        WALLET_ORIGIN,
        "/api/auth/wallet-methods/begin",
        json!({
            "action": "add",
            "proof_binding_id": "",
            "connector": "wallet-metamask",
            "address": address,
            "chain_id": 20,
            "browser_secret": WALLET_BROWSER
        }),
        Some(&owner.home_token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{begin}");
    let approval = super::issue_passkey_step_up_token_for_test(
        root,
        &owner.home_token,
        super::HOME_CAPSULE_ID,
        crate::auth::wallet_signin::OPERATION,
        &begin["approval"]["request"],
    )
    .unwrap();
    let (status, added) = wallet_json(
        app,
        WALLET_ORIGIN,
        "/api/auth/wallet-methods/complete",
        json!({
            "ceremony_id": begin["ceremony_id"],
            "browser_secret": WALLET_BROWSER,
            "signature": wallet_sign(&key, begin["message"].as_str().unwrap()),
            "signature_type": "personal_sign",
            "step_up_token": approval
        }),
        Some(&owner.home_token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{added}");
    let (status, begin) = wallet_json(
        app,
        WALLET_ORIGIN,
        "/api/auth/wallet/signin/begin",
        json!({
            "connector": "wallet-metamask",
            "address": address,
            "chain_id": 20,
            "browser_secret": WALLET_BROWSER
        }),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{begin}");
    let ceremony_id = begin["ceremony_id"].as_str().unwrap().to_string();
    let (status, session) = wallet_json(
        app,
        WALLET_ORIGIN,
        "/api/auth/wallet/signin/complete",
        json!({
            "ceremony_id": ceremony_id,
            "browser_secret": WALLET_BROWSER,
            "signature": wallet_sign(&key, begin["message"].as_str().unwrap()),
            "signature_type": "personal_sign"
        }),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{session}");
    (
        ceremony_id,
        added["proof_binding_id"].as_str().unwrap_or("").to_string(),
    )
}

#[tokio::test]
async fn cancelling_an_uncommitted_wallet_signin_leaves_the_locked_wallet_alone() {
    let (_dir, root) = home();
    wrap_home(&root, PHRASE);
    let owner = super::passkey_authority(&root);
    crate::auth::revoke_session_grant(&root, &owner.session_id, crate::auth::now_ts()).unwrap();
    let (app, registry) = router(&root);
    register(&registry, Arc::new(FailingLock)).await;
    let (status, begin) = wallet_json(
        &app,
        WALLET_ORIGIN,
        "/api/auth/wallet/signin/begin",
        json!({
            "connector": "wallet-metamask",
            "address": "0x1111111111111111111111111111111111111111",
            "chain_id": 20,
            "browser_secret": WALLET_BROWSER
        }),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{begin}");
    let id = begin["ceremony_id"].as_str().unwrap();
    let (status, cancelled) = wallet_json(
        &app,
        WALLET_ORIGIN,
        "/api/auth/wallet/cancel",
        json!({"ceremony_id": id, "browser_secret": WALLET_BROWSER}),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{cancelled}");
    assert_eq!(cancelled, json!({"status":"cancelled"}));
    assert_eq!(
        crate::auth::wallet_signin::inactive_attempts(&root).unwrap(),
        [id]
    );
    assert_eq!(registry.sub_provider_schemes().await, ["wallet"]);
    assert!(!crate::HomeKeyVault::is_unlocked(&root));
    assert!(!crate::auth::load_auth_state(&root)
        .unwrap()
        .audit
        .iter()
        .any(|event| event.event_type == "auth.home.locked"));
}

#[tokio::test]
async fn cancelling_the_last_wallet_signin_locks_the_wallet() {
    cancel_last_signin(false, false).await;
}

#[tokio::test]
async fn cancel_reports_lock_failure_after_revocation() {
    cancel_last_signin(true, false).await;
}

#[tokio::test]
async fn cancelled_wallet_signin_reports_audit_failure_after_confirmed_lock() {
    cancel_last_signin(false, true).await;
}

async fn cancel_last_signin(fail_lock: bool, fail_audit: bool) {
    let (_dir, root) = home();
    wrap_home(&root, PHRASE);
    let owner = super::passkey_authority(&root);
    let (app, registry) = router(&root);
    if fail_lock {
        register(&registry, Arc::new(FailingLock)).await;
    } else if fail_audit {
        register(&registry, Arc::new(InterruptLockAudit(root.clone()))).await;
    }
    let (status, body) = status_body(
        app.clone()
            .oneshot(post_json(
                "/api/auth/home/unlock",
                &phrase_body(),
                Some(&owner.home_token),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (ceremony_id, _) = add_and_signin_wallet(&app, &root, &owner).await;
    let (status, body) = status_body(
        app.clone()
            .oneshot(post_json(
                "/api/auth/sessions/sign-out",
                "{}",
                Some(&owner.home_token),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(crate::home_key_custody::HomeKeyVault::is_unlocked(&root));
    let (status, cancelled) = wallet_json(
        &app,
        WALLET_ORIGIN,
        "/api/auth/wallet/cancel",
        json!({"ceremony_id": ceremony_id, "browser_secret": WALLET_BROWSER}),
        None,
    )
    .await;
    if fail_audit {
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(
            cancelled,
            json!({"error":"wallet_lock_failed","status":"cancelled","message":"Wallet sign-in was cancelled. Home locked, but its audit record could not be saved."})
        );
    } else if fail_lock {
        assert_eq!(status, StatusCode::CONFLICT, "{cancelled}");
        assert_eq!(
            cancelled,
            json!({"error":"wallet_lock_failed","status":"cancelled","message":"Wallet sign-in was cancelled. The wallet provider did not confirm the lock."})
        );
        assert!(crate::auth::wallet_signin::sessions(
            &root,
            &crate::auth::load_auth_state(&root).unwrap()
        )
        .unwrap()
        .is_empty());
    } else {
        assert_eq!(status, StatusCode::OK, "{cancelled}");
    }
    assert!(!crate::home_key_custody::HomeKeyVault::is_unlocked(&root));
}

#[tokio::test]
async fn removing_the_last_wallet_method_locks_the_wallet() {
    remove_last_method(false, false).await;
}

#[tokio::test]
async fn removal_reports_lock_failure_after_revocation() {
    remove_last_method(true, false).await;
}

#[tokio::test]
async fn removed_wallet_signin_reports_audit_failure_after_confirmed_lock() {
    remove_last_method(false, true).await;
}

async fn remove_last_method(fail_lock: bool, fail_audit: bool) {
    let (_dir, root) = home();
    wrap_home(&root, PHRASE);
    let owner = super::passkey_authority(&root);
    let (app, registry) = router(&root);
    if fail_lock {
        register(&registry, Arc::new(FailingLock)).await;
    } else if fail_audit {
        register(&registry, Arc::new(InterruptLockAudit(root.clone()))).await;
    }
    let (status, body) = status_body(
        app.clone()
            .oneshot(post_json(
                "/api/auth/home/unlock",
                &phrase_body(),
                Some(&owner.home_token),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_ceremony, method_id) = add_and_signin_wallet(&app, &root, &owner).await;
    let (status, body) = status_body(
        app.clone()
            .oneshot(post_json(
                "/api/auth/sessions/sign-out",
                "{}",
                Some(&owner.home_token),
            ))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(crate::home_key_custody::HomeKeyVault::is_unlocked(&root));
    let grant =
        crate::auth::wallet_signin::sessions(&root, &crate::auth::load_auth_state(&root).unwrap())
            .unwrap()
            .into_iter()
            .next()
            .expect("wallet session");
    let wallet_token =
        super::issue_home_launch_token_for_auth_grant(&root, super::HOME_CAPSULE_ID, &grant.grant)
            .unwrap();
    let (status, begin) = wallet_json(
        &app,
        WALLET_ORIGIN,
        "/api/auth/wallet-methods/begin",
        json!({
            "action": "remove",
            "proof_binding_id": method_id,
            "connector": "wallet-metamask",
            "address": "",
            "chain_id": 20,
            "browser_secret": WALLET_BROWSER
        }),
        Some(&wallet_token),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{begin}");
    let approval = super::issue_passkey_step_up_token_for_test(
        &root,
        &wallet_token,
        super::HOME_CAPSULE_ID,
        crate::auth::wallet_signin::OPERATION,
        &begin["approval"]["request"],
    )
    .unwrap();
    let key = k256::ecdsa::SigningKey::from_bytes((&[7u8; 32]).into()).unwrap();
    let (status, removed) = wallet_json(
        &app,
        WALLET_ORIGIN,
        "/api/auth/wallet-methods/complete",
        json!({
            "ceremony_id": begin["ceremony_id"],
            "browser_secret": WALLET_BROWSER,
            "signature": wallet_sign(&key, begin["message"].as_str().unwrap_or("")),
            "signature_type": "personal_sign",
            "step_up_token": approval
        }),
        Some(&wallet_token),
    )
    .await;
    if fail_audit {
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(
            removed,
            json!({"error":"wallet_lock_failed","status":"removed","message":"The wallet method was removed. Home locked, but its audit record could not be saved."})
        );
    } else if fail_lock {
        assert_eq!(status, StatusCode::CONFLICT, "{removed}");
        assert_eq!(
            removed,
            json!({"error":"wallet_lock_failed","status":"removed","message":"The wallet method was removed. The wallet provider did not confirm the lock."})
        );
        assert!(crate::auth::wallet_signin::sessions(
            &root,
            &crate::auth::load_auth_state(&root).unwrap()
        )
        .unwrap()
        .is_empty());
    } else {
        assert_eq!(status, StatusCode::OK, "{removed}");
        assert_eq!(removed["status"], "removed", "{removed}");
    }
    assert!(!crate::home_key_custody::HomeKeyVault::is_unlocked(&root));
}

/// Setting the passphrase can end at any write. What is on disk then opens the
/// same two keys, with the passphrase or without one.
#[tokio::test]
async fn a_stop_at_any_write_leaves_one_usable_set_of_keys() {
    use crate::auth::archive_custody::stop;
    use crate::wallet_key_custody::{open_home_wallet, passphrase_set, wrapped_pair_for_test};
    fn copy(from: &Path, to: &Path) {
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let target = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                private_dir(&target);
                copy(&entry.path(), &target);
            } else {
                std::fs::copy(entry.path(), target).unwrap();
            }
        }
    }
    let wallet_key = "11".repeat(32);
    for (step, set) in [
        ("wallet wrapped", false),
        ("archive wrapped", true),
        ("archive removed", true),
        ("wallet erased", true),
        ("", true),
    ] {
        let (_dir, root) = home();
        let archive = archive_enc(&root).with_extension("");
        std::fs::create_dir_all(archive.parent().unwrap()).unwrap();
        std::io::Write::write_all(
            &mut crate::auth_state_files::open_new_secret_file(&archive).unwrap(),
            &[9; 32],
        )
        .unwrap();
        write_legacy_hex(&root, &wallet_key);
        let (_app, registry) = router(&root);
        let wallet = TrackingWallet {
            locked: AtomicBool::new(true),
        };
        register(&registry, Arc::new(wallet)).await;
        let dir = root.clone();
        let ended = tokio::task::spawn_blocking(move || {
            stop::at(step);
            let phrase = || zeroize::Zeroizing::new(PHRASE.to_owned());
            let owner = || Ok(("owner".to_owned(), "session".to_owned()));
            let result = crate::home_key_custody::wrap(&dir, phrase(), || Ok("owner".into()))
                .and_then(|()| {
                    open_home_wallet(&dir, Some(&registry), phrase(), None, &|| Ok(()), owner)
                });
            stop::at("");
            result
        })
        .await;
        assert_eq!(ended.is_err(), !step.is_empty(), "{step}");
        // The next start reads the disk as it is.
        let (_next, after) = home();
        copy(&root, &after);
        assert_eq!(passphrase_set(&after), set, "{step}");
        if set {
            wrap_home(&after, PHRASE);
        }
        let (opened, wallet) = wrapped_pair_for_test(&after, PHRASE).unwrap();
        assert_eq!(opened[..], [9; 32], "{step}");
        assert_eq!(hex::encode(&wallet[..]), wallet_key, "{step}");
        if set {
            let plain = archive_enc(&after).with_extension("");
            assert!(!plain.exists(), "{step}");
        } else {
            // The owner tries again, with another passphrase.
            let other = "another Home passphrase";
            wrap_home(&after, other);
            let (opened, wallet) = wrapped_pair_for_test(&after, other).unwrap();
            assert_eq!(opened[..], [9; 32], "{step}");
            assert_eq!(hex::encode(&wallet[..]), wallet_key, "{step}");
        }
        crate::HomeKeyVault::lock(&root);
        crate::HomeKeyVault::lock(&after);
    }
}

/// The passphrase was set and recorded, and the machine stopped before the first
/// unlock: both wallet files are there. When the wrapped Home key is lost then,
/// Home still knows about the passphrase, with and without an old Home key.
#[tokio::test]
async fn a_stop_after_setting_the_passphrase_is_not_forgotten() {
    let (_dir, root) = home();
    super::passkey_authority(&root);
    let archive = archive_enc(&root).with_extension("");
    let plant = |key: [u8; 32]| {
        std::fs::create_dir_all(archive.parent().unwrap()).unwrap();
        std::io::Write::write_all(
            &mut crate::auth_state_files::open_new_secret_file(&archive).unwrap(),
            &key,
        )
        .unwrap();
    };
    plant([9; 32]);
    let hex = write_legacy_hex(&root, &"11".repeat(32));
    let dir = root.clone();
    tokio::task::spawn_blocking(move || {
        let phrase = zeroize::Zeroizing::new(PHRASE.to_owned());
        crate::home_key_custody::wrap(&dir, phrase, || Ok("owner".into()))
    })
    .await
    .unwrap()
    .unwrap();
    assert!(hex.exists() && hex.with_extension("enc").exists() && !archive.exists());
    let recorded = |event: &str| {
        let state = crate::auth::load_auth_state(&root).unwrap();
        state.audit.iter().any(|row| row.event_type == event)
    };
    assert!(recorded("auth.home.keys_wrapped") && !recorded("auth.home.unlocked"));
    std::fs::remove_file(archive_enc(&root)).unwrap();
    for old_key in [false, true] {
        if old_key {
            plant([9; 32]);
        }
        let Err(error) = crate::HomeKeyVault::inspect(&root) else {
            panic!("a Home without its wrapped key went on, old key: {old_key}");
        };
        assert_eq!(
            error.to_string(),
            crate::auth::archive_custody::KEY_LOST,
            "old key: {old_key}"
        );
        assert!(!archive_enc(&root).exists());
    }
}

#[tokio::test]
async fn a_lock_the_wallet_does_not_confirm_still_stops_the_apps() {
    use std::sync::atomic::Ordering::SeqCst;
    let (_dir, root) = home();
    wrap_home(&root, PHRASE);
    let owner = super::passkey_authority(&root);
    crate::HomeKeyVault::unlock_with_kek(&root, zeroize::Zeroizing::new(PHRASE.into())).unwrap();
    let done = StatusCode::NO_CONTENT;
    let calls = super::home_lock::managed_runtime(&root, done, done).await;
    let (app, registry) = router(&root);
    register(&registry, Arc::new(FailingLock)).await;
    let request = post_json("/api/auth/home/lock", "{}", Some(&owner.home_token));
    let (status, body) = status_body(app.oneshot(request).await.unwrap()).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body, "The wallet provider did not confirm the lock.");
    assert_eq!(calls.lock.load(SeqCst), 1);
    assert!(!crate::HomeKeyVault::is_unlocked(&root));
}

#[tokio::test]
async fn cli_wrap_refuses_an_unconfirmed_wallet_lock_before_writing() {
    let (_dir, root) = home();
    let owner = super::passkey_authority(&root);
    let command = super::KeyCommand::WrapKeys {
        without_recovery_kit: true,
        recovery_kit_saved: false,
    };
    let token = super::owner_key_command_grant(&root, &owner, command);
    let plain = archive_enc(&root).with_extension("");
    // An updated Home. The production writer accepts only a wrapped key.
    std::io::Write::write_all(
        &mut crate::auth_state_files::open_new_secret_file(&plain).unwrap(),
        &[9; 32],
    )
    .unwrap();
    let (app, registry) = router(&root);
    register(&registry, Arc::new(FailingLock)).await;
    let input = json!({"passphrase": PHRASE, "without_recovery_kit": true});
    let request = Request::post("/api/auth/home/wrap-keys")
        .header("host", "localhost:61180")
        .header("x-elastos-home-token", token)
        .header("content-type", "application/json")
        .body(Body::from(input.to_string()))
        .unwrap();
    let (status, body) = status_body(app.oneshot(request).await.unwrap()).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body, "The wallet provider did not confirm the lock.");
    assert_failed_lock(&root, &body);
    assert!(!archive_enc(&root).exists());
    assert_eq!(std::fs::read(plain).unwrap(), [9; 32]);
}

#[tokio::test]
async fn idle_watcher_locks_the_registered_wallet_and_signs_once() {
    let (_dir, root) = home();
    crate::HomeKeyVault::unlock_for_test(&root).unwrap();
    let wallet = Arc::new(TrackingWallet {
        locked: AtomicBool::new(false),
    });
    let registry = Arc::new(ProviderRegistry::new());
    register(&registry, wallet.clone()).await;
    let watcher = tokio::spawn(crate::home_key_custody::watch_sessions(
        root.clone(),
        Some(registry),
    ));
    // One-second watcher interval plus a five-second acknowledgement.
    tokio::time::timeout(Duration::from_secs(10), async {
        while crate::HomeKeyVault::is_unlocked(&root) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    watcher.abort();
    let _ = watcher.await;
    let _settled = crate::wallet_key_custody::operation(&root)
        .lock_owned()
        .await;
    assert!(wallet.locked.load(Ordering::SeqCst));
    crate::auth::verify_auth_audit_chain_ready(&root).unwrap();
    let state = crate::auth::load_auth_state(&root).unwrap();
    let mut rows = state
        .audit
        .iter()
        .filter(|r| r.event_type == "auth.home.locked");
    let row = rows.next().unwrap();
    assert_eq!(row.reason, "no active owner session");
    assert_eq!(row.result, "ok");
    assert!(rows.next().is_none());
}

pub(in crate::api::gateway) async fn shutdown_wallet(
    root: &Path,
    fail: bool,
) -> (Arc<ProviderRegistry>, impl Fn() -> bool) {
    // Keep the idle watcher out of the shutdown test on slow hosts.
    super::passkey_authority(root);
    let registry = Arc::new(ProviderRegistry::new());
    let wallet = Arc::new(TrackingWallet {
        locked: AtomicBool::new(false),
    });
    if fail {
        register(&registry, Arc::new(FailingLock)).await;
    } else {
        register(&registry, wallet.clone()).await;
    }
    (registry, move || wallet.locked.load(Ordering::SeqCst))
}

struct SettlingWallet {
    home: PathBuf,
    attempts: std::sync::atomic::AtomicUsize,
    succeeds_on: usize,
    retried: Notify,
}

#[async_trait]
impl Provider for SettlingWallet {
    async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("raw only".into()))
    }
    fn schemes(&self) -> Vec<&'static str> {
        vec!["wallet"]
    }
    fn name(&self) -> &'static str {
        "settling-wallet"
    }
    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        assert_eq!(request["op"], "lock");
        Err(ProviderError::Unavailable("lock unconfirmed".into()))
    }
    async fn shutdown(&self) -> Result<(), ProviderError> {
        let attempt = self.attempts.fetch_add(1, Ordering::SeqCst) + 1;
        if attempt > 1 {
            assert!(!crate::HomeKeyVault::is_unlocked(&self.home));
            assert_failed_lock(&self.home, "The wallet provider did not confirm the lock.");
            self.retried.notify_one();
        }
        if attempt < self.succeeds_on {
            return Err(ProviderError::Unavailable("still settling".into()));
        }
        Ok(())
    }
}

/// The wallet lets go at the second try, and then an app hangs. Home says that
/// something may still run from the moment it is locked until all has stopped.
#[tokio::test]
async fn a_lock_with_a_slow_wallet_says_so_until_the_apps_have_stopped() {
    let (_dir, root) = home();
    crate::HomeKeyVault::unlock_with_kek(&root, zeroize::Zeroizing::new(PHRASE.into())).unwrap();
    let wallet = Arc::new(SettlingWallet {
        home: root.clone(),
        attempts: Default::default(),
        succeeds_on: 2,
        retried: Notify::new(),
    });
    let registry = Arc::new(ProviderRegistry::new());
    register(&registry, wallet).await;
    let done = StatusCode::NO_CONTENT;
    let (go, held) = tokio::sync::watch::channel(false);
    let calls = super::home_lock::managed_runtime_that_waits(&root, done, done, held).await;
    let says_so = || {
        let status = crate::api::home_lock_gateway::home_lock_status(&root).unwrap();
        assert!(status.locked);
        status.lock_unfinished.is_some()
    };
    let soon = || tokio::time::sleep(Duration::from_millis(10));
    let lock = crate::wallet_key_custody::lock_if_idle(&root, Some(registry), None);
    let look = async {
        while crate::HomeKeyVault::is_unlocked(&root) {
            soon().await;
        }
        assert!(says_so(), "the wallet has not let go");
        while calls.lock.load(Ordering::SeqCst) == 0 {
            soon().await;
        }
        assert!(says_so(), "the app hangs");
        go.send_replace(true);
    };
    let both = async { tokio::join!(lock, look) };
    let (locked, ()) = tokio::time::timeout(Duration::from_secs(30), both)
        .await
        .expect("the lock goes on");
    let unconfirmed = "The wallet provider did not confirm the lock.";
    assert_eq!(locked.unwrap_err().to_string(), unconfirmed);
    assert!(!says_so());
}

/// The same moment as in `a_sign_out_whose_lock_has_just_ended_says_nothing_of_a_running_app`,
/// with a wallet that let go only at the second try.
#[test]
fn a_sign_out_says_nothing_of_a_slow_wallet_that_has_just_stopped() {
    // The lock has the one worker. The sign-out's own step comes after it.
    let runtime = super::home_lock::one_worker();
    let _entered = runtime.enter();
    let (_dir, root) = home();
    crate::HomeKeyVault::unlock_with_kek(&root, zeroize::Zeroizing::new(PHRASE.into())).unwrap();
    let wallet = Arc::new(SettlingWallet {
        home: root.clone(),
        attempts: Default::default(),
        succeeds_on: 2,
        retried: Notify::new(),
    });
    runtime.block_on(async {
        let registry = Arc::new(ProviderRegistry::new());
        register(&registry, wallet).await;
        let done = StatusCode::NO_CONTENT;
        let (go, held) = tokio::sync::watch::channel(false);
        let calls = super::home_lock::managed_runtime_that_waits(&root, done, done, held).await;
        let sign_out =
            crate::wallet_key_custody::lock_for_sign_out(&root, Some(registry), None, false);
        let look = async {
            while calls.lock.load(Ordering::SeqCst) == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(crate::wallet_key_custody::lock_is_unfinished(&root));
            // The sign-out waits this long, and it began earlier.
            tokio::time::sleep(crate::wallet_key_custody::STOP_WAIT).await;
            go.send_replace(true);
        };
        let both = async { tokio::join!(sign_out, look) };
        let (may_run, ()) = tokio::time::timeout(Duration::from_secs(30), both)
            .await
            .expect("the sign-out is answered");
        assert!(!may_run.unwrap());
        assert!(!crate::wallet_key_custody::lock_is_unfinished(&root));
        assert!(!crate::HomeKeyVault::is_unlocked(&root));
    });
}

/// A lock has ended and Home was opened again before the sign-out closes the
/// keys. What was opened may run, so the end of the earlier lock says nothing.
#[test]
fn a_sign_out_after_a_new_unlock_says_what_may_run() {
    let runtime = super::home_lock::one_worker();
    let _entered = runtime.enter();
    let (_dir, root) = home();
    let gate = crate::wallet_key_custody::operation(&root);
    runtime.block_on(async {
        let other = gate.lock().await;
        let sign_out = crate::wallet_key_custody::lock_for_sign_out(&root, None, None, false);
        // It has the one worker before the sign-out has waited long enough.
        let change = async {
            let dir = root.clone();
            tokio::task::spawn_blocking(move || {
                let lock = crate::wallet_key_custody::lock_under_gate;
                lock(&dir, &dir, None, None, "an earlier lock").unwrap();
                let phrase = zeroize::Zeroizing::new(PHRASE.into());
                crate::HomeKeyVault::unlock_with_kek(&dir, phrase).unwrap();
            })
            .await
            .unwrap();
        };
        let (may_run, ()) = tokio::join!(sign_out, change);
        assert!(may_run.unwrap());
        assert!(!crate::HomeKeyVault::is_unlocked(&root));
        assert!(crate::wallet_key_custody::lock_is_unfinished(&root));
        drop(other);
        let settled = tokio::time::timeout(Duration::from_secs(30), gate.lock()).await;
        drop(settled.expect("the lock ends"));
        assert!(!crate::wallet_key_custody::lock_is_unfinished(&root));
    });
}

/// When the apps of a sign-out's lock answer.
#[derive(Clone, Copy, PartialEq)]
enum Apps {
    AtOnce,
    AfterTheAnswer,
    /// The sign-out has stopped waiting, and its own step comes after the end.
    BeforeItsStep,
    /// The step has begun and waits for its turn at the keys.
    AtItsStep,
}

/// Who else changes something while a sign-out waits.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Other {
    Nobody,
    /// Home locks and opens before the sign-out has its turn.
    LockAndUnlock,
    /// An unlock ends after the sign-out has closed the keys.
    Unlock,
    /// Home opens again between the end of the lock and the step.
    UnlockAfterTheEnd,
    /// Home opens again between the look of the step and its closing.
    UnlockAtItsStep,
    /// The watcher finishes an earlier lock.
    Retry,
    /// An owner signs in while the lock goes on.
    SignIn,
    /// An owner signs in before the sign-out has its turn. Home stays open.
    SignInFirst,
    /// Home has no passphrase yet, so nothing is locked and its wallet stays.
    NoPassphrase,
}

struct Order {
    /// The question at which the wallet lets go. Without one there is no wallet.
    wallet: usize,
    refused: bool,
    apps: Apps,
    other: Other,
    /// The answer of the sign-out: something may still run.
    says: bool,
    /// The lock has ended and something is left for the watcher.
    left: bool,
}

/// Every order in which the stop, the wait of a sign-out, a further try, the
/// step of the sign-out and the end of its lock can meet. In each the answer is
/// what the lock status says, and that sentence comes once and goes once.
#[test]
fn every_order_of_a_sign_out_and_its_lock_says_what_may_run() {
    use {Apps::*, Other::*};
    let orders = [
        // (wallet, refused, apps, other, says, left)
        (0, false, AtOnce, Nobody, false, false),
        (0, true, AtOnce, Nobody, true, true),
        (0, false, AfterTheAnswer, Nobody, true, false),
        (0, true, AfterTheAnswer, Nobody, true, true),
        (0, false, BeforeItsStep, Nobody, false, false),
        (0, true, BeforeItsStep, Nobody, true, true),
        (2, false, AfterTheAnswer, Nobody, true, false),
        (2, false, BeforeItsStep, Nobody, false, false),
        (2, true, BeforeItsStep, Nobody, true, true),
        // The wallet lets go just when the sign-out stops waiting.
        (3, false, AfterTheAnswer, Nobody, true, false),
        (4, false, AtOnce, Nobody, true, true),
        (4, false, AfterTheAnswer, Nobody, true, true),
        (0, false, AtOnce, LockAndUnlock, true, false),
        (0, false, AfterTheAnswer, Unlock, true, false),
        (0, false, BeforeItsStep, UnlockAfterTheEnd, false, false),
        (0, false, AtItsStep, UnlockAtItsStep, false, false),
        (4, false, AfterTheAnswer, Retry, true, false),
        (0, false, AfterTheAnswer, SignIn, true, false),
        (0, false, AtOnce, SignInFirst, false, false),
        (1, false, AtOnce, NoPassphrase, false, false),
    ];
    let ready = orders.map(|(wallet, refused, apps, other, says, left)| {
        let one = apps == BeforeItsStep || other == LockAndUnlock;
        let runtime = if one {
            super::home_lock::one_worker()
        } else {
            let mut runtime = tokio::runtime::Builder::new_current_thread();
            runtime.enable_all().build().unwrap()
        };
        let entered = runtime.enter();
        let home = home();
        if other != NoPassphrase {
            open_with_phrase(&home.1);
        }
        drop(entered);
        let order = Order {
            wallet,
            refused,
            apps,
            other,
            says,
            left,
        };
        (runtime, home, order)
    });
    // Side by side, because each waits for some seconds.
    let failed = std::thread::scope(|scope| {
        let runs = ready.map(|(runtime, home, order)| {
            scope.spawn(move || {
                let _entered = runtime.enter();
                // The folder goes only when the order has ended.
                let (_dir, root) = home;
                let walk = walk(&root, &order);
                let bound = tokio::time::timeout(Duration::from_secs(30), walk);
                runtime.block_on(bound).expect("the order ends");
            })
        });
        let ended = runs.map(|run| run.join().is_err());
        let rows = ended.into_iter().enumerate();
        rows.filter_map(|(row, failed)| failed.then_some(row))
            .collect::<Vec<_>>()
    });
    assert_eq!(failed, [0usize; 0], "these orders say something else");
}

fn open_with_phrase(root: &Path) {
    crate::HomeKeyVault::unlock_with_kek(root, zeroize::Zeroizing::new(PHRASE.into())).unwrap();
}

/// An unlock that has its turn at the keys and opens Home when the lock ends.
struct WhenTheLockEnds(Arc<tokio::sync::Mutex<()>>);

impl HomeKekBackend for WhenTheLockEnds {
    fn derive_passphrase_kek(self, salt: &[u8; 16]) -> anyhow::Result<SecretKey32> {
        drop(self.0.blocking_lock());
        zeroize::Zeroizing::new(PHRASE.to_owned()).derive_passphrase_kek(salt)
    }
}

async fn walk(root: &Path, order: &Order) {
    use crate::wallet_key_custody as custody;
    let soon = || tokio::time::sleep(Duration::from_millis(2));
    let says = || crate::api::home_lock_gateway::unfinished_lock(root).is_some();
    let registry = Arc::new(ProviderRegistry::new());
    if order.wallet > 0 {
        let wallet = SettlingWallet {
            home: root.to_owned(),
            attempts: Default::default(),
            succeeds_on: order.wallet,
            retried: Notify::new(),
        };
        register(&registry, Arc::new(wallet)).await;
    }
    let done = StatusCode::NO_CONTENT;
    let lock = if order.refused {
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        done
    };
    let at_once = order.apps == Apps::AtOnce;
    let (go, held) = tokio::sync::watch::channel(at_once || order.other == Other::Retry);
    let calls = super::home_lock::managed_runtime_that_waits(root, done, lock, held).await;
    let gate = custody::operation(root);
    if order.other == Other::Retry {
        let earlier = custody::lock_if_idle(root, Some(registry.clone()), None);
        earlier.await.unwrap_err();
        assert!(says(), "the wallet has not let go");
        calls.lock.store(0, Ordering::SeqCst);
        go.send_replace(false);
    }
    let waits = matches!(
        order.other,
        Other::LockAndUnlock | Other::Unlock | Other::SignInFirst | Other::NoPassphrase
    );
    let turn = waits.then(|| gate.clone().try_lock_owned().unwrap());

    let retry = async {
        if order.other == Other::Retry {
            custody::finish_lock_again(root, Some(&registry)).await;
        }
    };
    let sign_out = async {
        let answer = custody::lock_for_sign_out(root, Some(registry.clone()), None, false);
        assert_eq!(answer.await.unwrap(), order.says, "the answer");
        assert_eq!(says(), order.says, "the lock status");
        if order.other == Other::Unlock {
            custody::unfinished_lock_is_over(root);
            assert!(says(), "the lock still waits for its turn");
        }
        go.send_replace(true);
        drop(turn);
    };
    let others = async {
        let dir = root.to_owned();
        let asked = || async {
            while calls.lock.load(Ordering::SeqCst) == 0 {
                soon().await;
            }
        };
        let opened = match order.other {
            Other::LockAndUnlock => Some(tokio::task::spawn_blocking(move || {
                custody::lock_under_gate(&dir, &dir, None, None, "an earlier lock").unwrap();
                open_with_phrase(&dir);
            })),
            Other::UnlockAfterTheEnd => {
                asked().await;
                let gate = gate.clone();
                Some(tokio::task::spawn_blocking(move || {
                    let _turn = gate.blocking_lock();
                    open_with_phrase(&dir);
                }))
            }
            Other::UnlockAtItsStep => {
                asked().await;
                let ends = WhenTheLockEnds(gate.clone());
                Some(tokio::task::spawn_blocking(move || {
                    crate::HomeKeyVault::unlock_with_kek(&dir, ends).unwrap();
                }))
            }
            Other::SignIn => {
                asked().await;
                super::passkey_authority(root);
                None
            }
            Other::SignInFirst => {
                super::passkey_authority(root);
                None
            }
            _ => None,
        };
        if matches!(order.apps, Apps::BeforeItsStep | Apps::AtItsStep) {
            asked().await;
            // The sign-out waits this long, and it began earlier.
            tokio::time::sleep(custody::STOP_WAIT).await;
            go.send_replace(true);
        }
        if let Some(opened) = opened {
            opened.await.unwrap();
        }
    };
    let story = async {
        tokio::join!(retry, sign_out, others);
        drop(gate.lock().await);
        let open = matches!(
            order.other,
            Other::UnlockAfterTheEnd | Other::UnlockAtItsStep | Other::SignInFirst
        );
        assert_eq!(crate::HomeKeyVault::is_unlocked(root), open);
        if order.other == Other::NoPassphrase {
            let stays = registry.sub_provider_schemes().await;
            assert_eq!(stays, ["wallet"], "the wallet of this Home goes on");
        }
        assert_eq!(says(), order.left, "the lock has ended");
        if order.left {
            if order.refused {
                std::fs::remove_file(crate::runtime_control::home_runtime_coord_path(root))
                    .unwrap();
            }
            custody::finish_lock_again(root, Some(&registry)).await;
            assert!(!says(), "everything has stopped");
        }
    };
    let mut seen = vec![says()];
    let look = async {
        loop {
            soon().await;
            let now = says();
            if now != seen[seen.len() - 1] {
                seen.push(now);
            }
        }
    };
    tokio::select! {
        () = story => {}
        () = look => {}
    }
    let came = seen.iter().filter(|says| **says).count();
    assert!(came <= 1, "the sentence went and came again: {seen:?}");
}

async fn check_idle_shutdown(succeeds_on: usize, expected: usize) {
    let (_dir, root) = home();
    crate::HomeKeyVault::unlock_for_test(&root).unwrap();
    let wallet = Arc::new(SettlingWallet {
        home: root.clone(),
        attempts: Default::default(),
        succeeds_on,
        retried: Notify::new(),
    });
    let registry = Arc::new(ProviderRegistry::new());
    register(&registry, wallet.clone()).await;
    let watcher = crate::home_key_custody::watch_sessions(root.clone(), Some(registry.clone()));
    // The watcher ticks every second. Allow five seconds for the lock reply
    // and a further tick after the last retry to catch an extra attempt.
    tokio::select! {
        () = watcher => panic!("watcher exited"),
        result = tokio::time::timeout(Duration::from_secs(10), async {
            for _ in 1..expected {
                wallet.retried.notified().await;
            }
            tokio::time::sleep(Duration::from_millis(1200)).await;
        }) => result.expect("the idle watcher must retry a failed shutdown"),
    }
    assert_eq!(wallet.attempts.load(Ordering::SeqCst), expected);
    assert!(!crate::HomeKeyVault::is_unlocked(&root));
    let audit = crate::auth::load_auth_state(&root).unwrap().audit;
    assert_eq!(
        audit
            .iter()
            .filter(|r| r.event_type == "auth.home.locked")
            .count(),
        1
    );
    let replacement = registry
        .register_sub_provider("wallet", Arc::new(FailingLock))
        .await;
    assert_eq!(replacement.is_ok(), succeeds_on <= expected);
    if succeeds_on > expected {
        // A later shutdown must settle the reserved route, even though
        // raw dispatch reports this provider as absent.
        crate::lock_home_wallet(&root, Some(&registry))
            .await
            .unwrap();
        assert_eq!(wallet.attempts.load(Ordering::SeqCst), succeeds_on);
    }
}

#[tokio::test]
async fn idle_lock_retries_settling_wallet_after_clearing_vault() {
    check_idle_shutdown(2, 2).await;
}

#[tokio::test]
async fn idle_lock_goes_on_until_the_wallet_has_stopped() {
    check_idle_shutdown(4, 4).await;
}

#[derive(PartialEq)]
enum LockAt {
    Account,
    Approval,
    PendingList,
    Signing,
    Recovery,
}

struct LockedActions(LockAt, super::MockWalletProvider);

impl LockedActions {
    fn at(stage: LockAt) -> Arc<Self> {
        Arc::new(Self(stage, Default::default()))
    }
}

const ADDRESS: &str = "0x1111111111111111111111111111111111111111";
const TO: &str = "0x2222222222222222222222222222222222222222";

#[async_trait]
impl Provider for LockedActions {
    async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("raw only".into()))
    }
    fn schemes(&self) -> Vec<&'static str> {
        vec!["wallet"]
    }
    fn name(&self) -> &'static str {
        "locked-actions"
    }
    async fn send_raw(&self, raw: &Value) -> Result<Value, ProviderError> {
        use elastos_wallet_contract::{
            WalletProviderOperationV2, WalletProviderRequestV2, WalletProviderResponseV2,
            WalletResultV2,
        };
        let request: WalletProviderRequestV2 =
            serde_json::from_value(raw["request"].clone()).unwrap();
        use WalletProviderOperationV2::*;
        let available = self.0 != LockAt::Account;
        let result = match request.operation {
            ListAccounts { .. } => {
                let account = json!({
                    "principal_id":request.authority.principal_id,
                    "proof_binding_id":"proof:wallet:managed:locked",
                    "account_id":format!("wallet:eip155:20:{ADDRESS}"),"chain_namespace":"eip155:20",
                    "proof_type":"managed_evm","linked_at":1,"address":ADDRESS,
                    "signing_available":available,
                    "signing_status":if available {"managed_key_available"} else {"wallet_locked"}
                });
                self.1.accounts.lock().await.push(account.clone());
                WalletResultV2::Ok {
                    data: json!({"accounts":[account]}),
                }
            }
            _ if !available => panic!("locked account must stop before approval"),
            RequestApproval { .. } if self.0 != LockAt::Approval => {
                return self.1.send_raw(raw).await
            }
            ListApprovals { include_resolved }
                if self.0 == LockAt::Signing
                    || (self.0 == LockAt::PendingList && include_resolved)
                    || (self.0 == LockAt::Recovery && !include_resolved) =>
            {
                return self.1.send_raw(raw).await
            }
            ApproveAndSignManaged { .. } if self.0 == LockAt::Recovery => {
                return Err(ProviderError::Unavailable("signer disconnected".into()))
            }
            _ => WalletResultV2::Error {
                code: "wallet_locked".into(),
                message: "provider detail".into(),
            },
        };
        Ok(json!({"status":"ok","data":WalletProviderResponseV2::for_request(&request,result)}))
    }
}

async fn locked_actions(wallet: Arc<dyn Provider>, routes: &[&str]) {
    let (_dir, root) = home();
    let owner = super::passkey_authority(&root);
    let browser = super::projection_launch_token_for_authority_context(
        &root,
        super::BROWSER_CAPSULE_ID,
        &owner,
    );
    let token = super::app_token_for_authority(&root, super::WALLET_CAPSULE_ID, &owner);
    let state = super::wallet_chain_test_state_with_shared_wallet_provider(&root, wallet).await;
    let app = super::gateway_router(state);
    let id = format!("wallet:eip155:20:{ADDRESS}");
    for &route in routes {
        let mut input = json!({"chain_namespace":"eip155:20","page_url":"https://dapp.example/page","origin":"https://dapp.example"});
        let request = match route {
            "status" => super::test_browser_request("localhost:61180", "null")
                .uri("/api/apps/browser/wallet/approvals/wallet-approval%3Abrowser")
                .header("x-elastos-home-token", &browser)
                .body(Body::empty())
                .unwrap(),
            "send" => {
                let mut send =
                    json!({"account_id":id,"chain_namespace":"eip155:20","to":TO,"amount":"1"});
                // Wallet shows the payment first; a closed wallet may answer there.
                let review = post_null(
                    "/api/apps/wallet/wallet/send/review",
                    &send.to_string(),
                    &token,
                );
                let (status, shown) = status_body(app.clone().oneshot(review).await.unwrap()).await;
                if status == StatusCode::OK {
                    let shown: Value = serde_json::from_str(&shown).unwrap();
                    send["review_hash"] = shown["review_hash"].clone();
                } else {
                    assert_eq!(
                        (status, shown.as_str()),
                        (
                            StatusCode::CONFLICT,
                            "Wallet is closed. Open Home keys to see why."
                        )
                    );
                    send["review_hash"] = json!(format!("0x{}", "0".repeat(64)));
                }
                let proof = super::step_up_token_for_app_context(
                    &root,
                    super::WALLET_CAPSULE_ID,
                    &token,
                    "wallet.send",
                    &send,
                );
                send["step_up_token"] = json!(proof);
                post_null("/api/apps/wallet/wallet/send", &send.to_string(), &token)
            }
            _ => {
                if route != "accounts" {
                    input["account_id"] = json!(id);
                    input["address"] = json!(ADDRESS);
                    if route == "signature" {
                        input["method"] = json!("personal_sign");
                        input["params"] = json!(["Sign in", ADDRESS]);
                    } else {
                        input["method"] = json!("eth_sendTransaction");
                        input["params"] =
                            json!([{"from":ADDRESS,"to":TO,"value":"0x1","data":"0x"}]);
                    }
                }
                post_null(
                    &format!("/api/apps/browser/wallet/request-{route}"),
                    &input.to_string(),
                    &browser,
                )
            }
        };
        let reply = status_body(app.clone().oneshot(request).await.unwrap()).await;
        assert_eq!(
            reply,
            (
                StatusCode::CONFLICT,
                "Wallet is closed. Open Home keys to see why.".into()
            ),
            "{route}"
        );
    }
}

#[tokio::test]
async fn browser_account_and_signature_approvals_explain_wallet_lock() {
    locked_actions(
        LockedActions::at(LockAt::Approval),
        &["accounts", "signature", "status"],
    )
    .await;
}

#[tokio::test]
async fn browser_and_native_transaction_approvals_explain_wallet_lock() {
    locked_actions(
        LockedActions::at(LockAt::Approval),
        &["transaction", "send"],
    )
    .await;
}

#[tokio::test]
async fn locked_signing_status_stops_before_approval() {
    locked_actions(
        LockedActions::at(LockAt::Account),
        &["send", "accounts", "signature", "transaction"],
    )
    .await;
}

#[tokio::test]
async fn locked_account_list_and_approval_status_explain_wallet_lock() {
    locked_actions(
        Arc::new(LockedWalletRestore),
        &["status", "signature", "transaction", "accounts", "send"],
    )
    .await;
}

#[tokio::test]
async fn wallet_send_preserves_lock_during_pending_approval_read() {
    locked_actions(LockedActions::at(LockAt::PendingList), &["send"]).await;
}

#[tokio::test]
async fn wallet_send_preserves_lock_during_managed_signing() {
    locked_actions(LockedActions::at(LockAt::Signing), &["send"]).await;
}

#[tokio::test]
async fn wallet_send_preserves_lock_during_approval_recovery() {
    locked_actions(LockedActions::at(LockAt::Recovery), &["send"]).await;
}

#[tokio::test]
async fn unlock_reports_provider_key_verification_failure_before_migration() {
    let (_dir, root) = home();
    wrap_home(&root, PHRASE);
    let owner = super::passkey_authority(&root);
    let legacy = write_legacy_hex(&root, &"22".repeat(32));
    let replies = b"{\"status\":\"error\",\"code\":\"wallet_locked\"}\n{\"status\":\"ok\"}\n";
    let bridge = Arc::new(elastos_runtime::provider::ProviderBridge::from_io(
        &replies[..],
        tokio::io::sink(),
    ));
    crate::remember_wallet_bridge(&root, bridge.clone());
    let (app, _) = router(&root);
    let reply = app.oneshot(owner_unlock(&owner.home_token)).await.unwrap();
    assert!(crate::HomeKeyVault::is_unlocked(&root));
    assert!(std::fs::read_to_string(&legacy).unwrap() == "22".repeat(32));
    assert!(!legacy.with_extension("enc").exists());
    let (status, message) = status_body(reply).await;
    assert_eq!(status, StatusCode::OK, "{message}");
    assert!(message.contains("Wallet did not open"), "{message}");
    crate::HomeKeyVault::lock(&root);
}
