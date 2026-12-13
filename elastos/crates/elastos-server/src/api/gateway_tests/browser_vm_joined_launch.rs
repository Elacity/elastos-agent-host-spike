use super::home_system::configured_discovery_network_profile_for_test;
use super::*;
use crate::api::gateway::gateway_browser::gateway_browser_remote;
use elastos_runtime::signature::generate_keypair;
use sha2::Digest;
use std::os::unix::fs::PermissionsExt;

const ADAPTER_ID: &str = "browser-vm-joined";

struct JoinedLaunchRecorder {
    calls: TokioMutex<Vec<Value>>,
}

#[async_trait::async_trait]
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
            return Ok(
                json!({"status": "error", "code": "engine_process_unavailable", "message": "joined launch captured"}),
            );
        }
        let mut response = MockBrowserEngineProvider.send_raw(request).await?;
        if request["op"] == "status" && request.get("lifecycle_generation").is_none() {
            response["data"]["adapters"] = json!([{
                "id": ADAPTER_ID, "engine": "chromium_microvm", "default": true,
                "backing_substrate": "macos_vz",
                "supported_display_modes": ["webrtc_remote_display"],
                "supported_guarantee_levels": ["mechanism_microvm"],
                "network_mode": "runtime_net_only",
                "direct_network": false, "wallet_injection": false
            }]);
            response["data"]["adapter_count"] = json!(1);
        }
        Ok(response)
    }
}

fn file_sha(path: &std::path::Path) -> String {
    hex::encode(Sha256::digest(std::fs::read(path).unwrap()))
}

fn write_adapter_config(data: &std::path::Path) {
    std::fs::create_dir_all(data.join("config")).unwrap();
    std::fs::write(
        data.join("config/browser-engine-adapter.json"),
        serde_json::to_vec(&json!({"adapters": [{
            "id": ADAPTER_ID, "kind": "chromium_microvm",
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

async fn remote_launch(data: &std::path::Path, registry: Arc<ProviderRegistry>) {
    let endpoint = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .bind()
        .await
        .unwrap();
    let (trusted, _) = generate_keypair();
    let network = configured_discovery_network_profile_for_test(&trusted, "joined-launch");
    let now = now_ts();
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
    let digest = |label: &str| hex::encode(Sha256::digest(format!("{generation}\n{label}")));
    let page_id = format!("page:vz-{}", digest("page"));
    let vm_id = format!("browser-vm-{}", digest("vm"));
    let prepare = json!({
        "op": "prepare_launch", "adapter_id": ADAPTER_ID,
        "principal_id": grant.requester_principal_id, "grant_id": grant.grant_id,
        "lifecycle_generation": generation, "page_id": page_id, "vm_id": vm_id,
        "profile_key": elastos_common::browser_profile_key_from_value(&grant.requester_principal_id),
        "stream_id": "stream:joined-remote", "target": "tls://example.com:443",
        "url": "https://example.com/", "viewport": {"width": 1280, "height": 720},
        "display_mode": "webrtc_remote_display", "guarantee_level": "mechanism_microvm"
    });
    let call = |request: Value| {
        let data = data.to_owned();
        let registry = registry.clone();
        let endpoint = endpoint.clone();
        let network = network.clone();
        let grant = grant.clone();
        async move {
            gateway_browser_remote::invoke(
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
            "op": "launch", "principal_id": grant.requester_principal_id,
            "grant_id": grant.grant_id, "page_id": page_id, "lifecycle_generation": generation
        })),
    )
    .await
    .expect("remote launch worker")
    .expect("remote launch");
    endpoint.close().await;
}
#[tokio::test]
async fn joined_gateway_launch_requests() {
    let data = std::path::PathBuf::from(std::env::var("ELASTOS_TEST_JOINED_DATA").unwrap());
    let out = std::path::PathBuf::from(std::env::var("ELASTOS_TEST_JOINED_OUT").unwrap());
    std::fs::create_dir_all(&data).unwrap();
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
    crate::setup::install_signed_browser_vm_image_fixture(&data);
    write_adapter_config(&data);
    super::remote_engine::config(&data);
    let owner = passkey_authority_with_name(&data, Some("joined-launch"));
    let token = app_token_for_authority(&data, BROWSER_CAPSULE_ID, &owner);
    let authority = runtime_wallet_authority_for_app_token(&data, BROWSER_CAPSULE_ID, &token);
    let state = browser_engine_attached_test_state_with_relay(&data, None, false).await;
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
        "url": "https://example.com/", "adapter_id": ADAPTER_ID,
        "viewport": {"width": 1280, "height": 720},
        "display_mode": "webrtc_remote_display", "guarantee_level": "mechanism_microvm"
    }))
    .unwrap();
    let opened = super::super::gateway_browser::execute_browser_open(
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
    assert_eq!(launches.len(), 2, "local open {opened:?}\ncalls {calls:?}");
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
            "kernel": kernel, "initrd": initrd,
            "remote": launches[0], "local": launches[1]
        }))
        .unwrap(),
    )
    .unwrap();
}
