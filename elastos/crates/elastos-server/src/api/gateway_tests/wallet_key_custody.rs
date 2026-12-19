use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header::CONTENT_TYPE, Request, StatusCode};
use elastos_runtime::provider::{
    Provider, ProviderError, ProviderRegistry, ResourceRequest, ResourceResponse,
};
use elastos_wallet_contract::{
    WalletProviderOperationV2, WalletProviderRequestV2, WalletProviderResponseV2, WalletResultV2,
    WALLET_BUS_OPERATION,
};
use serde_json::json;
use tokio::sync::Mutex;
use tower::ServiceExt;

struct RecordingWallet {
    locked: AtomicBool,
    unlock_hex: Mutex<Option<String>>,
}

#[async_trait]
impl Provider for RecordingWallet {
    async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("raw only".into()))
    }
    fn schemes(&self) -> Vec<&'static str> {
        vec!["wallet"]
    }
    fn name(&self) -> &'static str {
        "recording-wallet"
    }
    async fn send_raw(
        &self,
        request: &serde_json::Value,
    ) -> Result<serde_json::Value, ProviderError> {
        let op = request.get("op").and_then(|value| value.as_str());
        if op == Some("unlock") {
            *self.unlock_hex.lock().await = request
                .get("storage_key_hex")
                .and_then(|value| value.as_str())
                .map(str::to_string);
            self.locked.store(false, Ordering::SeqCst);
            return Ok(json!({"status": "ok"}));
        }
        if op == Some("lock") {
            self.locked.store(true, Ordering::SeqCst);
            return Ok(json!({"status": "ok"}));
        }
        if op == Some(WALLET_BUS_OPERATION) && self.locked.load(Ordering::SeqCst) {
            return Ok(json!({
                "status": "error",
                "code": "wallet_locked",
                "message": "Unlock the wallet first"
            }));
        }
        if op != Some(WALLET_BUS_OPERATION) {
            return Err(ProviderError::Provider("unexpected wallet op".into()));
        }
        let wallet_request: WalletProviderRequestV2 = serde_json::from_value(
            request
                .get("request")
                .cloned()
                .ok_or_else(|| ProviderError::Provider("missing Wallet request".into()))?,
        )
        .map_err(|err| ProviderError::Provider(err.to_string()))?;
        let data = serde_json::to_value(WalletProviderResponseV2::for_request(
            &wallet_request,
            WalletResultV2::Ok {
                data: json!({"signature": "0xsigned"}),
            },
        ))
        .map_err(|err| ProviderError::Provider(err.to_string()))?;
        Ok(json!({"status": "ok", "data": data}))
    }
}

fn post_json(path: &str, body: &str, token: Option<&str>) -> Request<Body> {
    let mut builder = super::test_browser_request("localhost:61180", "http://localhost:61180")
        .method("POST")
        .uri(path)
        .header(CONTENT_TYPE, "application/json");
    if let Some(token) = token {
        builder = builder.header("x-elastos-home-token", token);
    }
    builder.body(Body::from(body.to_string())).unwrap()
}

fn signing() -> WalletProviderOperationV2 {
    WalletProviderOperationV2::ApproveAndSignManaged {
        request_id: "approval:test".into(),
        reason: "sign".into(),
    }
}

#[tokio::test]
async fn home_unlock_migrates_wallet_key_and_lock_refuses_signing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut state = super::test_state(root);
    elastos_identity::load_or_create_did(root).unwrap();
    let legacy = "11".repeat(32);
    let wallet = root.join("ElastOS/SystemServices/Wallet");
    std::fs::create_dir_all(&wallet).unwrap();
    let hex_path = wallet.join("wallet-key.hex");
    let enc_path = wallet.join("wallet-key.enc");
    let mut file = std::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&hex_path)
        .unwrap();
    file.write_all(format!("{legacy}\n").as_bytes()).unwrap();
    let recorder = Arc::new(RecordingWallet {
        locked: AtomicBool::new(true),
        unlock_hex: Mutex::new(None),
    });
    let registry = Arc::new(ProviderRegistry::new());
    registry
        .register_sub_provider("wallet", recorder.clone())
        .await
        .unwrap();
    state.provider_registry = Some(Arc::clone(&registry));
    let token = super::issue_home_launch_token(root, super::HOME_CAPSULE_ID).unwrap();
    let app = super::gateway_router(state);
    let unlocked = app
        .clone()
        .oneshot(post_json(
            "/api/auth/home/unlock",
            &json!({"passphrase": "test Home passphrase"}).to_string(),
            None,
        ))
        .await
        .unwrap();
    let status = unlocked.status();
    let body = axum::body::to_bytes(unlocked.into_body(), 64 * 1024)
        .await
        .unwrap();
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    assert!(!hex_path.exists());
    let wrapped = std::fs::read_to_string(&enc_path).unwrap();
    assert!(wrapped.contains("wallet-storage") && !wrapped.contains(&legacy));
    assert_eq!(
        std::fs::metadata(&enc_path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        recorder.unlock_hex.lock().await.as_deref(),
        Some(legacy.as_str())
    );
    let authority = super::super::gateway_wallet_adapter::test_authority();
    let adapter = super::RuntimeWalletAdapter::new(registry.as_ref(), &authority);
    adapter.invoke(signing()).await.unwrap();
    let locked = app
        .oneshot(post_json("/api/auth/home/lock", "{}", Some(&token)))
        .await
        .unwrap();
    assert_eq!(locked.status(), StatusCode::OK);
    let refused = adapter.invoke(signing()).await.unwrap_err();
    assert!(refused.to_string().contains("wallet_locked"), "{refused}");
}
