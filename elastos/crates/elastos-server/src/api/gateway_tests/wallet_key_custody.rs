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
use sha3::{Digest, Keccak256};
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

    use super::{home, phrase_body, post_json, private_dir, register, router, status_body, PHRASE};
    use crate::home_key_custody::HomeKeyVault;
    use crate::wallet_key_custody::{
        deliver_unlocked_home_key, lock_home_wallet, remember_wallet_bridge,
    };
    use axum::http::StatusCode;
    use tower::ServiceExt;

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

    fn pin(data: &Path, path: &Path) -> CheckedExecutable {
        use sha2::Digest;
        let digest = hex::encode(sha2::Sha256::digest(std::fs::read(path).unwrap()));
        CheckedExecutable::pinned(path, &format!("sha256:{digest}"))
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
        spawn_checked(data, &pin(data, &wallet_provider_binary())).await
    }

    async fn spawn_checked(data: &Path, binary: &CheckedExecutable) -> RunningWallet {
        private_dir(&data.join("ElastOS"));
        private_dir(&data.join("ElastOS/SystemServices"));
        let confined = crate::test_support::on_provider_runtime(ProviderBridge::spawn_confined(
            "wallet-provider",
            &wallet_authority(),
            binary,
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
        let account = match listed.result {
            WalletResultV2::Ok { data } => {
                let accounts = data["accounts"].as_array().expect("accounts");
                assert!(!accounts.is_empty(), "{data}");
                accounts
                    .iter()
                    .find(|account| account["signing_available"] == true)
                    .cloned()
                    .expect("migrated account can sign")
            }
            other => panic!("list failed: {other:?}"),
        };
        assert_eq!(account["signing_available"], true, "{account}");
        let account_id = account["account_id"].as_str().unwrap().to_string();
        let address = account["address"].as_str().unwrap().to_string();
        let message = "migrated managed account signs";
        let requested = invoke(
            registry,
            WalletProviderOperationV2::RequestApproval {
                account_id: account_id.clone(),
                chain_namespace: "eip155:20".into(),
                intent: "browser_personal_sign".into(),
                resource: "elastos://wallet/eip155:20/sign/browser_personal_sign".into(),
                reason: "migrated managed account signs".into(),
                payload: json!({
                    "schema": "elastos.browser.wallet-signature-request/v1",
                    "method": "personal_sign",
                    "params": [message, address],
                    "message": message,
                    "address": address,
                    "account_id": account_id,
                    "chain_namespace": "eip155:20",
                    "page_url": "https://dapp.example/sign",
                    "origin": "https://dapp.example",
                    "requires_wallet_approval": true
                }),
                expires_at: crate::auth::now_ts().saturating_add(600),
            },
        )
        .await
        .expect("approval request after unlock");
        let request_id = match requested.result {
            WalletResultV2::Ok { data } => data["approval_request"]["request_id"]
                .as_str()
                .expect("request id")
                .to_string(),
            other => panic!("approval request failed: {other:?}"),
        };
        let signed = invoke(
            registry,
            WalletProviderOperationV2::ApproveAndSignManaged {
                request_id,
                reason: "migrated managed account signs".into(),
            },
        )
        .await
        .expect("sign with the migrated key");
        assert!(
            matches!(signed.result, WalletResultV2::Ok { .. }),
            "{signed:?}"
        );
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
        assert_eq!(refused.to_string(), "wallet_locked");
    }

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
            .output()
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
    let owners = Arc::strong_count(&running.bridge);
    crate::wallet_key_custody::remember_wallet_bridge(&root, Arc::clone(&running.bridge));
    assert_eq!(
        Arc::strong_count(&running.bridge),
        owners,
        "BRIDGES must not keep a strong ProviderBridge"
    );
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

#[tokio::test]
async fn empty_external_wallet_store_allows_the_first_home_unlock() {
    let (_dir, root) = home();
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
async fn sign_out_leaves_the_wallet_open_while_a_wallet_signin_session_remains() {
    let (_dir, root) = home();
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
    assert_ne!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("wallet provider did not acknowledge lock"),
        "{body}"
    );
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
    assert_ne!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("wallet provider did not acknowledge lock"),
        "{body}"
    );
    assert!(!crate::home_key_custody::HomeKeyVault::is_unlocked(&root));
    assert!(crate::auth::load_active_session_grant(
        &root,
        &owner.session_id,
        crate::auth::now_ts()
    )
    .is_err());
}

#[tokio::test]
async fn failed_lock_still_revokes_the_last_human_session() {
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
    let path = format!("/api/auth/sessions/{}/revoke", owner.session_id);
    let (status, body) = status_body(
        app.oneshot(post_json(&path, "{}", Some(&owner.home_token)))
            .await
            .unwrap(),
    )
    .await;
    assert_ne!(status, StatusCode::OK, "{body}");
    assert!(
        body.contains("wallet provider did not acknowledge lock"),
        "{body}"
    );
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
    remember_wallet_bridge(&root, Arc::clone(&bridge));
    for _ in 0..2 {
        HomeKeyVault::unlock_with_kek(&root, zeroize::Zeroizing::new(PHRASE.to_string())).unwrap();
        deliver_unlocked_home_key(&root, &bridge).await.unwrap();
        lock_home_wallet(&root, None).await.unwrap();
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

struct TrackingWallet {
    locked: AtomicBool,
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
    let (status, body) = status_body(
        app.oneshot(post_json("/api/auth/home/unlock", &phrase_body(), None))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body, "the wallet key file permissions must be 0600");
    assert_eq!(std::fs::read(enc_path).unwrap(), original);
    assert!(!crate::home_key_custody::HomeKeyVault::is_unlocked(&root));
    assert!(
        provider.locked.load(Ordering::SeqCst),
        "a failed re-unlock must lock wallet-provider"
    );
}

#[tokio::test]
async fn sign_out_reads_remaining_humans_from_the_launch_auth_dir() {
    let (_dir, root) = home();
    let auth = tempfile::tempdir().unwrap();
    private_dir(&auth.path().join("identity"));
    std::fs::copy(
        root.join("identity/device.key"),
        auth.path().join("identity/device.key"),
    )
    .unwrap();
    let owner = super::passkey_authority(auth.path());
    let guest = super::passkey_authority_with_name_role(
        auth.path(),
        None,
        crate::auth::RuntimePrincipalRole::Guest,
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
        "the guest session in the launch auth dir must keep the wallet open"
    );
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
async fn cancelling_the_last_wallet_signin_locks_the_wallet() {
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
    assert_eq!(status, StatusCode::OK, "{cancelled}");
    assert!(!crate::home_key_custody::HomeKeyVault::is_unlocked(&root));
}

#[tokio::test]
async fn removing_the_last_wallet_method_locks_the_wallet() {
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
    assert_eq!(status, StatusCode::OK, "{removed}");
    assert_eq!(removed["status"], "removed", "{removed}");
    assert!(!crate::home_key_custody::HomeKeyVault::is_unlocked(&root));
}
