//! An agent launch that names a requirement is refused when this build cannot
//! check the launch closure. The module is compiled only for that build, and
//! only with the agents feature, so the row cannot pass by returning early.
#![cfg(all(
    any(not(unix), elastos_unsupported_os_check),
    feature = "prototype-agents"
))]

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::routing::post;
use axum::Extension;
use elastos_runtime::primitives::audit::AuditLog;
use tower::ServiceExt;

use super::super::{launch_capsule, AGENT_LAUNCH_REQUIREMENTS_UNCHECKED};

#[tokio::test]
async fn an_agent_launch_with_requirements_is_an_os_refusal() {
    let (runtime, temp) = crate::runtime::tests::test_runtime().await;
    let folder = temp.path().join("host");
    std::fs::create_dir(&folder).unwrap();
    let mut manifest: serde_json::Value = serde_json::from_str(
        &crate::runtime::tests::component_manifest_json("http-closure"),
    )
    .unwrap();
    manifest["requires"] = serde_json::json!([{
        "name": "missing-dep",
        "kind": "capsule",
        "cid": crate::bundle_admission::tests::CID_A
    }]);
    std::fs::write(
        folder.join("capsule.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    std::fs::write(
        folder.join(manifest["entrypoint"].as_str().unwrap()),
        crate::runtime::tests::quiet_component(),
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
