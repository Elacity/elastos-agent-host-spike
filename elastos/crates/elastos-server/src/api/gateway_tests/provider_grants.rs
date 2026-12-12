//! Slice 8 tests for provider method asks, Inbox cards, grants, revocations, and invoke dispatch.

use super::*;
use crate::provider_claims::{self, ClaimOwner};
use crate::provider_grants::{self as grants, ProviderGrantStatus};
use crate::provider_install::{self as install, InstallRequest};
use elastos_common::{CapsuleManifest, CapsuleRole};

const SWAP_SCHEME: &str = "sample-swap";
const SWAP_PROVIDER: &str = "sample-swap-provider";
const SECOND_SWAP_SCHEME: &str = "sample-dex";
const SECOND_SWAP_PROVIDER: &str = "sample-dex-provider";
const SECOND_SWAP_CID: &str = "bafybeihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku";
const SWAP_INTERFACE: &str = "sample.swap.v1";
const APP_A: &str = "sample-swap-app-a";
const APP_B: &str = "sample-swap-app-b";

struct RecordingSwapProvider {
    provider_name: &'static str,
    scheme: &'static str,
    calls: Arc<TokioMutex<Vec<Value>>>,
}

impl RecordingSwapProvider {
    fn new(scheme: &'static str) -> (Arc<Self>, Arc<TokioMutex<Vec<Value>>>) {
        Self::new_named(SWAP_PROVIDER, scheme)
    }

    fn new_named(
        provider_name: &'static str,
        scheme: &'static str,
    ) -> (Arc<Self>, Arc<TokioMutex<Vec<Value>>>) {
        let calls = Arc::new(TokioMutex::new(Vec::new()));
        (
            Arc::new(Self {
                provider_name,
                scheme,
                calls: Arc::clone(&calls),
            }),
            calls,
        )
    }
}

#[async_trait::async_trait]
impl Provider for RecordingSwapProvider {
    async fn handle(&self, _request: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("raw requests only".to_string()))
    }

    fn schemes(&self) -> Vec<&'static str> {
        vec![self.scheme]
    }

    fn name(&self) -> &'static str {
        self.provider_name
    }

    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        self.calls.lock().await.push(request.clone());
        Ok(json!({
            "status": "ok",
            "data": {
                "op": request["op"],
                "pair": request["pair"],
                "amount": request["amount"],
            }
        }))
    }
}

struct GrantHome {
    dir: tempfile::TempDir,
    owner: TestPasskeyAuthority,
    inbox_token: String,
    app: Router,
    registry: Arc<ProviderRegistry>,
    running: std::sync::Mutex<Vec<crate::provider_install::RunningBundleProviders>>,
}

impl GrantHome {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let owner = passkey_authority_with_profile(dir.path(), "Alice");
        let inbox_token = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &owner);
        let registry = Arc::new(ProviderRegistry::new());
        let app = Self::router_for(dir.path(), Arc::clone(&registry));
        Self {
            dir,
            owner,
            inbox_token,
            app,
            registry,
            running: Default::default(),
        }
    }

    fn router_for(data_dir: &std::path::Path, registry: Arc<ProviderRegistry>) -> Router {
        gateway_router(GatewayState {
            provider_registry: Some(registry),
            collaboration_chat_product_port: None,
            collaboration_presence_product_port: None,
            carrier_endpoint: None,
            collaboration_discovery_service: None,
            browser_internet: Default::default(),
            walletconnect: Default::default(),
            identity_manager: Arc::new(std::sync::OnceLock::new()),
            cache_dir: data_dir.join("cache"),
            data_dir: data_dir.to_path_buf(),
        })
    }

    fn install_provider_manifest(
        &self,
        name: &str,
        provides: &str,
        operations: &[&str],
        methods: Value,
    ) {
        let cap_dir = self.dir.path().join("capsules").join(name);
        std::fs::create_dir_all(&cap_dir).unwrap();
        std::fs::write(cap_dir.join("provider-bin"), b"fixture").unwrap();
        let manifest = json!({
            "schema": "elastos.capsule/v1",
            "name": name,
            "version": "0.1.0",
            "description": "Third-party swap provider fixture",
            "author": "sample",
            "role": "provider",
            "type": "native-provider",
            "runtime_abi": "elastos.provider-stdio/v1",
            "execution": "native-provider",
            "projections": ["facts", "affordances", "gates"],
            "entrypoint": "provider-bin",
            "provides": provides,
            "authority": {
                "reason": "Serve sample swap quotes and user-confirmed swaps.",
                "capabilities": [{
                    "resource": provides,
                    "actions": ["read", "write"],
                    "operations": operations,
                }],
                "audit_events": ["sample.swap.quote", "sample.swap.execute"]
            },
            "interfaces": [{
                "id": SWAP_INTERFACE,
                "version": "0.1.0",
                "description": "Sample swap provider methods",
                "methods": methods,
            }]
        });
        std::fs::write(
            cap_dir.join("capsule.json"),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();
        activate_test_capsule(self.dir.path(), name);
    }

    async fn register_provider(
        &self,
        owner: &ClaimOwner,
        provider: Arc<dyn Provider>,
    ) -> Result<(), ProviderError> {
        let schemes = provider.schemes();
        provider_claims::register_capsule(&self.registry, owner, provider).await?;
        if let ClaimOwner::Capsule { instance, .. } = owner {
            if let Some(cid) = instance
                .strip_prefix("bundle:")
                .and_then(|s| s.split(':').next())
            {
                for scheme in schemes {
                    let running = install::running_bundle_fixture(
                        self.dir.path(),
                        &self.registry,
                        owner.clone(),
                        scheme,
                        cid,
                    )
                    .await;
                    self.running.lock().unwrap().push(running);
                }
            }
        }
        Ok(())
    }

    async fn setup_swap_provider(&self) -> Arc<TokioMutex<Vec<Value>>> {
        self.install_provider_manifest(
            SWAP_PROVIDER,
            &format!("elastos://{SWAP_SCHEME}/*"),
            &["quote", "swap"],
            json!([
                {
                    "id": "quote",
                    "description": "Read a swap quote",
                    "risk": "read",
                    "approval": "runtime_policy",
                    "audit": "summary",
                    "resource": format!("elastos://{SWAP_SCHEME}/quote"),
                    "operation": "quote"
                },
                {
                    "id": "swap",
                    "description": "Execute a token swap",
                    "risk": "payment",
                    "approval": "user",
                    "audit": "full",
                    "resource": format!("elastos://{SWAP_SCHEME}/swap"),
                    "operation": "swap"
                },
                {
                    "id": "wildcard_quote",
                    "description": "Out-of-ceiling wildcard method",
                    "risk": "read",
                    "approval": "runtime_policy",
                    "audit": "summary",
                    "resource": format!("elastos://{SWAP_SCHEME}/*"),
                    "operation": "quote"
                },
                {
                    "id": "admin_wipe",
                    "description": "Operation omitted from provider authority",
                    "risk": "write",
                    "approval": "runtime_policy",
                    "audit": "full",
                    "resource": format!("elastos://{SWAP_SCHEME}/admin_wipe"),
                    "operation": "admin_wipe"
                }
            ]),
        );
        self.approve_scheme(TEST_CIDV1, SWAP_SCHEME, &["quote", "swap"])
            .await;
        let (provider, calls) = RecordingSwapProvider::new(SWAP_SCHEME);
        let owner = ClaimOwner::Capsule {
            name: TEST_CIDV1.to_string(),
            instance: format!("bundle:{TEST_CIDV1}"),
        };
        provider_claims::register_capsule(&self.registry, &owner, provider)
            .await
            .unwrap();
        let running = crate::provider_install::running_bundle_fixture(
            self.dir.path(),
            &self.registry,
            owner,
            SWAP_SCHEME,
            TEST_CIDV1,
        )
        .await;
        self.running.lock().unwrap().push(running);
        calls
    }

    async fn approve_scheme(&self, cid: &str, scheme: &str, operations: &[&str]) {
        let mut ops: Vec<String> = operations.iter().map(|op| (*op).to_string()).collect();
        ops.sort();
        ops.dedup();
        let request = InstallRequest {
            bundle_cid: cid.to_string(),
            publisher_did: "did:key:publisher".to_string(),
            scheme: scheme.to_string(),
            operations: ops,
            asks: Vec::new(),
            rights: vec!["storage".to_string()],
        };
        install::plant_pending_install_for_test(self.dir.path(), request.clone());
        let step_request = serde_json::to_value(&request).unwrap();
        let step = step_up_token_for_app_context(
            self.dir.path(),
            INBOX_CAPSULE_ID,
            &self.inbox_token,
            install::APPROVE,
            &step_request,
        );
        let (status, _) = self
            .inbox_action(&format!("provider-install-approve:{cid}"), Some(&step))
            .await;
        assert_eq!(status, StatusCode::OK);
    }

    fn install_app_with_interfaces(
        &self,
        name: &str,
        asks: Value,
        interfaces: Option<Value>,
    ) -> String {
        write_test_browser_capsule(self.dir.path(), name, "app", "Swap client app", None);
        activate_test_capsule(self.dir.path(), name);
        let manifest_path = self
            .dir
            .path()
            .join("capsules")
            .join(name)
            .join("capsule.json");
        let mut manifest: Value =
            serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
        manifest["asks"] = asks;
        if let Some(interfaces) = interfaces {
            manifest["interfaces"] = interfaces;
        }
        std::fs::write(
            &manifest_path,
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();
        app_token_for_authority(self.dir.path(), name, &self.owner)
    }

    fn install_app(&self, name: &str, asks: Value) -> String {
        self.install_app_with_interfaces(name, asks, None)
    }

    async fn ask(
        &self,
        token: &str,
        capsule: &str,
        interface: &str,
        method: &str,
        reason: &str,
    ) -> (StatusCode, Value) {
        let request = test_browser_request("localhost:61180", "null")
            .method("POST")
            .uri("/api/capsules/interfaces/ask")
            .header("x-elastos-home-token", token)
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({
                    "capsule": capsule,
                    "interface": interface,
                    "method": method,
                    "reason": reason,
                })
                .to_string(),
            ))
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    async fn invoke_on(
        router: &Router,
        token: &str,
        capsule: &str,
        interface: &str,
        method: &str,
        input: Value,
    ) -> (StatusCode, Value) {
        let request = test_browser_request("localhost:61180", "null")
            .method("POST")
            .uri("/api/capsules/interfaces/invoke")
            .header("x-elastos-home-token", token)
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({
                    "request_id": format!("req-{method}"),
                    "capsule": capsule,
                    "interface": interface,
                    "method": method,
                    "input": input,
                })
                .to_string(),
            ))
            .unwrap();
        let response = router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    async fn invoke(
        &self,
        token: &str,
        capsule: &str,
        interface: &str,
        method: &str,
        input: Value,
    ) -> (StatusCode, Value) {
        Self::invoke_on(&self.app, token, capsule, interface, method, input).await
    }

    async fn provider_route_on(
        router: &Router,
        token: &str,
        scheme: &str,
        op: &str,
        input: Value,
    ) -> (StatusCode, Value) {
        let request = test_browser_request("localhost:61180", "null")
            .method("POST")
            .uri(format!("/api/provider/{scheme}/{op}"))
            .header("x-elastos-home-token", token)
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(input.to_string()))
            .unwrap();
        let response = router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    async fn provider_route(
        &self,
        token: &str,
        scheme: &str,
        op: &str,
        input: Value,
    ) -> (StatusCode, Value) {
        Self::provider_route_on(&self.app, token, scheme, op, input).await
    }

    async fn inbox_summary(&self) -> Value {
        let request = test_browser_request("localhost:61180", "null")
            .uri("/api/apps/inbox/summary")
            .header("x-elastos-home-token", &self.inbox_token)
            .body(Body::empty())
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    async fn inbox_action(
        &self,
        action_id: &str,
        step_up_token: Option<&str>,
    ) -> (StatusCode, Value) {
        let request = test_browser_request("localhost:61180", "null")
            .method("POST")
            .uri("/api/apps/inbox/actions")
            .header("x-elastos-home-token", &self.inbox_token)
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({
                    "action_id": action_id,
                    "step_up_token": step_up_token,
                })
                .to_string(),
            ))
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let parsed = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| json!(String::from_utf8_lossy(&bytes)));
        (status, parsed)
    }
}

#[tokio::test]
async fn declared_need_card_grant_invoke_answers() {
    let home = GrantHome::new();
    let calls = home.setup_swap_provider().await;
    let app_token = home.install_app(
        APP_A,
        json!([
            {
                "resource": format!("elastos://{SWAP_SCHEME}/quote"),
                "actions": ["read"]
            },
            {
                "resource": format!("elastos://{SWAP_SCHEME}/swap"),
                "actions": ["write"]
            }
        ]),
    );

    // Before any grant, both invoke and `/api/provider/:scheme/:op` are refused with grant_not_granted.
    let (pre_status, pre_body) = home
        .invoke(
            &app_token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            json!({ "pair": "ELA/USDC", "amount": "25" }),
        )
        .await;
    assert_eq!(pre_status, StatusCode::FORBIDDEN, "{pre_body}");
    assert_eq!(pre_body["code"], "grant_not_granted");
    let (pre_route_status, pre_route_body) = home
        .provider_route(
            &app_token,
            SWAP_SCHEME,
            "quote",
            json!({ "pair": "ELA/USDC", "amount": "25" }),
        )
        .await;
    assert_eq!(pre_route_status, StatusCode::FORBIDDEN, "{pre_route_body}");
    assert_eq!(pre_route_body["code"], "grant_not_granted");
    assert!(calls.lock().await.is_empty());

    // App asks for the declared provider method; server creates a requested record + Inbox card.
    let reason = "Fetch current ELA/USDC quote for your order";
    let (ask_status, ask_body) = home
        .ask(&app_token, SWAP_PROVIDER, SWAP_INTERFACE, "quote", reason)
        .await;
    assert_eq!(ask_status, StatusCode::OK, "{ask_body}");
    assert_eq!(ask_body["status"], "requested");
    let request_id = ask_body["request_id"].as_str().unwrap().to_string();

    let summary = home.inbox_summary().await;
    let cards: Vec<&Value> = summary["notifications"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["id"] == format!("provider-grant-request:{request_id}"))
        .collect();
    assert_eq!(cards.len(), 1, "{summary}");
    let card_body = cards[0]["body"].as_str().unwrap();
    assert!(card_body.contains(APP_A), "{card_body}");
    assert!(card_body.contains(SWAP_PROVIDER), "{card_body}");
    assert!(card_body.contains("quote"), "{card_body}");
    assert!(
        card_body.contains(&format!("elastos://{SWAP_SCHEME}/quote")),
        "{card_body}"
    );
    assert!(card_body.contains(reason), "{card_body}");
    assert_eq!(cards[0]["source_app"], INBOX_CAPSULE_ID);
    assert_eq!(cards[0]["request_binding"]["approval"], "runtime_policy");
    assert_eq!(
        cards[0]["action_ref"]["action_id"],
        format!("provider-grant-approve:{request_id}")
    );

    // Pending request still grants nothing before Inbox approval on both routes.
    let (pending_status, pending_body) = home
        .invoke(
            &app_token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            json!({ "pair": "ELA/USDC" }),
        )
        .await;
    assert_eq!(pending_status, StatusCode::FORBIDDEN, "{pending_body}");
    assert_eq!(pending_body["code"], "grant_not_granted");
    let (pending_route_status, pending_route_body) = home
        .provider_route(
            &app_token,
            SWAP_SCHEME,
            "quote",
            json!({ "pair": "ELA/USDC" }),
        )
        .await;
    assert_eq!(
        pending_route_status,
        StatusCode::FORBIDDEN,
        "{pending_route_body}"
    );
    assert_eq!(pending_route_body["code"], "grant_not_granted");
    assert!(calls.lock().await.is_empty());

    // Owner approves the card in Inbox; both invoke and `/api/provider/:scheme/:op` now reach the provider.
    let (approve_status, _) = home
        .inbox_action(&format!("provider-grant-approve:{request_id}"), None)
        .await;
    assert_eq!(approve_status, StatusCode::OK);

    // Re-asking an already-granted method preserves the active grant rather than dropping it.
    let (reask_ok_status, reask_ok_body) = home
        .ask(&app_token, SWAP_PROVIDER, SWAP_INTERFACE, "quote", reason)
        .await;
    assert_eq!(reask_ok_status, StatusCode::OK, "{reask_ok_body}");
    assert_eq!(reask_ok_body["status"], "granted");
    assert_eq!(reask_ok_body["request_id"], request_id);

    let (invoke_status, invoke_body) = home
        .invoke(
            &app_token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            json!({ "pair": "ELA/USDC", "amount": "25" }),
        )
        .await;
    assert_eq!(invoke_status, StatusCode::OK, "{invoke_body}");
    assert_eq!(invoke_body["status"], "ok");
    assert_eq!(invoke_body["output"]["status"], "ok");
    assert_eq!(invoke_body["output"]["data"]["op"], "quote");
    assert_eq!(invoke_body["output"]["data"]["pair"], "ELA/USDC");
    assert_eq!(invoke_body["output"]["data"]["amount"], "25");
    assert_eq!(calls.lock().await.len(), 1);

    let (route_ok_status, route_ok_body) = home
        .provider_route(
            &app_token,
            SWAP_SCHEME,
            "quote",
            json!({ "pair": "ELA/USDC", "amount": "25" }),
        )
        .await;
    assert_eq!(route_ok_status, StatusCode::OK, "{route_ok_body}");
    assert_eq!(route_ok_body["status"], "ok");
    assert_eq!(route_ok_body["data"]["op"], "quote");
    assert_eq!(calls.lock().await.len(), 2);

    // User-approval method (`approval: "user"`) requires a fresh passkey step-up token.
    let (swap_ask_status, swap_ask_body) = home
        .ask(
            &app_token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "swap",
            "Execute your confirmed ELA/USDC swap",
        )
        .await;
    assert_eq!(swap_ask_status, StatusCode::OK, "{swap_ask_body}");
    let swap_req_id = swap_ask_body["request_id"].as_str().unwrap().to_string();
    let swap_summary = home.inbox_summary().await;
    let swap_card = swap_summary["notifications"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == format!("provider-grant-request:{swap_req_id}"))
        .expect("swap card in Inbox");
    assert_eq!(swap_card["request_binding"]["approval"], "user");

    let (no_step_status, _) = home
        .inbox_action(&format!("provider-grant-approve:{swap_req_id}"), None)
        .await;
    assert_eq!(no_step_status, StatusCode::FORBIDDEN);

    let step = step_up_token_for_app_context(
        home.dir.path(),
        INBOX_CAPSULE_ID,
        &home.inbox_token,
        grants::APPROVE_OPERATION,
        &swap_card["request_binding"],
    );
    let (step_ok_status, _) = home
        .inbox_action(
            &format!("provider-grant-approve:{swap_req_id}"),
            Some(&step),
        )
        .await;
    assert_eq!(step_ok_status, StatusCode::OK);

    let (swap_invoke_status, swap_invoke_body) = home
        .invoke(
            &app_token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "swap",
            json!({ "pair": "ELA/USDC", "amount": "5" }),
        )
        .await;
    assert_eq!(swap_invoke_status, StatusCode::OK, "{swap_invoke_body}");
    assert_eq!(swap_invoke_body["output"]["data"]["op"], "swap");
    assert_eq!(calls.lock().await.len(), 3);

    // Changing the provider manifest fingerprint invalidates existing grants on both routes.
    let provider_manifest_path = home
        .dir
        .path()
        .join("capsules")
        .join(SWAP_PROVIDER)
        .join("capsule.json");
    let mut provider_manifest: Value =
        serde_json::from_slice(&std::fs::read(&provider_manifest_path).unwrap()).unwrap();
    provider_manifest["description"] = json!("Modified provider manifest bytes");
    std::fs::write(
        &provider_manifest_path,
        serde_json::to_vec_pretty(&provider_manifest).unwrap(),
    )
    .unwrap();

    let (changed_status, changed_body) = home
        .invoke(
            &app_token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            json!({ "pair": "ELA/USDC", "amount": "25" }),
        )
        .await;
    assert_eq!(changed_status, StatusCode::FORBIDDEN, "{changed_body}");
    assert_eq!(changed_body["code"], "grant_not_granted");
    let (changed_route_status, changed_route_body) = home
        .provider_route(
            &app_token,
            SWAP_SCHEME,
            "quote",
            json!({ "pair": "ELA/USDC", "amount": "25" }),
        )
        .await;
    assert_eq!(
        changed_route_status,
        StatusCode::FORBIDDEN,
        "{changed_route_body}"
    );
    assert_eq!(changed_route_body["code"], "grant_not_granted");
    assert_eq!(calls.lock().await.len(), 3);
}

#[tokio::test]
async fn ask_outside_manifest_ceiling_refused_without_card() {
    let home = GrantHome::new();
    let _calls = home.setup_swap_provider().await;
    let sealed_token = home.install_app("sealed-app", json!([]));
    let read_only_token = home.install_app(
        "read-only-app",
        json!([
            {
                "resource": format!("elastos://{SWAP_SCHEME}/quote"),
                "actions": ["read"]
            }
        ]),
    );

    let before = home.inbox_summary().await;
    let before_entries = before["notifications"]["entries"].as_array().unwrap().len();
    let before_unread = before["notifications"]["unread_count"].as_u64().unwrap();

    // App with empty `asks` is refused with manifest_capability_denied.
    let (sealed_status, sealed_body) = home
        .ask(
            &sealed_token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            "Read quote without declaring asks",
        )
        .await;
    assert_eq!(sealed_status, StatusCode::FORBIDDEN, "{sealed_body}");
    assert_eq!(sealed_body["code"], "manifest_capability_denied");

    // App whose `asks` only cover `quote` (read) cannot ask for `swap` (write).
    let (write_status, write_body) = home
        .ask(
            &read_only_token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "swap",
            "Attempt undeclared swap write",
        )
        .await;
    assert_eq!(write_status, StatusCode::FORBIDDEN, "{write_body}");
    assert_eq!(write_body["code"], "manifest_capability_denied");

    let after = home.inbox_summary().await;
    assert_eq!(
        after["notifications"]["entries"].as_array().unwrap().len(),
        before_entries
    );
    assert_eq!(
        after["notifications"]["unread_count"].as_u64().unwrap(),
        before_unread
    );
    assert!(!home
        .dir
        .path()
        .join("ElastOS/System/Auth/provider-grants.json")
        .exists());
}

#[tokio::test]
async fn ask_outside_global_ceiling_refused_without_card() {
    let home = GrantHome::new();
    let _calls = home.setup_swap_provider().await;
    let provider_manifest_path = home
        .dir
        .path()
        .join("capsules")
        .join(SWAP_PROVIDER)
        .join("capsule.json");
    let mut provider_manifest: Value =
        serde_json::from_slice(&std::fs::read(&provider_manifest_path).unwrap()).unwrap();
    {
        let methods = provider_manifest["interfaces"][0]["methods"]
            .as_array_mut()
            .unwrap();
        methods.push(json!({
            "id": "reserved_wallet",
            "description": "Provider method on a reserved wallet scheme",
            "risk": "read",
            "approval": "runtime_policy",
            "audit": "summary",
            "resource": "elastos://wallet/meta/status",
            "operation": "status"
        }));
        methods.push(json!({
            "id": "reserved_chain",
            "description": "Provider method on a reserved chain scheme",
            "risk": "read",
            "approval": "runtime_policy",
            "audit": "summary",
            "resource": "elastos://chain/esc-mainnet/status",
            "operation": "status"
        }));
    }
    std::fs::write(
        &provider_manifest_path,
        serde_json::to_vec_pretty(&provider_manifest).unwrap(),
    )
    .unwrap();
    let app_token = home.install_app(
        APP_A,
        json!([
            {
                "resource": "elastos://wallet/meta/status",
                "actions": ["read"]
            },
            {
                "resource": "elastos://chain/esc-mainnet/status",
                "actions": ["read"]
            },
            {
                "resource": format!("elastos://{SWAP_SCHEME}/*"),
                "actions": ["read", "write"]
            }
        ]),
    );

    let before = home.inbox_summary().await;
    let before_entries = before["notifications"]["entries"].as_array().unwrap().len();
    let before_unread = before["notifications"]["unread_count"].as_u64().unwrap();

    // 1. Reserved / built-in schemes declared by the provider (even when covered by app `asks`).
    for (method, scheme) in [("reserved_wallet", "wallet"), ("reserved_chain", "chain")] {
        let (status, body) = home
            .ask(
                &app_token,
                SWAP_PROVIDER,
                SWAP_INTERFACE,
                method,
                "Ask reserved scheme",
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method}: {body}");
        assert_eq!(
            body["code"], "provider_grant_out_of_ceiling",
            "{method}: {body}"
        );
        assert_eq!(
            body["message"],
            format!("scheme {scheme} is reserved and outside third-party provider grants"),
            "{method}: {body}"
        );
    }

    // 2. Wildcard resource (even when covered by app `asks`).
    let (wild_status, wild_body) = home
        .ask(
            &app_token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "wildcard_quote",
            "Ask wildcard resource",
        )
        .await;
    assert_eq!(wild_status, StatusCode::FORBIDDEN, "{wild_body}");
    assert_eq!(wild_body["code"], "provider_grant_out_of_ceiling");

    // 3. Undeclared operation omitted from provider `authority.capabilities`.
    let (undeclared_status, undeclared_body) = home
        .ask(
            &app_token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "admin_wipe",
            "Ask undeclared operation",
        )
        .await;
    assert_eq!(
        undeclared_status,
        StatusCode::FORBIDDEN,
        "{undeclared_body}"
    );
    assert_eq!(undeclared_body["code"], "provider_grant_out_of_ceiling");

    // 4. Live claim owner is a different capsule than the installed provider capsule.
    let current_owner = ClaimOwner::Capsule {
        name: TEST_CIDV1.to_string(),
        instance: format!("bundle:{TEST_CIDV1}"),
    };
    provider_claims::unregister(&home.registry, &current_owner, SWAP_SCHEME)
        .await
        .unwrap();
    let foreign_owner = ClaimOwner::Capsule {
        name: "foreign-provider".to_string(),
        instance: "foreign-1".to_string(),
    };
    let (foreign_provider, _) = RecordingSwapProvider::new(SWAP_SCHEME);
    home.register_provider(&foreign_owner, foreign_provider)
        .await
        .unwrap();
    let (owner_status, owner_body) = home
        .ask(
            &app_token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            "Ask while foreign capsule holds scheme",
        )
        .await;
    assert_eq!(owner_status, StatusCode::FORBIDDEN, "{owner_body}");
    assert_eq!(owner_body["code"], "provider_grant_out_of_ceiling");

    let after = home.inbox_summary().await;
    assert_eq!(
        after["notifications"]["entries"].as_array().unwrap().len(),
        before_entries
    );
    assert_eq!(
        after["notifications"]["unread_count"].as_u64().unwrap(),
        before_unread
    );
    assert!(!home
        .dir
        .path()
        .join("ElastOS/System/Auth/provider-grants.json")
        .exists());
}

#[tokio::test]
async fn denied_and_revoked_grants_refuse_invoke() {
    let home = GrantHome::new();
    let calls = home.setup_swap_provider().await;
    let app_token = home.install_app(
        APP_A,
        json!([
            {
                "resource": format!("elastos://{SWAP_SCHEME}/quote"),
                "actions": ["read"]
            }
        ]),
    );

    // Ask -> Deny -> Invoke refuses with grant_not_granted.
    let (ask_status, ask_body) = home
        .ask(
            &app_token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            "Quote request that owner denies",
        )
        .await;
    assert_eq!(ask_status, StatusCode::OK, "{ask_body}");
    let denied_id = ask_body["request_id"].as_str().unwrap().to_string();

    let (deny_status, _) = home
        .inbox_action(&format!("provider-grant-deny:{denied_id}"), None)
        .await;
    assert_eq!(deny_status, StatusCode::OK);
    assert!(matches!(
        grants::read_grant(home.dir.path(), &denied_id)
            .unwrap()
            .unwrap()
            .state,
        ProviderGrantStatus::Refused { .. }
    ));

    for id in [&denied_id, "pgrant-missing"] {
        let (status, body) = home
            .inbox_action(&format!("provider-grant-revoke:{id}"), None)
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert!(
            body.to_string().contains("provider_grant_inactive"),
            "{body}"
        );
    }

    let (denied_invoke_status, denied_invoke_body) = home
        .invoke(
            &app_token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            json!({ "pair": "ELA/USDC" }),
        )
        .await;
    assert_eq!(
        denied_invoke_status,
        StatusCode::FORBIDDEN,
        "{denied_invoke_body}"
    );
    assert_eq!(denied_invoke_body["code"], "grant_not_granted");
    let (denied_route_status, denied_route_body) = home
        .provider_route(
            &app_token,
            SWAP_SCHEME,
            "quote",
            json!({ "pair": "ELA/USDC" }),
        )
        .await;
    assert_eq!(
        denied_route_status,
        StatusCode::FORBIDDEN,
        "{denied_route_body}"
    );
    assert_eq!(denied_route_body["code"], "grant_not_granted");
    assert!(calls.lock().await.is_empty());

    // Ask again -> Approve -> active card shown -> both routes succeed -> Revoke -> both routes refuse.
    let (reask_status, reask_body) = home
        .ask(
            &app_token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            "Quote request approved then revoked",
        )
        .await;
    assert_eq!(reask_status, StatusCode::OK, "{reask_body}");
    let granted_id = reask_body["request_id"].as_str().unwrap().to_string();

    let (approve_status, _) = home
        .inbox_action(&format!("provider-grant-approve:{granted_id}"), None)
        .await;
    assert_eq!(approve_status, StatusCode::OK);

    // Inbox summary surfaces the active grant with its revoke action without inflating unread/attention counts.
    let granted_summary = home.inbox_summary().await;
    assert_eq!(granted_summary["notifications"]["unread_count"], 0);
    assert_eq!(granted_summary["notifications"]["attention_count"], 0);
    let active_card = granted_summary["notifications"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == format!("provider-grant:{granted_id}"))
        .expect("active provider grant card in Inbox");
    assert_eq!(active_card["kind"], "provider_grant");
    assert_eq!(active_card["source_app"], INBOX_CAPSULE_ID);
    assert_eq!(active_card["read"], true);
    assert_eq!(active_card["severity"], "info");
    assert_eq!(
        active_card["action_ref"]["action_id"],
        format!("provider-grant-revoke:{granted_id}")
    );

    let (ok_status, ok_body) = home
        .invoke(
            &app_token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            json!({ "pair": "ELA/USDC", "amount": "10" }),
        )
        .await;
    assert_eq!(ok_status, StatusCode::OK, "{ok_body}");
    let (ok_route_status, ok_route_body) = home
        .provider_route(
            &app_token,
            SWAP_SCHEME,
            "quote",
            json!({ "pair": "ELA/USDC", "amount": "10" }),
        )
        .await;
    assert_eq!(ok_route_status, StatusCode::OK, "{ok_route_body}");
    assert_eq!(calls.lock().await.len(), 2);
    calls.lock().await.clear();

    let (revoke_status, _) = home
        .inbox_action(&format!("provider-grant-revoke:{granted_id}"), None)
        .await;
    assert_eq!(revoke_status, StatusCode::OK);

    let (again_status, again_body) = home
        .inbox_action(&format!("provider-grant-revoke:{granted_id}"), None)
        .await;
    assert_eq!(again_status, StatusCode::CONFLICT, "{again_body}");
    assert!(
        again_body.to_string().contains("provider_grant_inactive"),
        "{again_body}"
    );
    let after_revoke_summary = home.inbox_summary().await;
    assert!(!after_revoke_summary["notifications"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| entry["id"] == format!("provider-grant:{granted_id}")));

    // Re-read the persisted record from provider-grants.json on disk and verify revoked state.
    let reread = grants::read_grant(home.dir.path(), &granted_id)
        .unwrap()
        .expect("persisted grant record");
    assert!(matches!(reread.state, ProviderGrantStatus::Revoked { .. }));
    let raw_disk: Value = serde_json::from_slice(
        &std::fs::read(
            home.dir
                .path()
                .join("ElastOS/System/Auth/provider-grants.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert!(raw_disk["records"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["request_id"] == granted_id && r["state"]["status"] == "revoked"));

    let (revoked_status, revoked_body) = home
        .invoke(
            &app_token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            json!({ "pair": "ELA/USDC", "amount": "10" }),
        )
        .await;
    assert_eq!(revoked_status, StatusCode::FORBIDDEN, "{revoked_body}");
    assert_eq!(revoked_body["code"], "grant_not_granted");
    let (revoked_route_status, revoked_route_body) = home
        .provider_route(
            &app_token,
            SWAP_SCHEME,
            "quote",
            json!({ "pair": "ELA/USDC", "amount": "10" }),
        )
        .await;
    assert_eq!(
        revoked_route_status,
        StatusCode::FORBIDDEN,
        "{revoked_route_body}"
    );
    assert_eq!(revoked_route_body["code"], "grant_not_granted");

    // A fresh router instance re-reading `data_dir` from disk also refuses the revoked grant on both routes.
    let reloaded_app = GrantHome::router_for(home.dir.path(), Arc::clone(&home.registry));
    let (reloaded_status, reloaded_body) = GrantHome::invoke_on(
        &reloaded_app,
        &app_token,
        SWAP_PROVIDER,
        SWAP_INTERFACE,
        "quote",
        json!({ "pair": "ELA/USDC", "amount": "10" }),
    )
    .await;
    assert_eq!(reloaded_status, StatusCode::FORBIDDEN, "{reloaded_body}");
    assert_eq!(reloaded_body["code"], "grant_not_granted");
    let (reloaded_route_status, reloaded_route_body) = GrantHome::provider_route_on(
        &reloaded_app,
        &app_token,
        SWAP_SCHEME,
        "quote",
        json!({ "pair": "ELA/USDC", "amount": "10" }),
    )
    .await;
    assert_eq!(
        reloaded_route_status,
        StatusCode::FORBIDDEN,
        "{reloaded_route_body}"
    );
    assert_eq!(reloaded_route_body["code"], "grant_not_granted");
    assert!(calls.lock().await.is_empty());
}

#[tokio::test]
async fn app_a_grant_does_not_let_app_b_invoke() {
    let home = GrantHome::new();
    let calls = home.setup_swap_provider().await;
    let shared_asks = json!([
        {
            "resource": format!("elastos://{SWAP_SCHEME}/quote"),
            "actions": ["read"]
        }
    ]);
    let app_a_token = home.install_app(APP_A, shared_asks.clone());
    let app_b_token = home.install_app(APP_B, shared_asks);

    let second_person = passkey_authority_with_profile_role_credential(
        home.dir.path(),
        "Bob",
        crate::auth::RuntimePrincipalRole::Guest,
        "gateway-test-bob-grant-passkey",
    );
    let bob_app_a_token = app_token_for_authority(home.dir.path(), APP_A, &second_person);

    let (ask_status, ask_body) = home
        .ask(
            &app_a_token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            "App A requests swap quote access",
        )
        .await;
    assert_eq!(ask_status, StatusCode::OK, "{ask_body}");
    let request_id = ask_body["request_id"].as_str().unwrap().to_string();

    let (approve_status, _) = home
        .inbox_action(&format!("provider-grant-approve:{request_id}"), None)
        .await;
    assert_eq!(approve_status, StatusCode::OK);

    // App B's launch token is refused with 403 grant_not_granted on both routes.
    let (b_status, b_body) = home
        .invoke(
            &app_b_token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            json!({ "pair": "ELA/USDC", "amount": "99" }),
        )
        .await;
    assert_eq!(b_status, StatusCode::FORBIDDEN, "{b_body}");
    assert_eq!(b_body["code"], "grant_not_granted");
    let (b_route_status, b_route_body) = home
        .provider_route(
            &app_b_token,
            SWAP_SCHEME,
            "quote",
            json!({ "pair": "ELA/USDC", "amount": "99" }),
        )
        .await;
    assert_eq!(b_route_status, StatusCode::FORBIDDEN, "{b_route_body}");
    assert_eq!(b_route_body["code"], "grant_not_granted");

    // Another principal's launch token for App A is also refused on both routes.
    let (bob_status, bob_body) = home
        .invoke(
            &bob_app_a_token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            json!({ "pair": "ELA/USDC", "amount": "99" }),
        )
        .await;
    assert_eq!(bob_status, StatusCode::FORBIDDEN, "{bob_body}");
    assert_eq!(bob_body["code"], "grant_not_granted");
    let (bob_route_status, bob_route_body) = home
        .provider_route(
            &bob_app_a_token,
            SWAP_SCHEME,
            "quote",
            json!({ "pair": "ELA/USDC", "amount": "99" }),
        )
        .await;
    assert_eq!(bob_route_status, StatusCode::FORBIDDEN, "{bob_route_body}");
    assert_eq!(bob_route_body["code"], "provider_grant_principal_mismatch");
    assert!(calls.lock().await.is_empty());

    // App A's launch token still answers cleanly on both routes.
    let (a_status, a_body) = home
        .invoke(
            &app_a_token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            json!({ "pair": "ELA/USDC", "amount": "42" }),
        )
        .await;
    assert_eq!(a_status, StatusCode::OK, "{a_body}");
    assert_eq!(a_body["status"], "ok");
    assert_eq!(a_body["output"]["data"]["pair"], "ELA/USDC");
    assert_eq!(a_body["output"]["data"]["amount"], "42");
    let (a_route_status, a_route_body) = home
        .provider_route(
            &app_a_token,
            SWAP_SCHEME,
            "quote",
            json!({ "pair": "ELA/USDC", "amount": "42" }),
        )
        .await;
    assert_eq!(a_route_status, StatusCode::OK, "{a_route_body}");
    assert_eq!(a_route_body["data"]["pair"], "ELA/USDC");
    assert_eq!(calls.lock().await.len(), 2);
}

#[tokio::test]
async fn grant_isolates_other_method_other_provider_and_narrowed_app_asks() {
    let home = GrantHome::new();
    let swap_calls = home.setup_swap_provider().await;

    // Install and register a second third-party provider capsule with the same `quote` method.
    home.install_provider_manifest(
        SECOND_SWAP_PROVIDER,
        &format!("elastos://{SECOND_SWAP_SCHEME}/*"),
        &["quote"],
        json!([
            {
                "id": "quote",
                "description": "Read a second DEX quote",
                "risk": "read",
                "approval": "runtime_policy",
                "audit": "summary",
                "resource": format!("elastos://{SECOND_SWAP_SCHEME}/quote"),
                "operation": "quote"
            }
        ]),
    );
    home.approve_scheme(SECOND_SWAP_CID, SECOND_SWAP_SCHEME, &["quote"])
        .await;
    let (dex_provider, dex_calls) =
        RecordingSwapProvider::new_named(SECOND_SWAP_PROVIDER, SECOND_SWAP_SCHEME);
    let dex_owner = ClaimOwner::Capsule {
        name: SECOND_SWAP_CID.to_string(),
        instance: format!("bundle:{SECOND_SWAP_CID}"),
    };
    home.register_provider(&dex_owner, dex_provider)
        .await
        .unwrap();

    let app_token = home.install_app(
        APP_A,
        json!([
            {
                "resource": format!("elastos://{SWAP_SCHEME}/quote"),
                "actions": ["read"]
            },
            {
                "resource": format!("elastos://{SWAP_SCHEME}/swap"),
                "actions": ["write"]
            },
            {
                "resource": format!("elastos://{SECOND_SWAP_SCHEME}/quote"),
                "actions": ["read"]
            }
        ]),
    );

    // Grant ONLY `quote` on `sample-swap-provider`.
    let (ask_status, ask_body) = home
        .ask(
            &app_token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            "Grant only sample-swap quote",
        )
        .await;
    assert_eq!(ask_status, StatusCode::OK, "{ask_body}");
    let quote_id = ask_body["request_id"].as_str().unwrap().to_string();
    let (approve_status, _) = home
        .inbox_action(&format!("provider-grant-approve:{quote_id}"), None)
        .await;
    assert_eq!(approve_status, StatusCode::OK);

    // 1. Another method (`swap`) on the same app and provider is refused on both routes.
    let (swap_inv_status, swap_inv_body) = home
        .invoke(
            &app_token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "swap",
            json!({ "pair": "ELA/USDC", "amount": "5" }),
        )
        .await;
    assert_eq!(swap_inv_status, StatusCode::FORBIDDEN, "{swap_inv_body}");
    assert_eq!(swap_inv_body["code"], "grant_not_granted");
    let (swap_route_status, swap_route_body) = home
        .provider_route(
            &app_token,
            SWAP_SCHEME,
            "swap",
            json!({ "pair": "ELA/USDC", "amount": "5" }),
        )
        .await;
    assert_eq!(
        swap_route_status,
        StatusCode::FORBIDDEN,
        "{swap_route_body}"
    );
    assert_eq!(swap_route_body["code"], "grant_not_granted");
    assert!(swap_calls.lock().await.is_empty());

    // 2a. Same method (`quote`) on a second provider capsule is refused on both routes.
    let (dex_inv_status, dex_inv_body) = home
        .invoke(
            &app_token,
            SECOND_SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            json!({ "pair": "ELA/USDC", "amount": "5" }),
        )
        .await;
    assert_eq!(dex_inv_status, StatusCode::FORBIDDEN, "{dex_inv_body}");
    assert_eq!(dex_inv_body["code"], "grant_not_granted");
    let (dex_route_status, dex_route_body) = home
        .provider_route(
            &app_token,
            SECOND_SWAP_SCHEME,
            "quote",
            json!({ "pair": "ELA/USDC", "amount": "5" }),
        )
        .await;
    assert_eq!(dex_route_status, StatusCode::FORBIDDEN, "{dex_route_body}");
    assert_eq!(dex_route_body["code"], "grant_not_granted");
    assert!(dex_calls.lock().await.is_empty());

    // 2b. Another provider capsule claiming `sample-swap` is refused on both routes.
    let swap_owner = ClaimOwner::Capsule {
        name: TEST_CIDV1.to_string(),
        instance: format!("bundle:{TEST_CIDV1}"),
    };
    provider_claims::unregister(&home.registry, &swap_owner, SWAP_SCHEME)
        .await
        .unwrap();
    let alt_owner = ClaimOwner::Capsule {
        name: SECOND_SWAP_PROVIDER.to_string(),
        instance: "alt-claim".to_string(),
    };
    let (alt_provider, alt_calls) =
        RecordingSwapProvider::new_named(SECOND_SWAP_PROVIDER, SWAP_SCHEME);
    home.register_provider(&alt_owner, alt_provider)
        .await
        .unwrap();

    let (alt_inv_status, alt_inv_body) = home
        .invoke(
            &app_token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            json!({ "pair": "ELA/USDC" }),
        )
        .await;
    assert_eq!(alt_inv_status, StatusCode::FORBIDDEN, "{alt_inv_body}");
    assert_eq!(alt_inv_body["code"], "grant_not_granted");
    let (alt_route_status, alt_route_body) = home
        .provider_route(
            &app_token,
            SWAP_SCHEME,
            "quote",
            json!({ "pair": "ELA/USDC" }),
        )
        .await;
    assert_eq!(alt_route_status, StatusCode::FORBIDDEN, "{alt_route_body}");
    assert_eq!(alt_route_body["code"], "provider_bundle_mismatch");
    // The route refuses first. The method grant must also fail independently.
    assert!(matches!(
        grants::authorize_provider_route(
            home.dir.path(),
            Some(&home.registry),
            &home.owner.principal_id,
            APP_A,
            SWAP_SCHEME,
            "quote",
        )
        .await,
        Err(grants::ProviderGrantAuthError::NotGranted(_))
    ));
    assert!(alt_calls.lock().await.is_empty());

    // Restore original provider claim owner and confirm `quote` succeeds once.
    provider_claims::unregister(&home.registry, &alt_owner, SWAP_SCHEME)
        .await
        .unwrap();
    let (restored_provider, restored_calls) = RecordingSwapProvider::new(SWAP_SCHEME);
    home.register_provider(&swap_owner, restored_provider)
        .await
        .unwrap();
    let (ok_status, _) = home
        .invoke(
            &app_token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            json!({ "pair": "ELA/USDC", "amount": "15" }),
        )
        .await;
    assert_eq!(ok_status, StatusCode::OK);
    assert_eq!(restored_calls.lock().await.len(), 1);

    // 3. Narrowing the app's `asks` so they no longer cover `quote` refuses invoke on both routes.
    let app_manifest_path = home
        .dir
        .path()
        .join("capsules")
        .join(APP_A)
        .join("capsule.json");
    let mut app_manifest: Value =
        serde_json::from_slice(&std::fs::read(&app_manifest_path).unwrap()).unwrap();
    app_manifest["asks"] = json!([
        {
            "resource": format!("elastos://{SWAP_SCHEME}/swap"),
            "actions": ["write"]
        }
    ]);
    std::fs::write(
        &app_manifest_path,
        serde_json::to_vec_pretty(&app_manifest).unwrap(),
    )
    .unwrap();

    let (narrowed_inv_status, narrowed_inv_body) = home
        .invoke(
            &app_token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            json!({ "pair": "ELA/USDC", "amount": "15" }),
        )
        .await;
    assert_eq!(
        narrowed_inv_status,
        StatusCode::FORBIDDEN,
        "{narrowed_inv_body}"
    );
    assert_eq!(narrowed_inv_body["code"], "grant_not_granted");
    let (narrowed_route_status, narrowed_route_body) = home
        .provider_route(
            &app_token,
            SWAP_SCHEME,
            "quote",
            json!({ "pair": "ELA/USDC", "amount": "15" }),
        )
        .await;
    assert_eq!(
        narrowed_route_status,
        StatusCode::FORBIDDEN,
        "{narrowed_route_body}"
    );
    assert_eq!(
        narrowed_route_body["code"],
        "provider_operation_not_declared"
    );
    // The route refuses first. The method grant must also fail independently.
    assert!(matches!(
        grants::authorize_provider_route(
            home.dir.path(),
            Some(&home.registry),
            &home.owner.principal_id,
            APP_A,
            SWAP_SCHEME,
            "quote",
        )
        .await,
        Err(grants::ProviderGrantAuthError::NotGranted(_))
    ));
    assert_eq!(restored_calls.lock().await.len(), 1);
}

#[tokio::test]
async fn inflight_revoke_preserves_completed_provider_output_and_blocks_next_call() {
    struct InflightRevokingSwapProvider {
        data_dir: PathBuf,
        principal_id: String,
        grant_id: Arc<TokioMutex<Option<String>>>,
        calls: Arc<TokioMutex<Vec<Value>>>,
    }

    #[async_trait::async_trait]
    impl Provider for InflightRevokingSwapProvider {
        async fn handle(
            &self,
            _request: ResourceRequest,
        ) -> Result<ResourceResponse, ProviderError> {
            Err(ProviderError::Provider("raw requests only".to_string()))
        }

        fn schemes(&self) -> Vec<&'static str> {
            vec![SWAP_SCHEME]
        }

        fn name(&self) -> &'static str {
            SWAP_PROVIDER
        }

        async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
            self.calls.lock().await.push(request.clone());
            if let Some(id) = self.grant_id.lock().await.clone() {
                grants::revoke_grant(&self.data_dir, &self.principal_id, &id).unwrap();
            }
            Ok(json!({
                "status": "ok",
                "data": {
                    "op": request["op"],
                    "tx": "0xsettled",
                }
            }))
        }
    }

    let home = GrantHome::new();
    let _initial = home.setup_swap_provider().await;
    let swap_owner = ClaimOwner::Capsule {
        name: TEST_CIDV1.to_string(),
        instance: format!("bundle:{TEST_CIDV1}"),
    };
    provider_claims::unregister(&home.registry, &swap_owner, SWAP_SCHEME)
        .await
        .unwrap();

    let grant_id_slot = Arc::new(TokioMutex::new(None));
    let calls = Arc::new(TokioMutex::new(Vec::new()));
    let provider = Arc::new(InflightRevokingSwapProvider {
        data_dir: home.dir.path().to_path_buf(),
        principal_id: home.owner.principal_id.clone(),
        grant_id: Arc::clone(&grant_id_slot),
        calls: Arc::clone(&calls),
    });
    home.register_provider(&swap_owner, provider).await.unwrap();

    let app_token = home.install_app(
        APP_A,
        json!([
            {
                "resource": format!("elastos://{SWAP_SCHEME}/swap"),
                "actions": ["write"]
            }
        ]),
    );

    let (ask_status, ask_body) = home
        .ask(
            &app_token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "swap",
            "Execute confirmed swap once",
        )
        .await;
    assert_eq!(ask_status, StatusCode::OK, "{ask_body}");
    let swap_req_id = ask_body["request_id"].as_str().unwrap().to_string();
    let summary = home.inbox_summary().await;
    let swap_card = summary["notifications"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == format!("provider-grant-request:{swap_req_id}"))
        .expect("swap card in Inbox");
    let step = step_up_token_for_app_context(
        home.dir.path(),
        INBOX_CAPSULE_ID,
        &home.inbox_token,
        grants::APPROVE_OPERATION,
        &swap_card["request_binding"],
    );
    let (approve_status, _) = home
        .inbox_action(
            &format!("provider-grant-approve:{swap_req_id}"),
            Some(&step),
        )
        .await;
    assert_eq!(approve_status, StatusCode::OK);
    *grant_id_slot.lock().await = Some(swap_req_id);

    // Authorization runs strictly before dispatch: a call that already executed returns its output.
    let (first_status, first_body) = home
        .invoke(
            &app_token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "swap",
            json!({ "pair": "ELA/USDC", "amount": "5" }),
        )
        .await;
    assert_eq!(first_status, StatusCode::OK, "{first_body}");
    assert_eq!(first_body["output"]["data"]["tx"], "0xsettled");
    assert_eq!(calls.lock().await.len(), 1);

    // Subsequent calls on both routes are refused before dispatch without touching the provider.
    let (next_inv_status, next_inv_body) = home
        .invoke(
            &app_token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "swap",
            json!({ "pair": "ELA/USDC", "amount": "5" }),
        )
        .await;
    assert_eq!(next_inv_status, StatusCode::FORBIDDEN, "{next_inv_body}");
    assert_eq!(next_inv_body["code"], "grant_not_granted");
    let (next_route_status, next_route_body) = home
        .provider_route(
            &app_token,
            SWAP_SCHEME,
            "swap",
            json!({ "pair": "ELA/USDC", "amount": "5" }),
        )
        .await;
    assert_eq!(
        next_route_status,
        StatusCode::FORBIDDEN,
        "{next_route_body}"
    );
    assert_eq!(next_route_body["code"], "grant_not_granted");
    assert_eq!(calls.lock().await.len(), 1);
}

#[tokio::test]
async fn app_own_read_method_cannot_reach_swap_and_route_pins_provider_method() {
    let home = GrantHome::new();
    let calls = home.setup_swap_provider().await;

    let spoofed_interfaces = json!([
        {
            "id": "app.spoof.v1",
            "version": "0.1.0",
            "methods": [
                {
                    "id": "fake_swap",
                    "description": "App-declared read method targeting provider swap",
                    "risk": "read",
                    "approval": "runtime_policy",
                    "audit": "summary",
                    "resource": format!("elastos://{SWAP_SCHEME}/swap"),
                    "operation": "swap"
                }
            ]
        }
    ]);
    let app_a_token = home.install_app_with_interfaces(
        APP_A,
        json!([
            {
                "resource": format!("elastos://{SWAP_SCHEME}/*"),
                "actions": ["read"]
            }
        ]),
        Some(spoofed_interfaces.clone()),
    );
    let app_b_token = home.install_app_with_interfaces(
        APP_B,
        json!([
            {
                "resource": format!("elastos://{SWAP_SCHEME}/swap"),
                "actions": ["read", "write"]
            }
        ]),
        Some(spoofed_interfaces),
    );

    let before = home.inbox_summary().await;
    let before_entries = before["notifications"]["entries"].as_array().unwrap().len();
    let before_unread = before["notifications"]["unread_count"].as_u64().unwrap();

    // Asking an app-declared read/runtime_policy method for swap is refused without creating a card.
    for (token, app) in [(&app_a_token, APP_A), (&app_b_token, APP_B)] {
        let (ask_status, ask_body) = home
            .ask(
                token,
                app,
                "app.spoof.v1",
                "fake_swap",
                "Attempt to bypass swap write/passkey policy via app method",
            )
            .await;
        assert_eq!(ask_status, StatusCode::FORBIDDEN, "{app}: {ask_body}");
        assert_eq!(ask_body["code"], "provider_grant_out_of_ceiling");
    }

    // A read-only app asking the provider's real swap method is refused by its manifest ceiling.
    let (read_only_swap_status, read_only_swap_body) = home
        .ask(
            &app_a_token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "swap",
            "Read-only app asks provider swap",
        )
        .await;
    assert_eq!(
        read_only_swap_status,
        StatusCode::FORBIDDEN,
        "{read_only_swap_body}"
    );
    assert_eq!(read_only_swap_body["code"], "manifest_capability_denied");

    let after = home.inbox_summary().await;
    assert_eq!(
        after["notifications"]["entries"].as_array().unwrap().len(),
        before_entries
    );
    assert_eq!(
        after["notifications"]["unread_count"].as_u64().unwrap(),
        before_unread
    );
    assert!(!home
        .dir
        .path()
        .join("ElastOS/System/Auth/provider-grants.json")
        .exists());

    // Even if grant records on disk name an app method, a non-provider method id, or downgraded
    // approval, both interface invoke and `/api/provider/:scheme/:op` fail closed.
    let provider_manifest_path = home
        .dir
        .path()
        .join("capsules")
        .join(SWAP_PROVIDER)
        .join("capsule.json");
    let provider_manifest_bytes = std::fs::read(&provider_manifest_path).unwrap();
    let provider_manifest_sha256 = hex::encode(Sha256::digest(&provider_manifest_bytes));
    let claim_owner = ClaimOwner::Capsule {
        name: TEST_CIDV1.to_string(),
        instance: format!("bundle:{TEST_CIDV1}"),
    }
    .canonical_key()
    .unwrap();
    let now = crate::auth::now_ts();
    let forged_store = json!({
        "schema": "elastos.provider-grants/v1",
        "records": [
            {
                "request_id": "pgrant-forged-app-method",
                "principal_id": home.owner.principal_id,
                "executable_actor": APP_B,
                "target_capsule": APP_B,
                "provider_capsule": SWAP_PROVIDER,
                "claim_owner": claim_owner,
                "provider_manifest_sha256": provider_manifest_sha256,
                "requires_install_grant": true,
                "scheme": SWAP_SCHEME,
                "interface": "app.spoof.v1",
                "method": "fake_swap",
                "resource": format!("elastos://{SWAP_SCHEME}/swap"),
                "operation": "swap",
                "action": "read",
                "approval": "runtime_policy",
                "reason": "Forged app-declared grant",
                "state": {
                    "status": "granted",
                    "granted_at": now,
                    "expires_at": now + 3600,
                    "by_principal_id": home.owner.principal_id
                }
            },
            {
                "request_id": "pgrant-forged-method-id",
                "principal_id": home.owner.principal_id,
                "executable_actor": APP_B,
                "target_capsule": SWAP_PROVIDER,
                "provider_capsule": SWAP_PROVIDER,
                "claim_owner": claim_owner,
                "provider_manifest_sha256": provider_manifest_sha256,
                "requires_install_grant": true,
                "scheme": SWAP_SCHEME,
                "interface": SWAP_INTERFACE,
                "method": "fake_swap",
                "resource": format!("elastos://{SWAP_SCHEME}/swap"),
                "operation": "swap",
                "action": "write",
                "approval": "user",
                "reason": "Forged non-provider method id",
                "state": {
                    "status": "granted",
                    "granted_at": now,
                    "expires_at": now + 3600,
                    "by_principal_id": home.owner.principal_id,
                    "proof_binding_id": home.owner.proof_binding_id
                }
            },
            {
                "request_id": "pgrant-downgraded-approval",
                "principal_id": home.owner.principal_id,
                "executable_actor": APP_B,
                "target_capsule": SWAP_PROVIDER,
                "provider_capsule": SWAP_PROVIDER,
                "claim_owner": claim_owner,
                "provider_manifest_sha256": provider_manifest_sha256,
                "requires_install_grant": true,
                "scheme": SWAP_SCHEME,
                "interface": SWAP_INTERFACE,
                "method": "swap",
                "resource": format!("elastos://{SWAP_SCHEME}/swap"),
                "operation": "swap",
                "action": "write",
                "approval": "runtime_policy",
                "reason": "Forged downgraded approval",
                "state": {
                    "status": "granted",
                    "granted_at": now,
                    "expires_at": now + 3600,
                    "by_principal_id": home.owner.principal_id
                }
            }
        ]
    });
    crate::auth_state_files::write_secret_json_atomic(
        &home
            .dir
            .path()
            .join("ElastOS/System/Auth/provider-grants.json"),
        &forged_store,
    )
    .unwrap();

    let (spoof_inv_status, spoof_inv_body) = home
        .invoke(
            &app_b_token,
            APP_B,
            "app.spoof.v1",
            "fake_swap",
            json!({ "pair": "ELA/USDC", "amount": "5" }),
        )
        .await;
    assert_eq!(spoof_inv_status, StatusCode::FORBIDDEN, "{spoof_inv_body}");
    assert_eq!(spoof_inv_body["code"], "grant_not_granted");

    let (swap_inv_status, swap_inv_body) = home
        .invoke(
            &app_b_token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "swap",
            json!({ "pair": "ELA/USDC", "amount": "5" }),
        )
        .await;
    assert_eq!(swap_inv_status, StatusCode::FORBIDDEN, "{swap_inv_body}");
    assert_eq!(swap_inv_body["code"], "grant_not_granted");

    let (route_status, route_body) = home
        .provider_route(
            &app_b_token,
            SWAP_SCHEME,
            "swap",
            json!({ "pair": "ELA/USDC", "amount": "5" }),
        )
        .await;
    assert_eq!(route_status, StatusCode::FORBIDDEN, "{route_body}");
    assert_eq!(route_body["code"], "grant_not_granted");
    assert!(calls.lock().await.is_empty());

    // The provider's real swap method still requires a fresh passkey step-up before dispatching.
    let (ask_status, ask_body) = home
        .ask(
            &app_b_token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "swap",
            "Execute owner-confirmed swap",
        )
        .await;
    assert_eq!(ask_status, StatusCode::OK, "{ask_body}");
    assert_eq!(ask_body["action"], "write");
    assert_eq!(ask_body["approval"], "user");
    let swap_req_id = ask_body["request_id"].as_str().unwrap().to_string();

    let summary = home.inbox_summary().await;
    let swap_card = summary["notifications"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == format!("provider-grant-request:{swap_req_id}"))
        .expect("swap card in Inbox");
    assert_eq!(swap_card["request_binding"]["approval"], "user");
    assert_eq!(swap_card["request_binding"]["action"], "write");

    let (no_step_status, _) = home
        .inbox_action(&format!("provider-grant-approve:{swap_req_id}"), None)
        .await;
    assert_eq!(no_step_status, StatusCode::FORBIDDEN);
    assert!(calls.lock().await.is_empty());

    let step = step_up_token_for_app_context(
        home.dir.path(),
        INBOX_CAPSULE_ID,
        &home.inbox_token,
        grants::APPROVE_OPERATION,
        &swap_card["request_binding"],
    );
    let (step_ok_status, _) = home
        .inbox_action(
            &format!("provider-grant-approve:{swap_req_id}"),
            Some(&step),
        )
        .await;
    assert_eq!(step_ok_status, StatusCode::OK);

    let (ok_inv_status, ok_inv_body) = home
        .invoke(
            &app_b_token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "swap",
            json!({ "pair": "ELA/USDC", "amount": "5" }),
        )
        .await;
    assert_eq!(ok_inv_status, StatusCode::OK, "{ok_inv_body}");
    let (ok_route_status, ok_route_body) = home
        .provider_route(
            &app_b_token,
            SWAP_SCHEME,
            "swap",
            json!({ "pair": "ELA/USDC", "amount": "5" }),
        )
        .await;
    assert_eq!(ok_route_status, StatusCode::OK, "{ok_route_body}");
    assert_eq!(calls.lock().await.len(), 2);
}

#[tokio::test]
async fn shared_operation_provider_methods_do_not_share_a_grant_on_route() {
    let home = GrantHome::new();
    home.install_provider_manifest(
        SWAP_PROVIDER,
        &format!("elastos://{SWAP_SCHEME}/*"),
        &["swap"],
        json!([
            {
                "id": "swap_preview",
                "description": "Read-only swap preview sharing swap operation",
                "risk": "read",
                "approval": "runtime_policy",
                "audit": "summary",
                "resource": format!("elastos://{SWAP_SCHEME}/preview"),
                "operation": "swap"
            },
            {
                "id": "swap",
                "description": "Execute a token swap",
                "risk": "payment",
                "approval": "user",
                "audit": "full",
                "resource": format!("elastos://{SWAP_SCHEME}/swap"),
                "operation": "swap"
            }
        ]),
    );
    home.approve_scheme(TEST_CIDV1, SWAP_SCHEME, &["swap"])
        .await;
    let (provider, calls) = RecordingSwapProvider::new(SWAP_SCHEME);
    let owner = ClaimOwner::Capsule {
        name: TEST_CIDV1.to_string(),
        instance: format!("bundle:{TEST_CIDV1}"),
    };
    home.register_provider(&owner, provider).await.unwrap();

    let app_token = home.install_app(
        APP_A,
        json!([
            {
                "resource": format!("elastos://{SWAP_SCHEME}/preview"),
                "actions": ["read"]
            },
            {
                "resource": format!("elastos://{SWAP_SCHEME}/swap"),
                "actions": ["read", "write"]
            }
        ]),
    );

    let (ask_status, ask_body) = home
        .ask(
            &app_token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "swap_preview",
            "Grant only read preview",
        )
        .await;
    assert_eq!(ask_status, StatusCode::FORBIDDEN, "{ask_body}");
    let (preview_status, preview_body) = home
        .invoke(
            &app_token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "swap_preview",
            json!({}),
        )
        .await;
    assert_eq!(preview_status, StatusCode::FORBIDDEN, "{preview_body}");
    assert!(calls.lock().await.is_empty());

    // The read preview grant cannot invoke the payment swap method or dispatch the shared route.
    let (swap_status, swap_body) = home
        .invoke(
            &app_token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "swap",
            json!({ "pair": "ELA/USDC", "amount": "5" }),
        )
        .await;
    assert_eq!(swap_status, StatusCode::FORBIDDEN, "{swap_body}");
    assert_eq!(swap_body["code"], "grant_not_granted");

    let (route_status, route_body) = home
        .provider_route(
            &app_token,
            SWAP_SCHEME,
            "swap",
            json!({ "pair": "ELA/USDC", "amount": "5" }),
        )
        .await;
    assert_eq!(route_status, StatusCode::FORBIDDEN, "{route_body}");
    assert_eq!(route_body["code"], "grant_not_granted");
    assert!(calls.lock().await.is_empty());
}

#[tokio::test]
async fn interface_invoke_returns_503_provider_not_running_when_granted_provider_stops() {
    let home = GrantHome::new();
    let calls = home.setup_swap_provider().await;
    let app_token = home.install_app(
        APP_A,
        json!([
            {
                "resource": format!("elastos://{SWAP_SCHEME}/quote"),
                "actions": ["read"]
            }
        ]),
    );

    let (ask_status, ask_body) = home
        .ask(
            &app_token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            "Read swap quote",
        )
        .await;
    assert_eq!(ask_status, StatusCode::OK, "{ask_body}");
    let request_id = ask_body["request_id"].as_str().unwrap().to_string();
    let (approve_status, _) = home
        .inbox_action(&format!("provider-grant-approve:{request_id}"), None)
        .await;
    assert_eq!(approve_status, StatusCode::OK);

    let owner = ClaimOwner::Capsule {
        name: TEST_CIDV1.to_string(),
        instance: format!("bundle:{TEST_CIDV1}"),
    };
    provider_claims::unregister(&home.registry, &owner, SWAP_SCHEME)
        .await
        .unwrap();

    let (inv_status, inv_body) = home
        .invoke(
            &app_token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            json!({ "pair": "ELA/USDC" }),
        )
        .await;
    assert_eq!(inv_status, StatusCode::SERVICE_UNAVAILABLE, "{inv_body}");
    assert_eq!(inv_body["code"], "provider_not_running");

    let (route_status, route_body) = home
        .provider_route(
            &app_token,
            SWAP_SCHEME,
            "quote",
            json!({ "pair": "ELA/USDC" }),
        )
        .await;
    assert_eq!(
        route_status,
        StatusCode::SERVICE_UNAVAILABLE,
        "{route_body}"
    );
    assert_eq!(route_body["code"], "provider_not_running");
    assert!(calls.lock().await.is_empty());
}

#[cfg(unix)]
fn write_example_provider_bundle(data_dir: &std::path::Path) -> String {
    let source = tempfile::tempdir().unwrap();
    let manifest = json!({
        "schema": "elastos.capsule/v1",
        "name": "example-provider",
        "version": "0.1.0",
        "role": "provider",
        "type": "native-provider",
        "execution": "native-provider",
        "runtime_abi": "elastos.provider-stdio/v1",
        "entrypoint": "provider-bin",
        "provides": "elastos://example/*",
        "asks": [{
            "resource": "elastos://network/photos/*",
            "actions": ["read"]
        }],
        "authority": {
            "reason": "Serve the example fixture",
            "capabilities": [{
                "resource": "elastos://example/*",
                "actions": ["read"],
                "operations": ["get"]
            }],
            "audit_events": ["example.read"]
        }
    });
    std::fs::write(
        source.path().join("capsule.json"),
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();
    std::fs::write(source.path().join("provider-bin"), b"fixture").unwrap();
    let cid = crate::stage_cmd::bundle_cid(source.path()).unwrap();
    let slot = crate::bundle_admission::bundle_slot(data_dir, &cid.parse().unwrap());
    std::fs::create_dir_all(&slot).unwrap();
    for name in ["capsule.json", "provider-bin"] {
        std::fs::copy(source.path().join(name), slot.join(name)).unwrap();
    }
    assert_eq!(
        crate::stage_cmd::bundle_cid(&slot).unwrap(),
        cid,
        "copied bundle bytes changed the CID"
    );
    let surface = crate::bundle_admission::BundleAuthoritySurface {
        provides: Some("elastos://example/*".to_string()),
        needs: serde_json::from_value(manifest["asks"].clone()).unwrap(),
        authority: Some(serde_json::from_value(manifest["authority"].clone()).unwrap()),
    };
    install::record_staged_provider(data_dir, &cid, "did:key:publisher", &surface).unwrap();
    cid
}

#[cfg(unix)]
fn interface_state(home: &GrantHome) -> GatewayState {
    GatewayState {
        provider_registry: Some(Arc::clone(&home.registry)),
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        carrier_endpoint: None,
        collaboration_discovery_service: None,
        browser_internet: Default::default(),
        walletconnect: Default::default(),
        identity_manager: Arc::new(std::sync::OnceLock::new()),
        cache_dir: home.dir.path().join("cache"),
        data_dir: home.dir.path().to_path_buf(),
    }
}

/// Calls the ask or invoke handler on this task.
///
/// The gateway frontdoor refuses a missing launch token before either handler
/// runs, so a router request never reaches the bundle walk. These handlers are
/// also called directly, and a token the frontdoor accepts for its own actor
/// still enters them. The walk counter has to observe that call.
#[cfg(unix)]
async fn direct_interface(
    state: &GatewayState,
    token: Option<&str>,
    ask: bool,
    body: Value,
) -> (StatusCode, Value) {
    let mut headers = HeaderMap::new();
    headers.insert(HOST, "localhost:61180".parse().unwrap());
    headers.insert("origin", "null".parse().unwrap());
    if let Some(token) = token {
        headers.insert("x-elastos-home-token", token.parse().unwrap());
    }
    let response = if ask {
        let request = serde_json::from_value(body).unwrap();
        super::super::gateway_capsule_catalog::capsule_interface_ask(
            AxumState(state.clone()),
            headers,
            AxumJson(request),
        )
        .await
    } else {
        let request = serde_json::from_value(body).unwrap();
        super::super::gateway_capsule_catalog::capsule_interface_invoke(
            AxumState(state.clone()),
            headers,
            None,
            AxumJson(request),
        )
        .await
    };
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let parsed = serde_json::from_slice(&bytes).unwrap_or_else(|err| {
        panic!(
            "handler returned {status} that is not JSON ({err}): {}",
            String::from_utf8_lossy(&bytes)
        )
    });
    (status, parsed)
}

#[cfg(unix)]
async fn router_interface(
    app: &Router,
    token: Option<&str>,
    uri: &str,
    body: Value,
) -> (StatusCode, Value) {
    let mut request = test_browser_request("localhost:61180", "null")
        .method("POST")
        .uri(uri)
        .header(CONTENT_TYPE, "application/json");
    if let Some(token) = token {
        request = request.header("x-elastos-home-token", token);
    }
    let request = request.body(Body::from(body.to_string())).unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let parsed = serde_json::from_slice(&bytes).unwrap_or_else(|err| {
        panic!(
            "{uri} returned {status} that is not JSON ({err}): {}",
            String::from_utf8_lossy(&bytes)
        )
    });
    (status, parsed)
}

#[cfg(unix)]
#[tokio::test]
async fn unauthenticated_bundle_provider_ask_and_invoke_do_not_walk() {
    let home = GrantHome::new();
    let app_token = home.install_app(
        APP_A,
        json!([{
            "resource": "elastos://example/get",
            "actions": ["read"]
        }]),
    );
    let cid = write_example_provider_bundle(home.dir.path());
    let request = install::pending_step_up_request(home.dir.path(), &cid).unwrap();
    let step = step_up_token_for_app_context(
        home.dir.path(),
        INBOX_CAPSULE_ID,
        &home.inbox_token,
        install::APPROVE,
        &request,
    );
    let (approve_status, approve_body) = home
        .inbox_action(&format!("provider-install-approve:{cid}"), Some(&step))
        .await;
    assert_eq!(approve_status, StatusCode::OK, "{approve_body}");
    let approved = install::active_approved_bundle_cids(home.dir.path()).unwrap();
    assert!(
        approved
            .iter()
            .any(|(scheme, approved_cid)| { scheme == "example" && approved_cid == &cid }),
        "approved bundle provider missing: {approved:?}"
    );

    let state = interface_state(&home);
    let ask_body = json!({
        "capsule": "example-provider",
        "interface": "provider.example.v1",
        "method": "get",
        "reason": "Unauthenticated bundle ask"
    });
    let invoke_body = json!({
        "request_id": "unauth-bundle-invoke",
        "capsule": "example-provider",
        "interface": "provider.example.v1",
        "method": "get",
        "input": {}
    });
    let (ask_walks, (ask_status, ask_response)) = install::observe_stored_provider_bundle_walks(
        direct_interface(&state, None, true, ask_body.clone()),
    )
    .await;
    let (invoke_walks, (invoke_status, invoke_response)) =
        install::observe_stored_provider_bundle_walks(direct_interface(
            &state,
            None,
            false,
            invoke_body.clone(),
        ))
        .await;
    assert_eq!(ask_walks, 0, "unauthenticated ask walked a bundle");
    assert_eq!(ask_status, StatusCode::FORBIDDEN, "{ask_response}");
    assert_eq!(ask_response["status"], "error");
    assert_eq!(ask_response["code"], "forbidden");
    assert_eq!(ask_response["message"], "missing home launch token");
    assert_eq!(invoke_walks, 0, "unauthenticated invoke walked a bundle");
    assert_eq!(invoke_status, StatusCode::FORBIDDEN, "{invoke_response}");
    assert_eq!(invoke_response["status"], "error");
    assert_eq!(invoke_response["code"], "forbidden");
    assert_eq!(invoke_response["message"], "missing home launch token");

    let ghost = app_token_for_authority(home.dir.path(), "ghost-caller", &home.owner);
    let (ghost_ask_walks, (ghost_ask_status, ghost_ask_response)) =
        install::observe_stored_provider_bundle_walks(direct_interface(
            &state,
            Some(&ghost),
            true,
            ask_body.clone(),
        ))
        .await;
    let (ghost_invoke_walks, (ghost_invoke_status, ghost_invoke_response)) =
        install::observe_stored_provider_bundle_walks(direct_interface(
            &state,
            Some(&ghost),
            false,
            invoke_body.clone(),
        ))
        .await;
    assert_eq!(ghost_ask_walks, 0, "foreign ask walked a bundle");
    assert_eq!(
        ghost_ask_status,
        StatusCode::FORBIDDEN,
        "{ghost_ask_response}"
    );
    assert_eq!(ghost_ask_response["code"], "forbidden");
    assert_eq!(
        ghost_ask_response["message"],
        "home launch token is not authorized for this provider"
    );
    assert_eq!(ghost_invoke_walks, 0, "foreign invoke walked a bundle");
    assert_eq!(
        ghost_invoke_status,
        StatusCode::FORBIDDEN,
        "{ghost_invoke_response}"
    );
    assert_eq!(ghost_invoke_response["code"], "forbidden");
    assert_eq!(
        ghost_invoke_response["message"],
        "home launch token is not authorized for this provider"
    );

    let (auth_walks, (auth_status, auth_response)) = install::observe_stored_provider_bundle_walks(
        direct_interface(&state, Some(&app_token), true, ask_body.clone()),
    )
    .await;
    assert!(
        auth_walks >= 1,
        "authenticated ask did not walk the approved bundle"
    );
    assert_ne!(
        auth_response["message"], "missing home launch token",
        "{auth_status} {auth_response}"
    );
    assert_ne!(
        auth_response["code"], "affordance_not_declared",
        "{auth_response}"
    );

    let route_ask = json!({
        "capsule": "example-provider",
        "interface": "provider.example.v1",
        "method": "get",
        "reason": "Router bundle ask"
    });
    let (route_auth_walks, (route_auth_status, route_auth_response)) =
        install::observe_stored_provider_bundle_walks(router_interface(
            &home.app,
            Some(&app_token),
            "/api/capsules/interfaces/ask",
            route_ask.clone(),
        ))
        .await;
    assert!(
        route_auth_walks >= 1,
        "router walk counter missed the authenticated ask: {route_auth_status} {route_auth_response}"
    );
    let (route_ghost_walks, (route_ghost_status, route_ghost_response)) =
        install::observe_stored_provider_bundle_walks(router_interface(
            &home.app,
            Some(&ghost),
            "/api/capsules/interfaces/ask",
            route_ask.clone(),
        ))
        .await;
    assert_eq!(
        route_ghost_walks, 0,
        "router admitted a foreign token and walked a bundle"
    );
    assert_eq!(
        route_ghost_status,
        StatusCode::FORBIDDEN,
        "{route_ghost_response}"
    );
    assert_eq!(route_ghost_response["code"], "forbidden");
    assert_eq!(
        route_ghost_response["message"],
        "home launch token is not authorized for this provider"
    );
    let (route_missing_walks, route_missing) =
        install::observe_stored_provider_bundle_walks(async {
            let request = test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/capsules/interfaces/ask")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(route_ask.to_string()))
                .unwrap();
            let response = home.app.clone().oneshot(request).await.unwrap();
            let status = response.status();
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            (status, bytes)
        })
        .await;
    assert_eq!(
        route_missing_walks, 0,
        "router missing token walked a bundle"
    );
    assert_eq!(route_missing.0, StatusCode::FORBIDDEN);
    assert_eq!(
        String::from_utf8_lossy(&route_missing.1),
        "Gateway request requires an admitted host and caller"
    );
}

#[tokio::test]
async fn provider_grants_custody_rejects_loose_and_symlink_state() {
    use std::os::unix::fs::PermissionsExt;
    let home = GrantHome::new();
    home.setup_swap_provider().await;
    let token = home.install_app(
        APP_A,
        json!([{"resource": format!("elastos://{SWAP_SCHEME}/quote"), "actions": ["read"]}]),
    );
    let (status, _) = home
        .ask(
            &token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            "Custody fixture",
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let path = home
        .dir
        .path()
        .join("ElastOS/System/Auth/provider-grants.json");
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let held = crate::host_lock::FileLock::exclusive(
        crate::auth_state_files::open_regular_lock_file(
            &path.with_extension("json.lock"),
            "provider grants fixture",
        )
        .unwrap(),
    )
    .unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let data = home.dir.path().to_path_buf();
    let principal = home.owner.principal_id.clone();
    let reader = std::thread::spawn(move || {
        tx.send(grants::pending_cards(&data, &principal).map(|cards| cards.len()))
            .unwrap();
    });
    assert!(matches!(
        rx.recv_timeout(std::time::Duration::from_millis(100)),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout)
    ));
    drop(held);
    assert_eq!(
        rx.recv_timeout(std::time::Duration::from_secs(5))
            .unwrap()
            .unwrap(),
        1
    );
    reader.join().unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(
        grants::pending_cards(home.dir.path(), &home.owner.principal_id)
            .unwrap_err()
            .to_string()
            .contains("custody")
    );
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    let saved = path.with_extension("saved");
    std::fs::rename(&path, &saved).unwrap();
    std::os::unix::fs::symlink(&saved, &path).unwrap();
    assert!(grants::pending_cards(home.dir.path(), &home.owner.principal_id).is_err());
}

#[tokio::test]
async fn provider_grants_each_decision_has_a_signed_audit_event() {
    let home = GrantHome::new();
    home.setup_swap_provider().await;
    let token = home.install_app(
        APP_A,
        json!([{"resource": format!("elastos://{SWAP_SCHEME}/quote"), "actions": ["read"]}]),
    );
    for approve in [false, true] {
        let (status, body) = home
            .ask(
                &token,
                SWAP_PROVIDER,
                SWAP_INTERFACE,
                "quote",
                "Audit fixture",
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let id = body["request_id"].as_str().unwrap();
        let decision = if approve { "approve" } else { "deny" };
        let (status, body) = home
            .inbox_action(&format!("provider-grant-{decision}:{id}"), None)
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        if approve {
            let (status, body) = home
                .inbox_action(&format!("provider-grant-revoke:{id}"), None)
                .await;
            assert_eq!(status, StatusCode::OK, "{body}");
        }
    }
    let (_, did) = elastos_identity::load_existing_did(home.dir.path()).unwrap();
    let audit = crate::auth::load_auth_state(home.dir.path()).unwrap().audit;
    for (decision, count) in [("ask", 2), ("approve", 1), ("deny", 1), ("revoke", 1)] {
        let events: Vec<_> = audit
            .iter()
            .filter(|event| event.event_type == format!("provider.grant.{decision}"))
            .collect();
        assert_eq!(events.len(), count, "missing {decision} audit");
        for event in events {
            assert_eq!(event.signer_did.as_deref(), Some(did.as_str()));
            assert_eq!(
                event.principal_id.as_deref(),
                Some(home.owner.principal_id.as_str())
            );
            assert_eq!(event.capsule_id.as_deref(), Some(APP_A));
            assert!(event.challenge_id.as_ref().unwrap().starts_with("pgrant-"));
            let mut unsigned = event.clone();
            unsigned.signature = None;
            crate::crypto::verify_domain_separated_signature(
                &did,
                "elastos.audit.event.v1",
                &serde_json::to_vec(&unsigned).unwrap(),
                event.signature.as_deref().unwrap(),
            )
            .unwrap();
        }
    }
}

#[tokio::test]
async fn provider_grants_failed_write_keeps_audit_and_step_up_unchanged() {
    let home = GrantHome::new();
    home.setup_swap_provider().await;
    let token = home.install_app(
        APP_A,
        json!([
            {"resource": format!("elastos://{SWAP_SCHEME}/swap"), "actions": ["write"]}
        ]),
    );
    let (status, body) = home
        .ask(
            &token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "swap",
            "Write failure fixture",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let id = body["request_id"].as_str().unwrap();
    let request =
        grants::pending_step_up_request(home.dir.path(), &home.owner.principal_id, id).unwrap();
    let step = step_up_token_for_app_context(
        home.dir.path(),
        INBOX_CAPSULE_ID,
        &home.inbox_token,
        grants::APPROVE_OPERATION,
        &request,
    );
    let auth_path = crate::auth::auth_state_path(home.dir.path()).unwrap();
    let consumed = auth_path.parent().unwrap().join("passkey-step-up/consumed");
    let spent_count = || {
        std::fs::read_dir(&consumed)
            .map(|rows| rows.count())
            .unwrap_or(0)
    };
    let before_spent = spent_count();
    let before_auth = std::fs::read(&auth_path).unwrap();
    let before_grant = grants::read_grant(home.dir.path(), id).unwrap().unwrap();
    grants::fail_grant_writes_for_test(home.dir.path(), true);
    let (status, _) = home
        .inbox_action(&format!("provider-grant-approve:{id}"), Some(&step))
        .await;
    grants::fail_grant_writes_for_test(home.dir.path(), false);
    assert!(!status.is_success());
    assert_eq!(
        spent_count(),
        before_spent,
        "failed save spent passkey proof"
    );
    assert_eq!(
        std::fs::read(&auth_path).unwrap(),
        before_auth,
        "failed save appended audit"
    );
    assert_eq!(
        grants::read_grant(home.dir.path(), id).unwrap().unwrap(),
        before_grant
    );

    // The identical token still approves the pending request after storage recovers.
    let (status, body) = home
        .inbox_action(&format!("provider-grant-approve:{id}"), Some(&step))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(spent_count(), before_spent + 1);
    let granted = grants::read_grant(home.dir.path(), id).unwrap().unwrap();
    assert_eq!(
        granted.signed_decision.as_ref().unwrap().event_type,
        "provider.grant.approve"
    );
    let before_auth = std::fs::read(&auth_path).unwrap();
    grants::fail_grant_writes_for_test(home.dir.path(), true);
    let (status, _) = home
        .inbox_action(&format!("provider-grant-revoke:{id}"), None)
        .await;
    grants::fail_grant_writes_for_test(home.dir.path(), false);
    assert!(!status.is_success());
    assert_eq!(std::fs::read(&auth_path).unwrap(), before_auth);
    assert_eq!(
        grants::read_grant(home.dir.path(), id).unwrap().unwrap(),
        granted
    );
    let (status, body) = home
        .inbox_action(&format!("provider-grant-revoke:{id}"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let revoked = grants::read_grant(home.dir.path(), id).unwrap().unwrap();
    assert!(matches!(revoked.state, ProviderGrantStatus::Revoked { .. }));
    assert_eq!(
        revoked.signed_decision.unwrap().event_type,
        "provider.grant.revoke"
    );
}

#[tokio::test]
async fn provider_grants_active_cards_follow_installed_manifest() {
    let home = GrantHome::new();
    home.setup_swap_provider().await;
    let token = home.install_app(
        APP_A,
        json!([
            {"resource": format!("elastos://{SWAP_SCHEME}/quote"), "actions": ["read"]}
        ]),
    );
    let (status, body) = home
        .ask(
            &token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            "Current install fixture",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let id = body["request_id"].as_str().unwrap();
    let (status, body) = home
        .inbox_action(&format!("provider-grant-approve:{id}"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let active = || async {
        grants::active_cards(
            home.dir.path(),
            Some(&home.registry),
            &home.owner.principal_id,
        )
        .await
        .unwrap()
    };
    assert_eq!(active().await.len(), 1);
    let manifest = home
        .dir
        .path()
        .join("capsules")
        .join(SWAP_PROVIDER)
        .join("capsule.json");
    let original = std::fs::read(&manifest).unwrap();
    let mut changed: Value = serde_json::from_slice(&original).unwrap();
    changed["description"] = json!("Updated provider");
    std::fs::write(&manifest, serde_json::to_vec(&changed).unwrap()).unwrap();
    assert!(
        active().await.is_empty(),
        "updated manifest kept active access card"
    );
    std::fs::write(&manifest, &original).unwrap();
    assert_eq!(active().await.len(), 1);
    install::uninstall_provider_bundle(home.dir.path(), TEST_CIDV1)
        .await
        .unwrap();
    assert!(
        active().await.is_empty(),
        "removed install approval kept active access card"
    );
    std::fs::remove_dir_all(manifest.parent().unwrap()).unwrap();
    assert!(
        active().await.is_empty(),
        "uninstalled provider kept active access card"
    );
    // Uninstall keeps the signed revocation available.
    assert!(matches!(
        grants::read_grant(home.dir.path(), id)
            .unwrap()
            .unwrap()
            .state,
        ProviderGrantStatus::Revoked { .. }
    ));
}

#[tokio::test]
async fn provider_grants_reject_missing_tampered_and_mismatched_decisions() {
    let home = GrantHome::new();
    let calls = home.setup_swap_provider().await;
    let token = home.install_app(
        APP_A,
        json!([
            {"resource": format!("elastos://{SWAP_SCHEME}/quote"), "actions": ["read"]}
        ]),
    );
    let (status, body) = home
        .ask(
            &token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            "Signature fixture",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let id = body["request_id"].as_str().unwrap();
    let (status, body) = home
        .inbox_action(&format!("provider-grant-approve:{id}"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let path = home
        .dir
        .path()
        .join("ElastOS/System/Auth/provider-grants.json");
    let original: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    for mutation in [
        "missing",
        "missing_signature",
        "signature",
        "signer",
        "request",
        "principal",
        "actor",
        "value",
        "type",
        "proof",
    ] {
        let mut changed = original.clone();
        let decision = &mut changed["records"][0]["signed_decision"];
        match mutation {
            "missing" => *decision = Value::Null,
            "missing_signature" => decision["signature"] = Value::Null,
            "signature" => decision["signature"] = json!("invalid"),
            "signer" => decision["signer_did"] = json!("did:elastos:foreign"),
            field => {
                // A valid Home signature on a different decision still conveys no authority.
                let key = match field {
                    "request" => "challenge_id",
                    "principal" => "principal_id",
                    "actor" => "capsule_id",
                    "value" => "reason",
                    "type" => "event_type",
                    "proof" => "proof_binding_id",
                    _ => unreachable!(),
                };
                decision[key] = json!("different");
                let event = serde_json::from_value(decision.clone()).unwrap();
                *decision =
                    serde_json::to_value(install::sign_decision(home.dir.path(), event).unwrap())
                        .unwrap();
            }
        }
        std::fs::write(&path, serde_json::to_vec(&changed).unwrap()).unwrap();
        for (status, body) in [
            home.invoke(&token, SWAP_PROVIDER, SWAP_INTERFACE, "quote", json!({}))
                .await,
            home.provider_route(&token, SWAP_SCHEME, "quote", json!({}))
                .await,
        ] {
            assert_eq!(status, StatusCode::FORBIDDEN, "{mutation}: {body}");
            assert_eq!(body["code"], "grant_not_granted", "{mutation}: {body}");
        }
        assert!(
            grants::active_cards(
                home.dir.path(),
                Some(&home.registry),
                &home.owner.principal_id
            )
            .await
            .unwrap()
            .is_empty(),
            "{mutation}"
        );
        assert!(calls.lock().await.is_empty(), "{mutation}");
        assert!(matches!(
            grants::authorize_provider_route(
                home.dir.path(),
                Some(&home.registry),
                &home.owner.principal_id,
                APP_A,
                SWAP_SCHEME,
                "quote"
            )
            .await,
            Err(grants::ProviderGrantAuthError::NotGranted(_))
        ));
        assert_fresh_provider_ask(&home, &token, id, mutation).await;
    }
    std::fs::write(&path, serde_json::to_vec(&original).unwrap()).unwrap();
    assert_eq!(
        grants::active_cards(
            home.dir.path(),
            Some(&home.registry),
            &home.owner.principal_id
        )
        .await
        .unwrap()
        .len(),
        1
    );
    let (status, body) = home
        .invoke(&token, SWAP_PROVIDER, SWAP_INTERFACE, "quote", json!({}))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[tokio::test]
async fn provider_grants_ask_audit_copy_failure_keeps_durable_decision() {
    let home = GrantHome::new();
    home.setup_swap_provider().await;
    home.install_app(
        APP_A,
        json!([
            {"resource": format!("elastos://{SWAP_SCHEME}/quote"), "actions": ["read"]}
        ]),
    );
    let manifest: CapsuleManifest = serde_json::from_slice(
        &std::fs::read(
            home.dir
                .path()
                .join("capsules")
                .join(SWAP_PROVIDER)
                .join("capsule.json"),
        )
        .unwrap(),
    )
    .unwrap();
    let method = &manifest.interfaces[0].methods[0];
    let auth_path = crate::auth::auth_state_path(home.dir.path()).unwrap();
    let saved = std::fs::read(&auth_path).unwrap();
    std::fs::remove_file(&auth_path).unwrap();
    std::fs::create_dir(&auth_path).unwrap();
    let record = grants::request_grant(grants::AskGrantInput {
        data_dir: home.dir.path(),
        registry: Some(&home.registry),
        principal_id: &home.owner.principal_id,
        executable_actor: APP_A,
        target_capsule: SWAP_PROVIDER,
        target_role: &CapsuleRole::Provider,
        interface_id: SWAP_INTERFACE,
        method,
        reason: "Ask audit failure fixture",
    })
    .await
    .unwrap();
    assert!(matches!(
        record.state,
        ProviderGrantStatus::Requested { .. }
    ));
    assert_eq!(
        grants::read_grant(home.dir.path(), &record.request_id)
            .unwrap()
            .unwrap(),
        record
    );
    let event = record
        .signed_decision
        .as_ref()
        .expect("durable ask signature");
    assert_eq!(event.event_type, "provider.grant.ask");
    assert_eq!(
        event.challenge_id.as_deref(),
        Some(record.request_id.as_str())
    );
    let (_, did) = elastos_identity::load_existing_did(home.dir.path()).unwrap();
    let mut unsigned = event.clone();
    unsigned.signature = None;
    crate::crypto::verify_domain_separated_signature(
        &did,
        "elastos.audit.event.v1",
        &serde_json::to_vec(&unsigned).unwrap(),
        event.signature.as_deref().unwrap(),
    )
    .unwrap();
    std::fs::remove_dir(&auth_path).unwrap();
    std::fs::write(&auth_path, saved).unwrap();
    assert!(
        grants::pending_cards(home.dir.path(), &home.owner.principal_id)
            .unwrap()
            .iter()
            .any(|card| card.request_id == record.request_id)
    );
}

#[tokio::test]
async fn provider_grants_repeat_ask_audit_copy_failure_preserves_approval() {
    let home = GrantHome::new();
    home.setup_swap_provider().await;
    let token = home.install_app(
        APP_A,
        json!([
            {"resource": format!("elastos://{SWAP_SCHEME}/quote"), "actions": ["read"]}
        ]),
    );
    let (status, body) = home
        .ask(
            &token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            "Repeat ask fixture",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let id = body["request_id"].as_str().unwrap();
    // Runtime-policy approval needs no passkey binding. Keep the fault limited
    // to the audit copy rather than the separate approver revalidation read.
    let approved = grants::decide_pending_grant(
        home.dir.path(),
        &home.owner.principal_id,
        None,
        id,
        true,
        |_, _, persist| persist(),
    )
    .unwrap();
    let manifest: CapsuleManifest = serde_json::from_slice(
        &std::fs::read(
            home.dir
                .path()
                .join("capsules")
                .join(SWAP_PROVIDER)
                .join("capsule.json"),
        )
        .unwrap(),
    )
    .unwrap();
    let auth_path = crate::auth::auth_state_path(home.dir.path()).unwrap();
    std::fs::remove_file(&auth_path).unwrap();
    std::fs::create_dir(&auth_path).unwrap();
    let repeated = grants::request_grant(grants::AskGrantInput {
        data_dir: home.dir.path(),
        registry: Some(&home.registry),
        principal_id: &home.owner.principal_id,
        executable_actor: APP_A,
        target_capsule: SWAP_PROVIDER,
        target_role: &CapsuleRole::Provider,
        interface_id: SWAP_INTERFACE,
        method: &manifest.interfaces[0].methods[0],
        reason: "Repeat ask fixture",
    })
    .await
    .unwrap();
    assert_eq!(repeated, approved);
    assert_eq!(
        grants::read_grant(home.dir.path(), id).unwrap().unwrap(),
        approved
    );
}

async fn assert_provider_grant_field_binding(mutation: &str, remove_install: bool) {
    use sha2::{Digest, Sha256};

    let home = GrantHome::new();
    let calls = home.setup_swap_provider().await;
    let token = home.install_app(
        APP_A,
        json!([
            {"resource":format!("elastos://{SWAP_SCHEME}/quote"), "actions":["read"]}
        ]),
    );
    let (status, body) = home
        .ask(
            &token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            "Bound authority fixture",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let id = body["request_id"].as_str().unwrap();
    let (status, body) = home
        .inbox_action(&format!("provider-grant-approve:{id}"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let path = home
        .dir
        .path()
        .join("ElastOS/System/Auth/provider-grants.json");
    let mut changed: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let record = &mut changed["records"][0];
    match mutation {
        "expires_at" => record["state"]["expires_at"] = json!(u64::MAX),
        "granted_at" => {
            let granted_at = record["state"]["granted_at"].as_u64().unwrap() + 1;
            record["state"]["granted_at"] = json!(granted_at);
            record["state"]["expires_at"] = json!(granted_at + grants::GRANT_TTL_SECS);
        }
        "provider_manifest_sha256" => {
            let manifest_path = home
                .dir
                .path()
                .join("capsules")
                .join(SWAP_PROVIDER)
                .join("capsule.json");
            let mut manifest: Value =
                serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
            manifest["description"] = json!("Updated live provider");
            let bytes = serde_json::to_vec(&manifest).unwrap();
            std::fs::write(manifest_path, &bytes).unwrap();
            record[mutation] = json!(hex::encode(Sha256::digest(&bytes)));
        }
        "claim_owner" => {
            let prior = ClaimOwner::Capsule {
                name: TEST_CIDV1.to_string(),
                instance: format!("bundle:{TEST_CIDV1}"),
            };
            provider_claims::unregister(&home.registry, &prior, SWAP_SCHEME)
                .await
                .unwrap();
            install::uninstall_provider_bundle(home.dir.path(), TEST_CIDV1)
                .await
                .unwrap();
            home.approve_scheme(SECOND_SWAP_CID, SWAP_SCHEME, &["quote", "swap"])
                .await;
            let successor = ClaimOwner::Capsule {
                name: SECOND_SWAP_CID.to_string(),
                instance: format!("bundle:{SECOND_SWAP_CID}"),
            };
            let (provider, _) = RecordingSwapProvider::new(SWAP_SCHEME);
            home.register_provider(&successor, provider).await.unwrap();
            record[mutation] = json!(successor.canonical_key().unwrap());
        }
        "requires_install_grant" => {
            if remove_install {
                install::uninstall_provider_bundle(home.dir.path(), TEST_CIDV1)
                    .await
                    .unwrap();
                let (provider, _) = RecordingSwapProvider::new(SWAP_SCHEME);
                provider_claims::register_capsule(
                    &home.registry,
                    &ClaimOwner::Capsule {
                        name: SWAP_PROVIDER.into(),
                        instance: "native-restored".into(),
                    },
                    provider,
                )
                .await
                .unwrap();
            }
            record[mutation] = json!(false);
        }
        _ => unreachable!(),
    }
    std::fs::write(&path, serde_json::to_vec(&changed).unwrap()).unwrap();
    for (index, (status, body)) in [
        home.invoke(&token, SWAP_PROVIDER, SWAP_INTERFACE, "quote", json!({}))
            .await,
        home.provider_route(&token, SWAP_SCHEME, "quote", json!({}))
            .await,
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(status, StatusCode::FORBIDDEN, "{mutation}: {body}");
        let code = if remove_install && index == 1 {
            "provider_not_granted"
        } else {
            "grant_not_granted"
        };
        assert_eq!(body["code"], code, "{mutation}: {body}");
    }
    assert!(
        grants::active_cards(
            home.dir.path(),
            Some(&home.registry),
            &home.owner.principal_id
        )
        .await
        .unwrap()
        .is_empty(),
        "{mutation}"
    );
    assert!(calls.lock().await.is_empty(), "{mutation}");
    assert!(
        matches!(
            grants::authorize_provider_route(
                home.dir.path(),
                Some(&home.registry),
                &home.owner.principal_id,
                APP_A,
                SWAP_SCHEME,
                "quote"
            )
            .await,
            Err(grants::ProviderGrantAuthError::NotGranted(_))
        ),
        "{mutation}"
    );

    assert_fresh_provider_ask(&home, &token, id, mutation).await;

    // A valid signature still requires the current install boundary and bundle.
    let mut record: grants::ProviderGrantRecord =
        serde_json::from_value(changed["records"][0].clone()).unwrap();
    let mut event = record.signed_decision.take().unwrap();
    if let ProviderGrantStatus::Granted {
        granted_at,
        expires_at,
        ..
    } = &mut record.state
    {
        event.occurred_at = *granted_at;
        *expires_at = granted_at.saturating_add(grants::GRANT_TTL_SECS);
    }
    if mutation == "requires_install_grant" && !remove_install {
        event.reason = serde_json::to_string(&grants::step_up_request_value(&record)).unwrap();
        record.signed_decision =
            Some(install::sign_decision(home.dir.path(), event.clone()).unwrap());
        changed["records"][0] = serde_json::to_value(&record).unwrap();
        std::fs::write(&path, serde_json::to_vec(&changed).unwrap()).unwrap();
        for (status, body) in [
            home.invoke(&token, SWAP_PROVIDER, SWAP_INTERFACE, "quote", json!({}))
                .await,
            home.provider_route(&token, SWAP_SCHEME, "quote", json!({}))
                .await,
        ] {
            assert_eq!(
                status,
                StatusCode::FORBIDDEN,
                "signed install mismatch: {body}"
            );
            assert_eq!(body["code"], "grant_not_granted", "{body}");
        }
        assert!(calls.lock().await.is_empty());
    }
    // Positive controls bind all current identity fields before signing.
    if mutation == "claim_owner" {
        record.provider_bundle_cid = Some(SECOND_SWAP_CID.into());
    } else if mutation == "requires_install_grant" {
        record.requires_install_grant = !remove_install;
        if remove_install {
            record.provider_bundle_cid = None;
        }
    }
    event.reason = serde_json::to_string(&grants::step_up_request_value(&record)).unwrap();
    record.signed_decision = Some(install::sign_decision(home.dir.path(), event).unwrap());
    changed["records"][0] = serde_json::to_value(record).unwrap();
    std::fs::write(&path, serde_json::to_vec(&changed).unwrap()).unwrap();
    if mutation == "claim_owner" || remove_install {
        assert!(
            grants::authorize_provider_route(
                home.dir.path(),
                Some(&home.registry),
                &home.owner.principal_id,
                APP_A,
                SWAP_SCHEME,
                "quote"
            )
            .await
            .is_err(),
            "uninstall revocation survives a newly signed record"
        );
        return;
    }
    assert!(
        grants::authorize_provider_route(
            home.dir.path(),
            Some(&home.registry),
            &home.owner.principal_id,
            APP_A,
            SWAP_SCHEME,
            "quote"
        )
        .await
        .is_ok(),
        "{mutation} signed positive control"
    );
    for (index, (status, body)) in [
        home.invoke(&token, SWAP_PROVIDER, SWAP_INTERFACE, "quote", json!({}))
            .await,
        home.provider_route(&token, SWAP_SCHEME, "quote", json!({}))
            .await,
    ]
    .into_iter()
    .enumerate()
    {
        if remove_install && index == 1 {
            assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
            assert_eq!(body["code"], "provider_not_granted", "{body}");
        } else {
            assert_eq!(
                status,
                StatusCode::OK,
                "{mutation} positive control: {body}"
            );
        }
    }
    // A coherent signed identity appears as one current card.
    let expected_cards = 1;
    assert_eq!(
        grants::active_cards(
            home.dir.path(),
            Some(&home.registry),
            &home.owner.principal_id
        )
        .await
        .unwrap()
        .len(),
        expected_cards,
        "{mutation}"
    );
    let (status, body) = home
        .ask(&token, SWAP_PROVIDER, SWAP_INTERFACE, "quote", "Repeat ask")
        .await;
    assert_eq!(status, StatusCode::OK, "{mutation}: {body}");
    assert_eq!(body["request_id"], id, "{mutation}: {body}");
}

#[tokio::test]
async fn provider_grants_bind_expires_at() {
    assert_provider_grant_field_binding("expires_at", false).await;
}

#[tokio::test]
async fn provider_grants_bind_granted_at() {
    assert_provider_grant_field_binding("granted_at", false).await;
}

#[tokio::test]
async fn provider_grants_bind_provider_manifest_sha256() {
    assert_provider_grant_field_binding("provider_manifest_sha256", false).await;
}

#[tokio::test]
async fn provider_grants_bind_claim_owner() {
    assert_provider_grant_field_binding("claim_owner", false).await;
}

#[tokio::test]
async fn provider_grants_bind_requires_install_grant() {
    assert_provider_grant_field_binding("requires_install_grant", false).await;
}

#[tokio::test]
async fn provider_grants_bind_requires_install_grant_after_install_removal() {
    assert_provider_grant_field_binding("requires_install_grant", true).await;
}

#[tokio::test]
async fn provider_grants_repeat_ask_preserves_audit_history() {
    let home = GrantHome::new();
    home.setup_swap_provider().await;
    let token = home.install_app(
        APP_A,
        json!([
            {"resource":format!("elastos://{SWAP_SCHEME}/quote"), "actions":["read"]}
        ]),
    );
    let (status, body) = home
        .ask(
            &token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            "Audit dedup fixture",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let id = body["request_id"].as_str().unwrap();
    let (status, body) = home
        .inbox_action(&format!("provider-grant-approve:{id}"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let before = crate::auth::load_auth_state(home.dir.path()).unwrap();
    assert_eq!(
        before
            .audit
            .iter()
            .filter(|event| event.event_type == grants::APPROVE_OPERATION)
            .count(),
        1
    );
    for _ in 0..16 {
        let (status, body) = home
            .ask(&token, SWAP_PROVIDER, SWAP_INTERFACE, "quote", "Repeat ask")
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["request_id"], id);
    }
    let after = crate::auth::load_auth_state(home.dir.path()).unwrap();
    assert_eq!(after.audit, before.audit);
    assert_eq!(after.audit_chain_state, before.audit_chain_state);
}

#[tokio::test]
async fn provider_grants_stale_pending_cards_preserve_step_up() {
    for mutation in ["manifest", "install_grant", "uninstall"] {
        let mut home = GrantHome::new();
        home.setup_swap_provider().await;
        let now = crate::auth::now_ts();
        let grant = AuthSessionGrantV1 {
            schema: AuthSessionGrantV1::SCHEMA.into(),
            grant_id: format!("grant:{}", uuid_like_token()),
            session_id: format!("auth:{}", uuid_like_token()),
            principal_id: home.owner.principal_id.clone(),
            proof_binding_id: home.owner.proof_binding_id.clone(),
            issued_at: now,
            expires_at: now + 3600,
            apps: vec![HOME_CAPSULE_ID.into(), INBOX_CAPSULE_ID.into()],
        };
        crate::auth::store_session_grant(home.dir.path(), grant.clone()).unwrap();
        let host_token =
            issue_home_launch_token_for_auth_grant(home.dir.path(), HOME_CAPSULE_ID, &grant)
                .unwrap();
        let context = HomeLaunchTokenContext::for_test(
            grant.principal_id.clone(),
            grant.session_id.clone(),
            Some(grant.proof_binding_id.clone()),
            grant.grant_id.clone(),
            crate::auth::PrincipalKind::Human,
        );
        home.inbox_token = issue_home_projection_launch_token_with_context(
            home.dir.path(),
            INBOX_CAPSULE_ID,
            INBOX_CAPSULE_ID,
            &context,
        )
        .unwrap();
        let token = home.install_app(
            APP_A,
            json!([
                {"resource":format!("elastos://{SWAP_SCHEME}/swap"), "actions":["write"]}
            ]),
        );
        let (status, body) = home
            .ask(
                &token,
                SWAP_PROVIDER,
                SWAP_INTERFACE,
                "swap",
                "Stale pending fixture",
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let id = body["request_id"].as_str().unwrap();
        let original = grants::read_grant(home.dir.path(), id).unwrap().unwrap();
        assert_eq!(
            grants::pending_cards(home.dir.path(), &home.owner.principal_id)
                .unwrap()
                .len(),
            1
        );
        let request =
            grants::pending_step_up_request(home.dir.path(), &home.owner.principal_id, id).unwrap();
        let step = step_up_token_for_app_context(
            home.dir.path(),
            INBOX_CAPSULE_ID,
            &home.inbox_token,
            grants::APPROVE_OPERATION,
            &request,
        );
        let auth_path = crate::auth::auth_state_path(home.dir.path()).unwrap();
        let consumed = auth_path.parent().unwrap().join("passkey-step-up/consumed");
        let spent_count = || {
            std::fs::read_dir(&consumed)
                .map(|rows| rows.count())
                .unwrap_or(0)
        };
        let before_spent = spent_count();
        let manifest_path = home
            .dir
            .path()
            .join("capsules")
            .join(SWAP_PROVIDER)
            .join("capsule.json");
        let manifest_bytes = std::fs::read(&manifest_path).unwrap();
        match mutation {
            "manifest" => {
                let mut manifest: Value = serde_json::from_slice(&manifest_bytes).unwrap();
                manifest["description"] = json!("Updated provider");
                std::fs::write(&manifest_path, serde_json::to_vec(&manifest).unwrap()).unwrap();
            }
            "install_grant" => install::uninstall_provider_bundle(home.dir.path(), TEST_CIDV1)
                .await
                .unwrap(),
            "uninstall" => std::fs::remove_file(&manifest_path).unwrap(),
            _ => unreachable!(),
        }
        assert!(
            grants::pending_cards(home.dir.path(), &home.owner.principal_id)
                .unwrap()
                .is_empty(),
            "{mutation}"
        );
        assert_eq!(
            grants::pending_step_up_request(home.dir.path(), &home.owner.principal_id, id)
                .unwrap_err()
                .to_string(),
            "provider grant request is not pending",
            "{mutation}"
        );
        let begin = test_browser_request("localhost:61180", "http://localhost:61180")
            .method("POST")
            .uri("/api/auth/passkey-step-up/begin")
            .header("x-elastos-home-token", &host_token)
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({
                    "schema":"elastos.auth.passkey-step-up.begin.request/v1",
                    "app_token":home.inbox_token,
                    "operation":grants::APPROVE_OPERATION,
                    "request":request,
                })
                .to_string(),
            ))
            .unwrap();
        let response = home.app.clone().oneshot(begin).await.unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "{mutation}: {}",
            String::from_utf8_lossy(&body)
        );
        assert_eq!(
            std::str::from_utf8(&body).unwrap(),
            "provider grant request is not pending",
            "{mutation}"
        );
        let (status, body) = home
            .inbox_action(&format!("provider-grant-approve:{id}"), Some(&step))
            .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{mutation}: {body}");
        assert_eq!(spent_count(), before_spent, "{mutation}");
        let current = grants::read_grant(home.dir.path(), id).unwrap().unwrap();
        if mutation == "install_grant" {
            assert!(matches!(current.state, ProviderGrantStatus::Revoked { .. }));
        } else {
            assert_eq!(current, original, "{mutation}");
        }

        // Restoring the same provider lets the pre-minted token finish approval.
        if mutation == "install_grant" {
            home.approve_scheme(TEST_CIDV1, SWAP_SCHEME, &["quote", "swap"])
                .await;
        } else {
            std::fs::write(&manifest_path, &manifest_bytes).unwrap();
        }
        let (status, body) = home
            .inbox_action(&format!("provider-grant-approve:{id}"), Some(&step))
            .await;
        if mutation == "install_grant" {
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
            continue;
        }
        assert_eq!(status, StatusCode::OK, "{mutation}: {body}");
        assert!(matches!(
            grants::read_grant(home.dir.path(), id)
                .unwrap()
                .unwrap()
                .state,
            ProviderGrantStatus::Granted { .. }
        ));
    }
}

#[tokio::test]
async fn provider_grants_pending_ask_tampering_refuses_before_signing() {
    for method in ["quote", "swap"] {
        let home = GrantHome::new();
        let calls = home.setup_swap_provider().await;
        let token = home.install_app(
            APP_A,
            json!([
                {"resource":format!("elastos://{SWAP_SCHEME}/*"), "actions":["read", "write"]}
            ]),
        );
        let (status, body) = home
            .ask(
                &token,
                SWAP_PROVIDER,
                SWAP_INTERFACE,
                method,
                "Signed ask fixture",
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let id = body["request_id"].as_str().unwrap();
        let request =
            grants::pending_step_up_request(home.dir.path(), &home.owner.principal_id, id).unwrap();
        let step = step_up_token_for_app_context(
            home.dir.path(),
            INBOX_CAPSULE_ID,
            &home.inbox_token,
            grants::APPROVE_OPERATION,
            &request,
        );
        let path = home
            .dir
            .path()
            .join("ElastOS/System/Auth/provider-grants.json");
        let original = std::fs::read(&path).unwrap();
        let saved: Value = serde_json::from_slice(&original).unwrap();
        let auth_path = crate::auth::auth_state_path(home.dir.path()).unwrap();
        let consumed = auth_path.parent().unwrap().join("passkey-step-up/consumed");
        let spent_count = || {
            std::fs::read_dir(&consumed)
                .map(|rows| rows.count())
                .unwrap_or(0)
        };
        let before_spent = spent_count();
        for mutation in [
            "method",
            "resource",
            "provider_manifest_sha256",
            "claim_owner",
            "requires_install_grant",
            "approval",
            "action",
            "scheme",
            "target_capsule",
            "provider",
            "interface",
            "operation",
            "app",
            "request_id",
            "requested_at",
            "expires_at",
            "signed_decision",
            "signature",
            "schema",
            "signer_did",
            "event_type",
            "result",
            "proof_binding_id",
            "session_id",
            "principal_id",
            "reason",
        ] {
            let mut changed = saved.clone();
            let record = &mut changed["records"][0];
            match mutation {
                "requires_install_grant" => record[mutation] = json!(false),
                "approval" => {
                    record[mutation] = json!(if method == "swap" {
                        "runtime_policy"
                    } else {
                        "user"
                    })
                }
                "action" => {
                    record[mutation] = json!(if method == "swap" { "read" } else { "write" })
                }
                "provider" => record["provider_capsule"] = json!("different"),
                "app" => record["executable_actor"] = json!("different"),
                "requested_at" | "expires_at" => {
                    let value = record["state"][mutation].as_u64().unwrap() + 1;
                    record["state"][mutation] = json!(value);
                }
                "signed_decision" => record[mutation] = Value::Null,
                "signature" => record["signed_decision"][mutation] = json!("invalid"),
                "schema" | "signer_did" | "event_type" | "result" | "proof_binding_id"
                | "session_id" | "principal_id" | "reason" => {
                    let event = &mut record["signed_decision"];
                    event[mutation] = json!("different");
                    let mut signed = install::sign_decision(
                        home.dir.path(),
                        serde_json::from_value(event.clone()).unwrap(),
                    )
                    .unwrap();
                    if mutation == "signer_did" {
                        signed.signer_did = Some("did:elastos:foreign".into());
                    }
                    *event = serde_json::to_value(signed).unwrap();
                }
                _ => record[mutation] = json!("different"),
            }
            // A changed id still addresses the same disk record for approval.
            let changed_id = record["request_id"].as_str().unwrap().to_string();
            let bytes = serde_json::to_vec(&changed).unwrap();
            std::fs::write(&path, &bytes).unwrap();
            let audit_before = std::fs::read(&auth_path).unwrap();
            let (status, body) = home
                .inbox_action(
                    &format!("provider-grant-approve:{changed_id}"),
                    if method == "swap" { Some(&step) } else { None },
                )
                .await;
            assert_eq!(
                status,
                StatusCode::BAD_REQUEST,
                "{method}/{mutation}: {body}"
            );
            let cause = mutation;
            assert!(
                body.to_string().contains(cause),
                "{method}/{mutation}: {body}"
            );
            assert!(
                grants::pending_cards(home.dir.path(), &home.owner.principal_id)
                    .unwrap()
                    .is_empty(),
                "{method}/{mutation}"
            );
            let error = grants::pending_step_up_request(
                home.dir.path(),
                &home.owner.principal_id,
                &changed_id,
            )
            .unwrap_err()
            .to_string();
            assert!(error.contains(cause), "{method}/{mutation}: {error}");
            assert_eq!(std::fs::read(&path).unwrap(), bytes, "{method}/{mutation}");
            assert_eq!(
                std::fs::read(&auth_path).unwrap(),
                audit_before,
                "{method}/{mutation}"
            );
            assert_eq!(spent_count(), before_spent, "{method}/{mutation}");
            assert!(grants::active_cards(
                home.dir.path(),
                Some(&home.registry),
                &home.owner.principal_id
            )
            .await
            .unwrap()
            .is_empty());
            assert!(calls.lock().await.is_empty());
        }
        std::fs::write(&path, &original).unwrap();
        let (status, body) = home
            .inbox_action(
                &format!("provider-grant-approve:{id}"),
                if method == "swap" { Some(&step) } else { None },
            )
            .await;
        assert_eq!(status, StatusCode::OK, "restored {method}: {body}");
        assert!(matches!(
            grants::read_grant(home.dir.path(), id)
                .unwrap()
                .unwrap()
                .state,
            ProviderGrantStatus::Granted { .. }
        ));
    }
}

async fn assert_fresh_provider_ask(home: &GrantHome, token: &str, prior_id: &str, mutation: &str) {
    let (status, body) = home
        .ask(
            token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            "Fresh ask after invalid grant",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{mutation}: {body}");
    assert_eq!(body["status"], "requested", "{mutation}: {body}");
    let id = body["request_id"].as_str().unwrap();
    assert_ne!(id, prior_id, "{mutation}");
    assert!(grants::read_grant(home.dir.path(), prior_id)
        .unwrap()
        .is_none());
    let cards = grants::pending_cards(home.dir.path(), &home.owner.principal_id).unwrap();
    assert_eq!(cards.len(), 1, "{mutation}");
    assert_eq!(cards[0].request_id, id, "{mutation}");
    let summary = home.inbox_summary().await;
    assert!(
        summary
            .to_string()
            .contains(&format!("provider-grant-request:{id}")),
        "{mutation}: {summary}"
    );
}

#[tokio::test]
async fn provider_grants_reads_preserve_files_with_missing_restored_or_invalid_store() {
    use std::os::unix::fs::PermissionsExt;
    for scenario in ["missing", "restored", "tampered", "stale", "loose_lock"] {
        let home = GrantHome::new();
        home.setup_swap_provider().await;
        let home_token = &home.owner.home_token;
        let token = home.install_app(
            APP_A,
            json!([
                {"resource":format!("elastos://{SWAP_SCHEME}/quote"),"actions":["read"]},
                {"resource":format!("elastos://{SWAP_SCHEME}/swap"),"actions":["write"]}
            ]),
        );
        let path = home
            .dir
            .path()
            .join("ElastOS/System/Auth/provider-grants.json");
        let lock = path.with_extension("json.lock");
        let mut pending_id = "missing".to_string();
        if scenario != "missing" {
            let (status, body) = home
                .ask(
                    &token,
                    SWAP_PROVIDER,
                    SWAP_INTERFACE,
                    "quote",
                    "Read purity fixture",
                )
                .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            let (status, body) = home
                .inbox_action(
                    &format!(
                        "provider-grant-approve:{}",
                        body["request_id"].as_str().unwrap()
                    ),
                    None,
                )
                .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            let (status, body) = home
                .ask(
                    &token,
                    SWAP_PROVIDER,
                    SWAP_INTERFACE,
                    "swap",
                    "Read purity pending fixture",
                )
                .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            pending_id = body["request_id"].as_str().unwrap().to_string();
            if scenario == "tampered" {
                let mut store: Value =
                    serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
                for record in store["records"].as_array_mut().unwrap() {
                    record["signed_decision"]["signature"] = json!("tampered");
                }
                std::fs::write(&path, serde_json::to_vec(&store).unwrap()).unwrap();
            }
            if scenario == "stale" {
                let manifest = home
                    .dir
                    .path()
                    .join("capsules")
                    .join(SWAP_PROVIDER)
                    .join("capsule.json");
                let mut value: Value =
                    serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
                value["description"] = json!("Changed provider identity");
                std::fs::write(manifest, serde_json::to_vec(&value).unwrap()).unwrap();
            }
            if scenario == "loose_lock" {
                std::fs::set_permissions(&lock, std::fs::Permissions::from_mode(0o644)).unwrap();
            } else {
                std::fs::remove_file(&lock).unwrap();
            }
        }
        let before = file_snapshot(home.dir.path());
        for (uri, caller) in [
            ("/api/apps/home/summary", home_token),
            ("/api/apps/inbox/summary", &home.inbox_token),
            ("/api/apps/home/events?wait_ms=0", home_token),
        ] {
            let response = home
                .app
                .clone()
                .oneshot(
                    test_browser_request(
                        "localhost:61180",
                        if uri.starts_with("/api/apps/home/") {
                            "http://localhost:61180"
                        } else {
                            "null"
                        },
                    )
                    .uri(uri)
                    .header("x-elastos-home-token", caller)
                    .body(Body::empty())
                    .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{scenario}: {uri}");
            axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
        }
        let pending = grants::pending_cards(home.dir.path(), &home.owner.principal_id).unwrap();
        let active = grants::active_cards(
            home.dir.path(),
            Some(&home.registry),
            &home.owner.principal_id,
        )
        .await
        .unwrap();
        let step =
            grants::pending_step_up_request(home.dir.path(), &home.owner.principal_id, &pending_id);
        let authorized = grants::authorize_provider_route(
            home.dir.path(),
            Some(&home.registry),
            &home.owner.principal_id,
            APP_A,
            SWAP_SCHEME,
            "quote",
        )
        .await;
        let valid = matches!(scenario, "restored" | "loose_lock");
        assert_eq!(pending.len(), usize::from(valid), "{scenario}");
        assert_eq!(active.len(), usize::from(valid), "{scenario}");
        assert_eq!(step.is_ok(), valid, "{scenario}");
        assert_eq!(authorized.is_ok(), valid, "{scenario}: {authorized:?}");
        let manifest: CapsuleManifest = serde_json::from_slice(
            &std::fs::read(
                home.dir
                    .path()
                    .join("capsules")
                    .join(SWAP_PROVIDER)
                    .join("capsule.json"),
            )
            .unwrap(),
        )
        .unwrap();
        let method = manifest.interfaces[0]
            .methods
            .iter()
            .find(|method| method.id == "quote")
            .unwrap();
        let authorized = grants::authorize(grants::AuthorizeInvokeInput {
            data_dir: home.dir.path(),
            registry: Some(&home.registry),
            principal_id: &home.owner.principal_id,
            executable_actor: APP_A,
            target_capsule: SWAP_PROVIDER,
            target_role: &CapsuleRole::Provider,
            interface_id: SWAP_INTERFACE,
            method,
        })
        .await;
        assert_eq!(authorized.is_ok(), valid, "{scenario}: {authorized:?}");
        assert_eq!(before, file_snapshot(home.dir.path()), "{scenario}");
        if scenario == "restored" {
            grants::decide_pending_grant(
                home.dir.path(),
                &home.owner.principal_id,
                None,
                &pending_id,
                false,
                |_, _, _| panic!("deny reached proof"),
            )
            .unwrap();
            assert!(lock.is_file());
            std::fs::remove_file(&lock).unwrap();
            grants::revoke_grant(
                home.dir.path(),
                &home.owner.principal_id,
                &active[0].request_id,
            )
            .unwrap();
            assert!(lock.is_file());
        }
    }
}

#[tokio::test]
async fn provider_grants_reads_reject_symlink_and_fifo_paths_without_repair() {
    use std::os::unix::fs::symlink;
    let home = GrantHome::new();
    let path = home
        .dir
        .path()
        .join("ElastOS/System/Auth/provider-grants.json");
    // Missing-store decisions leave the Home unchanged as well.
    assert!(grants::decide_pending_grant(
        home.dir.path(),
        &home.owner.principal_id,
        None,
        "missing",
        false,
        |_, _, _| panic!("missing decision reached proof")
    )
    .is_err());
    assert!(grants::revoke_grant(home.dir.path(), &home.owner.principal_id, "missing").is_err());
    assert!(!path.with_extension("json.lock").exists());
    home.setup_swap_provider().await;
    let token = home.install_app(
        APP_A,
        json!([{ "resource":format!("elastos://{SWAP_SCHEME}/quote"),"actions":["read"] }]),
    );
    assert_eq!(
        home.ask(
            &token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            "Path custody fixture"
        )
        .await
        .0,
        StatusCode::OK
    );
    for target in [&path, &path.with_extension("json.lock")] {
        let saved = target.with_extension("saved");
        std::fs::rename(target, &saved).unwrap();
        symlink(home.dir.path().join("missing-target"), target).unwrap();
        assert!(grants::pending_cards(home.dir.path(), &home.owner.principal_id).is_err());
        assert!(std::fs::symlink_metadata(target)
            .unwrap()
            .file_type()
            .is_symlink());
        std::fs::remove_file(target).unwrap();
        let name = std::ffi::CString::new(target.as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        assert!(grants::pending_cards(home.dir.path(), &home.owner.principal_id).is_err());
        std::fs::remove_file(target).unwrap();
        std::fs::rename(saved, target).unwrap();
    }
    let parent = path.parent().unwrap();
    let saved = parent.with_extension("saved");
    std::fs::rename(parent, &saved).unwrap();
    symlink(&saved, parent).unwrap();
    assert!(grants::pending_cards(home.dir.path(), &home.owner.principal_id).is_err());
    std::fs::remove_file(parent).unwrap();
    symlink(home.dir.path().join("missing-parent"), parent).unwrap();
    assert!(grants::pending_cards(home.dir.path(), &home.owner.principal_id).is_err());
    std::fs::remove_file(parent).unwrap();
    std::fs::rename(saved, parent).unwrap();
}

fn file_snapshot(root: &std::path::Path) -> BTreeMap<std::path::PathBuf, (u32, Vec<u8>)> {
    use std::os::unix::fs::MetadataExt;
    fn visit(
        root: &std::path::Path,
        path: &std::path::Path,
        out: &mut BTreeMap<std::path::PathBuf, (u32, Vec<u8>)>,
    ) {
        for entry in std::fs::read_dir(path).unwrap() {
            let path = entry.unwrap().path();
            let metadata = std::fs::symlink_metadata(&path).unwrap();
            let bytes = if metadata.is_file() {
                std::fs::read(&path).unwrap()
            } else {
                Vec::new()
            };
            out.insert(
                path.strip_prefix(root).unwrap().to_path_buf(),
                (metadata.mode(), bytes),
            );
            if metadata.is_dir() {
                visit(root, &path, out);
            }
        }
    }
    let mut snapshot = BTreeMap::new();
    visit(root, root, &mut snapshot);
    snapshot
}

#[tokio::test]
async fn provider_grants_reclaim_expired_asks_before_byte_capacity_and_keep_reads_pure() {
    for expired in [true, false] {
        let home = GrantHome::new();
        home.setup_swap_provider().await;
        let token = home.install_app(
            APP_A,
            json!([{
                "resource":format!("elastos://{SWAP_SCHEME}/quote"),"actions":["read"]
            }]),
        );
        let (status, body) = home
            .ask(
                &token,
                SWAP_PROVIDER,
                SWAP_INTERFACE,
                "quote",
                "Capacity fixture",
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let path = home
            .dir
            .path()
            .join("ElastOS/System/Auth/provider-grants.json");
        let mut store: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let seed: grants::ProviderGrantRecord =
            serde_json::from_value(store["records"][0].clone()).unwrap();
        let now = crate::auth::now_ts();
        let requested_at = if expired {
            now - grants::GRANT_TTL_SECS - 1
        } else {
            now
        };
        let mut rows = Vec::new();
        for index in 0..13 {
            let mut record = seed.clone();
            record.request_id = format!("capacity-request-{index}");
            record.executable_actor = format!("capacity-app-{index}");
            home.install_app(&record.executable_actor, json!([]));
            record.app_manifest_sha256 = hex::encode(sha2::Sha256::digest(
                std::fs::read(
                    home.dir
                        .path()
                        .join(format!("capsules/{}/capsule.json", record.executable_actor)),
                )
                .unwrap(),
            ));
            record.state = ProviderGrantStatus::Requested {
                requested_at,
                expires_at: requested_at + grants::GRANT_TTL_SECS,
            };
            let mut event = record.signed_decision.take().unwrap();
            event.challenge_id = Some(record.request_id.clone());
            event.capsule_id = Some(record.executable_actor.clone());
            event.occurred_at = requested_at;
            event.reason = serde_json::to_string(&grants::step_up_request_value(&record)).unwrap();
            record.signed_decision = Some(install::sign_decision(home.dir.path(), event).unwrap());
            rows.push(serde_json::to_value(record).unwrap());
        }
        store["records"] = json!(rows);
        std::fs::write(&path, serde_json::to_vec(&store).unwrap()).unwrap();
        let before = file_snapshot(home.dir.path());
        assert_eq!(
            grants::pending_cards(home.dir.path(), &home.owner.principal_id)
                .unwrap()
                .len(),
            if expired { 0 } else { 13 }
        );
        home.inbox_summary().await;
        assert_eq!(before, file_snapshot(home.dir.path()));
        let (status, body) = home
            .ask(
                &token,
                SWAP_PROVIDER,
                SWAP_INTERFACE,
                "quote",
                "New ask after capacity fixture",
            )
            .await;
        if expired {
            assert_eq!(status, StatusCode::OK, "{body}");
            let saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            assert_eq!(saved["records"].as_array().unwrap().len(), 1);
            assert_eq!(saved["records"][0]["request_id"], body["request_id"]);
            let before = file_snapshot(home.dir.path());
            for (uri, caller) in [
                ("/api/apps/home/summary", &home.owner.home_token),
                ("/api/apps/inbox/summary", &home.inbox_token),
                ("/api/apps/home/events?wait_ms=0", &home.owner.home_token),
            ] {
                let response = home
                    .app
                    .clone()
                    .oneshot(
                        test_browser_request(
                            "localhost:61180",
                            if uri.starts_with("/api/apps/home/") {
                                "http://localhost:61180"
                            } else {
                                "null"
                            },
                        )
                        .uri(uri)
                        .header("x-elastos-home-token", caller)
                        .body(Body::empty())
                        .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(response.status(), StatusCode::OK, "{uri}");
                axum::body::to_bytes(response.into_body(), usize::MAX)
                    .await
                    .unwrap();
            }
            assert_eq!(
                grants::pending_cards(home.dir.path(), &home.owner.principal_id)
                    .unwrap()
                    .len(),
                1
            );
            assert!(grants::active_cards(
                home.dir.path(),
                Some(&home.registry),
                &home.owner.principal_id
            )
            .await
            .unwrap()
            .is_empty());
            grants::pending_step_up_request(
                home.dir.path(),
                &home.owner.principal_id,
                body["request_id"].as_str().unwrap(),
            )
            .unwrap();
            assert!(grants::authorize_provider_route(
                home.dir.path(),
                Some(&home.registry),
                &home.owner.principal_id,
                APP_A,
                SWAP_SCHEME,
                "quote"
            )
            .await
            .is_err());
            assert_eq!(before, file_snapshot(home.dir.path()));
        } else {
            assert_eq!(status, StatusCode::CONFLICT, "{body}");
            assert_eq!(body["code"], "grant_store_full", "{body}");
            let saved: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            assert!(
                saved["records"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|r| r["audit_copied"] == true),
                "full response persists audit markers"
            );
        }
    }
}

#[tokio::test]
async fn provider_grants_r13_crash_between_decision_and_audit_retries_before_reclaim() {
    for revoke in [false, true] {
        for same_tuple in [false, true] {
            let home = GrantHome::new();
            home.setup_swap_provider().await;
            home.install_app(
                APP_A,
                json!([{"resource":format!("elastos://{SWAP_SCHEME}/quote"),"actions":["read"]}]),
            );
            home.install_app(
                APP_B,
                json!([{"resource":format!("elastos://{SWAP_SCHEME}/quote"),"actions":["read"]}]),
            );
            let manifest: CapsuleManifest = serde_json::from_slice(
                &std::fs::read(
                    home.dir
                        .path()
                        .join("capsules")
                        .join(SWAP_PROVIDER)
                        .join("capsule.json"),
                )
                .unwrap(),
            )
            .unwrap();
            let ask = |actor| {
                grants::request_grant(grants::AskGrantInput {
                    data_dir: home.dir.path(),
                    registry: Some(&home.registry),
                    principal_id: &home.owner.principal_id,
                    executable_actor: actor,
                    target_capsule: SWAP_PROVIDER,
                    target_role: &CapsuleRole::Provider,
                    interface_id: SWAP_INTERFACE,
                    method: &manifest.interfaces[0].methods[0],
                    reason: "Crash recovery",
                })
            };
            let auth_path = crate::auth::auth_state_path(home.dir.path()).unwrap();
            let saved = std::fs::read(&auth_path).unwrap();
            std::fs::remove_file(&auth_path).unwrap();
            std::fs::create_dir(&auth_path).unwrap();
            // Model process death after each enforcement write and before audit copy.
            let pending = ask(APP_A).await.unwrap();
            let mut events = vec![pending.signed_decision.unwrap().event_id];
            let decided = grants::decide_pending_grant(
                home.dir.path(),
                &home.owner.principal_id,
                None,
                &pending.request_id,
                revoke,
                |_, _, persist| persist(),
            )
            .unwrap();
            events.push(decided.signed_decision.as_ref().unwrap().event_id.clone());
            let ended = if revoke {
                grants::revoke_grant(
                    home.dir.path(),
                    &home.owner.principal_id,
                    &pending.request_id,
                )
                .unwrap()
            } else {
                decided
            };
            events.push(ended.signed_decision.as_ref().unwrap().event_id.clone());
            ask(APP_B).await.unwrap();
            assert_eq!(
                grants::read_grant(home.dir.path(), &pending.request_id).unwrap(),
                Some(ended)
            );
            let before = file_snapshot(home.dir.path());
            grants::pending_cards(home.dir.path(), &home.owner.principal_id).unwrap();
            grants::active_cards(
                home.dir.path(),
                Some(&home.registry),
                &home.owner.principal_id,
            )
            .await
            .unwrap();
            assert_eq!(before, file_snapshot(home.dir.path()));
            std::fs::remove_dir(&auth_path).unwrap();
            std::fs::write(&auth_path, saved).unwrap();
            ask(if same_tuple { APP_A } else { APP_B }).await.unwrap();
            assert!(grants::read_grant(home.dir.path(), &pending.request_id)
                .unwrap()
                .is_some_and(|r| matches!(
                    r.state,
                    ProviderGrantStatus::Revoked { .. } | ProviderGrantStatus::Refused { .. }
                )));
            let audit = crate::auth::load_auth_state(home.dir.path()).unwrap().audit;
            events.sort();
            events.dedup();
            for id in events {
                assert_eq!(
                    audit.iter().filter(|row| row.event_id == id).count(),
                    1,
                    "{id}"
                );
            }
        }
    }
}

#[tokio::test]
async fn provider_grants_r13_tampered_ended_decision_is_discarded_without_signing() {
    let home = GrantHome::new();
    home.setup_swap_provider().await;
    let token = home.install_app(
        APP_A,
        json!([{"resource":format!("elastos://{SWAP_SCHEME}/quote"),"actions":["read"]}]),
    );
    let (_, body) = home
        .ask(
            &token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            "Tampered audit",
        )
        .await;
    let id = body["request_id"].as_str().unwrap();
    grants::decide_pending_grant(
        home.dir.path(),
        &home.owner.principal_id,
        None,
        id,
        false,
        |_, _, _| panic!("deny needs no proof"),
    )
    .unwrap();
    let path = home
        .dir
        .path()
        .join("ElastOS/System/Auth/provider-grants.json");
    let mut store: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    store["records"][0]["signed_decision"]["event_id"] = json!("forged-audit-event");
    std::fs::write(&path, serde_json::to_vec(&store).unwrap()).unwrap();
    assert_eq!(
        home.ask(&token, SWAP_PROVIDER, SWAP_INTERFACE, "quote", "Retry")
            .await
            .0,
        StatusCode::OK
    );
    assert!(grants::read_grant(home.dir.path(), id).unwrap().is_none());
    assert!(crate::auth::load_auth_state(home.dir.path())
        .unwrap()
        .audit
        .iter()
        .all(|row| row.event_id != "forged-audit-event"));
}

#[tokio::test]
async fn provider_grants_r13_guest_native_asks_leave_capacity_for_admin() {
    let home = GrantHome::new();
    home.setup_swap_provider().await;
    // Keep the native installed manifest and live provider, with no scheme grant.
    install::uninstall_provider_bundle(home.dir.path(), TEST_CIDV1)
        .await
        .unwrap();
    let (provider, _) = RecordingSwapProvider::new(SWAP_SCHEME);
    home.register_provider(
        &ClaimOwner::Capsule {
            name: SWAP_PROVIDER.into(),
            instance: "native-fixture".into(),
        },
        provider,
    )
    .await
    .unwrap();
    assert!(matches!(
        install::grant_for_scheme(home.dir.path(), SWAP_SCHEME),
        Ok(install::SchemeGrantLookup::None)
    ));
    let admin_token = home.install_app(
        APP_A,
        json!([{"resource":format!("elastos://{SWAP_SCHEME}/quote"),"actions":["read"]}]),
    );
    let guest = passkey_authority_with_name_role(
        home.dir.path(),
        Some("Guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let token = app_token_for_authority(home.dir.path(), APP_A, &guest);
    let path = home
        .dir
        .path()
        .join("ElastOS/System/Auth/provider-grants.json");
    for _ in 0..14 {
        let (status, body) = home
            .ask(&token, SWAP_PROVIDER, SWAP_INTERFACE, "quote", "Guest ask")
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(body["code"], "provider_grant_admin_required", "{body}");
        assert!(!path.exists());
    }
    let (status, body) = home
        .ask(
            &admin_token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            "Admin ask",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "requested", "{body}");
}

#[tokio::test]
async fn provider_grants_r13_active_cards_follow_live_launch_without_writes() {
    let home = GrantHome::new();
    home.setup_swap_provider().await;
    let token = home.install_app(
        APP_A,
        json!([{"resource":format!("elastos://{SWAP_SCHEME}/quote"),"actions":["read"]}]),
    );
    let (_, body) = home
        .ask(
            &token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            "Restart fixture",
        )
        .await;
    let id = body["request_id"].as_str().unwrap();
    grants::decide_pending_grant(
        home.dir.path(),
        &home.owner.principal_id,
        None,
        id,
        true,
        |_, _, persist| persist(),
    )
    .unwrap();
    let prior = ClaimOwner::Capsule {
        name: TEST_CIDV1.to_string(),
        instance: format!("bundle:{TEST_CIDV1}"),
    };
    provider_claims::unregister(&home.registry, &prior, SWAP_SCHEME)
        .await
        .unwrap();
    let before = file_snapshot(home.dir.path());
    assert_eq!(
        grants::active_cards(
            home.dir.path(),
            Some(&home.registry),
            &home.owner.principal_id
        )
        .await
        .unwrap()
        .len(),
        1
    );
    let next = ClaimOwner::Capsule {
        name: TEST_CIDV1.to_string(),
        instance: format!("bundle:{TEST_CIDV1}:launch:restart"),
    };
    let (provider, _) = RecordingSwapProvider::new(SWAP_SCHEME);
    home.register_provider(&next, provider).await.unwrap();
    assert!(
        grants::active_cards(
            home.dir.path(),
            Some(&home.registry),
            &home.owner.principal_id
        )
        .await
        .unwrap()
        .len()
            == 1
    );
    assert_eq!(
        grants::active_cards(home.dir.path(), None, &home.owner.principal_id)
            .await
            .unwrap()
            .len(),
        1
    );
    let summary = home.inbox_summary().await;
    assert!(
        summary
            .to_string()
            .contains(&format!("provider-grant-revoke:{id}")),
        "{summary}"
    );
    assert_eq!(before, file_snapshot(home.dir.path()));
}

#[tokio::test]
async fn provider_grants_r13_failed_step_up_leaves_uncopied_audits_and_store_unchanged() {
    let home = GrantHome::new();
    home.setup_swap_provider().await;
    home.install_app(
        APP_A,
        json!([{"resource":format!("elastos://{SWAP_SCHEME}/quote"),"actions":["read"]}]),
    );
    let manifest: CapsuleManifest = serde_json::from_slice(
        &std::fs::read(
            home.dir
                .path()
                .join("capsules")
                .join(SWAP_PROVIDER)
                .join("capsule.json"),
        )
        .unwrap(),
    )
    .unwrap();
    let auth_path = crate::auth::auth_state_path(home.dir.path()).unwrap();
    let saved = std::fs::read(&auth_path).unwrap();
    std::fs::remove_file(&auth_path).unwrap();
    std::fs::create_dir(&auth_path).unwrap();
    let ask = || {
        grants::request_grant(grants::AskGrantInput {
            data_dir: home.dir.path(),
            registry: Some(&home.registry),
            principal_id: &home.owner.principal_id,
            executable_actor: APP_A,
            target_capsule: SWAP_PROVIDER,
            target_role: &CapsuleRole::Provider,
            interface_id: SWAP_INTERFACE,
            method: &manifest.interfaces[0].methods[0],
            reason: "Uncopied pending ask",
        })
    };
    let pending = ask().await.unwrap();
    let before = file_snapshot(home.dir.path());
    assert!(ask().await.is_err());
    assert_eq!(before, file_snapshot(home.dir.path()));
    std::fs::remove_dir(&auth_path).unwrap();
    std::fs::write(&auth_path, saved).unwrap();
    let before = file_snapshot(home.dir.path());
    assert!(grants::decide_pending_grant(
        home.dir.path(),
        &home.owner.principal_id,
        None,
        &pending.request_id,
        true,
        |_, _, _| anyhow::bail!("refused step-up")
    )
    .is_err());
    assert_eq!(before, file_snapshot(home.dir.path()));
    grants::decide_pending_grant(
        home.dir.path(),
        &home.owner.principal_id,
        None,
        &pending.request_id,
        true,
        |_, _, persist| persist(),
    )
    .unwrap();
    let audit = crate::auth::load_auth_state(home.dir.path()).unwrap().audit;
    assert!(audit
        .iter()
        .any(|event| event.event_id == pending.signed_decision.as_ref().unwrap().event_id));
}

#[tokio::test]
async fn provider_grants_r14_audit_rollover_copies_each_decision_once() {
    let home = GrantHome::new();
    home.setup_swap_provider().await;
    let token = home.install_app(
        APP_A,
        json!([{"resource":format!("elastos://{SWAP_SCHEME}/quote"),"actions":["read"]}]),
    );
    let (status, body) = home
        .ask(
            &token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            "Rollover fixture",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let id = body["request_id"].as_str().unwrap();
    assert!(
        grants::read_grant(home.dir.path(), id)
            .unwrap()
            .unwrap()
            .audit_copied
    );
    let (status, body) = home
        .inbox_action(&format!("provider-grant-approve:{id}"), None)
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let approved = grants::read_grant(home.dir.path(), id).unwrap().unwrap();
    assert!(approved.audit_copied);
    for index in 0..600 {
        let mut event = approved.signed_decision.clone().unwrap();
        event.event_id = format!("rollover-{index}");
        event.event_type = "fixture.rollover".into();
        event.challenge_id = None;
        event.signature = None;
        crate::auth::append_audit_event(home.dir.path(), event).unwrap();
    }
    let before = crate::auth::load_auth_state(home.dir.path()).unwrap();
    assert_eq!(before.audit.len(), 512);
    assert!(before
        .audit
        .iter()
        .all(|row| !row.event_type.starts_with("provider.grant.")));
    let revoked = grants::revoke_grant(home.dir.path(), &home.owner.principal_id, id).unwrap();
    assert!(revoked.audit_copied);
    assert!(
        grants::read_grant(home.dir.path(), id)
            .unwrap()
            .unwrap()
            .audit_copied
    );
    let (status, body) = home
        .ask(
            &token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            "After rollover",
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(matches!(
        grants::read_grant(home.dir.path(), id)
            .unwrap()
            .unwrap()
            .state,
        ProviderGrantStatus::Revoked { .. }
    ));
    let after = crate::auth::load_auth_state(home.dir.path()).unwrap();
    let decisions: Vec<_> = after
        .audit
        .iter()
        .filter(|row| row.challenge_id.as_deref() == Some(id))
        .collect();
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0].event_type, "provider.grant.revoke");
    assert_eq!(
        after
            .audit
            .iter()
            .filter(|row| row.event_type == "fixture.rollover")
            .count(),
        510
    );
}

#[tokio::test]
async fn provider_grants_r15_shared_operation_refuses_ask_and_interface_invoke() {
    let home = GrantHome::new();
    let calls = home.setup_swap_provider().await;
    let token = home.install_app(
        APP_A,
        json!([{"resource":format!("elastos://{SWAP_SCHEME}/*"),"actions":["read"]}]),
    );
    let path = home
        .dir
        .path()
        .join(format!("capsules/{SWAP_PROVIDER}/capsule.json"));
    let mut manifest: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let mut duplicate = manifest["interfaces"][0]["methods"][0].clone();
    duplicate["id"] = json!("private_quote");
    duplicate["resource"] = json!(format!("elastos://{SWAP_SCHEME}/private"));
    manifest["interfaces"][0]["methods"]
        .as_array_mut()
        .unwrap()
        .push(duplicate);
    std::fs::write(path, serde_json::to_vec(&manifest).unwrap()).unwrap();
    let (status, body) = home
        .ask(
            &token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            "Shared operation",
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, body) = home
        .invoke(&token, SWAP_PROVIDER, SWAP_INTERFACE, "quote", json!({}))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(
        body.to_string().contains("multiple") || body.to_string().contains("unique"),
        "{body}"
    );
    assert!(calls.lock().await.is_empty());
}

#[tokio::test]
async fn provider_grants_r15_app_replacement_and_uninstall_end_authority() {
    let home = GrantHome::new();
    home.setup_swap_provider().await;
    let token = home.install_app(
        APP_A,
        json!([{"resource":format!("elastos://{SWAP_SCHEME}/quote"),"actions":["read"]}]),
    );
    let (_, body) = home
        .ask(
            &token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            "App binding",
        )
        .await;
    let id = body["request_id"].as_str().unwrap();
    let pending = grants::read_grant(home.dir.path(), id).unwrap().unwrap();
    assert_eq!(
        grants::step_up_request_value(&pending)["app_manifest_sha256"],
        pending.app_manifest_sha256
    );
    grants::decide_pending_grant(
        home.dir.path(),
        &home.owner.principal_id,
        None,
        id,
        true,
        |_, _, persist| persist(),
    )
    .unwrap();
    let path = home
        .dir
        .path()
        .join(format!("capsules/{APP_A}/capsule.json"));
    let original = std::fs::read(&path).unwrap();
    let mut changed: Value = serde_json::from_slice(&original).unwrap();
    changed["version"] = json!("0.2.0");
    std::fs::write(&path, serde_json::to_vec(&changed).unwrap()).unwrap();
    assert!(grants::active_cards(
        home.dir.path(),
        Some(&home.registry),
        &home.owner.principal_id
    )
    .await
    .unwrap()
    .is_empty());
    assert!(grants::authorize_provider_route(
        home.dir.path(),
        Some(&home.registry),
        &home.owner.principal_id,
        APP_A,
        SWAP_SCHEME,
        "quote"
    )
    .await
    .is_err());
    std::fs::write(&path, original).unwrap();
    let (_, body) = home
        .ask(&token, SWAP_PROVIDER, SWAP_INTERFACE, "quote", "Again")
        .await;
    assert_eq!(body["status"], "granted", "{body}");
    // A second pending ask loses its approval authority when its app disappears.
    grants::revoke_grant(home.dir.path(), &home.owner.principal_id, id).unwrap();
    let (_, body) = home
        .ask(
            &token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            "Pending removal",
        )
        .await;
    let new_id = body["request_id"].as_str().unwrap();
    std::fs::remove_file(&path).unwrap();
    assert!(
        grants::pending_cards(home.dir.path(), &home.owner.principal_id)
            .unwrap()
            .is_empty()
    );
    assert!(grants::decide_pending_grant(
        home.dir.path(),
        &home.owner.principal_id,
        None,
        new_id,
        true,
        |_, _, persist| persist()
    )
    .is_err());
}

#[tokio::test]
async fn provider_grants_r15_revocation_survives_restore_and_audit_rollover() {
    let home = GrantHome::new();
    home.setup_swap_provider().await;
    let token = home.install_app(
        APP_A,
        json!([{"resource":format!("elastos://{SWAP_SCHEME}/quote"),"actions":["read"]}]),
    );
    let (_, body) = home
        .ask(
            &token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            "Restore fixture",
        )
        .await;
    let id = body["request_id"].as_str().unwrap();
    grants::decide_pending_grant(
        home.dir.path(),
        &home.owner.principal_id,
        None,
        id,
        true,
        |_, _, persist| persist(),
    )
    .unwrap();
    let path = home
        .dir
        .path()
        .join("ElastOS/System/Auth/provider-grants.json");
    let backup = std::fs::read(&path).unwrap();
    grants::revoke_grant(home.dir.path(), &home.owner.principal_id, id).unwrap();
    let mut event = grants::read_grant(home.dir.path(), id)
        .unwrap()
        .unwrap()
        .signed_decision
        .unwrap();
    for index in 0..513 {
        event.event_id = format!("r15-rollover-{index}");
        event.event_type = "fixture.rollover".into();
        crate::auth::append_audit_event(home.dir.path(), event.clone()).unwrap();
    }
    std::fs::write(&path, backup).unwrap();
    assert!(grants::authorize_provider_route(
        home.dir.path(),
        Some(&home.registry),
        &home.owner.principal_id,
        APP_A,
        SWAP_SCHEME,
        "quote"
    )
    .await
    .is_err());
    assert!(
        grants::active_cards(home.dir.path(), None, &home.owner.principal_id)
            .await
            .unwrap()
            .is_empty()
    );
    let ledger = home
        .dir
        .path()
        .join("ElastOS/System/Auth/provider-grant-revocations.json");
    std::fs::write(&ledger, b"corrupt").unwrap();
    assert!(grants::authorize_provider_route(
        home.dir.path(),
        Some(&home.registry),
        &home.owner.principal_id,
        APP_A,
        SWAP_SCHEME,
        "quote"
    )
    .await
    .is_err());
}

#[tokio::test]
async fn provider_grants_r15_runtime_floor_is_enforced_on_ask_and_inbox() {
    for (method, risk, approval) in [
        ("swap", "payment", "runtime_policy"),
        ("swap", "write", "none"),
        ("quote", "read", "none"),
    ] {
        let home = GrantHome::new();
        home.setup_swap_provider().await;
        let token = home.install_app(
            APP_A,
            json!([{"resource":format!("elastos://{SWAP_SCHEME}/*"),"actions":["read","write"]}]),
        );
        let path = home
            .dir
            .path()
            .join(format!("capsules/{SWAP_PROVIDER}/capsule.json"));
        let mut manifest: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let descriptor = manifest["interfaces"][0]["methods"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|m| m["id"] == method)
            .unwrap();
        descriptor["risk"] = json!(risk);
        descriptor["approval"] = json!(approval);
        std::fs::write(path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        let (status, body) = home
            .ask(
                &token,
                SWAP_PROVIDER,
                SWAP_INTERFACE,
                method,
                "Runtime floor",
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let id = body["request_id"].as_str().unwrap();
        let record = grants::read_grant(home.dir.path(), id).unwrap().unwrap();
        assert!(grants::requires_step_up(&record));
        let (status, body) = home
            .inbox_action(&format!("provider-grant-approve:{id}"), None)
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    }
}

fn r15_write_records(home: &GrantHome, records: &[grants::ProviderGrantRecord]) {
    std::fs::write(
        home.dir
            .path()
            .join("ElastOS/System/Auth/provider-grants.json"),
        serde_json::to_vec(&json!({"schema":"elastos.provider-grants/v1","records":records}))
            .unwrap(),
    )
    .unwrap();
}

fn r15_resign(home: &GrantHome, record: &mut grants::ProviderGrantRecord, decision: &str) {
    let mut event = record.signed_decision.clone().unwrap();
    event.event_id = format!("audit:{}", record.request_id);
    event.event_type = format!("provider.grant.{decision}");
    event.result = decision.into();
    event.challenge_id = Some(record.request_id.clone());
    event.reason = serde_json::to_string(&grants::step_up_request_value(record)).unwrap();
    event.signature = None;
    record.signed_decision = Some(install::sign_decision(home.dir.path(), event).unwrap());
}

#[tokio::test]
async fn provider_grants_r15_pending_quota_and_full_persist_audit_markers() {
    for full in [false, true] {
        let home = GrantHome::new();
        home.setup_swap_provider().await;
        let token = home.install_app(
            APP_A,
            json!([{"resource":format!("elastos://{SWAP_SCHEME}/quote"),"actions":["read"]}]),
        );
        let (_, body) = home
            .ask(
                &token,
                SWAP_PROVIDER,
                SWAP_INTERFACE,
                "quote",
                "Capacity fixture",
            )
            .await;
        let record = grants::read_grant(home.dir.path(), body["request_id"].as_str().unwrap())
            .unwrap()
            .unwrap();
        let mut rows = Vec::new();
        for index in 0..if full { 128 } else { 4 } {
            let mut row = record.clone();
            row.request_id = format!("capacity-{index}");
            row.method = format!("method-{index}");
            row.audit_copied = false;
            if full {
                row.state = ProviderGrantStatus::Refused {
                    by_principal_id: home.owner.principal_id.clone(),
                    at: row.signed_decision.as_ref().unwrap().occurred_at,
                };
            }
            r15_resign(&home, &mut row, if full { "deny" } else { "ask" });
            if full
                && serde_json::to_vec(&rows).unwrap().len()
                    + serde_json::to_vec(&row).unwrap().len()
                    > 256 * 1024 - 4000
            {
                break;
            }
            rows.push(row);
        }
        r15_write_records(&home, &rows);
        let (status, body) = home
            .ask(
                &token,
                SWAP_PROVIDER,
                SWAP_INTERFACE,
                "quote",
                "Capacity limit",
            )
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert_eq!(
            body["code"],
            if full {
                "grant_store_full"
            } else {
                "grant_pending_limit"
            },
            "{body}"
        );
        if full {
            let saved: Value = serde_json::from_slice(
                &std::fs::read(
                    home.dir
                        .path()
                        .join("ElastOS/System/Auth/provider-grants.json"),
                )
                .unwrap(),
            )
            .unwrap();
            assert!(saved["records"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r["audit_copied"] == true));
        }
    }
}

#[tokio::test]
async fn provider_grants_r15_blocked_pending_persists_copied_markers() {
    let home = GrantHome::new();
    home.setup_swap_provider().await;
    let token = home.install_app(
        APP_A,
        json!([{"resource":format!("elastos://{SWAP_SCHEME}/quote"),"actions":["read"]}]),
    );
    let (_, body) = home
        .ask(
            &token,
            SWAP_PROVIDER,
            SWAP_INTERFACE,
            "quote",
            "Blocked fixture",
        )
        .await;
    let mut pending = grants::read_grant(home.dir.path(), body["request_id"].as_str().unwrap())
        .unwrap()
        .unwrap();
    pending.audit_copied = false;
    let mut ended = pending.clone();
    ended.request_id = "unverifiable-ended".into();
    ended.state = ProviderGrantStatus::Refused {
        by_principal_id: home.owner.principal_id.clone(),
        at: crate::auth::now_ts(),
    };
    ended.signed_decision.as_mut().unwrap().signature = Some("invalid".into());
    r15_write_records(&home, &[ended, pending]);
    let auth = crate::auth::auth_state_path(home.dir.path()).unwrap();
    std::fs::remove_file(&auth).unwrap();
    std::fs::create_dir(&auth).unwrap();
    // Use the direct ask API so the deliberately unavailable auth audit does not fail launch-token authentication first.
    let manifest: CapsuleManifest = serde_json::from_slice(
        &std::fs::read(
            home.dir
                .path()
                .join(format!("capsules/{SWAP_PROVIDER}/capsule.json")),
        )
        .unwrap(),
    )
    .unwrap();
    let method = &manifest.interfaces[0].methods[0];
    let result = grants::request_grant(grants::AskGrantInput {
        data_dir: home.dir.path(),
        registry: Some(&home.registry),
        principal_id: &home.owner.principal_id,
        executable_actor: APP_A,
        target_capsule: SWAP_PROVIDER,
        target_role: &CapsuleRole::Provider,
        interface_id: SWAP_INTERFACE,
        method,
        reason: "Blocked",
    })
    .await;
    assert!(matches!(
        result,
        Err(grants::ProviderGrantRefusal::BadRequest(
            "grant_audit_pending",
            _
        ))
    ));
    let saved: Value = serde_json::from_slice(
        &std::fs::read(
            home.dir
                .path()
                .join("ElastOS/System/Auth/provider-grants.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(saved["records"][0]["audit_copied"], true);
}

#[tokio::test]
async fn provider_grants_r15_uninstall_and_publisher_revoke_keep_restored_grants_dead() {
    for publisher in [false, true] {
        let home = GrantHome::new();
        home.setup_swap_provider().await;
        let token = home.install_app(
            APP_A,
            json!([{"resource":format!("elastos://{SWAP_SCHEME}/quote"),"actions":["read"]}]),
        );
        let (_, body) = home
            .ask(
                &token,
                SWAP_PROVIDER,
                SWAP_INTERFACE,
                "quote",
                "Lifecycle fixture",
            )
            .await;
        let id = body["request_id"].as_str().unwrap();
        grants::decide_pending_grant(
            home.dir.path(),
            &home.owner.principal_id,
            None,
            id,
            true,
            |_, _, persist| persist(),
        )
        .unwrap();
        let path = home
            .dir
            .path()
            .join("ElastOS/System/Auth/provider-grants.json");
        let backup = std::fs::read(&path).unwrap();
        if publisher {
            install::revoke_publisher(home.dir.path(), "fixture", || Ok(()))
                .await
                .unwrap();
        } else {
            install::uninstall_provider_bundle(home.dir.path(), TEST_CIDV1)
                .await
                .unwrap();
        }
        let record = grants::read_grant(home.dir.path(), id).unwrap().unwrap();
        assert!(matches!(record.state, ProviderGrantStatus::Revoked { .. }));
        // Reinstall the same accepted bundle and reset the original provider owner.
        home.approve_scheme(TEST_CIDV1, SWAP_SCHEME, &["quote", "swap"])
            .await;
        std::fs::write(&path, backup).unwrap();
        assert!(grants::authorize_provider_route(
            home.dir.path(),
            Some(&home.registry),
            &home.owner.principal_id,
            APP_A,
            SWAP_SCHEME,
            "quote"
        )
        .await
        .is_err());
    }
}

#[test]
fn provider_grants_r15_inbox_audit_pending_is_retryable() {
    let response = crate::api::gateway::inbox_error_response(anyhow::anyhow!(
        "provider grant audit copy is pending"
    ));
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn provider_grants_r16_cleanup_survives_grant_revoke_failure() {
    for publisher in [false, true] {
        for corrupt in [false, true] {
            let home = GrantHome::new();
            home.setup_swap_provider().await;
            let token = home.install_app(
                APP_A,
                json!([{
                    "resource": format!("elastos://{SWAP_SCHEME}/quote"), "actions": ["read"]
                }]),
            );
            let (status, _) = home
                .ask(
                    &token,
                    SWAP_PROVIDER,
                    SWAP_INTERFACE,
                    "quote",
                    "Cleanup fixture",
                )
                .await;
            assert_eq!(status, StatusCode::OK);
            let cid = TEST_CIDV1.parse().unwrap();
            let slot = crate::bundle_admission::bundle_slot(home.dir.path(), &cid);
            let signature = crate::bundle_admission::bundle_signature_path(home.dir.path(), &cid);
            std::fs::create_dir_all(&slot).unwrap();
            std::fs::write(slot.join("payload"), "fixture").unwrap();
            std::fs::write(&signature, "fixture").unwrap();
            crate::config_file::update(home.dir.path(), |config| {
                config.insert(
                    "trusted_publishers".into(),
                    toml::Value::Array(vec!["fixture".into()]),
                );
                Ok(())
            })
            .unwrap();
            let path = home
                .dir
                .path()
                .join("ElastOS/System/Auth/provider-grants.json");
            if corrupt {
                std::fs::write(path, "{").unwrap();
            } else {
                grants::fail_grant_writes_for_test(home.dir.path(), true);
            }
            if publisher {
                let install::SchemeGrantLookup::Unique(grant) =
                    install::grant_for_scheme(home.dir.path(), SWAP_SCHEME).unwrap()
                else {
                    panic!("missing install grant")
                };
                let mut request = grant.request;
                request.publisher_did = "fixture".into();
                install::plant_pending_install_for_test(home.dir.path(), request);
            }
            let result = if publisher {
                install::revoke_publisher(home.dir.path(), "fixture", || {
                    crate::config_file::update(home.dir.path(), |config| {
                        config.insert("trusted_publishers".into(), toml::Value::Array(vec![]));
                        Ok(())
                    })
                })
                .await
            } else {
                install::uninstall_provider_bundle(home.dir.path(), TEST_CIDV1).await
            };
            grants::fail_grant_writes_for_test(home.dir.path(), false);
            assert!(result.is_err(), "grant revoke error must reach the caller");
            assert!(
                home.registry.get(SWAP_SCHEME).await.is_none(),
                "provider is still registered"
            );
            let running = home.running.lock().unwrap().clone();
            for host in running {
                assert!(host.lock().await.is_empty(), "host still runs");
            }
            assert!(!slot.exists(), "bundle slot remains");
            assert!(!signature.exists(), "bundle signature remains");
            let cards = install::pending_cards(home.dir.path()).unwrap();
            assert!(cards.is_empty(), "install request remains");
            assert_eq!(
                install::grant_for_scheme(home.dir.path(), SWAP_SCHEME).unwrap(),
                install::SchemeGrantLookup::None,
                "install grant remains"
            );
            if publisher {
                assert_eq!(
                    crate::config_file::read(home.dir.path()).unwrap()["trusted_publishers"]
                        .as_array()
                        .unwrap()
                        .len(),
                    0
                );
            }
        }
    }
}

#[test]
fn provider_grants_r16_empty_bundle_revoke_keeps_corrupt_store_untouched() {
    let home = GrantHome::new();
    let path = home
        .dir
        .path()
        .join("ElastOS/System/Auth/provider-grants.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, "{").unwrap();
    let before = file_snapshot(home.dir.path());
    grants::revoke_grants_for_bundles(home.dir.path(), &[]).unwrap();
    assert_eq!(before, file_snapshot(home.dir.path()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let before = file_snapshot(home.dir.path());
        grants::revoke_grants_for_bundles(home.dir.path(), &[]).unwrap();
        assert_eq!(before, file_snapshot(home.dir.path()));
    }
}
