//! This gateway journey uses only APIs available before wallet custody.
use axum::body::Body;
use axum::http::{header::CONTENT_TYPE, Request, StatusCode};
use elastos_runtime::provider::{Provider, ProviderRegistry};
use serde_json::json;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub(super) const PHRASE: &str = "test Home passphrase";

pub(super) fn post_json(path: &str, body: &str, token: Option<&str>) -> Request<Body> {
    posted("http://localhost:61180", path, body, token)
}

pub(super) fn posted(
    origin: &'static str,
    path: &str,
    body: &str,
    token: Option<&str>,
) -> Request<Body> {
    let mut builder = super::test_browser_request("localhost:61180", origin)
        .method("POST")
        .uri(path)
        .header(CONTENT_TYPE, "application/json");
    if let Some(token) = token {
        builder = builder.header("x-elastos-home-token", token);
    }
    builder.body(Body::from(body.to_string())).unwrap()
}

pub(super) fn phrase_body() -> String {
    json!({"passphrase": PHRASE}).to_string()
}

pub(super) fn home() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    private_dir(&root);
    elastos_identity::load_or_create_did(&root).unwrap();
    (dir, root)
}

pub(super) fn wrap_home(root: &Path, phrase: &str) {
    crate::HomeKeyVault::unlock_with_kek(root, zeroize::Zeroizing::new(phrase.to_owned())).unwrap();
    crate::HomeKeyVault::lock(root);
}

pub(super) fn private_dir(path: &Path) {
    std::fs::create_dir_all(path).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
}

pub(super) fn router(root: &Path) -> (axum::Router, Arc<ProviderRegistry>) {
    let mut state = super::test_state(root);
    let registry = Arc::new(ProviderRegistry::new());
    state.provider_registry = Some(Arc::clone(&registry));
    (super::gateway_router(state), registry)
}

pub(super) async fn register(registry: &ProviderRegistry, provider: Arc<dyn Provider>) {
    registry
        .register_sub_provider("wallet", provider)
        .await
        .unwrap();
}

pub(super) async fn status_body(response: axum::response::Response) -> (StatusCode, String) {
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 64 * 1024)
        .await
        .unwrap();
    (status, String::from_utf8_lossy(&body).into_owned())
}

pub(super) fn write_legacy_hex(root: &Path, text: &str) -> PathBuf {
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
async fn home_unlock_defers_legacy_migration_until_provider_registration() {
    use tower::ServiceExt;
    let (_dir, root) = home();
    wrap_home(&root, PHRASE);
    let owner = super::passkey_authority(&root);
    let plain = write_legacy_hex(&root, &"11".repeat(32));
    let (app, registry) = router(&root);
    let refused = app
        .clone()
        .oneshot(post_json(
            "/api/auth/home/unlock",
            &phrase_body(),
            Some(&owner.home_token),
        ))
        .await
        .unwrap();
    let (status, body) = status_body(refused).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(
        body,
        "Start the wallet provider before migrating the wallet key."
    );
    assert!(std::fs::read_to_string(&plain).unwrap() == "11".repeat(32));
    assert!(!plain.with_extension("enc").exists());
    register(&registry, Arc::new(super::MockWalletProvider::default())).await;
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
    assert!(!plain.exists());
    assert!(plain.with_extension("enc").is_file());
    crate::HomeKeyVault::lock(&root);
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
pub(super) mod confined {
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

    pub(in crate::api::gateway::gateway_tests) struct RunningWallet {
        pub(in crate::api::gateway::gateway_tests) bridge: Arc<ProviderBridge>,
        pub(in crate::api::gateway::gateway_tests) provider: Option<Arc<dyn Provider>>,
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

    pub(in crate::api::gateway::gateway_tests) fn pin(
        data: &Path,
        path: &Path,
    ) -> CheckedExecutable {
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

    pub(in crate::api::gateway::gateway_tests) async fn spawn_wallet(data: &Path) -> RunningWallet {
        spawn_checked(data, &pin(data, &wallet_provider_binary())).await
    }

    pub(in crate::api::gateway::gateway_tests) async fn spawn_checked(
        data: &Path,
        binary: &CheckedExecutable,
    ) -> RunningWallet {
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

    pub(in crate::api::gateway::gateway_tests) fn create_managed(
        create_new: bool,
    ) -> WalletProviderOperationV2 {
        WalletProviderOperationV2::CreateManagedAccount {
            chain_namespace: "eip155:20".into(),
            label: None,
            create_new,
        }
    }

    pub(in crate::api::gateway::gateway_tests) async fn invoke(
        registry: &ProviderRegistry,
        operation: WalletProviderOperationV2,
    ) -> anyhow::Result<WalletProviderResponseV2> {
        let authority = super::super::super::RuntimeWalletAuthority::from_verified_context(
            elastos_wallet_contract::VerifiedWalletInvocationContext::new(
                "principal:did:key:test",
                "session:test",
                Some("proof:test".to_string()),
                "grant:test",
                "wallet-metamask",
                "launch:0123456789abcdef0123456789abcdef",
            )
            .unwrap(),
            crate::auth::PrincipalKind::Human,
        );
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

    #[tokio::test]
    async fn provider_key_mismatch_preserves_legacy_key_and_reports_conflict() {
        use super::{
            home, phrase_body, post_json, router, status_body, wrap_home, write_legacy_hex, PHRASE,
        };
        use tower::ServiceExt;
        let (_dir, root) = home();
        wrap_home(&root, PHRASE);
        let owner = super::super::passkey_authority(&root);
        seed_wallet(&root, &"11".repeat(32)).await;
        let legacy = write_legacy_hex(&root, &"22".repeat(32));
        let mut running = spawn_wallet(&root).await;
        let (app, registry) = router(&root);
        register(&registry, running.provider.take().unwrap()).await;
        let reply = app
            .oneshot(post_json(
                "/api/auth/home/unlock",
                &phrase_body(),
                Some(&owner.home_token),
            ))
            .await
            .unwrap();
        assert!(!crate::HomeKeyVault::is_unlocked(&root));
        assert!(std::fs::read_to_string(&legacy).unwrap() == "22".repeat(32));
        assert!(!legacy.with_extension("enc").exists());
        assert_locked(&registry).await;
        crate::test_support::on_provider_runtime(running.bridge.shutdown())
            .await
            .unwrap();
        assert_eq!(
            status_body(reply).await,
            (
                axum::http::StatusCode::CONFLICT,
                "The wallet provider could not verify the wallet key.".into()
            )
        );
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

    pub(in crate::api::gateway::gateway_tests) async fn assert_locked(registry: &ProviderRegistry) {
        invoke(
            registry,
            WalletProviderOperationV2::ListAccounts {
                include_revoked: false,
            },
        )
        .await
        .expect("the locked provider still answers a read");
        let signing = invoke(
            registry,
            WalletProviderOperationV2::ApproveAndSignManaged {
                request_id: "approval:locked".into(),
                reason: "Sign with the migrated account".into(),
            },
        )
        .await
        .unwrap_err();
        assert_eq!(signing.to_string(), "wallet_locked");
        let refused = invoke(registry, create_managed(false)).await.unwrap_err();
        assert_eq!(refused.to_string(), "wallet_locked");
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
    use tower::ServiceExt;
    let (_dir, root) = home();
    wrap_home(&root, PHRASE);
    let owner = super::passkey_authority(&root);
    let legacy = "11".repeat(32);
    confined::seed_wallet(&root, &legacy).await;
    let hex_path = write_legacy_hex(&root, &format!("{legacy}\n"));
    let held = std::fs::File::open(&hex_path).unwrap();
    let enc_path = hex_path.with_extension("enc");
    let mut running = confined::spawn_wallet(&root).await;
    let (app, registry) = router(&root);
    register(&registry, running.provider.take().unwrap()).await;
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
    let mut wiped = Vec::new();
    std::io::Read::read_to_end(&mut &held, &mut wiped).unwrap();
    assert!(wiped == vec![0; legacy.len() + 1]);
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
