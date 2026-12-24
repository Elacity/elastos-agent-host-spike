//! NS-1. Check public admission, dispatch and signed grants together.
use elastos_common::localhost::{
    canonicalize_resource_uri, is_system_only_backend_resource, parse_local_service_uri,
    rooted_localhost_fs_path, ALL_ROOTS,
};
use elastos_runtime::{
    capability::{
        Action, CapabilityManager, CapabilityStore, CapabilityToken, ResourceId, TokenConstraints,
    },
    primitives::{audit::AuditLog, metrics::MetricsManager},
    provider::{
        Provider, ProviderError, ProviderRegistry, ResourceAction, ResourceRequest,
        ResourceResponse,
    },
};
use elastos_server::bundle_admission::{admit_bundle_manifest, AdmittedBundle, BundleRefusal};
use serde_json::json;
use std::sync::Arc;

struct Endpoint(&'static str);

#[async_trait::async_trait]
impl Provider for Endpoint {
    fn name(&self) -> &'static str {
        self.0
    }
    fn schemes(&self) -> Vec<&'static str> {
        vec![self.0]
    }
    async fn handle(&self, request: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Ok(ResourceResponse::Data(
            format!("{}:{}", self.0, request.path).into_bytes(),
        ))
    }
}

async fn read(registry: &ProviderRegistry, uri: &str, expected: &str) {
    let reply = registry
        .route(uri, "app", ResourceAction::Read, None)
        .await
        .unwrap();
    assert!(
        matches!(reply, ResourceResponse::Data(bytes) if bytes == expected.as_bytes()),
        "{uri}"
    );
}

fn admit(claim: Option<&str>, ask: &str) -> Result<AdmittedBundle, BundleRefusal> {
    let mut manifest = json!({
        "schema":"elastos.capsule/v1", "name":"demo", "version":"0.1.0", "entrypoint":"demo.wasm",
        "asks":[{"resource":ask, "actions":["read"]}]
    });
    let fields = if let Some(resource) = claim {
        json!({"role":"provider", "type":"native-provider", "execution":"native-provider",
            "runtime_abi":"elastos.provider-stdio/v1", "provides":resource,
            "authority":{"reason":"Read a demo file", "audit_events":["demo.read"],
            "capabilities":[{"resource":resource, "actions":["read"], "operations":["get"]}]}})
    } else {
        json!({"role":"app", "type":"wasm", "execution":"component",
            "runtime_abi":"elastos.component/v1", "bus_contract":elastos_common::ELASTOS_BUS_V2_CONTRACT,
            "wit_world_sha256":elastos_common::elastos_bus_v2_wit_sha256()})
    };
    manifest
        .as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("capsule.json"), manifest.to_string()).unwrap();
    std::fs::write(dir.path().join("demo.wasm"), b"demo").unwrap();
    admit_bundle_manifest(&elastos_bundle_identity::checked_bundle(dir.path()).unwrap())
}

#[tokio::test]
async fn ns1_local_services_and_saved_grants_work_in_both_directions() {
    let did: elastos_common::CapsuleManifest = serde_json::from_str(include_str!(
        "../../../../capsules/did-provider/capsule.json"
    ))
    .unwrap();
    did.validate().unwrap();
    assert_eq!(did.provides.as_deref(), Some("localhost://did/*"));
    let registry = ProviderRegistry::new();
    registry
        .register_sub_provider("did", Arc::new(Endpoint("did")))
        .await
        .unwrap();
    let app = admit(None, "localhost://demo-service/*").unwrap();
    let ask = &app.surface.needs[0].resource;
    assert_eq!(ask, "localhost://demo-service/*");
    for claim in ["elastos://demo-service/*", "localhost://demo-service/*"] {
        let provider = admit(Some(claim), "localhost://other-service/*").unwrap();
        let provided = provider.surface.provides.unwrap();
        assert_eq!(provided, claim);
        assert_eq!(canonicalize_resource_uri(&provided).as_ref(), ask.as_str());
    }
    registry
        .register("capsule:demo", Arc::new(Endpoint("demo-service")), false)
        .await
        .unwrap();
    let manager = CapabilityManager::new(
        Arc::new(CapabilityStore::new()),
        Arc::new(AuditLog::new()),
        Arc::new(MetricsManager::new()),
    );
    let home = tempfile::tempdir().unwrap();
    let file = home.path().join("grant");
    for (old, new) in [("elastos", "localhost"), ("localhost", "elastos")] {
        for service in ["did", "demo-service"] {
            let uri = format!("{new}://{service}/get");
            let pattern = if service == "did" {
                did.provides.as_deref().unwrap()
            } else {
                ask.as_str()
            };
            let grant = pattern.replacen("localhost", old, 1);
            let token = manager.grant(
                "app",
                ResourceId::new(&grant),
                Action::Read,
                TokenConstraints::default(),
                None,
            );
            std::fs::write(&file, token.to_base64().unwrap()).unwrap();
            let saved =
                CapabilityToken::from_base64(&std::fs::read_to_string(&file).unwrap()).unwrap();
            assert_eq!(saved.resource().as_str(), grant);
            manager
                .validate(&saved, "app", Action::Read, &ResourceId::new(&uri), None)
                .await
                .unwrap();
            read(&registry, &uri, &format!("{service}:get")).await;
            let other = ResourceId::new(format!("{new}://{service}s/get"));
            assert!(matches!(
                manager
                    .validate(&saved, "app", Action::Read, &other, None)
                    .await,
                Err(elastos_runtime::capability::manager::ValidationError::WrongResource { .. })
            ));
            assert!(rooted_localhost_fs_path(home.path(), &uri).is_none());
            for broad in ["elastos://*", "localhost://*"] {
                assert!(!ResourceId::new(&uri).matches(&ResourceId::new(broad)));
            }
        }
    }
}

#[tokio::test]
async fn ns1_roots_stay_with_files_and_mounted_views() {
    let registry = ProviderRegistry::new();
    for name in ["localhost", "webspace"] {
        registry
            .register("builtin", Arc::new(Endpoint(name)), false)
            .await
            .unwrap();
    }
    for root in ALL_ROOTS {
        let path = format!("{root}/Notes: 🦀");
        let uri = format!("localhost://{path}");
        let route = if *root == "WebSpaces" {
            "webspace"
        } else {
            "localhost"
        };
        read(&registry, &uri, &format!("{route}:{path}")).await;
        assert!(parse_local_service_uri(&uri).is_none());
        for scheme in ["localhost", "elastos"] {
            let claim = format!("{scheme}://{}/*", root.to_ascii_lowercase());
            assert_eq!(
                admit(Some(&claim), "elastos://other").unwrap_err(),
                BundleRefusal::ManifestInvalid(format!("provides {claim:?} names a Home folder"))
            );
        }
    }
}

#[tokio::test]
async fn ns1_peer_names_and_content_addresses_stay_remote() {
    let registry = ProviderRegistry::new();
    registry
        .register("builtin", Arc::new(Endpoint("elastos")), false)
        .await
        .unwrap();
    for path in [
        "chain/status",
        "peer/open",
        "carrier/send",
        "content/asset",
        "availability/list",
        "exit:1/open_stream",
        "bafkreiexeojjebb246sivqmgnpofipuzhepe3t5c656s34piqcdkr5doxa",
    ] {
        let remote = format!("elastos://{path}");
        let local = format!("localhost://{path}");
        assert_eq!(canonicalize_resource_uri(&remote).as_ref(), remote.as_str());
        read(&registry, &remote, &format!("elastos:{path}")).await;
        assert!(
            matches!(registry.route(&local, "app", ResourceAction::Read, None).await,
            Err(ProviderError::InvalidUri(bad)) if bad == local)
        );
        assert!(!ResourceId::new(local).matches(&ResourceId::new(remote)));
    }
    // Exit's local operation has an alias. A remote offer requires the wire name.
    assert_eq!(
        exit_provider::validate_carrier_service("elastos://exit/open_stream"),
        Ok(())
    );
    assert_eq!(
        exit_provider::validate_carrier_service("localhost://exit/open_stream"),
        Err("remote Carrier Exit carrier_service must use elastos://".into())
    );
}

#[test]
fn ns1_runtime_backends_stay_private() {
    for scheme in ["elastos", "localhost"] {
        for path in [
            "ipfs/add",
            "net/*",
            "exit/open_stream",
            "gateway/raw",
            "/./NeT?x",
            "IPFS#x",
        ] {
            assert!(is_system_only_backend_resource(&format!(
                "{scheme}://{path}"
            )));
        }
        for path in ["nets/list", "netApp/get", "content/asset"] {
            assert!(!is_system_only_backend_resource(&format!(
                "{scheme}://{path}"
            )));
        }
    }
}
