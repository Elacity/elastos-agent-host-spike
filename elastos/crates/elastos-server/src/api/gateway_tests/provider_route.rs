//! Slice 6 tests for `/api/provider/:scheme/:op` on third-party schemes.

use super::*;
use crate::provider_claims::{self, ClaimOwner};
use crate::provider_install::{self as install, InstallRequest};

const THIRD_PARTY_SCHEME: &str = "sample-swap";
const THIRD_PARTY_APP: &str = "sample-swap-app";
const SECOND_CID: &str = "bafybeihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku";
const THIRD_CID: &str = "bafybeicesjf2ejdmnav65ijpbr3qq2blx4ldp6c5tdtczmv5bwim3ndbsy";

struct RecordingProvider {
    scheme: &'static str,
    fault: Option<String>,
    calls: Arc<TokioMutex<Vec<Value>>>,
}

impl RecordingProvider {
    fn new(scheme: &'static str) -> (Arc<Self>, Arc<TokioMutex<Vec<Value>>>) {
        let calls = Arc::new(TokioMutex::new(Vec::new()));
        (
            Arc::new(Self {
                scheme,
                fault: None,
                calls: Arc::clone(&calls),
            }),
            calls,
        )
    }
}

#[async_trait::async_trait]
impl Provider for RecordingProvider {
    async fn handle(&self, _request: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("raw requests only".to_string()))
    }

    fn schemes(&self) -> Vec<&'static str> {
        vec![self.scheme]
    }

    fn name(&self) -> &'static str {
        "sample-swap-provider"
    }

    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        self.calls.lock().await.push(request.clone());
        if let Some(fault) = &self.fault {
            return Err(ProviderError::Provider(fault.clone()));
        }
        Ok(json!({
            "status": "ok",
            "data": {
                "op": request["op"],
                "pair": request["pair"],
            }
        }))
    }
}

struct RouteHome {
    dir: tempfile::TempDir,
    owner: TestPasskeyAuthority,
    inbox_token: String,
    app: Router,
    state: GatewayState,
    registry: Arc<ProviderRegistry>,
    running: std::sync::Mutex<Vec<crate::provider_install::RunningBundleProviders>>,
}

impl RouteHome {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let owner = passkey_authority_with_profile(dir.path(), "Alice");
        let inbox_token = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &owner);
        let registry = Arc::new(ProviderRegistry::new());
        let state = GatewayState {
            provider_registry: Some(Arc::clone(&registry)),
            collaboration_chat_product_port: None,
            collaboration_presence_product_port: None,
            carrier_endpoint: None,
            collaboration_discovery_service: None,
            browser_internet: Default::default(),
            walletconnect: Default::default(),
            identity_manager: Arc::new(std::sync::OnceLock::new()),
            cache_dir: dir.path().join("cache"),
            data_dir: dir.path().to_path_buf(),
        };
        let home = Self {
            dir,
            owner,
            inbox_token,
            app: gateway_router(state.clone()),
            state,
            registry,
            running: Default::default(),
        };
        home.install_swap_provider_manifest();
        home
    }

    fn install_swap_provider_manifest(&self) {
        let name = "sample-swap-provider";
        let provides = format!("elastos://{THIRD_PARTY_SCHEME}/*");
        let cap_dir = self.dir.path().join("capsules").join(name);
        std::fs::create_dir_all(&cap_dir).unwrap();
        std::fs::write(cap_dir.join("provider-bin"), b"fixture").unwrap();
        let manifest = json!({
            "schema": "elastos.capsule/v1",
            "name": name,
            "version": "0.1.0",
            "description": "Sample third-party swap provider fixture",
            "author": "sample",
            "role": "provider",
            "type": "native-provider",
            "runtime_abi": "elastos.provider-stdio/v1",
            "execution": "native-provider",
            "projections": ["facts", "affordances", "gates"],
            "entrypoint": "provider-bin",
            "provides": provides,
            "authority": {
                "reason": "Serve sample swap quotes and status.",
                "capabilities": [{
                    "resource": provides,
                    "actions": ["read"],
                    "operations": ["quote", "status"],
                }],
                "audit_events": ["sample.swap.quote", "sample.swap.status"]
            },
            "interfaces": [{
                "id": "sample.swap.v1",
                "version": "0.1.0",
                "description": "Sample swap provider methods",
                "methods": [
                    {
                        "id": "quote",
                        "description": "Read a swap quote",
                        "risk": "read",
                        "approval": "runtime_policy",
                        "audit": "summary",
                        "resource": format!("elastos://{THIRD_PARTY_SCHEME}/quote"),
                        "operation": "quote"
                    },
                    {
                        "id": "status",
                        "description": "Read swap provider status",
                        "risk": "read",
                        "approval": "runtime_policy",
                        "audit": "summary",
                        "resource": format!("elastos://{THIRD_PARTY_SCHEME}/status"),
                        "operation": "status"
                    }
                ]
            }]
        });
        std::fs::write(
            cap_dir.join("capsule.json"),
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();
        activate_test_capsule(self.dir.path(), name);
    }

    async fn interface_request(&self, token: &str, action: &str) -> (StatusCode, Value) {
        let mut body = json!({"capsule":"sample-swap-provider", "interface":"sample.swap.v1", "method":"quote"});
        if action == "ask" {
            body["reason"] = json!("Update fixture");
        } else {
            body["request_id"] = json!("update-fixture");
            body["input"] = json!({"pair":"ELA/USDC"});
        }
        let request = test_browser_request("localhost:61180", "null")
            .method("POST")
            .uri(format!("/api/capsules/interfaces/{action}"))
            .header("x-elastos-home-token", token)
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    async fn assert_dispatch_refused(&self, token: &str) {
        let (status, body) = self
            .post_json(
                THIRD_PARTY_SCHEME,
                "quote",
                token,
                json!({"pair":"ELA/USDC"}),
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert!(body.to_string().contains("grant_not_granted"), "{body}");
        let (status, body) = self.interface_request(token, "invoke").await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert!(body.to_string().contains("grant_not_granted"), "{body}");
    }

    async fn assert_update_refused(&self, token: &str) {
        let (status, body) = self.interface_request(token, "ask").await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        self.assert_dispatch_refused(token).await;
    }

    async fn grant_method(&self, app_token: &str, method: &str) -> String {
        let ask_req = test_browser_request("localhost:61180", "null")
            .method("POST")
            .uri("/api/capsules/interfaces/ask")
            .header("x-elastos-home-token", app_token)
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({
                    "capsule": "sample-swap-provider",
                    "interface": "sample.swap.v1",
                    "method": method,
                    "reason": format!("Request {method} access in route fixture"),
                })
                .to_string(),
            ))
            .unwrap();
        let ask_resp = self.app.clone().oneshot(ask_req).await.unwrap();
        assert_eq!(ask_resp.status(), StatusCode::OK);
        let ask_bytes = axum::body::to_bytes(ask_resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let ask_body: Value = serde_json::from_slice(&ask_bytes).unwrap();
        let request_id = ask_body["request_id"].as_str().unwrap().to_string();

        let approve_req = test_browser_request("localhost:61180", "null")
            .method("POST")
            .uri("/api/apps/inbox/actions")
            .header("x-elastos-home-token", &self.inbox_token)
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({
                    "action_id": format!("provider-grant-approve:{request_id}"),
                })
                .to_string(),
            ))
            .unwrap();
        let approve_resp = self.app.clone().oneshot(approve_req).await.unwrap();
        assert_eq!(approve_resp.status(), StatusCode::OK);
        request_id
    }

    fn install_app(&self, name: &str, asks: Value) -> String {
        write_test_browser_capsule(self.dir.path(), name, "app", "Third-party test app", None);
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
        std::fs::write(
            &manifest_path,
            serde_json::to_vec_pretty(&manifest).unwrap(),
        )
        .unwrap();
        app_token_for_authority(self.dir.path(), name, &self.owner)
    }

    fn install_declaring_app(&self) -> String {
        self.install_app(
            THIRD_PARTY_APP,
            json!([
                {
                    "resource": format!("elastos://{THIRD_PARTY_SCHEME}/quote"),
                    "actions": ["read"]
                },
                {
                    "resource": format!("elastos://{THIRD_PARTY_SCHEME}/status"),
                    "actions": ["read"]
                }
            ]),
        )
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
        let http_request = test_browser_request("localhost:61180", "null")
            .method("POST")
            .uri("/api/apps/inbox/actions")
            .header("x-elastos-home-token", &self.inbox_token)
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({
                    "action_id": format!("provider-install-approve:{cid}"),
                    "step_up_token": step,
                })
                .to_string(),
            ))
            .unwrap();
        let response = self.app.clone().oneshot(http_request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    async fn register_recording_provider(
        &self,
        cid: &str,
        scheme: &'static str,
    ) -> Arc<TokioMutex<Vec<Value>>> {
        let (provider, calls) = RecordingProvider::new(scheme);
        let owner = ClaimOwner::Capsule {
            name: cid.to_string(),
            instance: format!("bundle:{cid}"),
        };
        provider_claims::register_capsule(&self.registry, &owner, provider)
            .await
            .unwrap();
        let running = crate::provider_install::running_bundle_fixture(
            self.dir.path(),
            &self.registry,
            owner,
            scheme,
            cid,
        )
        .await;
        self.running.lock().unwrap().push(running);
        calls
    }

    async fn withdraw_recording_provider(&self, cid: &str, scheme: &str) {
        let owner = ClaimOwner::Capsule {
            name: cid.to_string(),
            instance: format!("bundle:{cid}"),
        };
        provider_claims::unregister(&self.registry, &owner, scheme)
            .await
            .unwrap();
    }

    async fn post_provider(
        &self,
        scheme: &str,
        op: &str,
        token: &str,
        origin: &'static str,
        body: &str,
    ) -> (StatusCode, Bytes) {
        let request = test_browser_request("localhost:61180", origin)
            .method("POST")
            .uri(format!("/api/provider/{scheme}/{op}"))
            .header("x-elastos-home-token", token)
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_owned()))
            .unwrap();
        let response = self.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, bytes)
    }

    async fn post_json(
        &self,
        scheme: &str,
        op: &str,
        token: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        let (status, bytes) = self
            .post_provider(scheme, op, token, "null", &body.to_string())
            .await;
        let parsed = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| panic!("expected JSON response, got {:?}", bytes));
        (status, parsed)
    }
}

#[tokio::test]
async fn third_party_declared_operation_reaches_provider() {
    let home = RouteHome::new();
    let app_token = home.install_declaring_app();
    home.approve_scheme(TEST_CIDV1, THIRD_PARTY_SCHEME, &["quote", "status"])
        .await;
    let calls = home
        .register_recording_provider(TEST_CIDV1, THIRD_PARTY_SCHEME)
        .await;
    home.grant_method(&app_token, "quote").await;

    let (status, body) = home
        .post_json(
            THIRD_PARTY_SCHEME,
            "quote",
            &app_token,
            json!({ "pair": "ELA/USDC", "amount": "10" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["status"], "ok");
    assert_eq!(body["data"]["op"], "quote");
    assert_eq!(body["data"]["pair"], "ELA/USDC");

    let recorded = calls.lock().await;
    assert_eq!(recorded.len(), 1);
    assert_eq!(
        recorded[0],
        json!({
            "op": "quote",
            "pair": "ELA/USDC",
            "amount": "10",
        })
    );
}

#[tokio::test]
async fn gateway_provider_proxy_keeps_capsule_faults_private() {
    // Match the strings CapsuleProvider::send_raw carries in ProviderError::Provider.
    const HOST_PATH: &str = "/var/elastos-test/provider/stdout";
    for fault in [
        format!("I/O error: failed to read {HOST_PATH}"),
        "I/O error: broken pipe".to_owned(),
        "serialization error: expected value at line 1 column 1".to_owned(),
        format!("could not open {HOST_PATH}"),
    ] {
        let home = RouteHome::new();
        let token = home.install_declaring_app();
        home.approve_scheme(TEST_CIDV1, THIRD_PARTY_SCHEME, &["quote"])
            .await;
        let calls = Arc::new(TokioMutex::new(Vec::new()));
        let provider = Arc::new(RecordingProvider {
            scheme: THIRD_PARTY_SCHEME,
            fault: Some(fault.clone()),
            calls: Arc::clone(&calls),
        });
        let owner = ClaimOwner::Capsule {
            name: TEST_CIDV1.to_owned(),
            instance: format!("bundle:{TEST_CIDV1}"),
        };
        provider_claims::register_capsule(&home.registry, &owner, provider)
            .await
            .unwrap();
        let _running = install::running_bundle_fixture(
            home.dir.path(),
            &home.registry,
            owner,
            THIRD_PARTY_SCHEME,
            TEST_CIDV1,
        )
        .await;
        home.grant_method(&token, "quote").await;

        let (status, bytes) = home
            .post_provider(THIRD_PARTY_SCHEME, "quote", &token, "null", "{}")
            .await;
        assert_eq!(calls.lock().await.len(), 1);
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        let text = std::str::from_utf8(&bytes).unwrap();
        assert!(!text.contains(HOST_PATH));
        assert!(!text.contains(&fault));
        let body: Value = serde_json::from_str(text).unwrap();
        assert_eq!(body["status"], "error");
        assert_eq!(body["code"], "provider_error");
        assert_eq!(
            body["message"],
            format!("{THIRD_PARTY_SCHEME} request failed on this Runtime; the Runtime log has the cause")
        );
    }
}

#[tokio::test]
async fn gateway_provider_proxy_keeps_symlinked_grant_path_private() {
    let home = RouteHome::new();
    let token = home.install_declaring_app();
    home.approve_scheme(TEST_CIDV1, THIRD_PARTY_SCHEME, &["quote"])
        .await;
    let calls = home
        .register_recording_provider(TEST_CIDV1, THIRD_PARTY_SCHEME)
        .await;
    let grant = home
        .dir
        .path()
        .join("ElastOS/System/Auth/provider-install-grants.json");
    // The grant produces a raw OS fault. Its lock adds the host path to the error.
    for file in [grant.with_extension("json.lock"), grant] {
        let target = home.dir.path().join("grant-fixture-target");
        std::fs::rename(&file, &target).unwrap();
        std::os::unix::fs::symlink(&target, &file).unwrap();

        let (status, bytes) = home
            .post_provider(THIRD_PARTY_SCHEME, "quote", &token, "null", "{}")
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let text = std::str::from_utf8(&bytes).unwrap();
        let body: Value = serde_json::from_str(text).unwrap();
        assert_eq!(body["status"], "error");
        assert_eq!(body["code"], "provider_not_granted");
        assert!(!text.contains(home.dir.path().to_str().unwrap()));
        assert_eq!(
            body["message"],
            "provider request failed on this Runtime; the Runtime log has the cause"
        );

        std::fs::remove_file(&file).unwrap();
        std::fs::rename(target, file).unwrap();
    }
    assert!(calls.lock().await.is_empty());
}

#[tokio::test]
async fn undeclared_operation_refused() {
    let home = RouteHome::new();
    // The app asks for admin_wipe. The provider grant does not. The refusal
    // has to come from the grant, not from the app's own ask list.
    let app_token = home.install_app(
        THIRD_PARTY_APP,
        json!([
            {
                "resource": format!("elastos://{THIRD_PARTY_SCHEME}/quote"),
                "actions": ["read"]
            },
            {
                "resource": format!("elastos://{THIRD_PARTY_SCHEME}/status"),
                "actions": ["read"]
            },
            {
                "resource": format!("elastos://{THIRD_PARTY_SCHEME}/admin_wipe"),
                "actions": ["read"]
            }
        ]),
    );
    home.approve_scheme(TEST_CIDV1, THIRD_PARTY_SCHEME, &["quote", "status"])
        .await;
    let calls = home
        .register_recording_provider(TEST_CIDV1, THIRD_PARTY_SCHEME)
        .await;
    home.grant_method(&app_token, "quote").await;

    for forbidden_op in ["admin_wipe", "init", "shutdown"] {
        let (status, body) = home
            .post_json(THIRD_PARTY_SCHEME, forbidden_op, &app_token, json!({}))
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(body["status"], "error");
        assert_eq!(body["code"], "provider_operation_not_declared");
    }
    assert!(calls.lock().await.is_empty());
    let (status, body) = home
        .post_json(THIRD_PARTY_SCHEME, "quote", &app_token, json!({}))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(calls.lock().await.len(), 1);
}

#[tokio::test]
async fn pending_replacement_keeps_the_predecessor_route() {
    let home = RouteHome::new();
    let token = home.install_declaring_app();
    home.approve_scheme(TEST_CIDV1, THIRD_PARTY_SCHEME, &["quote"])
        .await;
    let calls = home
        .register_recording_provider(TEST_CIDV1, THIRD_PARTY_SCHEME)
        .await;
    home.grant_method(&token, "quote").await;
    install::with_store(home.dir.path(), false, |store| {
        store
            .replacements
            .insert(SECOND_CID.to_string(), TEST_CIDV1.to_string());
        Ok(((), true))
    })
    .unwrap();
    let (status, body) = home
        .post_json(
            THIRD_PARTY_SCHEME,
            "quote",
            &token,
            json!({ "pair": "ELA/USDC" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["data"]["pair"], "ELA/USDC");
    assert_eq!(calls.lock().await.len(), 1);
}

#[tokio::test]
async fn app_asking_for_one_operation_cannot_call_another_granted_operation() {
    let home = RouteHome::new();
    let token = home.install_app(
        THIRD_PARTY_APP,
        json!([{ "resource": format!("elastos://{THIRD_PARTY_SCHEME}/quote"), "actions": ["read"] }]),
    );
    // Another app's ask cannot authorize this caller's operation.
    home.install_app(
        "status-app",
        json!([{
            "resource": format!("elastos://{THIRD_PARTY_SCHEME}/status"), "actions": ["read"]
        }]),
    );
    home.approve_scheme(TEST_CIDV1, THIRD_PARTY_SCHEME, &["quote", "status"])
        .await;
    let calls = home
        .register_recording_provider(TEST_CIDV1, THIRD_PARTY_SCHEME)
        .await;
    home.grant_method(&token, "quote").await;
    let (status, body) = home
        .post_json(THIRD_PARTY_SCHEME, "status", &token, json!({}))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], "provider_operation_not_declared");
    assert!(calls.lock().await.is_empty());
    let (status, body) = home
        .post_json(THIRD_PARTY_SCHEME, "quote", &token, json!({}))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(calls.lock().await.len(), 1);
}

#[tokio::test]
async fn lifecycle_operations_refused_even_when_both_app_and_grant_declare_them() {
    let home = RouteHome::new();
    let token = home.install_app(
        THIRD_PARTY_APP,
        json!([
            { "resource": format!("elastos://{THIRD_PARTY_SCHEME}/init"), "actions": ["read"] },
            { "resource": format!("elastos://{THIRD_PARTY_SCHEME}/shutdown"), "actions": ["read"] }
        ]),
    );
    home.approve_scheme(TEST_CIDV1, THIRD_PARTY_SCHEME, &["init", "shutdown"])
        .await;
    let calls = home
        .register_recording_provider(TEST_CIDV1, THIRD_PARTY_SCHEME)
        .await;
    for op in ["init", "shutdown"] {
        let (status, body) = home
            .post_json(THIRD_PARTY_SCHEME, op, &token, json!({}))
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(body["code"], "provider_operation_not_declared");
    }
    assert!(calls.lock().await.is_empty());
}

#[tokio::test]
async fn registered_bundle_must_match_grant() {
    let home = RouteHome::new();
    let token = home.install_declaring_app();
    home.approve_scheme(TEST_CIDV1, THIRD_PARTY_SCHEME, &["quote"])
        .await;
    let calls = home
        .register_recording_provider(SECOND_CID, THIRD_PARTY_SCHEME)
        .await;
    let (status, body) = home
        .post_json(THIRD_PARTY_SCHEME, "quote", &token, json!({}))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["code"], "provider_bundle_mismatch");
    assert!(calls.lock().await.is_empty());
}

#[tokio::test]
async fn ungranted_scheme_refused() {
    let home = RouteHome::new();
    let app_token = home.install_declaring_app();
    let calls = home
        .register_recording_provider(TEST_CIDV1, THIRD_PARTY_SCHEME)
        .await;

    let (status, body) = home
        .post_json(THIRD_PARTY_SCHEME, "quote", &app_token, json!({}))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body["status"], "error");
    assert_eq!(body["code"], "provider_not_granted");

    // A staged pending request without owner approval still grants nothing.
    install::plant_pending_install_for_test(
        home.dir.path(),
        InstallRequest {
            bundle_cid: TEST_CIDV1.to_string(),
            publisher_did: "did:key:publisher".to_string(),
            scheme: THIRD_PARTY_SCHEME.to_string(),
            operations: vec!["quote".to_string()],
            asks: Vec::new(),
            rights: Vec::new(),
        },
    );
    let (pending_status, pending_body) = home
        .post_json(THIRD_PARTY_SCHEME, "quote", &app_token, json!({}))
        .await;
    assert_eq!(pending_status, StatusCode::FORBIDDEN, "{pending_body}");
    assert_eq!(pending_body["code"], "provider_not_granted");
    assert!(calls.lock().await.is_empty());
}

#[tokio::test]
async fn revoked_grant_refused() {
    let home = RouteHome::new();
    let app_token = home.install_declaring_app();
    home.approve_scheme(TEST_CIDV1, THIRD_PARTY_SCHEME, &["quote"])
        .await;
    let calls = home
        .register_recording_provider(TEST_CIDV1, THIRD_PARTY_SCHEME)
        .await;
    home.grant_method(&app_token, "quote").await;

    let (before_status, _) = home
        .post_json(
            THIRD_PARTY_SCHEME,
            "quote",
            &app_token,
            json!({ "pair": "ELA/USDC" }),
        )
        .await;
    assert_eq!(before_status, StatusCode::OK);
    assert_eq!(calls.lock().await.len(), 1);
    calls.lock().await.clear();

    install::uninstall_provider_bundle(home.dir.path(), TEST_CIDV1)
        .await
        .unwrap();

    let (after_status, after_body) = home
        .post_json(
            THIRD_PARTY_SCHEME,
            "quote",
            &app_token,
            json!({ "pair": "ELA/USDC" }),
        )
        .await;
    assert_eq!(after_status, StatusCode::FORBIDDEN, "{after_body}");
    assert_eq!(after_body["status"], "error");
    assert_eq!(after_body["code"], "provider_not_granted");
    assert!(calls.lock().await.is_empty());
}

#[tokio::test]
async fn app_without_ask_refused() {
    let home = RouteHome::new();
    let undeclared_token = home.install_app("plain-notes-app", json!([]));
    home.approve_scheme(TEST_CIDV1, THIRD_PARTY_SCHEME, &["quote"])
        .await;
    let calls = home
        .register_recording_provider(TEST_CIDV1, THIRD_PARTY_SCHEME)
        .await;

    // Case 1: no installed app declares an ask for the third-party scheme.
    let (empty_status, empty_body) = home
        .post_json(THIRD_PARTY_SCHEME, "quote", &undeclared_token, json!({}))
        .await;
    assert_eq!(empty_status, StatusCode::FORBIDDEN, "{empty_body}");
    assert_eq!(empty_body["status"], "error");
    assert_eq!(empty_body["code"], "provider_app_not_declared");

    // Case 2: another app declares the ask, while plain-notes-app and Home do not.
    let _declaring_token = home.install_declaring_app();
    let (other_status, other_body) = home
        .post_json(THIRD_PARTY_SCHEME, "quote", &undeclared_token, json!({}))
        .await;
    assert_eq!(other_status, StatusCode::FORBIDDEN, "{other_body}");
    assert_eq!(other_body["status"], "error");
    assert_eq!(other_body["code"], "provider_app_not_declared");

    let (home_status, home_bytes) = home
        .post_provider(
            THIRD_PARTY_SCHEME,
            "quote",
            &home.owner.home_token,
            "http://localhost:61180",
            "{}",
        )
        .await;
    assert_eq!(home_status, StatusCode::FORBIDDEN);
    let home_body: Value = serde_json::from_slice(&home_bytes).unwrap();
    assert_eq!(home_body["code"], "provider_app_not_declared");
    assert!(calls.lock().await.is_empty());
}

#[tokio::test]
async fn duplicate_grant_refused() {
    let home = RouteHome::new();
    let app_token = home.install_declaring_app();
    home.approve_scheme(TEST_CIDV1, THIRD_PARTY_SCHEME, &["quote"])
        .await;
    // S7 blocks new duplicate approvals; legacy duplicate grants remain 409 until uninstall.
    install::with_store(home.dir.path(), false, |store| {
        let mut legacy = store.grants[TEST_CIDV1].clone();
        legacy.request.bundle_cid = SECOND_CID.to_string();
        legacy.request.publisher_did = "did:key:legacy".to_string();
        legacy.granted_at = legacy.granted_at.saturating_add(1);
        let mut event = legacy.signed_approval.take().unwrap();
        event.challenge_id = Some(SECOND_CID.to_string());
        event.reason = serde_json::to_string(&legacy.request)?;
        legacy.signed_approval = Some(install::sign_decision(home.dir.path(), event)?);
        store.grants.insert(SECOND_CID.to_string(), legacy);
        Ok(((), true))
    })
    .unwrap();
    let calls = home
        .register_recording_provider(TEST_CIDV1, THIRD_PARTY_SCHEME)
        .await;

    let (status, body) = home
        .post_json(THIRD_PARTY_SCHEME, "quote", &app_token, json!({}))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["status"], "error");
    assert_eq!(body["code"], "provider_grant_ambiguous");
    assert!(calls.lock().await.is_empty());

    install::uninstall_provider_bundle(home.dir.path(), SECOND_CID)
        .await
        .unwrap();
    home.grant_method(&app_token, "quote").await;
    let (ok_status, ok_body) = home
        .post_json(
            THIRD_PARTY_SCHEME,
            "quote",
            &app_token,
            json!({ "pair": "ELA/USDC" }),
        )
        .await;
    assert_eq!(ok_status, StatusCode::OK, "{ok_body}");
    assert_eq!(calls.lock().await.len(), 1);
}

#[tokio::test]
async fn provider_grants_update_window_binds_both_routes_to_exact_running_bundle() {
    let home = RouteHome::new();
    let app_token = home.install_declaring_app();
    home.approve_scheme(TEST_CIDV1, THIRD_PARTY_SCHEME, &["quote"])
        .await;

    let calls = home
        .register_recording_provider(TEST_CIDV1, THIRD_PARTY_SCHEME)
        .await;
    let owner = provider_claims::claim_owner(&home.registry, THIRD_PARTY_SCHEME)
        .await
        .unwrap();
    let running_v1 = install::running_bundle_fixture(
        home.dir.path(),
        &home.registry,
        owner.clone(),
        THIRD_PARTY_SCHEME,
        TEST_CIDV1,
    )
    .await;
    home.grant_method(&app_token, "quote").await;
    let authorized_v1 = crate::provider_grants::authorize_provider_route(
        home.dir.path(),
        Some(&home.registry),
        &home.owner.principal_id,
        THIRD_PARTY_APP,
        THIRD_PARTY_SCHEME,
        "quote",
    )
    .await
    .unwrap();

    let successor = InstallRequest {
        bundle_cid: SECOND_CID.to_string(),
        publisher_did: "did:key:publisher".to_string(),
        scheme: THIRD_PARTY_SCHEME.to_string(),
        operations: vec!["quote".to_string(), "status".to_string()],
        asks: Vec::new(),
        rights: vec!["storage".to_string()],
    };
    install::with_store(home.dir.path(), false, |store| {
        store
            .pending
            .insert(SECOND_CID.to_string(), successor.clone());
        store
            .replacements
            .insert(SECOND_CID.to_string(), TEST_CIDV1.to_string());
        Ok(((), true))
    })
    .unwrap();
    let step_request = serde_json::to_value(&successor).unwrap();
    let step = step_up_token_for_app_context(
        home.dir.path(),
        INBOX_CAPSULE_ID,
        &home.inbox_token,
        install::APPROVE,
        &step_request,
    );
    let approve_request = test_browser_request("localhost:61180", "null")
        .method("POST")
        .uri("/api/apps/inbox/actions")
        .header("x-elastos-home-token", &home.inbox_token)
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({
                "action_id": format!("provider-install-approve:{SECOND_CID}"),
                "step_up_token": step,
            })
            .to_string(),
        ))
        .unwrap();
    let approve_response = home.app.clone().oneshot(approve_request).await.unwrap();
    assert_eq!(approve_response.status(), StatusCode::OK);

    // Predecessor and successor grants coexist until the background watcher settles.
    install::with_store(home.dir.path(), false, |store| {
        assert!(store.grants.contains_key(TEST_CIDV1));
        assert!(store.grants.contains_key(SECOND_CID));
        assert_eq!(
            store.replacements.get(SECOND_CID).map(String::as_str),
            Some(TEST_CIDV1)
        );
        Ok(((), false))
    })
    .unwrap();

    // The native fixture manifest stays byte-identical across the binary update.
    let manifest_path = home
        .dir
        .path()
        .join("capsules/sample-swap-provider/capsule.json");
    let manifest = std::fs::read(&manifest_path).unwrap();
    home.assert_update_refused(&app_token).await;
    assert!(calls.lock().await.is_empty());
    drop(running_v1);
    let running_v2 = install::running_bundle_fixture(
        home.dir.path(),
        &home.registry,
        owner.clone(),
        THIRD_PARTY_SCHEME,
        SECOND_CID,
    )
    .await;
    assert!(
        !authorized_v1
            .matches_live_owner(
                home.dir.path(),
                &home.registry,
                &owner,
                &home.registry.get(THIRD_PARTY_SCHEME).await.unwrap()
            )
            .await
    );
    let stale_dispatch =
        crate::api::gateway::gateway_provider_proxy::dispatch_third_party_provider(
            &home.state,
            &home.owner.principal_id,
            &authorized_v1,
            crate::api::gateway::gateway_provider_proxy::ThirdPartyDispatchInput::Value(
                &json!({"pair":"ELA/USDC"}),
            ),
        )
        .await
        .unwrap_err();
    assert_eq!(stale_dispatch.0, StatusCode::FORBIDDEN);
    assert_eq!(stale_dispatch.1, "grant_not_granted");
    home.assert_dispatch_refused(&app_token).await;
    assert!(calls.lock().await.is_empty());
    home.grant_method(&app_token, "quote").await;
    home.grant_method(&app_token, "status").await;
    for op in ["quote", "status"] {
        let (status, body) = home
            .post_json(
                THIRD_PARTY_SCHEME,
                op,
                &app_token,
                json!({"pair":"ELA/USDC"}),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{op}: {body}");
        assert_eq!(body["data"]["op"], op);
    }
    let (status, body) = home.interface_request(&app_token, "invoke").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(calls.lock().await.len(), 3);
    drop(running_v2);
    let _running_v1 = install::running_bundle_fixture(
        home.dir.path(),
        &home.registry,
        owner,
        THIRD_PARTY_SCHEME,
        TEST_CIDV1,
    )
    .await;
    // Successor-approved grants also fail if the predecessor is still served.
    home.assert_update_refused(&app_token).await;
    assert_eq!(calls.lock().await.len(), 3);
    assert_eq!(std::fs::read(manifest_path).unwrap(), manifest);
}

#[tokio::test]
async fn update_window_accepts_only_replacement_pair_and_settles_to_successor() {
    let home = RouteHome::new();
    let app_token = home.install_declaring_app();
    home.approve_scheme(TEST_CIDV1, THIRD_PARTY_SCHEME, &["quote"])
        .await;

    let successor = InstallRequest {
        bundle_cid: SECOND_CID.to_string(),
        publisher_did: "did:key:publisher".to_string(),
        scheme: THIRD_PARTY_SCHEME.to_string(),
        operations: vec!["quote".to_string(), "status".to_string()],
        asks: Vec::new(),
        rights: vec!["storage".to_string()],
    };
    install::with_store(home.dir.path(), false, |store| {
        store
            .pending
            .insert(SECOND_CID.to_string(), successor.clone());
        store
            .replacements
            .insert(SECOND_CID.to_string(), TEST_CIDV1.to_string());
        Ok(((), true))
    })
    .unwrap();

    // Before Inbox approval, a staged successor is not yet an approved bundle.
    let pending_calls = home
        .register_recording_provider(SECOND_CID, THIRD_PARTY_SCHEME)
        .await;
    let (pending_status, pending_body) = home
        .post_json(THIRD_PARTY_SCHEME, "quote", &app_token, json!({}))
        .await;
    assert_eq!(pending_status, StatusCode::FORBIDDEN, "{pending_body}");
    assert_eq!(pending_body["code"], "provider_bundle_mismatch");
    assert!(pending_calls.lock().await.is_empty());
    home.withdraw_recording_provider(SECOND_CID, THIRD_PARTY_SCHEME)
        .await;

    let step_request = serde_json::to_value(&successor).unwrap();
    let step = step_up_token_for_app_context(
        home.dir.path(),
        INBOX_CAPSULE_ID,
        &home.inbox_token,
        install::APPROVE,
        &step_request,
    );
    let approve_request = test_browser_request("localhost:61180", "null")
        .method("POST")
        .uri("/api/apps/inbox/actions")
        .header("x-elastos-home-token", &home.inbox_token)
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({
                "action_id": format!("provider-install-approve:{SECOND_CID}"),
                "step_up_token": step,
            })
            .to_string(),
        ))
        .unwrap();
    let approve_response = home.app.clone().oneshot(approve_request).await.unwrap();
    assert_eq!(approve_response.status(), StatusCode::OK);

    // During the update window, a third unrelated bundle is refused.
    let third_calls = home
        .register_recording_provider(THIRD_CID, THIRD_PARTY_SCHEME)
        .await;
    for op in ["quote", "status"] {
        let (status, body) = home
            .post_json(
                THIRD_PARTY_SCHEME,
                op,
                &app_token,
                json!({ "pair": "ELA/USDC" }),
            )
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{op}: {body}");
        assert_eq!(body["status"], "error");
        assert_eq!(body["code"], "provider_bundle_mismatch");
    }
    assert!(third_calls.lock().await.is_empty());
    home.withdraw_recording_provider(THIRD_CID, THIRD_PARTY_SCHEME)
        .await;

    // The successor bundle of the recorded replacement pair is accepted.
    let second_calls = home
        .register_recording_provider(SECOND_CID, THIRD_PARTY_SCHEME)
        .await;
    home.grant_method(&app_token, "quote").await;
    home.grant_method(&app_token, "status").await;
    for op in ["quote", "status"] {
        let (status, body) = home
            .post_json(
                THIRD_PARTY_SCHEME,
                op,
                &app_token,
                json!({ "pair": "ELA/USDC" }),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{op}: {body}");
        assert_eq!(body["status"], "ok");
    }
    assert_eq!(second_calls.lock().await.len(), 2);

    // A tampered or cross-publisher predecessor record in the pair fails closed.
    let saved_predecessor = install::with_store(home.dir.path(), false, |store| {
        let saved = store.grants[TEST_CIDV1].clone();
        store.grants.get_mut(TEST_CIDV1).unwrap().signed_approval = None;
        Ok((saved, true))
    })
    .unwrap();
    let (unsigned_status, unsigned_body) = home
        .post_json(THIRD_PARTY_SCHEME, "quote", &app_token, json!({}))
        .await;
    assert_eq!(unsigned_status, StatusCode::FORBIDDEN, "{unsigned_body}");
    assert_eq!(unsigned_body["code"], "provider_not_granted");

    install::with_store(home.dir.path(), false, |store| {
        let mut forged = saved_predecessor.clone();
        forged.request.publisher_did = "did:key:other".to_string();
        let mut event = forged.signed_approval.take().unwrap();
        event.reason = serde_json::to_string(&forged.request)?;
        forged.signed_approval = Some(install::sign_decision(home.dir.path(), event)?);
        store.grants.insert(TEST_CIDV1.to_string(), forged);
        Ok(((), true))
    })
    .unwrap();
    let (publisher_status, publisher_body) = home
        .post_json(THIRD_PARTY_SCHEME, "quote", &app_token, json!({}))
        .await;
    assert_eq!(publisher_status, StatusCode::FORBIDDEN, "{publisher_body}");
    assert_eq!(publisher_body["code"], "provider_not_granted");

    // Once the update settles, successor continues answering and predecessor is refused.
    install::with_store(home.dir.path(), false, |store| {
        store.grants.remove(TEST_CIDV1);
        store.replacements.remove(SECOND_CID);
        Ok(((), true))
    })
    .unwrap();
    let (settled_status, settled_body) = home
        .post_json(THIRD_PARTY_SCHEME, "quote", &app_token, json!({}))
        .await;
    assert_eq!(settled_status, StatusCode::OK, "{settled_body}");

    home.withdraw_recording_provider(SECOND_CID, THIRD_PARTY_SCHEME)
        .await;
    let retired_calls = home
        .register_recording_provider(TEST_CIDV1, THIRD_PARTY_SCHEME)
        .await;
    let (retired_status, retired_body) = home
        .post_json(THIRD_PARTY_SCHEME, "quote", &app_token, json!({}))
        .await;
    assert_eq!(retired_status, StatusCode::FORBIDDEN, "{retired_body}");
    assert_eq!(retired_body["code"], "provider_bundle_mismatch");
    assert!(retired_calls.lock().await.is_empty());
}

#[tokio::test]
async fn builtin_routes_unchanged() {
    let home = RouteHome::new();
    let wrong_app_token = home.install_declaring_app();

    let (unknown_op_status, unknown_op_bytes) = home
        .post_provider("chain", "unknown_op", &wrong_app_token, "null", "{}")
        .await;
    assert_eq!(unknown_op_status, StatusCode::NOT_FOUND);
    assert_eq!(
        std::str::from_utf8(&unknown_op_bytes).unwrap(),
        "Gateway provider operation not found"
    );

    // Reserved non-proxied schemes and uppercase built-in names stay on the 404 match arm.
    for reserved in ["wallet", "did", "OBJECT"] {
        let (status, bytes) = home
            .post_provider(reserved, "status", &wrong_app_token, "null", "{}")
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND, "scheme {reserved}");
        assert_eq!(
            std::str::from_utf8(&bytes).unwrap(),
            "Gateway provider not found"
        );
    }

    let (forbidden_status, forbidden_bytes) = home
        .post_provider("chain", "status", &wrong_app_token, "null", "{}")
        .await;
    assert_eq!(forbidden_status, StatusCode::FORBIDDEN);
    assert_eq!(
        std::str::from_utf8(&forbidden_bytes).unwrap(),
        "home launch token is not authorized for this provider"
    );
}

#[tokio::test]
async fn principal_mismatch_and_runtime_guards_refused() {
    let home = RouteHome::new();
    let owner_app_token = home.install_declaring_app();
    home.approve_scheme(TEST_CIDV1, THIRD_PARTY_SCHEME, &["quote"])
        .await;
    let _initial_calls = home
        .register_recording_provider(TEST_CIDV1, THIRD_PARTY_SCHEME)
        .await;
    home.grant_method(&owner_app_token, "quote").await;
    let initial_owner = ClaimOwner::Capsule {
        name: TEST_CIDV1.to_string(),
        instance: format!("bundle:{TEST_CIDV1}"),
    };
    provider_claims::unregister(&home.registry, &initial_owner, THIRD_PARTY_SCHEME)
        .await
        .unwrap();

    // Before a provider registers, a valid granted call reports 503 provider_not_running.
    let (missing_status, missing_body) = home
        .post_json(THIRD_PARTY_SCHEME, "quote", &owner_app_token, json!({}))
        .await;
    assert_eq!(
        missing_status,
        StatusCode::SERVICE_UNAVAILABLE,
        "{missing_body}"
    );
    assert_eq!(missing_body["code"], "provider_not_running");

    let calls = home
        .register_recording_provider(TEST_CIDV1, THIRD_PARTY_SCHEME)
        .await;

    // A second person on the same Home cannot exercise the owner's install grant.
    let second_person = passkey_authority_with_profile_role_credential(
        home.dir.path(),
        "Bob",
        crate::auth::RuntimePrincipalRole::Guest,
        "gateway-test-bob-passkey",
    );
    let second_token = app_token_for_authority(home.dir.path(), THIRD_PARTY_APP, &second_person);
    let (mismatch_status, mismatch_body) = home
        .post_json(THIRD_PARTY_SCHEME, "quote", &second_token, json!({}))
        .await;
    assert_eq!(mismatch_status, StatusCode::FORBIDDEN, "{mismatch_body}");
    assert_eq!(mismatch_body["code"], "provider_grant_principal_mismatch");

    // Predeclared Runtime metadata is refused before dispatch.
    let (meta_status, meta_body) = home
        .post_json(
            THIRD_PARTY_SCHEME,
            "quote",
            &owner_app_token,
            json!({ "_runtime_invocation": { "source": "spoof" } }),
        )
        .await;
    assert_eq!(meta_status, StatusCode::BAD_REQUEST, "{meta_body}");
    assert_eq!(meta_body["code"], "reserved_runtime_metadata");

    // A grant tampered on disk without a valid Home DID signature fails closed.
    install::with_store(home.dir.path(), false, |store| {
        store.grants.get_mut(TEST_CIDV1).unwrap().signed_approval = None;
        Ok(((), true))
    })
    .unwrap();
    let (unsigned_status, unsigned_body) = home
        .post_json(THIRD_PARTY_SCHEME, "quote", &owner_app_token, json!({}))
        .await;
    assert_eq!(unsigned_status, StatusCode::FORBIDDEN, "{unsigned_body}");
    assert_eq!(unsigned_body["code"], "provider_not_granted");

    assert!(calls.lock().await.is_empty());
}

#[tokio::test]
async fn ungranted_and_revoked_method_grant_refused_on_provider_route() {
    let home = RouteHome::new();
    let app_token = home.install_declaring_app();
    home.approve_scheme(TEST_CIDV1, THIRD_PARTY_SCHEME, &["quote"])
        .await;
    let calls = home
        .register_recording_provider(TEST_CIDV1, THIRD_PARTY_SCHEME)
        .await;

    // Install grant and app `asks` alone are not enough without a per-method grant.
    let (pre_status, pre_body) = home
        .post_json(
            THIRD_PARTY_SCHEME,
            "quote",
            &app_token,
            json!({ "pair": "ELA/USDC" }),
        )
        .await;
    assert_eq!(pre_status, StatusCode::FORBIDDEN, "{pre_body}");
    assert_eq!(pre_body["code"], "grant_not_granted");
    assert!(calls.lock().await.is_empty());

    let request_id = home.grant_method(&app_token, "quote").await;
    let (ok_status, _) = home
        .post_json(
            THIRD_PARTY_SCHEME,
            "quote",
            &app_token,
            json!({ "pair": "ELA/USDC" }),
        )
        .await;
    assert_eq!(ok_status, StatusCode::OK);
    assert_eq!(calls.lock().await.len(), 1);
    calls.lock().await.clear();

    // Revoking the per-method grant cuts `/api/provider/:scheme/:op` while the install grant stays active.
    let revoke_req = test_browser_request("localhost:61180", "null")
        .method("POST")
        .uri("/api/apps/inbox/actions")
        .header("x-elastos-home-token", &home.inbox_token)
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({
                "action_id": format!("provider-grant-revoke:{request_id}"),
            })
            .to_string(),
        ))
        .unwrap();
    let revoke_resp = home.app.clone().oneshot(revoke_req).await.unwrap();
    assert_eq!(revoke_resp.status(), StatusCode::OK);

    let (revoked_status, revoked_body) = home
        .post_json(
            THIRD_PARTY_SCHEME,
            "quote",
            &app_token,
            json!({ "pair": "ELA/USDC" }),
        )
        .await;
    assert_eq!(revoked_status, StatusCode::FORBIDDEN, "{revoked_body}");
    assert_eq!(revoked_body["code"], "grant_not_granted");
    assert!(calls.lock().await.is_empty());
}

#[tokio::test]
async fn provider_grants_r15_dispatch_uses_verified_snapshot_across_registry_swap() {
    use crate::api::gateway::gateway_provider_proxy as proxy;
    let home = RouteHome::new();
    let token = home.install_declaring_app();
    home.approve_scheme(TEST_CIDV1, THIRD_PARTY_SCHEME, &["quote"])
        .await;
    let old_calls = home
        .register_recording_provider(TEST_CIDV1, THIRD_PARTY_SCHEME)
        .await;
    home.grant_method(&token, "quote").await;
    let authorized = crate::provider_grants::authorize_provider_route(
        home.dir.path(),
        Some(&home.registry),
        &home.owner.principal_id,
        THIRD_PARTY_APP,
        THIRD_PARTY_SCHEME,
        "quote",
    )
    .await
    .unwrap();
    let (verified, resume) = proxy::pause_provider_dispatch_for_test(home.dir.path());
    let state = home.state.clone();
    let principal = home.owner.principal_id.clone();
    let dispatch = tokio::spawn(async move {
        proxy::dispatch_third_party_provider(
            &state,
            &principal,
            &authorized,
            proxy::ThirdPartyDispatchInput::Value(&json!({"pair":"ELA/USDC"})),
        )
        .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), verified.notified())
        .await
        .unwrap();
    let owner = provider_claims::claim_owner(&home.registry, THIRD_PARTY_SCHEME)
        .await
        .unwrap();
    let (provider, new_calls) = RecordingProvider::new(THIRD_PARTY_SCHEME);
    provider_claims::register_capsule(&home.registry, &owner, provider)
        .await
        .unwrap();
    let _successor = install::running_bundle_fixture(
        home.dir.path(),
        &home.registry,
        owner,
        THIRD_PARTY_SCHEME,
        SECOND_CID,
    )
    .await;
    resume.notify_one();
    assert!(dispatch.await.unwrap().is_ok());
    assert_eq!(old_calls.lock().await.len(), 1);
    assert!(
        new_calls.lock().await.is_empty(),
        "v1 grant dispatched on v2"
    );
}
