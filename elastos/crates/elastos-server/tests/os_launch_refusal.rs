//! An agent launch that names a requirement is refused when this build cannot
//! check the launch closure. The integration target is compiled only for that
//! build, and only with the agents feature, so the row cannot pass by returning early.
#![cfg(all(
    any(not(unix), elastos_unsupported_os_check),
    feature = "prototype-agents"
))]

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::routing::post;
use axum::Extension;
use elastos_common::{elastos_bus_v1_wit_sha256, ELASTOS_BUS_V1_CONTRACT};
use elastos_runtime::primitives::audit::AuditLog;
use elastos_server::{api::routes::launch_capsule, runtime::Runtime};
use elastos_storage::providers::LocalFSProvider;
use tower::ServiceExt;

const AGENT_LAUNCH_REQUIREMENTS_UNCHECKED: &str =
    "agent launch requirements cannot be checked on this operating system";
const CID_A: &str = "bafybeibc5wcwbtdmjt7qbwbi2rfqvfcfzumivqsoct2ekdqeec2yodqy7q";

#[tokio::test]
async fn an_agent_launch_with_requirements_is_an_os_refusal() {
    let temp = tempfile::tempdir().unwrap();
    let storage = Arc::new(
        LocalFSProvider::new(temp.path().to_path_buf())
            .await
            .unwrap(),
    );
    let runtime = Runtime::with_providers_and_component(storage, Vec::new(), None);
    let folder = temp.path().join("host");
    std::fs::create_dir(&folder).unwrap();
    let mut manifest: serde_json::Value =
        serde_json::from_str(&component_manifest_json("http-closure")).unwrap();
    manifest["requires"] = serde_json::json!([{
        "name": "missing-dep",
        "kind": "capsule",
        "cid": CID_A
    }]);
    std::fs::write(
        folder.join("capsule.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    std::fs::write(
        folder.join(manifest["entrypoint"].as_str().unwrap()),
        quiet_component(),
    )
    .unwrap();
    let runtime = Arc::new(runtime);
    let app = axum::Router::new()
        .route("/api/capsules", post(launch_capsule))
        .layer(Extension(Some(temp.path().to_owned())))
        .layer(Extension(Arc::new(AuditLog::new())))
        .layer(Extension(runtime.clone()));
    let request = Request::builder()
        .method("POST")
        .uri("/api/capsules")
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({
                "path": folder,
                "agent_id": "agent:v2:0123456789abcdef0123456789abcdef"
            })
            .to_string(),
        ))
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let text = String::from_utf8(
        axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(text.contains(AGENT_LAUNCH_REQUIREMENTS_UNCHECKED), "{text}");
    assert!(runtime.list_capsules().await.is_empty());
}

/// A component with one empty `run`, as bytes.
fn quiet_component() -> Vec<u8> {
    wat::parse_str(
        r#"(component
          (import "elastos:bus/types@1.0.0" (instance $types
            (type $error (variant
              (case "denied" string) (case "not-found" string) (case "invalid" string)
              (case "unavailable" string) (case "timeout" string) (case "internal" string)))
            (export "bus-error" (type (eq $error)))))
          (alias export $types "bus-error" (type $bus-error))
          (core module $m
            (memory (export "memory") 1)
            (func (export "run") (result i32) (i32.const 0)))
          (core instance $i (instantiate $m))
          (func $run (result (result (error $bus-error)))
            (canon lift (core func $i "run") (memory $i "memory")))
          (instance $lifecycle (export "run" (func $run)))
          (export "elastos:bus/lifecycle@1.0.0" (instance $lifecycle)))"#,
    )
    .expect("component text")
}

fn component_manifest_json(name: &str) -> String {
    format!(
        r#"{{
            "schema": "elastos.capsule/v1",
            "version": "0.1.0",
            "name": "{name}",
            "role": "app",
            "type": "wasm",
            "runtime_abi": "elastos.component/v1",
            "bus_contract": "{}",
            "wit_world_sha256": "{}",
            "execution": "component",
            "projections": ["cli"],
            "entrypoint": "app.component.wasm"
        }}"#,
        ELASTOS_BUS_V1_CONTRACT,
        elastos_bus_v1_wit_sha256()
    )
}
