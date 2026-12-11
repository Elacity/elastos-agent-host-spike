//! Slice 6 tests for `/api/provider/:scheme/:op` on third-party schemes.

use super::*;
use crate::provider_claims::{self, ClaimOwner};
use crate::provider_install::{self as install, InstallRequest};

const THIRD_PARTY_SCHEME: &str = "example";
const THIRD_PARTY_APP: &str = "example-app";
const SECOND_CID: &str = "bafybeihdwdcefgh4dqkjv67uzcmw7ojee6xedzdetojuzjevtenxquvyku";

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
        "example-provider"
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
    registry: Arc<ProviderRegistry>,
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
        Self {
            dir,
            owner,
            inbox_token,
            app: gateway_router(state),
            registry,
        }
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
        calls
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
            "example request failed on this Runtime; the Runtime log has the cause"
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
    home.approve_scheme(SECOND_CID, THIRD_PARTY_SCHEME, &["quote"])
        .await;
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
