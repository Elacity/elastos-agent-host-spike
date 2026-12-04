//! Slice 8 tests for provider method asks, Inbox cards, grants, revocations, and invoke dispatch.

use super::*;
use crate::provider_claims::{self, ClaimOwner};
use crate::provider_grants::{self as grants, ProviderGrantStatus};
use crate::provider_install::{self as install, InstallRequest};

const SWAP_SCHEME: &str = "standin-swap";
const SWAP_PROVIDER: &str = "standin-swap-provider";
const SWAP_INTERFACE: &str = "standin.swap.v1";
const APP_A: &str = "standin-swap-app-a";
const APP_B: &str = "standin-swap-app-b";

struct RecordingSwapProvider {
    scheme: &'static str,
    calls: Arc<TokioMutex<Vec<Value>>>,
}

impl RecordingSwapProvider {
    fn new(scheme: &'static str) -> (Arc<Self>, Arc<TokioMutex<Vec<Value>>>) {
        let calls = Arc::new(TokioMutex::new(Vec::new()));
        (
            Arc::new(Self {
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
        SWAP_PROVIDER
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
            "author": "standin",
            "role": "provider",
            "type": "native-provider",
            "runtime_abi": "elastos.provider-stdio/v1",
            "execution": "native-provider",
            "projections": ["facts", "affordances", "gates"],
            "entrypoint": "provider-bin",
            "provides": provides,
            "authority": {
                "reason": "Serve stand-in swap quotes and user-confirmed swaps.",
                "capabilities": [{
                    "resource": provides,
                    "actions": ["read", "write"],
                    "operations": operations,
                }],
                "audit_events": ["standin.swap.quote", "standin.swap.execute"]
            },
            "interfaces": [{
                "id": SWAP_INTERFACE,
                "version": "0.1.0",
                "description": "Stand-in swap provider methods",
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
            name: SWAP_PROVIDER.to_string(),
            instance: format!("bundle:{TEST_CIDV1}"),
        };
        provider_claims::register_capsule(&self.registry, &owner, provider)
            .await
            .unwrap();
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

    // Before any grant, invoke is refused with grant_not_granted and never reaches the provider.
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
    assert_eq!(
        cards[0]["action_ref"]["action_id"],
        format!("provider-grant-approve:{request_id}")
    );

    // Pending request still grants nothing before Inbox approval.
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

    // Owner approves the card in Inbox; app invoke now reaches the granted provider.
    let (approve_status, _) = home
        .inbox_action(&format!("provider-grant-approve:{request_id}"), None)
        .await;
    assert_eq!(approve_status, StatusCode::OK);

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
    assert_eq!(calls.lock().await.len(), 2);

    // Changing the provider manifest fingerprint invalidates existing grants on invoke.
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
    assert_eq!(calls.lock().await.len(), 2);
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
    assert!(!home.dir.path().join("provider-grants.json").exists());
}

#[tokio::test]
async fn ask_outside_global_ceiling_refused_without_card() {
    let home = GrantHome::new();
    let _calls = home.setup_swap_provider().await;
    let app_token = home.install_app_with_interfaces(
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
        Some(json!([
            {
                "id": "app.ceiling.test",
                "version": "0.1.0",
                "methods": [
                    {
                        "id": "reserved_wallet",
                        "risk": "read",
                        "approval": "runtime_policy",
                        "audit": "summary",
                        "resource": "elastos://wallet/meta/status",
                        "operation": "status"
                    },
                    {
                        "id": "reserved_chain",
                        "risk": "read",
                        "approval": "runtime_policy",
                        "audit": "summary",
                        "resource": "elastos://chain/esc-mainnet/status",
                        "operation": "status"
                    }
                ]
            }
        ])),
    );

    let before = home.inbox_summary().await;
    let before_entries = before["notifications"]["entries"].as_array().unwrap().len();
    let before_unread = before["notifications"]["unread_count"].as_u64().unwrap();

    // 1. Reserved / built-in schemes (even when covered by app `asks`).
    for method in ["reserved_wallet", "reserved_chain"] {
        let (status, body) = home
            .ask(
                &app_token,
                APP_A,
                "app.ceiling.test",
                method,
                "Ask reserved scheme",
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{method}: {body}");
        assert_eq!(
            body["code"], "provider_grant_out_of_ceiling",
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
        name: SWAP_PROVIDER.to_string(),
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
    provider_claims::register_capsule(&home.registry, &foreign_owner, foreign_provider)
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
    assert!(!home.dir.path().join("provider-grants.json").exists());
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
    assert!(calls.lock().await.is_empty());

    // Ask again -> Approve -> Invoke succeeds -> Revoke -> Invoke refuses, including on re-read.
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
    assert_eq!(calls.lock().await.len(), 1);
    calls.lock().await.clear();

    let (revoke_status, _) = home
        .inbox_action(&format!("provider-grant-revoke:{granted_id}"), None)
        .await;
    assert_eq!(revoke_status, StatusCode::OK);

    // Re-read the persisted record from provider-grants.json on disk and verify revoked state.
    let reread = grants::read_grant(home.dir.path(), &granted_id)
        .unwrap()
        .expect("persisted grant record");
    assert!(matches!(reread.state, ProviderGrantStatus::Revoked { .. }));
    let raw_disk: Value = serde_json::from_slice(
        &std::fs::read(home.dir.path().join("provider-grants.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(raw_disk["records"][0]["state"]["status"], "revoked");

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

    // A fresh router instance re-reading `data_dir` from disk also refuses the revoked grant.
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

    // App B's launch token is refused with 403 grant_not_granted.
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

    // Another principal's launch token for App A is also refused with 403 grant_not_granted.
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
    assert!(calls.lock().await.is_empty());

    // App A's launch token still answers cleanly.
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
    assert_eq!(calls.lock().await.len(), 1);
}
