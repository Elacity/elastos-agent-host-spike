use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

use async_trait::async_trait;
use elastos_runtime::auth::{AuthSessionGrantV1, PasskeyWebAuthnBinding, ProofBinding};
use elastos_runtime::provider::{
    Provider, ProviderError, ProviderRegistry, ResourceRequest, ResourceResponse,
};
use elastos_runtime::signature::{generate_keypair, SigningKey};
use serde_json::{json, Value};
use sha2::Digest;
use tokio::sync::Mutex as TokioMutex;

const ADAPTER_ID: &str = "browser-vm-joined";

struct JoinedLaunchRecorder {
    calls: TokioMutex<Vec<Value>>,
}

#[async_trait]
impl Provider for JoinedLaunchRecorder {
    fn name(&self) -> &'static str {
        "capsule-provider"
    }

    fn schemes(&self) -> Vec<&'static str> {
        vec!["browser-engine"]
    }

    async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("raw only".into()))
    }

    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        self.calls.lock().await.push(request.clone());
        if request["op"] == "launch" {
            return Ok(json!({
                "status": "error",
                "code": "engine_process_unavailable",
                "message": "joined launch captured"
            }));
        }
        engine_fixture_response(request)
    }
}

fn engine_fixture_response(request: &Value) -> Result<Value, ProviderError> {
    assert!(request
        .get("principal_id")
        .and_then(|value| value.as_str())
        .is_some());
    if request["op"] == "readiness" {
        return Ok(json!({"status": "ok", "data": {
            "schema": "elastos.browser.engine-readiness/v1",
            "adapter_id": request["adapter_id"],
            "readiness": {"state": "ready"}
        }}));
    }
    if request["op"] == "status" && request.get("lifecycle_generation").is_some() {
        return Ok(json!({
            "status": "ok",
            "data": {
                "schema": "elastos.browser.engine.launch-reconciliation/v1",
                "state": "did_not_act",
                "lifecycle_generation": request["lifecycle_generation"],
                "stream_id": request["stream_id"],
                "effects": {"page_acquired": false, "vm_acquired": false}
            }
        }));
    }
    let mut response = json!({
        "status": "ok",
        "data": {
            "provider": "browser-engine-adapter",
            "protocol_version": "2.1",
            "status": "configured",
            "direct_network": false,
            "wallet_injection": false,
            "adapter_count": 0,
            "adapters": []
        }
    });
    if request["op"] == "status" && request.get("lifecycle_generation").is_none() {
        response["data"]["adapters"] = json!([{
            "id": ADAPTER_ID,
            "engine": "chromium_microvm",
            "default": true,
            "backing_substrate": "local_microvm",
            "supported_display_modes": ["webrtc_remote_display"],
            "supported_guarantee_levels": ["mechanism_microvm"],
            "network_mode": "runtime_net_only",
            "direct_network": false,
            "wallet_injection": false
        }]);
        response["data"]["adapter_count"] = json!(1);
    }
    Ok(response)
}

struct JoinedNetProvider;

#[async_trait]
impl Provider for JoinedNetProvider {
    async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider(
            "mock net provider only supports raw requests".into(),
        ))
    }

    fn schemes(&self) -> Vec<&'static str> {
        vec!["net"]
    }

    fn name(&self) -> &'static str {
        "mock-net"
    }

    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        assert!(request
            .get("principal_id")
            .and_then(|value| value.as_str())
            .is_some());
        if request.get("op").and_then(|value| value.as_str()) == Some("status") {
            return Ok(json!({
                "status": "ok",
                "data": {
                    "provider": "net-provider",
                    "status": "fail_closed",
                    "direct_network": false,
                    "operations": ["resolve", "connect", "stream", "http"],
                    "exit_count": 0
                }
            }));
        }
        let operation = request
            .get("op")
            .and_then(|value| value.as_str())
            .unwrap_or("request");
        Ok(json!({
            "status": "error",
            "code": "exit_unavailable",
            "message": format!("No Browser Exit provider is configured for {operation}; net-provider refuses direct host networking")
        }))
    }
}

struct JoinedExitProvider {
    stream_id: String,
}

#[async_trait]
impl Provider for JoinedExitProvider {
    async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider(
            "mock attached exit provider only supports raw requests".into(),
        ))
    }

    fn schemes(&self) -> Vec<&'static str> {
        vec!["exit"]
    }

    fn name(&self) -> &'static str {
        "mock-attached-exit"
    }

    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        assert!(request
            .get("principal_id")
            .and_then(|value| value.as_str())
            .is_some());
        if request.get("op").and_then(|value| value.as_str()) == Some("open_stream") {
            let stream_id = request
                .get("stream_nonce")
                .and_then(|value| value.as_str())
                .filter(|value| {
                    !value.is_empty()
                        && value.bytes().all(|byte| {
                            byte.is_ascii_alphanumeric() || matches!(byte, b':' | b'-' | b'_')
                        })
                })
                .map(|nonce| format!("{}:{nonce}", self.stream_id))
                .unwrap_or_else(|| self.stream_id.clone());
            return Ok(json!({
                "status": "ok",
                "data": {
                    "schema": "elastos.exit.stream-session/v1",
                    "backend": "mock-attached-exit",
                    "stream_id": stream_id,
                    "target": request.get("target").cloned().unwrap_or_else(|| json!("")),
                    "scheme": "tls",
                    "host": "glidefinance.io",
                    "engine_owns_tls": true,
                    "state": "reserved",
                    "byte_transport": "adapter_ipc",
                    "adapter_ipc": {
                        "schema": "elastos.adapter-ipc/v1",
                        "kind": "unix_socket",
                        "path": "/tmp/elastos-browser-stream.sock",
                        "stream_id": stream_id
                    },
                    "relay_ipc": null_relay()
                }
            }));
        }
        Ok(json!({
            "status": "ok",
            "data": {
                "provider": "exit-provider",
                "status": "ready",
                "direct_network": false,
                "operations": ["open_stream"],
                "backend_count": 1
            }
        }))
    }
}

fn null_relay() -> Value {
    Value::Null
}

fn attached_stream_id(cache_dir: &std::path::Path) -> String {
    let digest = sha2::Sha256::digest(cache_dir.to_string_lossy().as_bytes());
    format!("stream:mock-attached-exit:{}", hex::encode(&digest[..4]))
}

fn file_sha(path: &std::path::Path) -> String {
    hex::encode(sha2::Sha256::digest(std::fs::read(path).unwrap()))
}

fn recorded_operations(calls: &[Value]) -> String {
    let mut counts = std::collections::BTreeMap::<&str, usize>::new();
    for call in calls {
        let name = call.get("op").and_then(Value::as_str).unwrap_or("unknown");
        *counts.entry(name).or_default() += 1;
    }
    counts
        .into_iter()
        .map(|(name, count)| format!("{name} {count}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn write_adapter_config(data: &std::path::Path) {
    std::fs::create_dir_all(data.join("config")).unwrap();
    std::fs::write(
        data.join("config/browser-engine-adapter.json"),
        serde_json::to_vec(&json!({"adapters": [{
            "id": ADAPTER_ID,
            "kind": "chromium_microvm",
            "supervisor": {
                "program": data.join("bin/browser-vm-engine-supervisor"),
                "env": {
                    "ELASTOS_BROWSER_VM_CONTROL_LAUNCHER": data.join("bin/browser-vz-engine-supervisor"),
                    "ELASTOS_BROWSER_VM_DATA_DIR": data
                }
            }
        }]})).unwrap(),
    )
    .unwrap();
}

fn write_vz_transport_config(root: &std::path::Path) {
    std::fs::create_dir_all(root.join("config")).unwrap();
    let path = root.join("config/browser-vz-vsock-transport.json");
    std::fs::write(
        &path,
        serde_json::to_vec(&json!({
            "schema": "elastos.browser.vz-transport-config/v1",
            "enabled": true,
            "turn_listen_host": "127.0.0.1",
            "turn_advertised_host": "127.0.0.1",
            "turn_relay_host": "127.0.0.1",
            "turn_port_start": 43000,
            "turn_port_end": 43031,
            "turn_relay_port_start": 43100,
            "turn_relay_port_end": 43227,
            "turn_relay_block_size": 8,
            "guest_turn_host": "127.0.0.1",
            "guest_turn_port": 3478,
            "bootstrap_vsock_port": 19090,
            "egress_vsock_port": 19091,
            "media_vsock_port": 19093,
            "ttl_secs": 300
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
}

struct JoinedAuthority {
    principal_id: String,
    proof_binding_id: String,
}

fn passkey_authority(data_dir: &std::path::Path, display_name: &str) -> JoinedAuthority {
    std::fs::set_permissions(data_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let now = crate::auth::now_ts();
    let rp_id = "example.com";
    let credential_id = "gateway-test-passkey";
    let binding = ProofBinding::passkey_webauthn(PasskeyWebAuthnBinding {
        credential_id: credential_id.to_string(),
        public_key: "gateway-test-public-key".to_string(),
        sign_count: 1,
        user_verified: true,
        origin: "https://example.com".to_string(),
        rp_id: rp_id.to_string(),
        created_at: now,
        last_used_at: now,
        revoked_at: None,
    });
    let principal_id = crate::auth::passkey_credential_principal_id(rp_id, credential_id).unwrap();
    let principal = crate::auth::upsert_principal_for_binding_as_role_named(
        data_dir,
        binding,
        principal_id,
        crate::auth::RuntimePrincipalRole::Admin,
        Some(display_name),
        now,
    )
    .unwrap();
    let grant = AuthSessionGrantV1 {
        principal_did: None,
        schema: AuthSessionGrantV1::SCHEMA.to_string(),
        grant_id: format!("grant:{}", super::gateway_home_token::uuid_like_token()),
        session_id: format!("auth:{}", super::gateway_home_token::uuid_like_token()),
        principal_id: principal.principal_id.clone(),
        proof_binding_id: principal.proof_binding_id.clone(),
        issued_at: now,
        expires_at: now + 12 * 60 * 60,
        apps: vec![
            super::HOME_CAPSULE_ID.to_string(),
            super::PEOPLE_CAPSULE_ID.to_string(),
            super::SYSTEM_CAPSULE_ID.to_string(),
        ],
    };
    crate::auth::store_session_grant(data_dir, grant).unwrap();
    JoinedAuthority {
        principal_id: principal.principal_id,
        proof_binding_id: principal.proof_binding_id,
    }
}

fn app_token(data_dir: &std::path::Path, authority: &JoinedAuthority) -> String {
    let now = crate::auth::now_ts();
    let grant = AuthSessionGrantV1 {
        principal_did: None,
        schema: AuthSessionGrantV1::SCHEMA.to_string(),
        grant_id: format!("grant:{}", super::gateway_home_token::uuid_like_token()),
        session_id: format!("auth:{}", super::gateway_home_token::uuid_like_token()),
        principal_id: authority.principal_id.clone(),
        proof_binding_id: authority.proof_binding_id.clone(),
        issued_at: now,
        expires_at: now + 12 * 60 * 60,
        apps: vec![super::BROWSER_CAPSULE_ID.to_string()],
    };
    crate::auth::store_session_grant(data_dir, grant.clone()).unwrap();
    super::gateway_home_token::issue_home_launch_token_for_auth_grant(
        data_dir,
        super::BROWSER_CAPSULE_ID,
        &grant,
    )
    .unwrap()
}

fn granted_browser_internet(data: &std::path::Path) -> Arc<super::BrowserInternetService> {
    let Some(owner) = crate::auth::list_passkey_principals(data)
        .unwrap()
        .into_iter()
        .find(crate::auth::is_admin)
    else {
        return Arc::new(super::BrowserInternetService::default());
    };
    super::gateway_browser_internet::granted_fixture(
        data,
        &owner.principal_id,
        &owner.proof_binding_id,
    )
}

async fn attached_state(data: &std::path::Path) -> super::GatewayState {
    let registry = Arc::new(ProviderRegistry::new());
    registry
        .register_sub_provider("net", Arc::new(JoinedNetProvider))
        .await
        .unwrap();
    registry
        .register_sub_provider(
            "exit",
            Arc::new(JoinedExitProvider {
                stream_id: attached_stream_id(data),
            }),
        )
        .await
        .unwrap();
    registry
        .register_sub_provider("browser-engine", Arc::new(JoinedNetProvider))
        .await
        .unwrap();
    super::GatewayState {
        provider_registry: Some(registry),
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        carrier_endpoint: None,
        collaboration_discovery_service: None,
        browser_internet: granted_browser_internet(data),
        walletconnect: Default::default(),
        identity_manager: Arc::new(std::sync::OnceLock::new()),
        cache_dir: data.to_path_buf(),
        data_dir: data.to_path_buf(),
    }
}

fn configured_network(
    trusted_signing_key: &SigningKey,
    network_id: &str,
) -> crate::collaboration_network::VerifiedCollaborationNetworkProfile {
    let signer_did = crate::crypto::encode_signing_key_did(trusted_signing_key);
    let payload = crate::collaboration_network::CollaborationNetworkProfile {
        schema: crate::collaboration_network::COLLABORATION_NETWORK_PROFILE_SCHEMA.to_string(),
        network_id: network_id.to_string(),
        revision: 1,
        previous_profile_sha256: None,
        signer_did: signer_did.clone(),
        bootstrap_peers: Vec::new(),
        default_conversation: None,
    };
    let payload_bytes =
        crate::collaboration_network::canonical_collaboration_network_profile_payload_bytes(
            &payload,
        )
        .unwrap();
    let (signature, envelope_signer_did) = crate::crypto::domain_separated_sign(
        trusted_signing_key,
        crate::collaboration_network::COLLABORATION_NETWORK_PROFILE_SIGNATURE_DOMAIN,
        &payload_bytes,
    );
    let bytes = serde_json::to_vec(
        &serde_json::to_value(
            crate::collaboration_network::SignedCollaborationNetworkProfile {
                payload,
                signature,
                signer_did: envelope_signer_did,
            },
        )
        .unwrap(),
    )
    .unwrap();
    match crate::collaboration_network::validate_collaboration_network_profile(
        Some(&bytes),
        network_id,
        &[signer_did],
        None,
    )
    .unwrap()
    {
        crate::collaboration_network::CollaborationNetworkProfileMode::Configured(profile) => {
            profile
        }
        crate::collaboration_network::CollaborationNetworkProfileMode::Isolated => {
            panic!("configured discovery profile expected")
        }
    }
}

async fn remote_launch(data: &std::path::Path, registry: Arc<ProviderRegistry>) {
    let endpoint = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .crypto_provider(crate::tls_provider::process_provider())
        .bind()
        .await
        .unwrap();
    let (trusted, _) = generate_keypair();
    let network = configured_network(&trusted, "joined-launch");
    let now = super::now_ts();
    let grant = crate::carrier::BrowserEngineGrant {
        provider_principal_id: "provider".into(),
        requester_principal_id: "consumer".into(),
        requester_endpoint: iroh::SecretKey::from_bytes(&[45; 32]).public(),
        grant_id: "grant:joined-launch".into(),
        revision: now,
        expires_at: now.saturating_add(3600),
        execution_allowed: true,
    };
    let generation = format!("sha256:{}", "d".repeat(64));
    let digest = |label: &str| hex::encode(sha2::Sha256::digest(format!("{generation}\n{label}")));
    let page_id = format!("page:vz-{}", digest("page"));
    let vm_id = format!("browser-vm-{}", digest("vm"));
    let prepare = json!({
        "op": "prepare_launch",
        "adapter_id": ADAPTER_ID,
        "principal_id": grant.requester_principal_id,
        "grant_id": grant.grant_id,
        "lifecycle_generation": generation,
        "page_id": page_id,
        "vm_id": vm_id,
        "profile_key": elastos_common::browser_profile_key_from_value(&grant.requester_principal_id),
        "stream_id": "stream:joined-remote",
        "target": "tls://example.com:443",
        "url": "https://example.com/",
        "viewport": {"width": 1280, "height": 720},
        "display_mode": "webrtc_remote_display",
        "guarantee_level": "mechanism_microvm"
    });
    let call = |request: Value| {
        let data = data.to_owned();
        let registry = registry.clone();
        let endpoint = endpoint.clone();
        let network = network.clone();
        let grant = grant.clone();
        async move {
            super::gateway_browser::gateway_browser_remote::invoke(
                &data,
                registry,
                endpoint,
                grant.requester_endpoint,
                network,
                Some(grant),
                &request,
            )
            .await
        }
    };
    let prepared = call(prepare).await.expect("remote prepare");
    assert_eq!(prepared["status"], "ok", "{prepared}");
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        call(json!({
            "op": "launch",
            "principal_id": grant.requester_principal_id,
            "grant_id": grant.grant_id,
            "page_id": page_id,
            "lifecycle_generation": generation
        })),
    )
    .await
    .expect("remote launch worker")
    .expect("remote launch");
    endpoint.close().await;
}

/// Keeps the Runtime stream listeners bound until the gate has forwarded both launches.
pub struct JoinedLaunchKeepalive {
    _runtime: tokio::runtime::Runtime,
    _state: super::GatewayState,
}

/// Drives the production remote and local Browser open paths and records both launches.
pub fn joined_gateway_launch_requests() -> JoinedLaunchKeepalive {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let state = runtime.block_on(joined_gateway_launch_requests_async());
    JoinedLaunchKeepalive {
        _runtime: runtime,
        _state: state,
    }
}

async fn joined_gateway_launch_requests_async() -> super::GatewayState {
    let data = std::path::PathBuf::from(std::env::var("ELASTOS_TEST_JOINED_DATA").unwrap());
    let out = std::path::PathBuf::from(std::env::var("ELASTOS_TEST_JOINED_OUT").unwrap());
    std::fs::create_dir_all(&data).unwrap();
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
    write_adapter_config(&data);
    write_vz_transport_config(&data);
    let owner = passkey_authority(&data, "joined-launch");
    let token = app_token(&data, &owner);
    let mut headers = axum::http::HeaderMap::new();
    headers.insert(
        "host",
        axum::http::HeaderValue::from_static("localhost:61180"),
    );
    headers.insert("origin", axum::http::HeaderValue::from_static("null"));
    headers.insert(
        "x-elastos-home-token",
        axum::http::HeaderValue::from_str(&token).unwrap(),
    );
    let authority = super::gateway_home_token::require_runtime_wallet_authority(
        &data,
        &headers,
        &[super::BROWSER_CAPSULE_ID],
    )
    .unwrap();
    let state = attached_state(&data).await;
    // Sign the image after any capsule rewrite so local_microvm admission
    // still matches the installed release.
    crate::setup::install_signed_browser_vm_image_files(&data);
    crate::setup::discard_process_admission_cache();
    let registry = state.provider_registry.as_ref().unwrap().clone();
    registry
        .unregister_sub_provider("browser-engine")
        .await
        .unwrap();
    let recorder = Arc::new(JoinedLaunchRecorder {
        calls: TokioMutex::new(Vec::new()),
    });
    registry
        .register_sub_provider("browser-engine", recorder.clone())
        .await
        .unwrap();
    let platform = crate::setup::detect_platform();
    remote_launch(&data, registry).await;
    let input = serde_json::from_value(json!({
        "url": "https://example.com/",
        "adapter_id": ADAPTER_ID,
        "viewport": {"width": 1280, "height": 720},
        "display_mode": "webrtc_remote_display",
        "guarantee_level": "mechanism_microvm"
    }))
    .unwrap();
    let _opened = super::gateway_browser::execute_browser_open(
        &state,
        authority.home_launch_context(),
        authority,
        input,
        Some(token),
        Some("null".into()),
        &platform,
    )
    .await;
    let calls = recorder.calls.lock().await.clone();
    let launches: Vec<_> = calls
        .iter()
        .filter(|call| call["op"] == "launch")
        .cloned()
        .collect();
    assert_eq!(launches.len(), 2, "{}", recorded_operations(&calls));
    let kernel = file_sha(&data.join("bin/vmlinux"));
    let initrd = file_sha(&data.join("bin/initrd"));
    for launch in &launches {
        assert_eq!(launch["kernel_sha256"], kernel);
        assert_eq!(launch["initrd_sha256"], initrd);
        assert!(launch["verified_rootfs"].is_object());
    }
    std::fs::write(
        out,
        serde_json::to_vec(&json!({
            "kernel": kernel,
            "initrd": initrd,
            "remote": launches[0],
            "local": launches[1]
        }))
        .unwrap(),
    )
    .unwrap();
    state
}

#[cfg(test)]
mod operation_report {
    use super::recorded_operations;
    use serde_json::json;

    #[test]
    fn capture_report_names_operations_and_counts() {
        let secret = "disposable-transport-credential";
        let calls = vec![
            json!({"op": "status", "transport_secret": secret}),
            json!({"op": "launch", "transport_authority": {"credential": secret}}),
            json!({"op": "launch"}),
        ];
        let report = recorded_operations(&calls);
        assert_eq!(report, "launch 2, status 1");
        assert!(!report.contains(secret));
        assert!(!report.contains("transport"));
    }
}
