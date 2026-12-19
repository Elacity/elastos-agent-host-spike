use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header::CONTENT_TYPE, Request, StatusCode};
use elastos_runtime::provider::{
    Provider, ProviderError, ProviderRegistry, ResourceRequest, ResourceResponse,
};
use serde_json::{json, Value};
use tokio::sync::Notify;
use tower::ServiceExt;

const PHRASE: &str = "test Home passphrase";

struct FailingLock;

struct FailingUnlock;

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
                Ok(json!({"status": "ok"}))
            }
            _ => Err(ProviderError::Provider("unexpected wallet op".into())),
        }
    }
}

fn post_json(path: &str, body: &str, token: Option<&str>) -> Request<Body> {
    posted("http://localhost:61180", path, body, token)
}

fn post_null(path: &str, body: &str, token: &str) -> Request<Body> {
    posted("null", path, body, Some(token))
}

fn posted(origin: &'static str, path: &str, body: &str, token: Option<&str>) -> Request<Body> {
    let mut builder = super::test_browser_request("localhost:61180", origin)
        .method("POST")
        .uri(path)
        .header(CONTENT_TYPE, "application/json");
    if let Some(token) = token {
        builder = builder.header("x-elastos-home-token", token);
    }
    builder.body(Body::from(body.to_string())).unwrap()
}

fn phrase_body() -> String {
    json!({"passphrase": PHRASE}).to_string()
}

fn home() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    private_dir(&root);
    elastos_identity::load_or_create_did(&root).unwrap();
    (dir, root)
}

fn private_dir(path: &Path) {
    std::fs::create_dir_all(path).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
}

fn router(root: &Path) -> (axum::Router, Arc<ProviderRegistry>) {
    let mut state = super::test_state(root);
    let registry = Arc::new(ProviderRegistry::new());
    state.provider_registry = Some(Arc::clone(&registry));
    (super::gateway_router(state), registry)
}

async fn register(registry: &ProviderRegistry, provider: Arc<dyn Provider>) {
    registry
        .register_sub_provider("wallet", provider)
        .await
        .unwrap();
}

async fn status_body(response: axum::response::Response) -> (StatusCode, String) {
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 64 * 1024)
        .await
        .unwrap();
    (status, String::from_utf8_lossy(&body).into_owned())
}

fn archive_enc(root: &Path) -> PathBuf {
    root.join("ElastOS/System/Auth/recovery-archive.key.enc")
}

fn write_legacy_hex(root: &Path, text: &str) -> PathBuf {
    let wallet = root.join("ElastOS/SystemServices/Wallet");
    private_dir(&wallet);
    let path = wallet.join("wallet-key.hex");
    let mut file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&path)
        .unwrap();
    file.write_all(text.as_bytes()).unwrap();
    path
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
    assert_eq!(body, "Home owner authority is required");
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
        app.oneshot(post_json("/api/auth/home/unlock", &phrase_body(), None))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(crate::home_key_custody::HomeKeyVault::is_unlocked(&root));
}

#[tokio::test]
async fn sign_out_of_the_last_human_locks_the_wallet() {
    let (_dir, root) = home();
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
    assert!(!crate::home_key_custody::HomeKeyVault::is_unlocked(&root));
}

#[tokio::test]
async fn sign_out_leaves_the_wallet_open_while_another_human_remains() {
    let (_dir, root) = home();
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
async fn lock_failure_still_locks_the_home_vault() {
    let (_dir, root) = home();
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
}

#[tokio::test]
async fn unlock_push_failure_locks_the_home_vault() {
    let (_dir, root) = home();
    crate::home_key_custody::HomeKeyVault::unlock_with_kek(
        &root,
        zeroize::Zeroizing::new(PHRASE.to_string()),
    )
    .unwrap();
    crate::wallet_key_custody::load_or_create_wallet_storage_key(&root).unwrap();
    let registry = Arc::new(ProviderRegistry::new());
    register(&registry, Arc::new(FailingUnlock)).await;
    let error = crate::wallet_key_custody::open_home_wallet(&root, Some(registry.as_ref()))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("refused"), "{error}");
    assert!(!crate::home_key_custody::HomeKeyVault::is_unlocked(&root));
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
        started: Arc::clone(&started),
        release: Arc::clone(&release),
        locked: AtomicBool::new(true),
    });
    let registry = Arc::new(ProviderRegistry::new());
    register(&registry, provider.clone()).await;
    let open_dir = root.clone();
    let open_registry = Arc::clone(&registry);
    let open = tokio::spawn(async move {
        crate::wallet_key_custody::open_home_wallet(&open_dir, Some(open_registry.as_ref())).await
    });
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
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use elastos_runtime::provider::{
        CapsuleProvider, CheckedExecutable, Provider, ProviderBridge, ProviderRegistry,
    };
    use elastos_wallet_contract::{
        WalletProviderOperationV2, WalletProviderResponseV2, WalletResultV2,
    };
    use serde_json::json;

    use super::{private_dir, register};

    pub(super) struct RunningWallet {
        pub(super) bridge: Arc<ProviderBridge>,
        pub(super) provider: Option<Arc<dyn Provider>>,
    }

    impl Drop for RunningWallet {
        fn drop(&mut self) {
            let bridge = Arc::clone(&self.bridge);
            crate::test_support::spawn_on_provider_runtime(async move {
                let _ = bridge.shutdown().await;
            });
        }
    }

    fn wallet_provider_binary() -> PathBuf {
        if let Some(value) = std::env::var_os("CARGO_BIN_EXE_wallet_provider") {
            return PathBuf::from(value);
        }
        let binary = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../target/provider-fence-tests/debug/wallet-provider");
        assert!(
            binary.is_file(),
            "wallet-provider is not at {}. Run `just prepare-providers` before this test.",
            binary.display()
        );
        binary
    }

    fn wallet_authority() -> elastos_common::ProviderAuthority {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../capsules/wallet-provider/capsule.json");
        let manifest: elastos_common::CapsuleManifest =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        manifest.authority.unwrap()
    }

    fn pinned_wallet(data: &Path) -> CheckedExecutable {
        use sha2::Digest;
        let path = wallet_provider_binary();
        let digest = hex::encode(sha2::Sha256::digest(std::fs::read(&path).unwrap()));
        CheckedExecutable::pinned(&path, &format!("sha256:{digest}"))
            .expect("wallet-provider pin")
            .with_home_data_dir(data)
    }

    fn wallet_config(data: &Path) -> elastos_runtime::provider::BridgeProviderConfig {
        let base = std::fs::canonicalize(data).expect("home data directory");
        elastos_runtime::provider::BridgeProviderConfig {
            base_path: base.display().to_string(),
            allowed_paths: elastos_common::localhost::file_backed_prefixes(),
            read_only: false,
            encryption_key: String::new(),
            ..Default::default()
        }
    }

    pub(super) async fn spawn_wallet(data: &Path) -> RunningWallet {
        private_dir(&data.join("ElastOS"));
        private_dir(&data.join("ElastOS/SystemServices"));
        let confined = crate::test_support::on_provider_runtime(ProviderBridge::spawn_confined(
            "wallet-provider",
            &wallet_authority(),
            &pinned_wallet(data),
            &data.join("ElastOS/SystemServices/Wallet"),
            wallet_config(data),
        ))
        .await
        .expect("wallet-provider starts confined");
        let bridge = Arc::clone(confined.bridge());
        RunningWallet {
            bridge,
            provider: Some(Arc::new(CapsuleProvider::from_confined(confined, "wallet"))),
        }
    }

    fn create_managed(create_new: bool) -> WalletProviderOperationV2 {
        WalletProviderOperationV2::CreateManagedAccount {
            chain_namespace: "eip155:20".into(),
            label: None,
            create_new,
        }
    }

    async fn invoke(
        registry: &ProviderRegistry,
        operation: WalletProviderOperationV2,
    ) -> anyhow::Result<WalletProviderResponseV2> {
        let authority = super::super::super::gateway_wallet_adapter::test_authority();
        super::super::super::RuntimeWalletAdapter::new(registry, &authority)
            .invoke(operation)
            .await
    }

    pub(super) async fn seed_wallet(root: &Path, legacy: &str) {
        let mut seed = spawn_wallet(root).await;
        let registry = Arc::new(ProviderRegistry::new());
        register(&registry, seed.provider.take().unwrap()).await;
        let unlocked = crate::test_support::on_provider_runtime(seed.bridge.send_raw(&json!({
            "op": "unlock",
            "storage_key_hex": legacy,
        })))
        .await
        .expect("seed unlock");
        assert_eq!(unlocked["status"], "ok", "{unlocked}");
        let created = invoke(&registry, create_managed(true))
            .await
            .expect("seed account");
        assert!(
            matches!(created.result, WalletResultV2::Ok { .. }),
            "{created:?}"
        );
        crate::test_support::on_provider_runtime(seed.bridge.shutdown())
            .await
            .expect("seed shutdown");
    }

    pub(super) fn assert_wrapped(root: &Path, hex_path: &Path, enc_path: &Path, legacy: &str) {
        assert!(!hex_path.exists());
        assert!(enc_path.is_file());
        assert_eq!(
            std::fs::metadata(enc_path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let wrapped = std::fs::read_to_string(enc_path).unwrap();
        assert!(wrapped.contains("wallet-storage") && !wrapped.contains(legacy));
        assert!(root
            .join("ElastOS/SystemServices/Wallet/wallet-state.json")
            .is_file());
    }

    pub(super) async fn assert_unlocked(registry: &ProviderRegistry) {
        let listed = invoke(
            registry,
            WalletProviderOperationV2::ListAccounts {
                include_revoked: false,
            },
        )
        .await
        .expect("list after unlock");
        match listed.result {
            WalletResultV2::Ok { data } => {
                assert!(!data["accounts"].as_array().unwrap().is_empty(), "{data}");
            }
            other => panic!("list failed: {other:?}"),
        }
        let again = invoke(registry, create_managed(true))
            .await
            .expect("create while unlocked");
        assert!(
            matches!(again.result, WalletResultV2::Ok { .. }),
            "{again:?}"
        );
    }

    pub(super) async fn assert_locked(registry: &ProviderRegistry) {
        invoke(
            registry,
            WalletProviderOperationV2::ListAccounts {
                include_revoked: false,
            },
        )
        .await
        .expect("the locked provider still answers a read");
        let refused = invoke(registry, create_managed(false)).await.unwrap_err();
        assert!(refused.to_string().contains("wallet_locked"), "{refused}");
    }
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
#[tokio::test]
async fn home_unlock_migrates_wallet_key_and_lock_refuses_signing() {
    let (_dir, root) = home();
    let owner = super::passkey_authority(&root);
    let legacy = "11".repeat(32);
    confined::seed_wallet(&root, &legacy).await;
    let hex_path = write_legacy_hex(&root, &format!("{legacy}\n"));
    let enc_path = hex_path.with_extension("enc");
    let mut running = confined::spawn_wallet(&root).await;
    crate::wallet_key_custody::remember_wallet_bridge(&root, Arc::clone(&running.bridge));
    let mut state = super::test_state(&root);
    let registry = Arc::new(ProviderRegistry::new());
    register(&registry, running.provider.take().unwrap()).await;
    state.provider_registry = Some(Arc::clone(&registry));
    let app = super::gateway_router(state);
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
    confined::assert_wrapped(&root, &hex_path, &enc_path, &legacy);
    confined::assert_unlocked(&registry).await;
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
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!crate::home_key_custody::HomeKeyVault::is_unlocked(&root));
    confined::assert_locked(&registry).await;
    crate::test_support::on_provider_runtime(running.bridge.shutdown())
        .await
        .expect("wallet shutdown");
}

#[tokio::test]
async fn home_unlock_is_rate_limited() {
    let (_dir, root) = home();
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
                .oneshot(post_json("/api/auth/home/unlock", &phrase_body(), None))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    let (status, body) = status_body(
        app.oneshot(post_json("/api/auth/home/unlock", &phrase_body(), None))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{body}");
    assert!(body.contains("Home unlock"), "{body}");
}

#[tokio::test]
async fn home_unlock_rejects_an_oversized_body() {
    let (_dir, root) = home();
    let (app, _) = router(&root);
    let huge = format!("{{\"passphrase\":\"{}\"}}", "a".repeat(9000));
    let (status, _) = status_body(
        app.oneshot(post_json("/api/auth/home/unlock", &huge, None))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn missing_hex_with_existing_wallet_state_does_not_write_a_fresh_wrap() {
    let (_dir, root) = home();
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
    let (status, body) = status_body(
        app.oneshot(post_json("/api/auth/home/unlock", &phrase_body(), None))
            .await
            .unwrap(),
    )
    .await;
    assert_ne!(status, StatusCode::OK, "{body}");
    assert!(!enc_path.exists());
    assert!(!crate::home_key_custody::HomeKeyVault::is_unlocked(&root));
}

#[tokio::test]
async fn failed_lock_unregisters_a_dead_wallet_provider() {
    let (_dir, root) = home();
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
    let (status, body) = status_body(
        app.oneshot(post_json("/api/auth/home/unlock", &phrase_body(), None))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(crate::home_key_custody::HomeKeyVault::is_unlocked(&root));
}

#[tokio::test]
async fn revoke_session_of_the_last_human_locks_the_wallet() {
    let (_dir, root) = home();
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
    let (status, body) = status_body(
        app.oneshot(post_json("/api/auth/home/unlock", &phrase_body(), None))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body, "unsupported Home passphrase settings");
}
