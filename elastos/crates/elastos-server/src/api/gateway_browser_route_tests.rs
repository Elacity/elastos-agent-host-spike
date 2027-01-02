#![cfg(unix)]

use super::browser_reconciliation::with_manual_test_clock;
use super::*;
use crate::api::gateway::gateway_browser::{
    wait_for_browser_open_job_for_owner, BrowserOpenJobSnapshot,
};

#[tokio::test]
async fn browser_internet_first_open_requires_owner_grant() {
    for updated_home in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        if updated_home {
            std::fs::create_dir_all(dir.path().join("config")).unwrap();
            std::fs::write(
                dir.path().join("config/exit-provider.json"),
                r#"{"backends":[{"id":"existing-exit","allowed_hosts":["*"]}]}"#,
            )
            .unwrap();
        }
        let authority = passkey_authority(dir.path());
        let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
        let app = gateway_router(test_state(dir.path()));
        for remote_exit_id in [None, Some("remote-exit")] {
            let response = app
                .clone()
                .oneshot(
                    test_browser_request("localhost:61180", "null")
                        .method("POST")
                        .uri("/api/apps/browser/open")
                        .header("x-elastos-home-token", &token)
                        .header(CONTENT_TYPE, "application/json")
                        .body(Body::from(
                            json!({
                                "url": "https://example.com/",
                                "display_mode": "webrtc_remote_display",
                                "guarantee_level": "mechanism_microvm",
                                "remote_exit_id": remote_exit_id,
                            })
                            .to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = response.status();
            let bytes = axum::body::to_bytes(response.into_body(), 32768)
                .await
                .unwrap();
            let body: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
            assert_eq!(body["code"], "browser_internet_grant_required");
        }
    }
}

pub(super) fn browser_open_response_consumers(
    status: StatusCode,
    body: &[u8],
) -> serde_json::Value {
    use std::io::Write;
    let mut child = std::process::Command::new("node")
        .args([
            "--input-type=module",
            "-e",
            r#"
import { readFileSync } from 'node:fs';
import { pathToFileURL } from 'node:url';
const root = process.argv[1];
const { friendlyOpenError, isAuthoritySessionError, runtimeOpenOutcome } =
  await import(pathToFileURL(`${root}/capsules/browser/browser/browser-status.js`));
const { browserOpenResponseEvidence } =
  await import(pathToFileURL(`${root}/scripts/lib/browser-open-failure.mjs`));
const { createRuntimeApi } =
  await import(pathToFileURL(`${root}/capsules/browser/browser/browser-runtime-api.js`));
const { status, body } = JSON.parse(readFileSync(0, 'utf8'));
globalThis.fetch = async () => new Response(body, { status });
let error;
try { await createRuntimeApi({}).fetchJson('/api/apps/browser/open'); }
catch (failure) { error = failure; }
console.log(JSON.stringify({
  authority: isAuthoritySessionError(error), message: friendlyOpenError(error),
  policyRefusalMessage: friendlyOpenError({ status: 403, message: "Connection policy refused the request" }),
  outcome: runtimeOpenOutcome(error),
  evidence: await browserOpenResponseEvidence({
    json: async () => JSON.parse(body), text: async () => body,
  }),
}));
"#,
        ])
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/../../.."))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(
            json!({"status": status.as_u16(), "body": std::str::from_utf8(body).unwrap()})
                .to_string()
                .as_bytes(),
        )
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn browser_test_router(data_dir: &std::path::Path) -> Router {
    gateway_router_with_api_url(test_state(data_dir), "http://localhost:61180".to_string())
}

async fn assert_recognizable_browser_launch_refusal(response: Response, body_text: &str) {
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let allow_origin = response
        .headers()
        .get("access-control-allow-origin")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let body = axum::body::to_bytes(response.into_body(), 32768)
        .await
        .unwrap();
    assert_eq!(
        std::str::from_utf8(&body).unwrap(),
        body_text,
        "browser launch refusal bytes"
    );
    assert_eq!(allow_origin.as_deref(), Some("null"), "{body_text}");
    let consumer = browser_open_response_consumers(StatusCode::FORBIDDEN, &body);
    assert_eq!(consumer["authority"], true, "{body_text}");
    assert_eq!(
        consumer["message"],
        "Browser session expired. Reopening from Home..."
    );
}

#[tokio::test]
async fn test_browser_open_expired_token_reopens_from_home_without_engine_warning() {
    let Some(log) = browser_open_route_log(
        "test_browser_open_expired_token_reopens_from_home_without_engine_warning",
    ) else {
        return;
    };
    for case in [
        "already_expired",
        "already_inactive",
        "inactive_after_admission",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let authority = passkey_authority(dir.path());
        let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
        let context =
            runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &token)
                .home_launch_context();
        let token = if case == "already_expired" {
            // Use a fixed past issue time rather than expiring one second
            // before the wall clock, which can step backwards on a VM host.
            super::super::gateway_home_token::issue_home_launch_token_at(
                dir.path(),
                &HomeLaunchContext {
                    schema: "elastos.runtime.browser-launch/v1".to_string(),
                    selected_resource: BROWSER_CAPSULE_ID.to_string(),
                    executable_actor: BROWSER_CAPSULE_ID.to_string(),
                    authority_actor: BROWSER_CAPSULE_ID.to_string(),
                },
                &context,
                0,
                super::super::gateway_home_token::LaunchExpiry::Grant,
            )
            .unwrap()
        } else {
            token
        };
        if case == "already_inactive" {
            let now = crate::auth::now_ts();
            let mut grant =
                crate::auth::load_active_session_grant(dir.path(), &context.session_id, now)
                    .unwrap();
            grant.expires_at = 0;
            crate::auth::store_session_grant(dir.path(), grant).unwrap();
            assert!(
                !crate::auth::is_auth_session_active(dir.path(), &context.session_id, 0).unwrap(),
                "already_inactive: the fixture session must be inactive before admission"
            );
        }
        let expected = if case == "already_expired" {
            "home launch token expired"
        } else {
            "home launch token auth session is not active"
        };
        let app = browser_test_router(dir.path());
        if case != "inactive_after_admission" {
            let summary = app
                .clone()
                .oneshot(
                    test_browser_request("localhost:61180", "null")
                        .method("GET")
                        .uri("/api/apps/browser/summary")
                        .header("x-elastos-home-token", &token)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_recognizable_browser_launch_refusal(summary, expected).await;
        }
        let lapse = case == "inactive_after_admission";
        let data_dir = dir.path().to_path_buf();
        let body = Body::from_stream(futures_lite::stream::unfold(
            Some((data_dir, context, lapse)),
            move |state| async move {
                let (data_dir, context, lapse) = state?;
                if lapse {
                    // Admission has accepted the active session before it
                    // polls this body. Expire it independently of later clock
                    // readings before the handler can probe the engine.
                    let now = crate::auth::now_ts();
                    let mut grant =
                        crate::auth::load_active_session_grant(&data_dir, &context.session_id, now)
                            .unwrap();
                    grant.expires_at = 0;
                    crate::auth::store_session_grant(&data_dir, grant).unwrap();
                    assert!(
                        !crate::auth::is_auth_session_active(&data_dir, &context.session_id, 0)
                            .unwrap(),
                        "inactive_after_admission: the fixture session must be inactive before JSON extraction completes"
                    );
                }
                Some((
                    Ok::<_, std::io::Error>(axum::body::Bytes::from_static(
                        br#"{"url":"https://example.com/","display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm","async_open":true}"#,
                    )),
                    None,
                ))
            },
        ));
        let response = app
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .method("POST")
                    .uri("/api/apps/browser/open")
                    .header("x-elastos-home-token", token)
                    .header(CONTENT_TYPE, "application/json")
                    .body(body)
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_recognizable_browser_launch_refusal(response, expected).await;
    }
    assert!(!String::from_utf8(log.lock().unwrap().clone())
        .unwrap()
        .contains("Browser Engine open failed"));
}

#[tokio::test]
async fn test_browser_open_missing_and_forged_tokens_stay_generic_at_the_front_door() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let context = runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &token)
        .home_launch_context();
    let mut forged = token.into_bytes();
    let last = forged.len() - 1;
    forged[last] = if forged[last] == b'A' { b'B' } else { b'A' };
    let forged = String::from_utf8(forged).unwrap();
    let expired =
        issue_expired_home_launch_token_with_context(dir.path(), BROWSER_CAPSULE_ID, &context)
            .unwrap();
    let app = browser_test_router(dir.path());
    for (uri, token) in [
        ("/api/apps/browser/open", None),
        ("/api/apps/browser/open", Some(forged.as_str())),
        ("/api/apps/browser/summary", Some("not-a-token")),
        ("/api/apps/chat-room/summary", Some(expired.as_str())),
    ] {
        let mut request = test_browser_request("localhost:61180", "null")
            .method("POST")
            .uri(uri)
            .header(CONTENT_TYPE, "application/json");
        if let Some(token) = token {
            request = request.header("x-elastos-home-token", token);
        }
        let response = app
            .clone()
            .oneshot(
                request
                    .body(Body::from(
                        r#"{"url":"https://example.com/","display_mode":"webrtc_remote_display","guarantee_level":"operator_rbi","async_open":true}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{uri}");
        assert!(
            response
                .headers()
                .get("access-control-allow-origin")
                .is_none(),
            "{uri}"
        );
        let body = axum::body::to_bytes(response.into_body(), 32768)
            .await
            .unwrap();
        assert_eq!(
            body.as_ref(),
            b"Gateway request requires an admitted host and caller",
            "{uri}"
        );
        let consumer = browser_open_response_consumers(StatusCode::FORBIDDEN, &body);
        assert_eq!(consumer["authority"], false, "{uri}");
        assert!(consumer["policyRefusalMessage"]
            .as_str()
            .is_some_and(|message| !message.is_empty()));
        assert_eq!(
            consumer["message"], consumer["policyRefusalMessage"],
            "{uri}"
        );
    }
}

#[tokio::test]
async fn test_other_app_expired_and_inactive_tokens_stay_generic_on_browser_routes() {
    for case in ["expired", "inactive"] {
        let dir = tempfile::tempdir().unwrap();
        let authority = passkey_authority(dir.path());
        let token = app_token_for_authority(dir.path(), CHAT_ROOM_CAPSULE_ID, &authority);
        let context =
            runtime_wallet_authority_for_app_token(dir.path(), CHAT_ROOM_CAPSULE_ID, &token)
                .home_launch_context();
        let token = if case == "expired" {
            issue_expired_home_launch_token_with_context(dir.path(), CHAT_ROOM_CAPSULE_ID, &context)
                .unwrap()
        } else {
            let now = crate::auth::now_ts();
            let mut grant =
                crate::auth::load_active_session_grant(dir.path(), &context.session_id, now)
                    .unwrap();
            grant.expires_at = now;
            crate::auth::store_session_grant(dir.path(), grant).unwrap();
            token
        };
        let app = browser_test_router(dir.path());
        for (method, uri) in [
            ("GET", "/api/apps/browser/summary"),
            ("POST", "/api/apps/browser/open"),
        ] {
            let mut request = test_browser_request("localhost:61180", "null")
                .method(method)
                .uri(uri)
                .header("x-elastos-home-token", &token);
            if method == "POST" {
                request = request.header(CONTENT_TYPE, "application/json");
            }
            let body = if method == "POST" {
                Body::from(
                    r#"{"url":"https://example.com/","display_mode":"webrtc_remote_display","guarantee_level":"operator_rbi","async_open":true}"#,
                )
            } else {
                Body::empty()
            };
            let response = app
                .clone()
                .oneshot(request.body(body).unwrap())
                .await
                .unwrap();
            let label = format!("{case} {method} {uri}");
            let allow_origin = response
                .headers()
                .get("access-control-allow-origin")
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned);
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{label}");
            let bytes = axum::body::to_bytes(response.into_body(), 32768)
                .await
                .unwrap();
            assert_eq!(
                bytes.as_ref(),
                b"Gateway request requires an admitted host and caller",
                "{label}"
            );
            assert!(allow_origin.is_none(), "{label}");
        }
    }
}

#[derive(Clone)]
struct BrowserOpenLogWriter(Arc<std::sync::Mutex<Vec<u8>>>);

#[tokio::test]
async fn test_browser_open_validation_errors_do_not_warn_about_engine_failure() {
    let Some(log) = browser_open_route_log(
        "test_browser_open_validation_errors_do_not_warn_about_engine_failure",
    ) else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let mut state = test_state(dir.path());
    state.browser_internet = granted_browser_internet(dir.path());
    let app = gateway_router(state);
    for mut input in [
        json!({"url":"file:///private/browser"}),
        json!({"url":"https://example.com/", "display_mode":"native_surface"}),
        json!({"url":"https://example.com/", "async_open":true, "browser_instance":"invalid"}),
    ] {
        input
            .as_object_mut()
            .unwrap()
            .entry("display_mode")
            .or_insert(json!("webrtc_remote_display"));
        input["guarantee_level"] = json!("mechanism_microvm");
        let response = app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .method("POST")
                    .uri("/api/apps/browser/open")
                    .header("x-elastos-home-token", token.clone())
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(input.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
    let captured = String::from_utf8(log.lock().unwrap().clone()).unwrap();
    assert!(
        !captured.contains("Browser Engine open failed"),
        "{captured}"
    );
}

impl std::io::Write for BrowserOpenLogWriter {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn browser_open_route_log(test: &str) -> Option<Arc<std::sync::Mutex<Vec<u8>>>> {
    // A fresh process gives spawned open jobs and the route one subscriber,
    // independent of parallel tests and tracing's cached callsite interests.
    const CHILD: &str = "ELASTOS_TEST_BROWSER_OPEN_ROUTE_LOG_CHILD";
    if std::env::var(CHILD).as_deref() != Ok(test) {
        let name = format!("{}::{test}", module_path!());
        let name = name.split_once("::").unwrap().1;
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name, "--nocapture", "--color", "never"])
            .env(CHILD, test)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed;"),
            "{stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return None;
    }
    let output = Arc::new(std::sync::Mutex::new(Vec::new()));
    let writer = BrowserOpenLogWriter(Arc::clone(&output));
    tracing::subscriber::set_global_default(
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::WARN)
            .with_ansi(false)
            .without_time()
            .with_writer(move || writer.clone())
            .finish(),
    )
    .unwrap();
    Some(output)
}

async fn browser_open_failure_log_route(
    async_open: bool,
    url: &str,
    diagnostic: &str,
    code: &str,
    log: &Arc<std::sync::Mutex<Vec<u8>>>,
) {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let (state, _, _) = browser_engine_reconciliation_test_state(
        dir.path(),
        if code == "provider_error" {
            MockDispatchedBrowserLaunchFailure::ResponseLoss
        } else {
            MockDispatchedBrowserLaunchFailure::DidNotActResourcesInUse
        },
    )
    .await;
    let app = gateway_router(state);
    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "url": url,
                        "display_mode": "webrtc_remote_display",
                        "guarantee_level": "mechanism_microvm",
                        "async_open": async_open,
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        if async_open {
            StatusCode::ACCEPTED
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        }
    );
    let body = axum::body::to_bytes(response.into_body(), 32768)
        .await
        .unwrap();
    let mut payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    if async_open {
        let status_url = payload["status_url"].as_str().unwrap().to_string();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let response = app
                .clone()
                .oneshot(
                    test_browser_request("localhost:61180", "null")
                        .uri(&status_url)
                        .header("x-elastos-home-token", token.clone())
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = response.status();
            let body = axum::body::to_bytes(response.into_body(), 32768)
                .await
                .unwrap();
            assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
            payload = serde_json::from_slice(&body).unwrap();
            if payload["status"] == "failed" {
                payload = payload["error"].take();
                break;
            }
            assert!(tokio::time::Instant::now() < deadline, "{payload}");
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }
    let captured = String::from_utf8(log.lock().unwrap().clone()).unwrap();
    let events: Vec<_> = captured
        .lines()
        .filter(|line| line.contains("Browser Engine open failed"))
        .collect();
    assert_eq!(events.len(), 1, "{captured}");
    let event = events[0];
    assert!(event.contains("WARN"), "{event}");
    assert!(event.contains("status=503"), "{event}");
    assert!(event.contains(&format!("code=\"{code}\"")), "{event}");
    assert!(event.contains(diagnostic), "{event}");
    // Assert the complete public projection, including cleanup ownership.
    assert_eq!(
        payload,
        json!({
            "schema": "elastos.browser.open-error/v1", "ok": false,
            "code": code,
            "message": if code == "provider_error" {
                "Browser Engine failed to start cleanly."
            } else {
                "Browser launch refused."
            },
            "http_status": 503,
            "outcome": {
                "schema": "elastos.browser.open-outcome/v1",
                "state": "terminal_post_effect_cleanup",
                "effects": {"page_acquired": code == "provider_error", "vm_acquired": code == "provider_error", "stream_acquired": true},
            },
        })
    );
    assert_eq!(
        browser_launch_reconciliation_obligation_count(dir.path()).await,
        0
    );
    log.lock().unwrap().clear();
}

#[tokio::test]
async fn test_browser_open_transport_failure_logs_private_diagnostic_once() {
    let Some(log) =
        browser_open_route_log("test_browser_open_transport_failure_logs_private_diagnostic_once")
    else {
        return;
    };
    for async_open in [false, true] {
        browser_open_failure_log_route(
            async_open,
            "https://response-loss.invalid/",
            "simulated browser-engine launch response loss",
            "provider_error",
            &log,
        )
        .await;
    }
}

#[tokio::test]
async fn test_browser_open_capacity_failure_logs_private_diagnostic_once() {
    let Some(log) =
        browser_open_route_log("test_browser_open_capacity_failure_logs_private_diagnostic_once")
    else {
        return;
    };
    for async_open in [false, true] {
        browser_open_failure_log_route(
            async_open,
            "https://resources-in-use.invalid/",
            "simulated Browser VM resource lease conflict",
            "resources_in_use",
            &log,
        )
        .await;
    }
}

#[derive(Default)]
struct InspectionTestProvider {
    calls: std::sync::atomic::AtomicUsize,
    delay: std::sync::atomic::AtomicBool,
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

#[async_trait::async_trait]
impl Provider for InspectionTestProvider {
    fn schemes(&self) -> Vec<&'static str> {
        vec!["browser-engine"]
    }
    fn name(&self) -> &'static str {
        "mock-browser-engine"
    }
    async fn handle(&self, request: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        MockBrowserEngineProvider.handle(request).await
    }
    async fn send_raw(
        &self,
        request: &serde_json::Value,
    ) -> Result<serde_json::Value, ProviderError> {
        if request["op"] != "inspect" {
            return MockBrowserEngineProvider.send_raw(request).await;
        }
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.delay.load(std::sync::atomic::Ordering::SeqCst) {
            self.entered.notify_one();
            self.release.notified().await;
        }
        let data = if request["request"].is_null() {
            json!({"schema":"elastos.browser.inspect-capabilities/v1", "page_id":request["page_id"],
                "formats":["accessibility_tree"], "max_nodes":512,"max_page_nodes":64,"max_snapshot_bytes":131072,
                "max_response_bytes":32768,"snapshot_ttl_ms":30000,"timeout_ms":1500})
        } else {
            json!({"schema":"elastos.browser.inspect-result/v1", "page_id":request["page_id"],
                "document_generation":"a".repeat(32),"snapshot_id":"b".repeat(32),
                "nodes":[{"ref":format!("{}:0","b".repeat(32)),"role":"button",
                    "name":"Actual Engine page content","description":"","value":null}],"next_cursor":null,"truncated":false})
        };
        Ok(json!({"status":"ok", "data":data}))
    }
}

#[tokio::test]
async fn test_browser_inspection_authorizes_launch_before_dispatch_and_rechecks_close() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority_with_name(dir.path(), Some("inspection-owner"));
    let foreign = passkey_authority_with_name_role(
        dir.path(),
        Some("inspection-foreign"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &owner);
    let other_launch = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &owner);
    let other_principal = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &foreign);
    let state = browser_engine_attached_test_state(dir.path()).await;
    let provider = Arc::new(InspectionTestProvider::default());
    let registry = state.provider_registry.as_ref().unwrap();
    registry
        .unregister_sub_provider("browser-engine")
        .await
        .unwrap();
    registry
        .register_sub_provider("browser-engine", provider.clone())
        .await
        .unwrap();
    let app = gateway_router(state);
    let opened = open_mock_browser_page_result(app.clone(), &token, "inspection authority").await;
    let page_id = opened["engine_page"]["page_id"].as_str().unwrap();
    let uri = format!("/api/apps/browser/pages/{page_id}/inspect");
    for other in [&other_launch, &other_principal] {
        for method in ["GET", "POST"] {
            let response = app
                .clone()
                .oneshot(
                    test_browser_request("localhost:61180", "null")
                        .method(method)
                        .uri(&uri)
                        .header("x-elastos-home-token", other)
                        .header(CONTENT_TYPE, "application/json")
                        .body(Body::from(
                            r#"{"schema":"elastos.browser.inspect-request/v1"}"#,
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NOT_FOUND);
        }
    }
    assert_eq!(provider.calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    let discovery = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri(&uri)
                .header("x-elastos-home-token", &token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(discovery.status(), StatusCode::OK);
    let inspected = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(&uri)
                .header("x-elastos-home-token", &token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"schema":"elastos.browser.inspect-request/v1","limit":1}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(inspected.status(), StatusCode::OK);
    let content = axum::body::to_bytes(inspected.into_body(), 32768)
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&content).contains("Actual Engine page content"));
    assert_eq!(browser_page_session_count(dir.path()).await, 1);

    provider
        .delay
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let pending = tokio::spawn(
        app.clone().oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(&uri)
                .header("x-elastos-home-token", &token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"schema":"elastos.browser.inspect-request/v1"}"#,
                ))
                .unwrap(),
        ),
    );
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        provider.entered.notified(),
    )
    .await
    .unwrap();
    let closed = app.oneshot(test_browser_request("localhost:61180", "null")
        .method("POST").uri(format!("/api/apps/browser/pages/{page_id}/close"))
        .header("x-elastos-home-token", &token).header(CONTENT_TYPE, "application/json")
        .body(Body::from(json!({"schema":"elastos.browser.close-request/v2","cleanup_id":browser_cleanup_id(&opened)}).to_string())).unwrap()).await.unwrap();
    assert_eq!(closed.status(), StatusCode::OK);
    provider.release.notify_one();
    let rejected = pending.await.unwrap().unwrap();
    assert_eq!(rejected.status(), StatusCode::CONFLICT);
    let body = axum::body::to_bytes(rejected.into_body(), 32768)
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&body).contains("inspection_owner_changed"));
    assert!(!String::from_utf8_lossy(&body).contains("Actual Engine page content"));
    assert_eq!(browser_page_session_count(dir.path()).await, 0);
}
use crate::api::browser_engine_protocol::{
    BROWSER_ENGINE_CLEANUP_BINDING_SCHEMA, BROWSER_ENGINE_PROTOCOL_VERSION,
};
use crate::api::gateway::gateway_browser::{
    browser_engine_cleanup_obligation_count, browser_launch_reconciliation_obligation_count,
    browser_lifecycle_hash, browser_page_session_count, browser_principal_has_live_sessions,
    browser_stream_cleanup_obligation_count, cleanup_stale_browser_pages,
    clear_browser_lifecycle_memory_for_restart, complete_browser_launch, reserve_browser_launch,
    set_browser_engine_cleanup_delete_failure, start_controlled_browser_lifecycle_reconciler,
    BrowserLaunchEffect, BrowserLaunchLifecycle, ACTIVE_HEARTBEAT_STALE_TTL,
};

/// The mock Engine, except that it keeps the first `op` until `release`.
struct HeldEngineProvider {
    op: &'static str,
    requests: TokioMutex<Vec<serde_json::Value>>,
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

#[async_trait::async_trait]
impl Provider for HeldEngineProvider {
    fn schemes(&self) -> Vec<&'static str> {
        vec!["browser-engine"]
    }
    fn name(&self) -> &'static str {
        "mock-browser-engine"
    }
    async fn handle(&self, request: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        MockBrowserEngineProvider.handle(request).await
    }
    async fn send_raw(
        &self,
        request: &serde_json::Value,
    ) -> Result<serde_json::Value, ProviderError> {
        if request["op"] == self.op {
            let first = {
                let mut requests = self.requests.lock().await;
                requests.push(request.clone());
                requests.len() == 1
            };
            if first {
                self.entered.notify_one();
                self.release.notified().await;
            }
        }
        MockBrowserEngineProvider.send_raw(request).await
    }
}

async fn held_engine_test_state(
    data_dir: &std::path::Path,
    op: &'static str,
) -> (GatewayState, Arc<HeldEngineProvider>) {
    let state = browser_engine_attached_test_state(data_dir).await;
    let provider = Arc::new(HeldEngineProvider {
        op,
        requests: TokioMutex::new(Vec::new()),
        entered: tokio::sync::Notify::new(),
        release: tokio::sync::Notify::new(),
    });
    let registry = state.provider_registry.as_ref().unwrap();
    registry
        .unregister_sub_provider("browser-engine")
        .await
        .unwrap();
    registry
        .register_sub_provider("browser-engine", provider.clone())
        .await
        .unwrap();
    (state, provider)
}

async fn browser_page_status_code(app: axum::Router, token: String, uri: String) -> StatusCode {
    let request = test_browser_request("localhost:61180", "null")
        .uri(uri)
        .header("x-elastos-home-token", token)
        .body(Body::empty())
        .unwrap();
    app.oneshot(request).await.unwrap().status()
}

#[tokio::test]
async fn test_browser_quick_page_status_reaches_the_engine_and_waits_for_no_full_one() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let (state, engine) = held_engine_test_state(dir.path(), "page_status").await;
    let app = gateway_router(state);
    let opened = open_mock_browser_page_result(app.clone(), &token, "quick status").await;
    let page_id = opened["engine_page"]["page_id"].as_str().unwrap();
    let uri = format!("/api/apps/browser/pages/{page_id}/status");

    let full = tokio::spawn(browser_page_status_code(
        app.clone(),
        token.clone(),
        uri.clone(),
    ));
    engine.entered.notified().await;
    let quick = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        browser_page_status_code(app.clone(), token.clone(), format!("{uri}?fast=1")),
    )
    .await
    .expect("the quick state waits for no busy page");
    assert_eq!(quick, StatusCode::OK);
    engine.release.notify_one();
    assert_eq!(full.await.unwrap(), StatusCode::OK);

    let requests = engine.requests.lock().await;
    assert_eq!(requests.len(), 2);
    assert!(requests[0].get("fast").is_none());
    assert_eq!(requests[1]["fast"], true);
}

#[tokio::test]
async fn test_browser_page_status_that_is_cut_off_leaves_the_next_one_an_answer() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let (state, engine) = held_engine_test_state(dir.path(), "page_status").await;
    let app = gateway_router(state);
    let opened = open_mock_browser_page_result(app.clone(), &token, "cut status").await;
    let page_id = opened["engine_page"]["page_id"].as_str().unwrap();
    for query in ["", "?fast=1"] {
        engine.requests.lock().await.clear();
        let uri = format!("/api/apps/browser/pages/{page_id}/status{query}");
        let cut = tokio::spawn(browser_page_status_code(
            app.clone(),
            token.clone(),
            uri.clone(),
        ));
        engine.entered.notified().await;
        cut.abort();
        assert!(cut.await.unwrap_err().is_cancelled());
        engine.release.notify_one();
        let next = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            browser_page_status_code(app.clone(), token.clone(), uri),
        )
        .await
        .expect("a request that is cut off holds no later one");
        assert_eq!(next, StatusCode::OK);
    }
}

#[tokio::test]
async fn test_browser_close_that_is_cut_off_still_ends_the_page() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let (state, engine) = held_engine_test_state(dir.path(), "close_page").await;
    let app = gateway_router(state);
    let opened = open_mock_browser_page_result(app.clone(), &token, "cut close").await;
    let page_id = opened["engine_page"]["page_id"].as_str().unwrap();
    let request = test_browser_request("localhost:61180", "null")
        .method("POST")
        .uri(format!("/api/apps/browser/pages/{page_id}/close"))
        .header("x-elastos-home-token", token.clone())
        .header(CONTENT_TYPE, "application/json")
        .body(browser_close_body(browser_cleanup_id(&opened)))
        .unwrap();
    let cut = tokio::spawn(app.clone().oneshot(request));
    engine.entered.notified().await;
    cut.abort();
    assert!(cut.await.unwrap_err().is_cancelled());
    assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 1);

    engine.release.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while browser_engine_cleanup_obligation_count(dir.path()).await != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the page ends without the tab that closed it");
    assert!(!browser_principal_has_live_sessions(dir.path(), &authority.principal_id).await);
    open_mock_browser_page_result(app, &token, "next open").await;
    assert_eq!(
        engine.requests.lock().await.len(),
        1,
        "the page was closed once"
    );
}

#[tokio::test]
async fn test_browser_close_names_the_profile_to_this_computers_engine() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let (state, engine) = held_engine_test_state(dir.path(), "close_page").await;
    engine.release.notify_one();
    let app = gateway_router(state);
    let opened = open_mock_browser_page_result(app.clone(), &token, "profile of a close").await;
    let page_id = opened["engine_page"]["page_id"].as_str().unwrap();
    let request = test_browser_request("localhost:61180", "null")
        .method("POST")
        .uri(format!("/api/apps/browser/pages/{page_id}/close"))
        .header("x-elastos-home-token", token)
        .header(CONTENT_TYPE, "application/json")
        .body(browser_close_body(browser_cleanup_id(&opened)))
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(!String::from_utf8_lossy(&body).contains("disk_path"));

    let requests = engine.requests.lock().await;
    let profile = &requests[0]["profile"];
    assert_eq!(profile["schema"], "elastos.browser.profile/v1");
    let place = std::path::Path::new(profile["disk_path"].as_str().unwrap());
    assert!(place.starts_with(dir.path()));
    assert!(place.ends_with("BrowserProfiles/default/profile.ext4"));
}

async fn open_mock_browser_page_result(
    app: axum::Router,
    token: &str,
    reason: &str,
) -> serde_json::Value {
    open_mock_browser_page_result_with_instance(app, token, reason, None).await
}

async fn open_mock_browser_page_result_with_instance(
    app: axum::Router,
    token: &str,
    reason: &str,
    browser_instance: Option<&str>,
) -> serde_json::Value {
    let mut request = json!({
        "url": "glidefinance.io",
        "reason": reason,
        "viewport": {"width": 900, "height": 520},
        "display_mode": "webrtc_remote_display",
        "guarantee_level": "mechanism_microvm"
    });
    if let Some(browser_instance) = browser_instance {
        request["browser_instance"] = json!(browser_instance);
    }
    let open = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(request.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = open.status();
    let body = axum::body::to_bytes(open.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(
        status,
        StatusCode::OK,
        "Browser open failed: {}",
        String::from_utf8_lossy(&body)
    );
    serde_json::from_slice(&body).unwrap()
}

async fn open_mock_browser_page(app: axum::Router, token: &str, reason: &str) -> String {
    let opened = open_mock_browser_page_result(app, token, reason).await;
    opened["engine_page"]["page_id"]
        .as_str()
        .unwrap()
        .to_string()
}

fn completed_browser_account_access_approval(
    context: &elastos_wallet_contract::VerifiedWalletInvocationContext,
    request_id: &str,
    grant_expires_at: u64,
) -> serde_json::Value {
    let account_id = "wallet:eip155:20:0x1111111111111111111111111111111111111111";
    let address = "0x1111111111111111111111111111111111111111";
    let payload_hash = "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    // One clock reading orders created/completed/expiry without a step
    // between the three stamps.
    let now = crate::auth::now_ts();
    let payload = json!({
        "schema": "elastos.browser.account-access-request/v1",
        "permission": "eth_accounts",
        "principal_id": context.principal_id(),
        "session_id": context.session_id(),
        "launch_id": context.launch_id(),
        "proof_binding_id": context.proof_binding_id(),
        "origin": "https://dapp.example",
        "page_url": "https://dapp.example/connect",
        "account_id": account_id,
        "requested_chain_namespace": "eip155:20",
        "chain_namespaces": ["eip155:20", "eip155:8453"],
        "address": address,
        "grant_expires_at": grant_expires_at,
        "requires_wallet_approval": true,
    });
    json!({
        "schema": "elastos.wallet.approval_request/v1",
        "request_id": request_id,
        "wallet_request_sha256": "wallet-request-sha",
        "authority_binding": "authority-binding",
        "kind": "signature",
        "status": "completed",
        "principal_id": context.principal_id(),
        "session_id": context.session_id(),
        "launch_id": context.launch_id(),
        "account_id": account_id,
        "proof_binding_id": "proof:wallet:managed",
        "chain_namespace": "eip155:20",
        "address": address,
        "proof_type": "managed_evm",
        "connector_id": null,
        "intent": "browser_account_access",
        "requested_by_actor": BROWSER_CAPSULE_ID,
        "resource": format!("elastos://wallet/account/{account_id}/permission/eth_accounts"),
        "reason": "Browser origin requests exact account access",
        "payload": payload,
        "payload_hash": payload_hash,
        "created_at": now.saturating_sub(1),
        "expires_at": now.saturating_add(600),
        "completed_at": now,
        "signed_result": {
            "schema": "elastos.browser.account-access-result/v1",
            "request_id": request_id,
            "permission": "eth_accounts",
            "principal_id": context.principal_id(),
            "session_id": context.session_id(),
            "launch_id": context.launch_id(),
            "proof_binding_id": context.proof_binding_id(),
            "origin": "https://dapp.example",
            "page_url": "https://dapp.example/connect",
            "account_id": account_id,
            "requested_chain_namespace": "eip155:20",
            "chain_namespaces": ["eip155:20", "eip155:8453"],
            "address": address,
            "grant_expires_at": grant_expires_at,
            "payload_hash": payload_hash,
        },
    })
}

fn browser_cleanup_id(opened: &serde_json::Value) -> &str {
    opened["runtime_cleanup"]["id"]
        .as_str()
        .expect("Browser open cleanup identifier")
}

fn browser_close_body(cleanup_id: &str) -> Body {
    browser_close_body_with_instance(cleanup_id, None)
}

fn browser_close_body_with_instance(cleanup_id: &str, browser_instance: Option<&str>) -> Body {
    let mut request = json!({
        "schema": "elastos.browser.close-request/v2",
        "cleanup_id": cleanup_id,
    });
    if let Some(browser_instance) = browser_instance {
        request["browser_instance"] = json!(browser_instance);
    }
    Body::from(request.to_string())
}

#[tokio::test]
async fn test_browser_app_summary_declares_fail_closed_engine_adapter() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let app = gateway_router(test_state(dir.path()));

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/browser/summary")
                .header("x-elastos-home-token", token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["schema"], "elastos.browser.runtime/v1");
    assert_eq!(payload["app"]["id"], BROWSER_CAPSULE_ID);
    assert_eq!(
        payload["sessions"]["schema"],
        "elastos.browser.session-capacity/v1"
    );
    assert_eq!(payload["sessions"]["active_sessions"], 0);
    assert_eq!(payload["sessions"]["launching_sessions"], 0);
    assert_eq!(payload["sessions"]["max_active_sessions"], 4);
    assert_eq!(payload["sessions"]["max_sessions_per_principal"], 4);
    assert_eq!(payload["sessions"]["capacity_available"], true);
    assert_eq!(
        payload["sessions"]["lifecycle"]["schema"],
        "elastos.browser.lifecycle-status/v1"
    );
    assert_eq!(payload["sessions"]["lifecycle"]["owner"], "runtime_gateway");
    assert!(payload["sessions"]["lifecycle"]["phases"]
        .as_array()
        .unwrap()
        .iter()
        .any(|phase| phase.as_str() == Some("STARTING_VM")));
    assert!(payload["sessions"]["lifecycle"]["sessions"]
        .as_array()
        .unwrap()
        .is_empty());
    assert_eq!(payload["engine_adapter"]["status"], "unavailable");
    assert_eq!(payload["engine_adapter"]["mode"], "not_configured");
    assert_eq!(
        payload["engine_adapter"]["provider"],
        "localhost://browser-engine/*"
    );
    assert_eq!(payload["net"]["provider"], "localhost://net/*");
    assert_eq!(payload["wallet_bridge"]["provider"], "localhost://wallet/*");
    assert_eq!(
        payload["engine_adapter"]["stream_session_schema"],
        "elastos.exit.stream-session/v1"
    );
    assert_eq!(
        payload["engine_adapter"]["display_session_schema"],
        "elastos.browser.display-session/v1"
    );
    assert_eq!(payload["engine_adapter"]["byte_transport"], "not_attached");
    assert_eq!(payload["net"]["status"], "fail_closed");
    assert_eq!(payload["net"]["direct_network"], false);
    assert_eq!(payload["wallet_bridge"]["status"], "no_accounts");
}

#[tokio::test]
async fn test_browser_app_summary_reports_registered_net_and_exit_status() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let app = gateway_router(net_exit_test_state(dir.path()).await);

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/browser/summary")
                .header("x-elastos-home-token", token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["net"]["status"], "fail_closed");
    assert_eq!(payload["net"]["provider"], "localhost://net/*");
    assert_eq!(payload["net"]["direct_network"], false);
    assert_eq!(
        payload["net"]["exit_provider"]["provider"],
        "localhost://exit/*"
    );
    assert_eq!(payload["net"]["exit_provider"]["status"], "fail_closed");
    assert_eq!(payload["net"]["exit_provider"]["direct_network"], false);
}

#[tokio::test]
async fn test_browser_app_summary_reports_remote_carrier_exit_policy_without_authority_leaks() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let app = gateway_router(browser_engine_remote_carrier_exit_test_state(dir.path()).await);

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/browser/summary")
                .header("x-elastos-home-token", token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let exit = &payload["net"]["exit_provider"];
    assert_eq!(exit["provider"], "localhost://exit/*");
    assert_eq!(exit["direct_network"], false);
    assert_eq!(exit["remote_carrier_exit_count"], 1);
    let remote_exits = exit["remote_carrier_exits"].as_array().unwrap();
    assert_eq!(remote_exits.len(), 1);
    assert_eq!(remote_exits[0]["id"], "mock-remote-carrier-exit");
    assert_eq!(
        remote_exits[0]["grant_id"],
        "operator-grant:mock-remote-carrier-exit:test"
    );
    assert_eq!(remote_exits[0]["transport"], "carrier_stream");
    assert_eq!(remote_exits[0]["allowed_for_principal"], true);
    assert_eq!(
        remote_exits[0].get("allowed_principals"),
        None,
        "Browser summary must not leak remote exit allowlists"
    );
    assert_eq!(
        remote_exits[0].pointer("/carrier/connect_ticket"),
        None,
        "Browser summary must not leak Carrier connect tickets"
    );
    assert_eq!(
        remote_exits[0].get("adapter_ipc"),
        None,
        "Browser summary must not leak host adapter sockets"
    );
    assert_eq!(
        remote_exits[0].get("relay_ipc"),
        None,
        "Browser summary must not leak host relay sockets"
    );
}

#[tokio::test]
async fn test_browser_app_summary_reports_registered_engine_adapter_status() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let app = gateway_router(browser_engine_test_state(dir.path()).await);

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/browser/summary")
                .header("x-elastos-home-token", token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["engine_adapter"]["status"], "configured");
    assert_eq!(
        payload["engine_adapter"]["provider"],
        "localhost://browser-engine/*"
    );
    assert_eq!(payload["engine_adapter"]["adapter_count"], 2);
    assert_eq!(
        payload["engine_adapter"]["adapters"][0]["id"],
        "mock-browser-engine"
    );
    assert_eq!(
        payload["engine_adapter"]["adapters"][0]["supported_display_modes"][0],
        "webrtc_remote_display"
    );
    assert_eq!(
        payload["engine_adapter"]["adapters"][0]["backing_substrate"],
        "local_microvm"
    );
    assert_eq!(
        payload["engine_adapter"]["adapters"][1]["id"],
        "mock-jetson-engine"
    );
    assert_eq!(payload["engine_adapter"]["adapters"][1]["default"], false);
    assert_eq!(payload["engine_adapter"]["byte_transport"], "adapter_ipc");
    assert_eq!(
        payload["engine_adapter"]["display_session_schema"],
        "elastos.browser.display-session/v1"
    );
    assert_eq!(
        payload["engine_adapter"]["supported_display_modes"][0],
        "webrtc_remote_display"
    );
    assert_eq!(
        payload["engine_adapter"]["supported_guarantee_levels"][0],
        "mechanism_microvm"
    );
    assert_eq!(payload["engine_adapter"]["direct_network"], false);
    assert_eq!(payload["engine_adapter"]["wallet_injection"], false);
}

#[tokio::test]
async fn test_browser_app_summary_rejects_missing_authority_status_proofs() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let app = gateway_router(malformed_browser_summary_test_state(dir.path()).await);

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/browser/summary")
                .header("x-elastos-home-token", token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        payload["engine_adapter"]["status"],
        "invalid_provider_status"
    );
    assert_eq!(payload["engine_adapter"]["direct_network"], false);
    assert_eq!(payload["engine_adapter"]["wallet_injection"], false);
    assert!(payload["engine_adapter"]["reason"]
        .as_str()
        .unwrap()
        .contains("direct_network=false proof"));
    assert_eq!(payload["net"]["status"], "invalid_provider_status");
    assert_eq!(payload["net"]["direct_network"], false);
    assert!(payload["net"]["reason"]
        .as_str()
        .unwrap()
        .contains("direct_network=false proof"));
    assert_eq!(
        payload["net"]["exit_provider"]["status"],
        "invalid_provider_status"
    );
    assert_eq!(payload["net"]["exit_provider"]["direct_network"], false);
}

#[tokio::test]
async fn test_browser_open_rejects_invalid_adapter_inventory_before_reservation() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let app = gateway_router(malformed_browser_summary_test_state(dir.path()).await);

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://invalid-adapter-inventory.invalid/","reason":"fail before reservation","display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(payload["message"]
        .as_str()
        .is_some_and(|message| message.contains("Adapter status authority is invalid")));
    assert_eq!(browser_page_session_count(dir.path()).await, 0);
    assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 0);
    assert_eq!(browser_stream_cleanup_obligation_count(dir.path()).await, 0);
    assert_eq!(
        browser_launch_reconciliation_obligation_count(dir.path()).await,
        0
    );
    assert!(!dir.path().join("browser-lifecycle").exists());
    assert!(!dir.path().join("browser-streams").exists());
}

struct BrowserCompatibilityFixture {
    readiness_by_adapter: HashMap<String, serde_json::Value>,
    inventory: serde_json::Value,
    calls: Arc<TokioMutex<Vec<serde_json::Value>>>,
}

#[async_trait::async_trait]
impl Provider for BrowserCompatibilityFixture {
    async fn handle(&self, _request: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider(
            "fixture requires the provider request contract".to_string(),
        ))
    }

    fn schemes(&self) -> Vec<&'static str> {
        vec!["browser-engine"]
    }
    fn name(&self) -> &'static str {
        "mock-browser-engine"
    }

    async fn send_raw(
        &self,
        request: &serde_json::Value,
    ) -> Result<serde_json::Value, ProviderError> {
        self.calls.lock().await.push(request.clone());
        if request["op"] == "status" && request.get("lifecycle_generation").is_none() {
            return Ok(json!({"status": "ok", "data": self.inventory}));
        }
        if request["op"] == "readiness" {
            if let Some(response) = request["adapter_id"]
                .as_str()
                .and_then(|id| self.readiness_by_adapter.get(id))
            {
                return Ok(response.clone());
            }
        }
        MockBrowserEngineProvider.send_raw(request).await
    }
}

#[tokio::test]
async fn test_browser_compatibility_denial_precedes_every_launch_effect() {
    let valid = MockBrowserEngineProvider
        .send_raw(&json!({"op": "status", "principal_id": "person:compatibility-fixture"}))
        .await
        .unwrap()["data"]
        .clone();
    for (pointer, value, requested_adapter, expected_code) in [
        (
            "/protocol_version",
            json!("9.0"),
            None,
            "incompatible_engine_protocol",
        ),
        (
            "/protocol_version",
            serde_json::Value::Null,
            None,
            "incompatible_engine_protocol",
        ),
        (
            "/adapters/0/supported_guarantee_levels",
            json!(["policy_webview"]),
            Some("mock-browser-engine"),
            "incompatible_engine_capabilities",
        ),
        (
            "/adapters/0/supported_display_modes",
            json!([]),
            None,
            "invalid_engine_status",
        ),
        (
            "/protocol_version",
            json!(BROWSER_ENGINE_PROTOCOL_VERSION),
            Some("missing-engine"),
            "engine_not_found",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let authority = passkey_authority(dir.path());
        let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
        let state = net_exit_test_state(dir.path()).await;
        install_linux_arm64_browser_setup(dir.path());
        let mut inventory = valid.clone();
        *inventory.pointer_mut(pointer).unwrap() = value;
        let calls = Arc::new(TokioMutex::new(Vec::new()));
        state
            .provider_registry
            .as_ref()
            .unwrap()
            .register_sub_provider(
                "browser-engine",
                Arc::new(BrowserCompatibilityFixture {
                    readiness_by_adapter: HashMap::new(),
                    inventory,
                    calls: calls.clone(),
                }),
            )
            .await
            .unwrap();
        let mut body = json!({
            "url": "https://compatibility.invalid/", "display_mode": "webrtc_remote_display",
            "guarantee_level": "mechanism_microvm"
        });
        if let Some(adapter) = requested_adapter {
            body["adapter_id"] = json!(adapter);
        }
        let response = gateway_router(state)
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .method("POST")
                    .uri("/api/apps/browser/open")
                    .header("x-elastos-home-token", token)
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            response.status(),
            StatusCode::BAD_REQUEST,
            "{expected_code}"
        );
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let result: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(result["code"], expected_code);
        assert_eq!(result["stage"], "engine_compatibility");
        assert_eq!(result["outcome"]["state"], "terminal_pre_effect_failure");
        assert_eq!(
            result["outcome"]["effects"],
            json!({"page_acquired": false, "vm_acquired": false, "stream_acquired": false})
        );
        let calls = calls.lock().await;
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["op"], "status");
        assert!(calls[0].get("profile").is_none());
        assert_eq!(browser_page_session_count(dir.path()).await, 0);
        assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 0);
        assert_eq!(browser_stream_cleanup_obligation_count(dir.path()).await, 0);
        assert_eq!(
            browser_launch_reconciliation_obligation_count(dir.path()).await,
            0
        );
        assert!(!dir.path().join("browser-lifecycle").exists());
        assert!(!dir.path().join("browser-streams").exists());
    }
}

/// The Browser machine gets a key for its page's Wallet calls. The launch token
/// stays in Home, no other route takes the key, and it ends with the page.
#[tokio::test]
async fn test_browser_machine_gets_a_wallet_key_and_never_the_launch_token() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let state = browser_engine_attached_test_state(dir.path()).await;
    let registry = state.provider_registry.as_ref().unwrap();
    registry
        .unregister_sub_provider("browser-engine")
        .await
        .unwrap();
    let inventory = MockBrowserEngineProvider
        .send_raw(&json!({"op": "status", "principal_id": "person:compatibility-fixture"}))
        .await
        .unwrap()["data"]
        .clone();
    let calls = Arc::new(TokioMutex::new(Vec::new()));
    registry
        .register_sub_provider(
            "browser-engine",
            Arc::new(BrowserCompatibilityFixture {
                readiness_by_adapter: HashMap::new(),
                inventory,
                calls: calls.clone(),
            }),
        )
        .await
        .unwrap();
    let app = gateway_router(state);
    let opened = open_mock_browser_page_result(app.clone(), &token, "wallet key").await;
    let launch = calls
        .lock()
        .await
        .iter()
        .find(|call| call["op"] == "launch")
        .cloned()
        .unwrap();
    assert!(
        !launch.to_string().contains(token.as_str()),
        "the launch token left Home"
    );
    let key = launch["wallet"]["home_token"].as_str().unwrap().to_string();
    let call = |method: &'static str, uri: String, credential: String, body: Body| {
        let app = app.clone();
        async move {
            let response = app
                .oneshot(
                    test_browser_request("localhost:61180", "null")
                        .method(method)
                        .uri(uri)
                        .header("x-elastos-home-token", credential)
                        .header(CONTENT_TYPE, "application/json")
                        .body(body)
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = response.status();
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            (status, String::from_utf8_lossy(&bytes).into_owned())
        }
    };
    let bridge = || "/api/apps/browser/wallet/bridge".to_string();
    let (status, text) = call("GET", bridge(), key.clone(), Body::empty()).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    assert!(!text.contains(token.as_str()), "the answer names the token");

    let page_id = opened["engine_page"]["page_id"].as_str().unwrap();
    for (method, uri) in [
        ("GET", "/api/apps/browser/summary".to_string()),
        ("POST", "/api/apps/browser/open".to_string()),
        ("GET", format!("/api/apps/browser/pages/{page_id}/status")),
        ("POST", format!("/api/apps/browser/pages/{page_id}/close")),
        ("POST", "/api/apps/browser/profile/reset".to_string()),
        ("GET", "/api/apps/wallet/wallet/summary".to_string()),
        ("GET", "/api/apps/home/summary".to_string()),
    ] {
        let (status, text) = call(method, uri.clone(), key.clone(), Body::from("{}")).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}: {text}");
        assert!(text.contains("one open Browser page only"), "{uri}: {text}");
    }
    let other = format!(
        "{}{}",
        gateway_browser::BROWSER_WALLET_KEY_PREFIX,
        "0".repeat(64)
    );
    let (status, _) = call("GET", bridge(), other, Body::empty()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let close = format!("/api/apps/browser/pages/{page_id}/close");
    let body = browser_close_body(browser_cleanup_id(&opened));
    let (status, text) = call("POST", close, token.clone(), body).await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let (status, _) = call("GET", bridge(), key, Body::empty()).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "the key outlived its page");
}

#[tokio::test]
async fn test_browser_compatibility_auto_selects_a_compatible_engine() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let state = browser_engine_attached_test_state(dir.path()).await;
    state
        .provider_registry
        .as_ref()
        .unwrap()
        .unregister_sub_provider("browser-engine")
        .await
        .unwrap();
    let mut inventory = MockBrowserEngineProvider
        .send_raw(&json!({"op": "status", "principal_id": "person:compatibility-fixture"}))
        .await
        .unwrap()["data"]
        .clone();
    inventory["adapters"][0]["supported_display_modes"] = json!(["native_surface"]);
    inventory["adapters"][0]["supported_guarantee_levels"] = json!(["policy_webview"]);
    let calls = Arc::new(TokioMutex::new(Vec::new()));
    state
        .provider_registry
        .as_ref()
        .unwrap()
        .register_sub_provider(
            "browser-engine",
            Arc::new(BrowserCompatibilityFixture {
                readiness_by_adapter: HashMap::new(),
                inventory,
                calls: calls.clone(),
            }),
        )
        .await
        .unwrap();
    let app = gateway_router(state);
    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"url":"https://ela.city/",
                "display_mode":"webrtc_remote_display", "guarantee_level":"mechanism_microvm",
                "viewer":{"time_zone":"Europe/Berlin","languages":["de-DE","de; q=1","de"]},
                "viewport":{"width":900,"height":520}})
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let opened: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(status, StatusCode::OK, "{opened}");
    assert_eq!(opened["engine_page"]["adapter"], "mock-jetson-engine");
    let launches: Vec<_> = calls
        .lock()
        .await
        .iter()
        .filter(|call| call["op"] == "launch")
        .cloned()
        .collect();
    assert_eq!(launches.len(), 1);
    assert_eq!(launches[0]["adapter_id"], "mock-jetson-engine");
    assert_eq!(launches[0]["guarantee_level"], "mechanism_microvm");
    assert_eq!(
        launches[0]["viewer"],
        json!({"time_zone":"Europe/Berlin","languages":["de-DE","de"]}),
        "the engine learns the time zone and languages of the person's device"
    );
    let page_id = opened["engine_page"]["page_id"].as_str().unwrap();
    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body(browser_cleanup_id(&opened)))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(browser_page_session_count(dir.path()).await, 0);
    assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 0);
    assert_eq!(browser_stream_cleanup_obligation_count(dir.path()).await, 0);
}

#[tokio::test]
async fn test_browser_readiness_requires_explicit_approved_remote_engine_selection() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let state = browser_engine_attached_test_state(dir.path()).await;
    state
        .provider_registry
        .as_ref()
        .unwrap()
        .unregister_sub_provider("browser-engine")
        .await
        .unwrap();
    let mut inventory = MockBrowserEngineProvider
        .send_raw(&json!({"op": "status", "principal_id": "person:compatibility-fixture"}))
        .await
        .unwrap()["data"]
        .clone();
    inventory["adapters"][1]["backing_substrate"] = json!("remote_operator_vm");
    let readiness_by_adapter = HashMap::from([(
        "mock-browser-engine".to_string(),
        json!({
            "status":"ok", "data": {"schema":"elastos.browser.engine-readiness/v1",
            "adapter_id":"mock-browser-engine", "readiness":{"state":"unavailable","reason":"artifact_invalid"}}
        }),
    )]);
    let calls = Arc::new(TokioMutex::new(Vec::new()));
    state
        .provider_registry
        .as_ref()
        .unwrap()
        .register_sub_provider(
            "browser-engine",
            Arc::new(BrowserCompatibilityFixture {
                readiness_by_adapter,
                inventory,
                calls: calls.clone(),
            }),
        )
        .await
        .unwrap();
    let app = gateway_router(state);
    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"url":"https://ela.city/",
                "display_mode":"webrtc_remote_display", "guarantee_level":"mechanism_microvm",
                "viewport":{"width":900,"height":520}})
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let opened: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(status, StatusCode::BAD_REQUEST, "{opened}");
    assert_eq!(opened["reason"], "artifact_invalid");
    assert_eq!(opened["outcome"]["state"], "terminal_pre_effect_failure");
    assert!(calls.lock().await.iter().all(|call| call["op"] != "launch"));
    assert_eq!(browser_page_session_count(dir.path()).await, 0);
    assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 0);
    assert_eq!(browser_stream_cleanup_obligation_count(dir.path()).await, 0);
    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"url":"https://ela.city/", "adapter_id":"mock-jetson-engine",
                        "display_mode":"webrtc_remote_display", "guarantee_level":"mechanism_microvm",
                        "viewport":{"width":900,"height":520}})
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let opened: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(status, StatusCode::OK, "{opened}");
    assert_eq!(opened["engine_page"]["adapter"], "mock-jetson-engine");
    let launches: Vec<_> = calls
        .lock()
        .await
        .iter()
        .filter(|call| call["op"] == "launch")
        .cloned()
        .collect();
    assert_eq!(launches.len(), 1);
    assert_eq!(launches[0]["adapter_id"], "mock-jetson-engine");
    assert_eq!(launches[0]["guarantee_level"], "mechanism_microvm");
    let page_id = opened["engine_page"]["page_id"].as_str().unwrap();
    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body(browser_cleanup_id(&opened)))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(browser_page_session_count(dir.path()).await, 0);
    assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 0);
    assert_eq!(browser_stream_cleanup_obligation_count(dir.path()).await, 0);
}

#[tokio::test]
async fn test_browser_compatibility_summary_rejects_future_protocol_inventory() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let state = net_exit_test_state(dir.path()).await;
    state
        .provider_registry
        .as_ref()
        .unwrap()
        .register_sub_provider(
            "browser-engine",
            Arc::new(BrowserCompatibilityFixture {
                readiness_by_adapter: HashMap::new(),
                inventory: json!({"provider": "browser-engine-adapter", "protocol_version": "3.0",
                "direct_network": false, "wallet_injection": false, "adapters": "future format"}),
                calls: Arc::new(TokioMutex::new(Vec::new())),
            }),
        )
        .await
        .unwrap();
    let response = gateway_router(state)
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/browser/summary")
                .header("x-elastos-home-token", token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let result: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        result["engine_adapter"]["status"],
        "invalid_provider_status"
    );
    assert_eq!(
        result["engine_adapter"]["code"],
        "incompatible_engine_protocol"
    );
    assert!(result["engine_adapter"].get("adapters").is_none());
}

#[tokio::test]
async fn test_browser_open_fails_closed_without_attached_engine_transport() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let app = gateway_router(browser_engine_test_state(dir.path()).await);

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://glidefinance.io/","reason":"open browser page","display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    // Runtime rejects the unsupported receipt before the Engine can launch.
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["message"], "Browser could not open. Try again.");
    assert!(!String::from_utf8_lossy(&body).contains("adapter_ipc"));
}

#[tokio::test]
async fn test_browser_open_requires_explicit_launch_contract() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let app = gateway_router(browser_engine_attached_test_state(dir.path()).await);

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://glidefinance.io/","reason":"open browser page"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let message = String::from_utf8(body.to_vec()).unwrap();
    assert!(message.contains("display_mode") || message.contains("guarantee_level"));
}

#[tokio::test]
async fn test_browser_open_rejects_mismatched_launch_contract() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let app = gateway_router(browser_engine_attached_test_state(dir.path()).await);

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://glidefinance.io/","display_mode":"native_surface","guarantee_level":"operator_rbi"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let message = String::from_utf8(body.to_vec()).unwrap();
    assert!(message.contains("VM Engine"));
}

#[tokio::test]
async fn test_browser_open_rejects_unsafe_remote_exit_id() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let app = gateway_router(browser_engine_attached_test_state(dir.path()).await);

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://glidefinance.io/","remote_exit_id":"../server-exit","display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let message = String::from_utf8(body.to_vec()).unwrap();
    assert!(message.contains("remote_exit_id"));
}

#[tokio::test]
async fn test_browser_open_rejects_unsafe_engine_adapter_id() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let app = gateway_router(browser_engine_attached_test_state(dir.path()).await);

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://glidefinance.io/","adapter_id":"../mac-engine","display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let message = String::from_utf8(body.to_vec()).unwrap();
    assert!(message.contains("adapter_id"));
}

#[tokio::test]
async fn test_browser_open_rejects_non_http_urls() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let app = gateway_router(browser_engine_attached_test_state(dir.path()).await);

    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"javascript:alert(1)","display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let message = String::from_utf8(body.to_vec()).unwrap();
    assert!(message.contains("Only http and https"));
}

#[tokio::test]
async fn test_browser_open_returns_forbidden_when_exit_policy_blocks_host() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let app = gateway_router(browser_engine_policy_blocked_test_state(dir.path()).await);

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://fixture-user:fixture-password@whatismyip.com/fixture-path?token=fixture-query","reason":"check exit IP","display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let message = String::from_utf8(body.to_vec()).unwrap();
    assert!(message.contains("whatismyip.com"));
    assert!(message.contains("direct host networking"));
    for private in [
        "fixture-user",
        "fixture-password",
        "fixture-path",
        "fixture-query",
    ] {
        assert!(
            !message.contains(private),
            "private URL parts in public error: {message}"
        );
    }
}

#[tokio::test]
async fn test_browser_open_attaches_runtime_stream_for_remote_carrier_exit() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let close_calls = BrowserCloseCallRecorder::new();
    let app = gateway_router(
        browser_engine_remote_carrier_exit_test_state_with_close_calls(
            dir.path(),
            close_calls.clone(),
        )
        .await,
    );

    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://glidefinance.io/","reason":"open browser page through remote exit","remote_exit_id":"mock-remote-carrier-exit","display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        payload["stream_session"]["schema"],
        "elastos.exit.remote-carrier-session/v1"
    );
    assert_eq!(
        payload["stream_session"]["byte_transport"],
        "carrier_stream"
    );
    assert_eq!(
        payload["stream_session"]["principal_id"].as_str(),
        Some(authority.principal_id.as_str())
    );
    assert_eq!(
        payload["stream_session"]["reason"].as_str(),
        Some("open browser page through remote exit")
    );
    assert_eq!(
        payload["stream_session"]["grant_id"].as_str(),
        Some("operator-grant:mock-remote-carrier-exit:test")
    );
    assert_eq!(
        payload["stream_session"]["backend"].as_str(),
        Some("mock-remote-carrier-exit")
    );
    assert_eq!(
        payload["stream_session"]["accounting"]["principal_id"].as_str(),
        Some(authority.principal_id.as_str())
    );
    assert!(payload["stream_session"].get("adapter_ipc").is_none());
    assert!(payload["stream_session"].get("relay_ipc").is_none());
    assert_eq!(
        payload["stream_session"].pointer("/carrier/connect_ticket"),
        None,
        "Browser response must not expose private Carrier route tickets"
    );
    let stream_id = payload["stream_session"]["stream_id"].as_str().unwrap();
    let socket_path = browser_runtime_stream_socket_path(dir.path(), stream_id).unwrap();
    assert!(socket_path.exists());
    let page_id = payload["engine_page"]["page_id"].as_str().unwrap();
    let cleanup_id = browser_cleanup_id(&payload);

    let close = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body(cleanup_id))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(close.status(), StatusCode::OK);
    let calls = close_calls.snapshot().await;
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["op"], "close_stream");
    assert_eq!(calls[0]["stream_id"], stream_id);
    assert_eq!(calls[0]["principal_id"], authority.principal_id);
}

#[tokio::test]
async fn test_browser_close_stream_failure_retires_page_and_queues_stream_cleanup() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let close_calls = BrowserCloseCallRecorder::new();
    let app = gateway_router(
        browser_engine_remote_carrier_exit_test_state_with_close_failures(
            dir.path(),
            close_calls.clone(),
            1,
        )
        .await,
    );

    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://glidefinance.io/","reason":"open browser page through remote exit","remote_exit_id":"mock-remote-carrier-exit","display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let stream_id = payload["stream_session"]["stream_id"].as_str().unwrap();
    let page_id = payload["engine_page"]["page_id"].as_str().unwrap();
    let cleanup_id = browser_cleanup_id(&payload).to_string();

    let failed_close = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body(&cleanup_id))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(failed_close.status(), StatusCode::SERVICE_UNAVAILABLE);
    let failed_body = axum::body::to_bytes(failed_close.into_body(), usize::MAX)
        .await
        .unwrap();
    let failed_message = String::from_utf8(failed_body.to_vec()).unwrap();
    assert!(failed_message.contains("simulated remote Carrier Exit close_stream failure"));
    {
        let calls = close_calls.snapshot().await;
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["stream_id"], stream_id);
    }

    let status_after_failed_close = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri(format!("/api/apps/browser/pages/{page_id}/status"))
                .header("x-elastos-home-token", token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(status_after_failed_close.status(), StatusCode::NOT_FOUND);

    let retry_close = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                .header("x-elastos-home-token", token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(retry_close.status(), StatusCode::BAD_REQUEST);
    {
        let calls = close_calls.snapshot().await;
        assert_eq!(calls.len(), 1);
    }

    let exact_retry = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body(&cleanup_id))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(exact_retry.status(), StatusCode::OK);
    assert_eq!(close_calls.snapshot().await.len(), 2);
    assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 0);
    assert_eq!(browser_stream_cleanup_obligation_count(dir.path()).await, 0);
    assert!(!browser_principal_has_live_sessions(dir.path(), &authority.principal_id).await);
}

#[tokio::test]
async fn test_browser_open_failure_closes_remote_carrier_stream_reservation() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let close_calls = BrowserCloseCallRecorder::new();
    let app = gateway_router(
        rejecting_browser_engine_remote_carrier_exit_test_state_with_close_calls(
            dir.path(),
            close_calls.clone(),
        )
        .await,
    );

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://glidefinance.io/","reason":"open browser page through remote exit","display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let calls = close_calls.snapshot().await;
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["op"], "close_stream");
    assert!(calls[0]["stream_id"]
        .as_str()
        .is_some_and(|stream_id| stream_id.starts_with("remote-carrier:mock:test:open-")));
    assert_eq!(calls[0]["principal_id"], authority.principal_id);
}

#[tokio::test]
async fn test_browser_open_failure_retries_pending_remote_exit_cleanup() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let close_calls = BrowserCloseCallRecorder::new();
    let app = gateway_router(
        rejecting_browser_engine_remote_carrier_exit_test_state_with_close_failures(
            dir.path(),
            close_calls.clone(),
            1,
        )
        .await,
    );

    for _ in 0..2 {
        let response = app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .method("POST")
                    .uri("/api/apps/browser/open")
                    .header("x-elastos-home-token", token.clone())
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"url":"https://glidefinance.io/","reason":"open browser page through remote exit","display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    let calls = close_calls.snapshot().await;
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[1]["stream_id"], calls[0]["stream_id"]);
    assert_ne!(calls[2]["stream_id"], calls[0]["stream_id"]);
    assert_eq!(calls[0]["principal_id"], authority.principal_id);
}

#[tokio::test]
async fn test_browser_open_launches_engine_with_attached_stream_receipt() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let app = gateway_router(browser_engine_attached_test_state(dir.path()).await);

    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"glidefinance.io","reason":"open browser page","viewport":{"width":900,"height":520},"display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["schema"], "elastos.browser.open-result/v1");
    assert_eq!(payload["url"], "https://glidefinance.io/");
    assert_eq!(payload["target"], "tls://glidefinance.io:443");
    assert_eq!(
        payload["stream_session"]["schema"],
        "elastos.exit.stream-session/v1"
    );
    assert_eq!(payload["stream_session"]["byte_transport"], "adapter_ipc");
    assert!(payload["stream_session"].get("adapter_ipc").is_none());
    assert!(payload["stream_session"].get("relay_ipc").is_none());
    let stream_id = payload["stream_session"]["stream_id"].as_str().unwrap();
    let runtime_stream_path = browser_runtime_stream_socket_path(dir.path(), stream_id).unwrap();
    #[cfg(unix)]
    {
        let expected_root = format!("/tmp/elastos-browser-streams-{}/", unsafe {
            libc::geteuid()
        });
        assert!(runtime_stream_path.starts_with(expected_root));
        assert!(
            runtime_stream_path.to_string_lossy().len() < 100,
            "runtime stream socket path must fit conservative Unix sun_path budget: {}",
            runtime_stream_path.display()
        );
    }
    assert!(runtime_stream_path.exists());
    assert_eq!(
        payload["engine_page"]["schema"],
        "elastos.browser.engine.page/v1"
    );
    assert_eq!(payload["engine_page"]["direct_network"], false);
    assert_eq!(payload["engine_page"]["wallet_injection"], false);
    assert_eq!(
        payload["engine_page"]["display_session"]["schema"],
        "elastos.browser.display-session/v1"
    );
    assert_eq!(
        payload["engine_page"]["display_session"]["mode"],
        "webrtc_remote_display"
    );
    assert_eq!(
        payload["engine_page"]["display_session"]["network_mode"],
        "runtime_net_only"
    );
    assert_eq!(payload["engine_page"]["view"]["width"], 900);
    assert_eq!(payload["engine_page"]["view"]["height"], 520);
    let page_id = payload["engine_page"]["page_id"].as_str().unwrap();

    let heartbeat_response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/heartbeat"))
                .header("x-elastos-home-token", token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(heartbeat_response.status(), StatusCode::OK);
    let heartbeat_body = axum::body::to_bytes(heartbeat_response.into_body(), usize::MAX)
        .await
        .unwrap();
    let heartbeat: serde_json::Value = serde_json::from_slice(&heartbeat_body).unwrap();
    assert_eq!(heartbeat["schema"], "elastos.browser.page-heartbeat/v1");
    assert_eq!(heartbeat["page_id"], page_id);

    let auth_state = crate::auth::load_auth_state(dir.path()).unwrap();
    let open_events: Vec<_> = auth_state
        .audit
        .iter()
        .filter(|event| {
            event.capsule_id.as_deref() == Some(BROWSER_CAPSULE_ID)
                && event.event_type.starts_with("browser.open.")
        })
        .collect();
    assert_eq!(
        open_events.len(),
        2,
        "each successful Browser open must emit requested + completed audit events"
    );
    assert!(
        open_events
            .iter()
            .any(|event| event.event_type == "browser.open.requested"
                && event.result == "requested"
                && event.reason.contains("decision=runtime_net_exit_policy")),
        "Browser opens must record the Net/Exit standing policy decision"
    );
    assert!(
        open_events
            .iter()
            .any(|event| event.event_type == "browser.open.completed"
                && event.result == "allowed"
                && event.reason.contains("decision=browser_engine_provider")),
        "Browser opens must record provider-mediated execution"
    );
}

#[tokio::test]
async fn test_browser_async_open_returns_job_and_polls_same_principal_result() {
    let Some(log) = browser_open_route_log(
        "test_browser_async_open_returns_job_and_polls_same_principal_result",
    ) else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let other_authority = passkey_authority_with_name_role(
        dir.path(),
        Some("Browser Guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let other_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &other_authority);
    let app = gateway_router(browser_engine_attached_test_state(dir.path()).await);

    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://slow-open.invalid/","reason":"async Browser open regression","viewport":{"width":900,"height":520},"display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm","async_open":true}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let accepted: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(accepted["schema"], "elastos.browser.open-accepted/v1");
    let open_id = accepted["open_id"].as_str().unwrap();
    assert!(open_id.starts_with("browser-open:"));
    assert!(open_id
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b':' | b'-' | b'_')));
    assert_eq!(
        accepted["status_url"],
        format!("/api/apps/browser/open/{open_id}")
    );

    let blocked = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri(format!("/api/apps/browser/open/{open_id}"))
                .header("x-elastos-home-token", other_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(blocked.status(), StatusCode::NOT_FOUND);

    // Poll until the job reports completion. The bound is a deadlock guard, not
    // a timing budget: this runs on real time, so a tight round count turns the
    // machine's load into a test failure.
    let mut completed = None;
    for _ in 0..200 {
        let status_response = app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .uri(format!("/api/apps/browser/open/{open_id}"))
                    .header("x-elastos-home-token", token.clone())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(status_response.status(), StatusCode::OK);
        let status_body = axum::body::to_bytes(status_response.into_body(), usize::MAX)
            .await
            .unwrap();
        let status: serde_json::Value = serde_json::from_slice(&status_body).unwrap();
        assert_eq!(status["schema"], "elastos.browser.open-status/v1");
        if status["status"] == "completed" {
            completed = Some(status);
            break;
        }
        assert_eq!(
            status["status"],
            "pending",
            "{status}\n{}",
            String::from_utf8_lossy(&log.lock().unwrap())
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }

    let completed = completed.expect("async Browser open should complete");
    let result = &completed["result"];
    assert_eq!(result["schema"], "elastos.browser.open-result/v1");
    assert_eq!(result["target"], "tls://slow-open.invalid:443");
    assert_eq!(
        result["engine_page"]["schema"],
        "elastos.browser.engine.page/v1"
    );
    assert!(result["stream_session"].get("adapter_ipc").is_none());
    assert!(result["stream_session"].get("relay_ipc").is_none());
}

#[tokio::test]
async fn test_browser_async_duplicate_open_coalesces_by_verified_launch_owner() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let app = gateway_router(browser_engine_attached_test_state(dir.path()).await);
    let body = r#"{"url":"https://slow-open.invalid/","reason":"restored Browser lifecycle","viewport":{"width":900,"height":520},"display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm","async_open":true}"#;

    let first = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(first.status(), StatusCode::ACCEPTED);
    let first_body = axum::body::to_bytes(first.into_body(), usize::MAX)
        .await
        .unwrap();
    let first_accepted: serde_json::Value = serde_json::from_slice(&first_body).unwrap();

    let duplicate = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(duplicate.status(), StatusCode::ACCEPTED);
    let duplicate_body = axum::body::to_bytes(duplicate.into_body(), usize::MAX)
        .await
        .unwrap();
    let duplicate_accepted: serde_json::Value = serde_json::from_slice(&duplicate_body).unwrap();
    assert_eq!(duplicate_accepted["open_id"], first_accepted["open_id"]);

    let conflict = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://conflicting-open.invalid/","reason":"different restored Browser lifecycle","viewport":{"width":900,"height":520},"display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm","async_open":true}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(conflict.status(), StatusCode::CONFLICT);

    let open_id = first_accepted["open_id"].as_str().unwrap();
    // The mock launch alone waits 250 ms; under load, completing the launch
    // can outlast 20 polls. Match the sibling async test's deadlock guard and
    // wait for the job's state instead of limiting its scheduling window.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    let completed = loop {
        let status_response = app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .uri(format!("/api/apps/browser/open/{open_id}"))
                    .header("x-elastos-home-token", token.clone())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(status_response.status(), StatusCode::OK);
        let status_body = axum::body::to_bytes(status_response.into_body(), usize::MAX)
            .await
            .unwrap();
        let status: serde_json::Value = serde_json::from_slice(&status_body).unwrap();
        assert_eq!(status["schema"], "elastos.browser.open-status/v1");
        if status["status"] == "completed" {
            break status;
        }
        assert_eq!(status["status"], "pending", "{status}");
        assert!(
            tokio::time::Instant::now() < deadline,
            "coalesced Browser open did not complete in time; last status: {status}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    let page_id = completed["result"]["engine_page"]["page_id"]
        .as_str()
        .unwrap();
    let cleanup_id = browser_cleanup_id(&completed["result"]).to_string();

    let replay = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(replay.status(), StatusCode::ACCEPTED);
    let replay_body = axum::body::to_bytes(replay.into_body(), usize::MAX)
        .await
        .unwrap();
    let replay_accepted: serde_json::Value = serde_json::from_slice(&replay_body).unwrap();
    assert_eq!(replay_accepted["open_id"], first_accepted["open_id"]);
    let replay_id = replay_accepted["open_id"].as_str().unwrap();
    let replay_status = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri(format!("/api/apps/browser/open/{replay_id}"))
                .header("x-elastos-home-token", token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let replay_status_body = axum::body::to_bytes(replay_status.into_body(), usize::MAX)
        .await
        .unwrap();
    let replay_status: serde_json::Value = serde_json::from_slice(&replay_status_body).unwrap();
    assert_eq!(replay_status["status"], "completed");
    assert_eq!(
        replay_status["result"]["engine_page"]["page_id"],
        completed["result"]["engine_page"]["page_id"]
    );

    let completed_conflict = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://post-completion-conflict.invalid/","reason":"different restored Browser lifecycle","viewport":{"width":900,"height":520},"display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm","async_open":true}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(completed_conflict.status(), StatusCode::CONFLICT);

    let summary = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/browser/summary")
                .header("x-elastos-home-token", token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let summary_body = axum::body::to_bytes(summary.into_body(), usize::MAX)
        .await
        .unwrap();
    let summary: serde_json::Value = serde_json::from_slice(&summary_body).unwrap();
    assert_eq!(summary["sessions"]["active_sessions"], 1);
    assert_eq!(summary["sessions"]["launching_sessions"], 0);

    let auth_state = crate::auth::load_auth_state(dir.path()).unwrap();
    let open_events = auth_state
        .audit
        .iter()
        .filter(|event| {
            event.capsule_id.as_deref() == Some(BROWSER_CAPSULE_ID)
                && event.event_type.starts_with("browser.open.")
        })
        .collect::<Vec<_>>();
    assert_eq!(open_events.len(), 2);

    let close = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body(&cleanup_id))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(close.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_browser_async_open_rejects_second_owner_for_same_browser_instance() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let first_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let second_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let app = gateway_router(browser_engine_attached_test_state(dir.path()).await);
    let body = r#"{"url":"https://slow-open.invalid/","reason":"one Browser instance owner","browser_instance":"browser:0123456789abcdef0123456789abcdef","viewport":{"width":900,"height":520},"display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm","async_open":true}"#;

    let first = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", first_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(first.status(), StatusCode::ACCEPTED);
    let first_body = axum::body::to_bytes(first.into_body(), usize::MAX)
        .await
        .unwrap();
    let accepted: serde_json::Value = serde_json::from_slice(&first_body).unwrap();
    let open_id = accepted["open_id"].as_str().unwrap();

    let second = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", second_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(second.status(), StatusCode::CONFLICT);
    let second_body = axum::body::to_bytes(second.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(
        std::str::from_utf8(&second_body).unwrap(),
        "Browser instance already owns an active or in-flight open"
    );
    let consumer = browser_open_response_consumers(StatusCode::CONFLICT, &second_body);
    assert_eq!(consumer["outcome"], serde_json::Value::Null);
    assert_eq!(consumer["authority"], false);
    assert_eq!(
        consumer["evidence"]["admission_reason"],
        "instance_open_in_flight"
    );

    // The open waits for the registry that all Homes of this process share, so
    // its own end is waited for and no number of looks. The guard only ends a
    // test that hangs.
    let owner =
        runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &first_token);
    with_manual_test_clock(async {
        let ended = wait_for_browser_open_job_for_owner(
            dir.path(),
            open_id,
            owner.verified_context().principal_id(),
            owner.verified_context().launch_id(),
        )
        .await;
        let auth_state = crate::auth::load_auth_state(dir.path()).unwrap();
        let requested = auth_state
            .audit
            .iter()
            .filter(|event| event.event_type == "browser.open.requested")
            .count();
        assert_eq!(
            requested, 1,
            "exactly one Browser open reached Runtime dispatch: {ended:?}"
        );
    })
    .await;
}

#[tokio::test]
async fn test_browser_open_job_and_page_routes_require_exact_verified_launch_owner() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let owner_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let other_launch_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let app = gateway_router(browser_engine_attached_test_state(dir.path()).await);
    let open = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", owner_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://exact-owner.invalid/","reason":"exact launch owner test","viewport":{"width":900,"height":520},"display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm","async_open":true}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(open.status(), StatusCode::ACCEPTED);
    let open_body = axum::body::to_bytes(open.into_body(), usize::MAX)
        .await
        .unwrap();
    let accepted: serde_json::Value = serde_json::from_slice(&open_body).unwrap();
    let open_id = accepted["open_id"].as_str().unwrap();

    let foreign_poll = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri(format!("/api/apps/browser/open/{open_id}"))
                .header("x-elastos-home-token", other_launch_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(foreign_poll.status(), StatusCode::NOT_FOUND);

    let owner_authority =
        runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &owner_token);
    let settled = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        wait_for_browser_open_job_for_owner(
            dir.path(),
            open_id,
            owner_authority.verified_context().principal_id(),
            owner_authority.verified_context().launch_id(),
        ),
    )
    .await
    .expect("timed out waiting for owner Browser open to settle");
    assert!(
        matches!(settled, Some(BrowserOpenJobSnapshot::Completed(_))),
        "owner Browser open should complete, got {settled:?}"
    );

    let status = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri(format!("/api/apps/browser/open/{open_id}"))
                .header("x-elastos-home-token", owner_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let body = axum::body::to_bytes(status.into_body(), usize::MAX)
        .await
        .unwrap();
    let completed: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(completed["status"], "completed");
    let page_id = completed["result"]["engine_page"]["page_id"]
        .as_str()
        .unwrap();
    let cleanup_id = browser_cleanup_id(&completed["result"]).to_string();
    let encoded_page_id = page_id.replace(':', "%3A");

    let foreign_status = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri(format!("/api/apps/browser/pages/{encoded_page_id}/status"))
                .header("x-elastos-home-token", other_launch_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(foreign_status.status(), StatusCode::NOT_FOUND);

    let foreign_diagnostics = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri(format!(
                    "/api/apps/browser/pages/{encoded_page_id}/diagnostics"
                ))
                .header("x-elastos-home-token", other_launch_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(foreign_diagnostics.status(), StatusCode::NOT_FOUND);

    let foreign_heartbeat = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!(
                    "/api/apps/browser/pages/{encoded_page_id}/heartbeat"
                ))
                .header("x-elastos-home-token", other_launch_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(foreign_heartbeat.status(), StatusCode::NOT_FOUND);

    let foreign_input = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{encoded_page_id}/input"))
                .header("x-elastos-home-token", other_launch_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"event":{"type":"browser_command","command":"reload"}}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(foreign_input.status(), StatusCode::NOT_FOUND);

    let foreign_webrtc = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{encoded_page_id}/webrtc"))
                .header("x-elastos-home-token", other_launch_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"type":"offer","sdp":"v=0\r\ns=ElastOS Browser Test\r\n"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(foreign_webrtc.status(), StatusCode::NOT_FOUND);

    let foreign_close = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{encoded_page_id}/close"))
                .header("x-elastos-home-token", other_launch_token)
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body(&cleanup_id))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(foreign_close.status(), StatusCode::NOT_FOUND);
    assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 0);

    let owner_status = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri(format!("/api/apps/browser/pages/{encoded_page_id}/status"))
                .header("x-elastos-home-token", owner_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(owner_status.status(), StatusCode::OK);

    let owner_close = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{encoded_page_id}/close"))
                .header("x-elastos-home-token", owner_token)
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body(&cleanup_id))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(owner_close.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_browser_service_selection_uses_fresh_request_choices() {
    for explicit in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let authority = passkey_authority(dir.path());
        let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
        let state = if explicit {
            browser_engine_remote_carrier_exit_test_state(dir.path()).await
        } else {
            browser_engine_attached_test_state(dir.path()).await
        };
        let app = gateway_router(state);
        let mut request = json!({"url": "https://example.com/", "display_mode": "webrtc_remote_display",
            "guarantee_level": "mechanism_microvm"});
        if explicit {
            request["adapter_id"] = json!("mock-jetson-engine");
            request["remote_exit_id"] = json!("mock-remote-carrier-exit");
        }
        let response = app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .method("POST")
                    .uri("/api/apps/browser/open")
                    .header("x-elastos-home-token", token.clone())
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(request.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let opened: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let response = app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .uri("/api/apps/browser/summary")
                    .header("x-elastos-home-token", token.clone())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let summary: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            summary["sessions"]["recoverable_page"]["service_selection"],
            json!({
                "schema": "elastos.browser.service-selection/v1",
                "engine_id": if explicit { "mock-jetson-engine" } else { "" },
                "exit_id": if explicit { "mock-remote-carrier-exit" } else { "" },
            })
        );
        assert_eq!(
            opened["engine_page"]["adapter"],
            if explicit {
                "mock-jetson-engine"
            } else {
                "mock-browser-engine"
            }
        );
        let page_id = opened["engine_page"]["page_id"].as_str().unwrap();
        let response = app
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .method("POST")
                    .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                    .header("x-elastos-home-token", token)
                    .header(CONTENT_TYPE, "application/json")
                    .body(browser_close_body(browser_cleanup_id(&opened)))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }
}

#[tokio::test]
async fn test_browser_open_launches_selected_engine_adapter() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let app = gateway_router(browser_engine_attached_test_state(dir.path()).await);

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://ela.city/","adapter_id":"mock-jetson-engine","viewport":{"width":900,"height":520},"display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["schema"], "elastos.browser.open-result/v1");
    assert_eq!(payload["engine_page"]["adapter"], "mock-jetson-engine");
    assert_eq!(payload["engine_page"]["direct_network"], false);
    assert_eq!(payload["engine_page"]["wallet_injection"], false);
}

#[tokio::test]
async fn test_browser_session_capacity_tracks_open_heartbeat_and_close() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let browser_wallet_authority =
        runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &token);
    let state = browser_engine_attached_test_state(dir.path()).await;
    let wallet_provider = Arc::new(RecordingWalletProvider::default());
    state
        .provider_registry
        .as_ref()
        .unwrap()
        .register_sub_provider("wallet", wallet_provider.clone())
        .await
        .unwrap();
    let app = gateway_router(state);

    let before_response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/browser/summary")
                .header("x-elastos-home-token", token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(before_response.status(), StatusCode::OK);
    let before_body = axum::body::to_bytes(before_response.into_body(), usize::MAX)
        .await
        .unwrap();
    let before: serde_json::Value = serde_json::from_slice(&before_body).unwrap();
    assert_eq!(before["sessions"]["principal_sessions"], 0);

    let open_response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://example.com/","reason":"session capacity regression","viewport":{"width":900,"height":520},"display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(open_response.status(), StatusCode::OK);
    let open_body = axum::body::to_bytes(open_response.into_body(), usize::MAX)
        .await
        .unwrap();
    let opened: serde_json::Value = serde_json::from_slice(&open_body).unwrap();
    let page_id = opened["engine_page"]["page_id"].as_str().unwrap();
    let cleanup_id = browser_cleanup_id(&opened);
    wallet_provider
        .assert_v2_account_reads(&browser_wallet_authority, 2)
        .await;

    let after_open_response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/browser/summary")
                .header("x-elastos-home-token", token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(after_open_response.status(), StatusCode::OK);
    let after_open_body = axum::body::to_bytes(after_open_response.into_body(), usize::MAX)
        .await
        .unwrap();
    let after_open: serde_json::Value = serde_json::from_slice(&after_open_body).unwrap();
    assert_eq!(after_open["sessions"]["active_sessions"], 1);
    assert_eq!(after_open["sessions"]["principal_sessions"], 1);
    assert_eq!(
        after_open["sessions"]["heartbeat"]["route"],
        "/api/apps/browser/pages/:page_id/heartbeat"
    );

    let heartbeat_response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/heartbeat"))
                .header("x-elastos-home-token", token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(heartbeat_response.status(), StatusCode::OK);

    let close_response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body(cleanup_id))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(close_response.status(), StatusCode::OK);

    let after_close_response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/browser/summary")
                .header("x-elastos-home-token", token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(after_close_response.status(), StatusCode::OK);
    let after_close_body = axum::body::to_bytes(after_close_response.into_body(), usize::MAX)
        .await
        .unwrap();
    let after_close: serde_json::Value = serde_json::from_slice(&after_close_body).unwrap();
    assert_eq!(after_close["sessions"]["active_sessions"], 0);
    assert_eq!(after_close["sessions"]["principal_sessions"], 0);
}

#[tokio::test]
async fn test_browser_profile_reset_refuses_route_open_live_page() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let app = gateway_router(browser_engine_attached_test_state(dir.path()).await);

    let open_response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://example.com/","reason":"profile reset route live-page regression","viewport":{"width":900,"height":520},"display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(open_response.status(), StatusCode::OK);
    let open_body = axum::body::to_bytes(open_response.into_body(), usize::MAX)
        .await
        .unwrap();
    let opened: serde_json::Value = serde_json::from_slice(&open_body).unwrap();
    let page_id = opened["engine_page"]["page_id"].as_str().unwrap();
    let cleanup_id = browser_cleanup_id(&opened);

    let reset_response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/profile/reset")
                .header("x-elastos-home-token", token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reset_response.status(), StatusCode::CONFLICT);
    let reset_body = axum::body::to_bytes(reset_response.into_body(), usize::MAX)
        .await
        .unwrap();
    let reset_message = String::from_utf8(reset_body.to_vec()).unwrap();
    assert!(reset_message.contains("requires all Browser pages"));

    let close_response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body(cleanup_id))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(close_response.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_browser_session_capacity_tracks_multiple_pages_for_principal() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let first_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let second_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let close_calls = BrowserCloseCallRecorder::new();
    let app = gateway_router(
        browser_engine_remote_carrier_exit_test_state_with_close_calls(
            dir.path(),
            close_calls.clone(),
        )
        .await,
    );

    let first_open_response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", first_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://ela.city/","reason":"first Browser page","viewport":{"width":960,"height":540},"display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(first_open_response.status(), StatusCode::OK);
    let first_open_body = axum::body::to_bytes(first_open_response.into_body(), usize::MAX)
        .await
        .unwrap();
    let first_opened: serde_json::Value = serde_json::from_slice(&first_open_body).unwrap();
    let first_page_id = first_opened["engine_page"]["page_id"]
        .as_str()
        .unwrap()
        .to_string();
    let first_stream_id = first_opened["stream_session"]["stream_id"]
        .as_str()
        .unwrap()
        .to_string();
    let first_cleanup_id = browser_cleanup_id(&first_opened).to_string();

    let second_open_response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", second_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://ela.city/","reason":"second Browser page","viewport":{"width":960,"height":540},"display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(second_open_response.status(), StatusCode::OK);
    let second_open_body = axum::body::to_bytes(second_open_response.into_body(), usize::MAX)
        .await
        .unwrap();
    let second_opened: serde_json::Value = serde_json::from_slice(&second_open_body).unwrap();
    let second_page_id = second_opened["engine_page"]["page_id"]
        .as_str()
        .unwrap()
        .to_string();
    let second_stream_id = second_opened["stream_session"]["stream_id"]
        .as_str()
        .unwrap()
        .to_string();
    let second_cleanup_id = browser_cleanup_id(&second_opened).to_string();

    assert_ne!(
        first_page_id, second_page_id,
        "additional launches must create a new tracked page"
    );
    assert_ne!(
        first_stream_id, second_stream_id,
        "additional launches must receive a new Runtime stream"
    );
    {
        let calls = close_calls.snapshot().await;
        assert_eq!(calls.len(), 0);
    }

    let after_open_response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/browser/summary")
                .header("x-elastos-home-token", first_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(after_open_response.status(), StatusCode::OK);
    let after_open_body = axum::body::to_bytes(after_open_response.into_body(), usize::MAX)
        .await
        .unwrap();
    let after_open: serde_json::Value = serde_json::from_slice(&after_open_body).unwrap();
    assert_eq!(
        after_open["sessions"]["schema"],
        "elastos.browser.session-capacity/v1"
    );
    assert_eq!(after_open["sessions"]["active_sessions"], 2);
    assert_eq!(after_open["sessions"]["launching_sessions"], 0);
    assert_eq!(after_open["sessions"]["total_sessions"], 2);
    assert_eq!(after_open["sessions"]["principal_sessions"], 2);
    assert_eq!(after_open["sessions"]["max_active_sessions"], 4);
    assert_eq!(after_open["sessions"]["max_sessions_per_principal"], 4);
    assert_eq!(after_open["sessions"]["capacity_available"], true);
    let lifecycle = &after_open["sessions"]["lifecycle"];
    assert_eq!(lifecycle["schema"], "elastos.browser.lifecycle-status/v1");
    assert_eq!(lifecycle["owner"], "runtime_gateway");
    let lifecycle_sessions = lifecycle["sessions"].as_array().unwrap();
    assert_eq!(lifecycle_sessions.len(), 2);
    let lifecycle_text = lifecycle.to_string();
    assert!(
        !lifecycle_text.contains(first_page_id.as_str()),
        "Browser lifecycle must not expose raw page ids"
    );
    assert!(
        !lifecycle_text.contains("person:local"),
        "Browser lifecycle must not expose raw principal ids"
    );
    for session in lifecycle_sessions {
        assert_eq!(session["phase"], "ACTIVE_SESSION");
        assert!(session["page_id"].as_str().unwrap().starts_with("sha256:"));
        assert!(session["session_id"]
            .as_str()
            .unwrap()
            .starts_with("sha256:"));
        assert!(session["owner_launch_id"]
            .as_str()
            .unwrap()
            .starts_with("sha256:"));
        assert!(session["principal_id"]
            .as_str()
            .unwrap()
            .starts_with("sha256:"));
        assert!(session["profile_key_hash"]
            .as_str()
            .unwrap()
            .starts_with("sha256:"));
        assert_eq!(session["exit_id"], "local-runtime");
        assert_eq!(session["warm_vm"], false);
        assert!(session["age_ms"].as_u64().is_some());
        assert!(session["last_navigation_at"].as_u64().is_some());
        assert!(session["pending_launch_age_ms"].is_null());
        assert!(session["failure_reason"].is_null());
    }

    let first_heartbeat_response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{first_page_id}/heartbeat"))
                .header("x-elastos-home-token", first_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(first_heartbeat_response.status(), StatusCode::OK);
    let first_heartbeat_body =
        axum::body::to_bytes(first_heartbeat_response.into_body(), usize::MAX)
            .await
            .unwrap();
    let first_heartbeat: serde_json::Value = serde_json::from_slice(&first_heartbeat_body).unwrap();
    assert_eq!(
        first_heartbeat["schema"],
        "elastos.browser.page-heartbeat/v1"
    );
    assert_eq!(
        first_heartbeat["page_id"].as_str(),
        Some(first_page_id.as_str())
    );

    let second_heartbeat_response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!(
                    "/api/apps/browser/pages/{second_page_id}/heartbeat"
                ))
                .header("x-elastos-home-token", second_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(second_heartbeat_response.status(), StatusCode::OK);
    let second_heartbeat_body =
        axum::body::to_bytes(second_heartbeat_response.into_body(), usize::MAX)
            .await
            .unwrap();
    let second_heartbeat: serde_json::Value =
        serde_json::from_slice(&second_heartbeat_body).unwrap();
    assert_eq!(
        second_heartbeat["schema"],
        "elastos.browser.page-heartbeat/v1"
    );
    assert_eq!(
        second_heartbeat["page_id"].as_str(),
        Some(second_page_id.as_str())
    );

    let first_close_response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{first_page_id}/close"))
                .header("x-elastos-home-token", first_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body(&first_cleanup_id))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(first_close_response.status(), StatusCode::OK);
    {
        let calls = close_calls.snapshot().await;
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["op"], "close_stream");
        assert_eq!(calls[0]["stream_id"], first_stream_id);
        assert_eq!(calls[0]["principal_id"], authority.principal_id);
    }

    let second_close_response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{second_page_id}/close"))
                .header("x-elastos-home-token", second_token)
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body(&second_cleanup_id))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(second_close_response.status(), StatusCode::OK);
    {
        let calls = close_calls.snapshot().await;
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[1]["op"], "close_stream");
        assert_eq!(calls[1]["stream_id"], second_stream_id);
        assert_eq!(calls[1]["principal_id"], authority.principal_id);
    }

    let after_all_close_response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/browser/summary")
                .header("x-elastos-home-token", first_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(after_all_close_response.status(), StatusCode::OK);
    let after_all_close_body =
        axum::body::to_bytes(after_all_close_response.into_body(), usize::MAX)
            .await
            .unwrap();
    let after_all_close: serde_json::Value = serde_json::from_slice(&after_all_close_body).unwrap();
    assert_eq!(after_all_close["sessions"]["active_sessions"], 0);
    assert_eq!(after_all_close["sessions"]["total_sessions"], 0);
    assert_eq!(after_all_close["sessions"]["principal_sessions"], 0);
}

#[tokio::test]
async fn test_browser_open_fails_closed_when_display_session_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let app = gateway_router(browser_engine_attached_test_state(dir.path()).await);

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://glidefinance.io/","reason":"open browser page","display_mode":"native_surface","guarantee_level":"policy_webview"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["code"], "request_rejected");
    assert_eq!(
        payload["message"],
        "Browser requires a VM Engine and a WebRTC display."
    );
    assert_eq!(payload["outcome"]["state"], "terminal_pre_effect_failure");
    assert_eq!(
        payload["outcome"]["effects"],
        json!({
            "page_acquired": false, "vm_acquired": false, "stream_acquired": false
        })
    );
    assert!(!dir.path().join("browser-lifecycle").exists());
    assert!(!dir.path().join("browser-streams").exists());
}

#[tokio::test]
async fn test_browser_open_reports_engine_capacity_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let app = gateway_router(browser_engine_attached_test_state(dir.path()).await);

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://capacity-unavailable.invalid/","reason":"capacity unavailable regression","display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["schema"], "elastos.browser.open-error/v1");
    assert_eq!(payload["ok"], false);
    assert_eq!(payload["code"], "browser_capacity_unavailable");
    assert_eq!(
        payload["outcome"]["schema"],
        "elastos.browser.open-outcome/v1"
    );
    assert_eq!(payload["outcome"]["state"], "terminal_post_effect_cleanup");
    assert_eq!(payload["outcome"]["effects"]["page_acquired"], false);
    assert_eq!(payload["outcome"]["effects"]["vm_acquired"], false);
    assert_eq!(payload["outcome"]["effects"]["stream_acquired"], true);
    assert_eq!(browser_page_session_count(dir.path()).await, 0);
    assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 0);
    assert_eq!(browser_stream_cleanup_obligation_count(dir.path()).await, 0);
}

#[tokio::test]
async fn test_browser_async_open_reports_structured_post_dispatch_cleanup() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let app = gateway_router(browser_engine_attached_test_state(dir.path()).await);

    let accepted = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://resources-in-use.invalid/","reason":"structured post-dispatch cleanup regression","display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm","async_open":true}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(accepted.status(), StatusCode::ACCEPTED);
    let accepted = axum::body::to_bytes(accepted.into_body(), usize::MAX)
        .await
        .unwrap();
    let accepted: serde_json::Value = serde_json::from_slice(&accepted).unwrap();
    let open_id = accepted["open_id"].as_str().unwrap();

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    let failed = loop {
        let response = app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .uri(format!("/api/apps/browser/open/{open_id}"))
                    .header("x-elastos-home-token", token.clone())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let status: serde_json::Value = serde_json::from_slice(&body).unwrap();
        if status["status"] == "failed" {
            break status;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "async Browser open did not reach a terminal failure in time; last status: {status}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    };
    assert_eq!(
        failed["error"]["outcome"]["state"],
        "terminal_post_effect_cleanup"
    );
    assert_eq!(failed["error"]["code"], "resources_in_use");
    assert_eq!(
        failed["error"]["outcome"]["effects"]["page_acquired"],
        false
    );
    assert_eq!(failed["error"]["outcome"]["effects"]["vm_acquired"], false);
    assert_eq!(
        failed["error"]["outcome"]["effects"]["stream_acquired"],
        true
    );
    assert_eq!(browser_page_session_count(dir.path()).await, 0);
    assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 0);
    assert_eq!(browser_stream_cleanup_obligation_count(dir.path()).await, 0);
}

#[tokio::test]
async fn test_browser_resources_in_use_requires_exact_did_not_act_reconciliation() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let (state, close_calls, reconciliation_calls) = browser_engine_reconciliation_test_state(
        dir.path(),
        MockDispatchedBrowserLaunchFailure::DidNotActResourcesInUse,
    )
    .await;
    let app = gateway_router(state);

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://resources-in-use.invalid/","reason":"exact DidNotAct reconciliation","display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["code"], "resources_in_use");
    assert_eq!(payload["outcome"]["state"], "terminal_post_effect_cleanup");
    assert_eq!(payload["outcome"]["effects"]["page_acquired"], false);
    assert_eq!(payload["outcome"]["effects"]["vm_acquired"], false);
    assert_eq!(payload["outcome"]["effects"]["stream_acquired"], true);
    assert_eq!(reconciliation_calls.count(), 1);
    assert_eq!(close_calls.snapshot().await.len(), 0);
    assert_eq!(browser_page_session_count(dir.path()).await, 0);
    assert_eq!(
        browser_launch_reconciliation_obligation_count(dir.path()).await,
        0
    );
}

fn write_browser_vz_transport_test_config(data_dir: &std::path::Path) {
    let config_dir = data_dir.join("config");
    std::fs::create_dir_all(&config_dir).unwrap();
    let path = config_dir.join("browser-vz-vsock-transport.json");
    std::fs::write(
        &path,
        serde_json::to_vec(&serde_json::json!({
            "schema": "elastos.browser.vz-transport-config/v1",
            "enabled": true,
            "turn_listen_host": "127.0.0.1",
            "turn_advertised_host": "127.0.0.1",
            "turn_relay_host": "127.0.0.1",
            "turn_port_start": 43300,
            "turn_port_end": 43331,
            "turn_relay_port_start": 43400,
            "turn_relay_port_end": 43527,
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
    #[cfg(unix)]
    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
}

#[tokio::test]
async fn test_exact_vz_did_not_act_releases_all_runtime_obligations_without_reconciliation() {
    let dir = tempfile::tempdir().unwrap();
    write_browser_vz_transport_test_config(dir.path());
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let (state, close_calls, reconciliation_calls) = browser_engine_reconciliation_test_state(
        dir.path(),
        MockDispatchedBrowserLaunchFailure::ExactVzDidNotAct,
    )
    .await;
    let app = gateway_router(state);

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://exact-vz-did-not-act.invalid/","reason":"consume exact VZ DidNotAct","display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();

    let response_status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        response_status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "{payload}"
    );
    assert_eq!(payload["outcome"]["state"], "terminal_post_effect_cleanup");
    assert_eq!(payload["outcome"]["effects"]["page_acquired"], false);
    assert_eq!(payload["outcome"]["effects"]["vm_acquired"], false);
    assert_eq!(payload["outcome"]["effects"]["stream_acquired"], true);
    assert_eq!(reconciliation_calls.count(), 0);
    assert!(close_calls.snapshot().await.is_empty());
    assert_eq!(browser_page_session_count(dir.path()).await, 0);
    assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 0);
    assert_eq!(browser_stream_cleanup_obligation_count(dir.path()).await, 0);
    assert_eq!(
        browser_launch_reconciliation_obligation_count(dir.path()).await,
        0
    );
    assert!(!dir.path().join("browser-lifecycle").exists());
    assert!(!dir.path().join("browser-streams").exists());
}

#[tokio::test]
async fn test_mismatched_vz_did_not_act_remains_fail_closed() {
    let dir = tempfile::tempdir().unwrap();
    write_browser_vz_transport_test_config(dir.path());
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let (state, close_calls, reconciliation_calls) = browser_engine_reconciliation_test_state(
        dir.path(),
        MockDispatchedBrowserLaunchFailure::MismatchedVzDidNotAct,
    )
    .await;
    let app = gateway_router(state);

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://mismatched-vz-did-not-act.invalid/","reason":"reject substituted VZ DidNotAct","display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();

    let response_status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        response_status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "{payload}"
    );
    assert_eq!(payload["outcome"]["state"], "cleanup_pending");
    assert_eq!(
        payload["outcome"]["ownership"],
        "launch_reconciliation_pending"
    );
    assert_eq!(reconciliation_calls.count(), 1);
    assert!(close_calls.snapshot().await.is_empty());
    assert_eq!(
        browser_launch_reconciliation_obligation_count(dir.path()).await,
        1
    );
}

#[tokio::test]
async fn test_exact_terminal_vz_settlement_releases_restart_reconciliation_obligations() {
    let dir = tempfile::tempdir().unwrap();
    write_browser_vz_transport_test_config(dir.path());
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let (state, close_calls, reconciliation_calls) = browser_engine_reconciliation_test_state(
        dir.path(),
        MockDispatchedBrowserLaunchFailure::TerminalVzSettlement,
    )
    .await;
    let app = gateway_router(state);

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://terminal-vz-settlement.invalid/","reason":"consume exact terminal VZ settlement","display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["outcome"]["state"], "terminal_post_effect_cleanup");
    assert_eq!(payload["outcome"]["effects"]["page_acquired"], false);
    assert_eq!(payload["outcome"]["effects"]["vm_acquired"], false);
    assert_eq!(reconciliation_calls.count(), 1);
    assert!(close_calls.snapshot().await.is_empty());
    assert_eq!(browser_page_session_count(dir.path()).await, 0);
    assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 0);
    assert_eq!(browser_stream_cleanup_obligation_count(dir.path()).await, 0);
    assert_eq!(
        browser_launch_reconciliation_obligation_count(dir.path()).await,
        0
    );
    assert!(!dir.path().join("browser-lifecycle").exists());
    assert!(!dir.path().join("browser-streams").exists());
}

/// A VPN app can answer every name with an address that it made up. Browser's
/// way out asks none of those, so the page does not open, and the owner reads
/// why. Home looks a name up only where Browser's way out does.
#[tokio::test]
async fn test_browser_open_names_a_vpn_app_that_hides_the_address() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static ASKED: AtomicUsize = AtomicUsize::new(0);
    let relay = json!({"schema": "elastos.browser.local-exit.config/v1"});
    let proxied = json!({"upstream_http_proxy": {"url": "http://proxy.example:3128"}});
    let hidden = ("hidden.example", "real_address_unavailable", 1);
    for ((host, code, asked), config, remote_exit, background) in [
        (hidden, Some(&relay), "", false),
        (hidden, Some(&relay), "", true),
        (
            ("mixed.example", "provider_error", 1),
            Some(&relay),
            "",
            false,
        ),
        (
            ("open.example", "provider_error", 1),
            Some(&relay),
            "",
            false,
        ),
        // The names go to a proxy. The page through another Home ends before
        // the Engine here; page_on_own_connection_tests has the rule for it.
        (
            ("hidden.example", "provider_error", 0),
            Some(&proxied),
            "",
            false,
        ),
        (
            ("hidden.example", "provider_error", 0),
            Some(&relay),
            "exit-one",
            false,
        ),
        (("hidden.example", "provider_error", 0), None, "", false),
        (("198.18.0.5", "provider_error", 0), Some(&relay), "", false),
        // A name that nobody has is told as that, and not as a fault of Browser.
        // Browser's own lost connection is one.
        (
            ("no-website.example", "website_did_not_open", 1),
            Some(&relay),
            "",
            true,
        ),
        (
            ("no-way-out.example", "provider_error", 1),
            Some(&relay),
            "",
            false,
        ),
        // A website that never answers did not open either. Browser that does
        // not answer itself is a fault of Browser.
        (
            ("no-answer.example", "website_did_not_open", 1),
            Some(&relay),
            "",
            true,
        ),
        (
            ("no-page.example", "provider_error", 1),
            Some(&relay),
            "",
            false,
        ),
        (
            ("no-website-hidden.example", "real_address_unavailable", 1),
            Some(&relay),
            "",
            false,
        ),
        // The Engine named another cause.
        (
            ("profile-recovery.invalid", "profile_recovery_required", 0),
            Some(&relay),
            "",
            false,
        ),
    ] {
        let case = format!("{host} {config:?} {remote_exit:?} {background}");
        let dir = tempfile::tempdir().unwrap();
        write_browser_vz_transport_test_config(dir.path());
        if let Some(config) = config {
            let path = dir.path().join("config/browser-local-exit.json");
            std::fs::write(path, config.to_string()).unwrap();
        }
        let authority = passkey_authority(dir.path());
        let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
        let (state, _, _) = browser_engine_reconciliation_test_state(
            dir.path(),
            MockDispatchedBrowserLaunchFailure::TerminalVzSettlement,
        )
        .await;
        let app = gateway_router(state);
        ASKED.store(0, Ordering::SeqCst);
        crate::tls_provider::TEST_LOOKUP.set(|name| {
            ASKED.fetch_add(1, Ordering::SeqCst);
            let found: &[[u8; 4]] = match name {
                "hidden.example" | "no-website-hidden.example" => {
                    &[[198, 18, 0, 5], [198, 19, 0, 5]]
                }
                "mixed.example" => &[[198, 18, 0, 5], [10, 0, 0, 1]],
                _ => &[[93, 184, 216, 34]],
            };
            Ok(found.iter().map(|ip| (*ip, 0).into()).collect())
        });
        let ask = async |request: axum::http::request::Builder, body: Body| {
            let request = request
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(body)
                .unwrap();
            let answer = app.clone().oneshot(request).await.unwrap().into_body();
            let answer = axum::body::to_bytes(answer, usize::MAX).await.unwrap();
            serde_json::from_slice::<serde_json::Value>(&answer).unwrap()
        };
        let open = test_browser_request("localhost:61180", "null")
            .method("POST")
            .uri("/api/apps/browser/open");
        let page = json!({
            "url": format!("https://{host}/"), "reason": "the VPN app is named",
            "display_mode": "webrtc_remote_display", "guarantee_level": "mechanism_microvm",
            "remote_exit_id": remote_exit, "async_open": background,
        });
        let mut answer = ask(open, Body::from(page.to_string())).await;
        if background {
            let status = answer["status_url"].as_str().unwrap().to_owned();
            let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
            answer = loop {
                let read = test_browser_request("localhost:61180", "null").uri(&status);
                let read = ask(read, Body::empty()).await;
                if read["status"] == "failed" {
                    break read["error"].clone();
                }
                assert!(tokio::time::Instant::now() < deadline, "{case}: {read}");
                tokio::time::sleep(Duration::from_millis(25)).await;
            };
        }
        crate::tls_provider::TEST_LOOKUP.set(crate::named_addresses::system_lookup);
        assert_eq!(answer["code"], code, "{case}: {answer}");
        assert_eq!(ASKED.load(Ordering::SeqCst), asked, "{case}");
        let says = "A VPN app on this computer hides the real address. Turn off its fake-IP mode.";
        assert_eq!(
            answer["message"] == says,
            code == "real_address_unavailable",
            "{case}: {answer}"
        );
        assert_eq!(
            answer["message"] == "This website did not open. Check the address, or try again.",
            code == "website_did_not_open",
            "{case}: {answer}"
        );
        assert!(!answer.to_string().contains("net::"), "{case}: {answer}");
        if remote_exit.is_empty() {
            assert_eq!(answer["outcome"]["state"], "terminal_post_effect_cleanup");
            assert_eq!(answer["outcome"]["effects"]["vm_acquired"], false);
        }
        assert_eq!(browser_page_session_count(dir.path()).await, 0);
    }
}

/// A start failed, and the way out of its page closed a little later. Browser's
/// window then stayed shut: for a quarter of an hour, or until Home started anew.
#[tokio::test]
async fn test_browser_opens_again_when_a_failed_start_closed_its_stream_later() {
    use MockDispatchedBrowserLaunchFailure::{ExactVzDidNotAct, TerminalVzSettlement};
    crate::tls_provider::TEST_LOOKUP.set(|_| Ok(vec![([93, 184, 216, 34], 0).into()]));
    for (failure, address, code) in [
        (ExactVzDidNotAct, "https://first.invalid/", "provider_error"),
        (
            TerminalVzSettlement,
            "https://first.invalid/",
            "provider_error",
        ),
        // The reason stays the one of the website, however long its end takes.
        (
            TerminalVzSettlement,
            "https://no-website.example/",
            "website_did_not_open",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        write_browser_vz_transport_test_config(dir.path());
        let authority = passkey_authority(dir.path());
        let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
        let exit = MockExitThatClosesLate {
            exit: MockAttachedExitProvider {
                relay_ipc_path: None,
                stream_id: mock_attached_stream_id(dir.path()),
            },
            close_failures: std::sync::atomic::AtomicUsize::new(1),
        };
        let (state, _, _) =
            browser_engine_reconciliation_test_state_with_exit(dir.path(), failure, Arc::new(exit))
                .await;
        let app = gateway_router(state.clone());
        let ask = async |request: axum::http::request::Builder, body: Body| {
            let request = request
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json");
            let answer = app.clone().oneshot(request.body(body).unwrap()).await;
            let (head, body) = answer.unwrap().into_parts();
            let body = axum::body::to_bytes(body, usize::MAX).await.unwrap();
            (head.status, String::from_utf8(body.to_vec()).unwrap())
        };
        let open = async |url: &str| {
            let page = json!({
                "url": url, "reason": "a start that failed", "async_open": true,
                "display_mode": "webrtc_remote_display", "guarantee_level": "mechanism_microvm",
            });
            let request = test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open");
            ask(request, Body::from(page.to_string())).await
        };
        let ended = async |accepted: &str| {
            let accepted: serde_json::Value = serde_json::from_str(accepted).unwrap();
            let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
            loop {
                let read = test_browser_request("localhost:61180", "null")
                    .uri(accepted["status_url"].as_str().unwrap());
                let (_, read) = ask(read, Body::empty()).await;
                let read: serde_json::Value = serde_json::from_str(&read).unwrap();
                if read["status"] != "pending" {
                    break read;
                }
                assert!(tokio::time::Instant::now() < deadline, "{read}");
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        };
        let (_, first) = open(address).await;
        let failed = ended(&first).await;
        let pending = &failed["error"]["outcome"];
        assert_eq!(pending["state"], "cleanup_pending", "{failed}");
        assert_eq!(failed["error"]["code"], code, "{failed}");
        // Its stream is open, so nothing else starts and the answer stays.
        assert_eq!(browser_stream_cleanup_obligation_count(dir.path()).await, 1);
        assert_eq!(open(address).await.1, first);
        let (status, _) = open("https://second.invalid/").await;
        assert_eq!(status, StatusCode::CONFLICT);

        assert!(cleanup_stale_browser_pages(&state).await);
        assert_eq!(browser_stream_cleanup_obligation_count(dir.path()).await, 0);
        assert_eq!(browser_page_session_count(dir.path()).await, 0);
        let (status, second) = open("https://second.invalid/").await;
        assert_eq!(status, StatusCode::ACCEPTED, "{second}");
        // Nothing of the first start is in the way of the second.
        let second = ended(&second).await;
        assert_ne!(second["error"]["code"], "runtime_error", "{second}");
        // Who still asks for the first one reads how it ended.
        assert_eq!(ended(&first).await, failed);
    }
    crate::tls_provider::TEST_LOOKUP.set(crate::named_addresses::system_lookup);
}

#[tokio::test]
async fn test_browser_space_refusal_preserves_counts_and_cleanup_ownership() {
    for (suffix, valid, terminal) in [
        ("", true, true),
        ("", true, false),
        ("unknown", false, true),
        ("counts", false, true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        write_browser_vz_transport_test_config(dir.path());
        let authority = passkey_authority(dir.path());
        let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
        let (state, close_calls, reconciliation_calls) = browser_engine_reconciliation_test_state(
            dir.path(),
            if terminal {
                MockDispatchedBrowserLaunchFailure::TerminalVzSettlement
            } else {
                MockDispatchedBrowserLaunchFailure::MismatchedTerminalVzSettlement
            },
        )
        .await;
        let response = gateway_router(state).oneshot(
            test_browser_request("localhost:61180", "null").method("POST")
                .uri("/api/apps/browser/open").header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(serde_json::json!({
                    "url": format!("https://space-refusal.invalid/{suffix}"),
                    "reason": "space refusal keeps cleanup ownership",
                    "display_mode": "webrtc_remote_display", "guarantee_level": "mechanism_microvm",
                }).to_string())).unwrap(),
        ).await.unwrap();
        assert_eq!(
            response.status(),
            if valid {
                StatusCode::SERVICE_UNAVAILABLE
            } else {
                StatusCode::INTERNAL_SERVER_ERROR
            }
        );
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(!String::from_utf8_lossy(&body).contains("private engine diagnostic"));
        if valid {
            assert_eq!(
                payload["refusal"],
                serde_json::json!({"code": "insufficient_free_space", "required_bytes": 8589934592_u64, "available_bytes": 8589934591_u64})
            );
        } else {
            assert!(payload.get("refusal").is_none());
        }
        assert_eq!(
            payload["outcome"]["state"],
            if terminal {
                "terminal_post_effect_cleanup"
            } else {
                "cleanup_pending"
            }
        );
        if terminal {
            assert_eq!(payload["outcome"]["effects"]["page_acquired"], false);
            assert_eq!(payload["outcome"]["effects"]["vm_acquired"], false);
        }
        assert_eq!(reconciliation_calls.count(), 1);
        assert!(close_calls.snapshot().await.is_empty());
        assert_eq!(
            browser_launch_reconciliation_obligation_count(dir.path()).await,
            usize::from(!terminal)
        );
    }
}

#[tokio::test]
async fn test_browser_profile_recovery_requires_exact_terminal_settlement() {
    for (failure, terminal) in [
        (
            MockDispatchedBrowserLaunchFailure::TerminalVzSettlement,
            true,
        ),
        (
            MockDispatchedBrowserLaunchFailure::MismatchedTerminalVzSettlement,
            false,
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        write_browser_vz_transport_test_config(dir.path());
        let authority = passkey_authority(dir.path());
        let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
        let (state, close_calls, reconciliation_calls) =
            browser_engine_reconciliation_test_state(dir.path(), failure).await;
        let app = gateway_router(state);

        let response = app
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .method("POST")
                    .uri("/api/apps/browser/open")
                    .header("x-elastos-home-token", token)
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"url":"https://profile-recovery.invalid/","reason":"profile recovery keeps exact cleanup authority","display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(payload["schema"], "elastos.browser.open-error/v1");
        assert_eq!(payload["code"], "profile_recovery_required");
        assert_eq!(reconciliation_calls.count(), 1);
        assert!(close_calls.snapshot().await.is_empty());
        assert_eq!(browser_page_session_count(dir.path()).await, 0);
        assert_eq!(
            browser_launch_reconciliation_obligation_count(dir.path()).await,
            usize::from(!terminal)
        );
        if terminal {
            assert_eq!(payload["outcome"]["state"], "terminal_post_effect_cleanup");
            assert_eq!(payload["outcome"]["effects"]["page_acquired"], false);
            assert_eq!(payload["outcome"]["effects"]["vm_acquired"], false);
            assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 0);
            assert_eq!(browser_stream_cleanup_obligation_count(dir.path()).await, 0);
        } else {
            assert_eq!(payload["outcome"]["state"], "cleanup_pending");
            assert_eq!(
                payload["outcome"]["ownership"],
                "launch_reconciliation_pending"
            );
        }
    }
}

#[tokio::test]
async fn test_mismatched_terminal_vz_settlement_retains_restart_reconciliation_ownership() {
    let dir = tempfile::tempdir().unwrap();
    write_browser_vz_transport_test_config(dir.path());
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let (state, close_calls, reconciliation_calls) = browser_engine_reconciliation_test_state(
        dir.path(),
        MockDispatchedBrowserLaunchFailure::MismatchedTerminalVzSettlement,
    )
    .await;
    let app = gateway_router(state);

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://mismatched-terminal-vz.invalid/","reason":"retain mismatched terminal VZ settlement","display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();

    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["outcome"]["state"], "cleanup_pending");
    assert_eq!(
        payload["outcome"]["ownership"],
        "launch_reconciliation_pending"
    );
    assert_eq!(reconciliation_calls.count(), 1);
    assert!(close_calls.snapshot().await.is_empty());
    assert_eq!(
        browser_launch_reconciliation_obligation_count(dir.path()).await,
        1
    );
}

#[tokio::test]
async fn test_browser_launch_response_loss_reconciles_and_closes_exact_effect() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let (state, close_calls, reconciliation_calls) = browser_engine_reconciliation_test_state(
        dir.path(),
        MockDispatchedBrowserLaunchFailure::ResponseLoss,
    )
    .await;
    let app = gateway_router(state);

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://response-loss.invalid/","reason":"response loss reconciliation","display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["outcome"]["state"], "terminal_post_effect_cleanup");
    assert_eq!(payload["outcome"]["effects"]["page_acquired"], true);
    assert_eq!(payload["outcome"]["effects"]["vm_acquired"], true);
    assert_eq!(close_calls.snapshot().await.len(), 1);
    assert_eq!(reconciliation_calls.count(), 1);
    assert_eq!(browser_page_session_count(dir.path()).await, 0);
    assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 0);
    assert_eq!(
        browser_launch_reconciliation_obligation_count(dir.path()).await,
        0
    );
}

#[tokio::test]
async fn test_browser_open_preserves_profile_transfer_instruction() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let state = browser_engine_attached_test_state(dir.path()).await;
    let placements = dir
        .path()
        .join("Runtime/BrowserLifecycle/remote-engine-profiles");
    std::fs::create_dir_all(&placements).unwrap();
    std::fs::write(
        placements.join("foreign.json"),
        json!({"principal_id": authority.principal_id, "peer": "runtime-b"}).to_string(),
    )
    .unwrap();
    let response = gateway_router(state)
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://placement.invalid/","display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let body = axum::body::to_bytes(response.into_body(), 32768)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        payload["message"],
        "This Browser profile requires an approved transfer from its owning Runtime"
    );
    assert_eq!(payload["outcome"]["state"], "terminal_pre_effect_failure");
    assert_eq!(payload["outcome"]["effects"]["page_acquired"], false);
    assert_eq!(payload["outcome"]["effects"]["vm_acquired"], false);
    assert_eq!(payload["outcome"]["effects"]["stream_acquired"], false);
    assert_eq!(browser_page_session_count(dir.path()).await, 0);
}

#[tokio::test]
async fn test_browser_malformed_success_reconciles_instead_of_releasing_ownership() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let (state, close_calls, reconciliation_calls) = browser_engine_reconciliation_test_state(
        dir.path(),
        MockDispatchedBrowserLaunchFailure::MalformedSuccess,
    )
    .await;
    let app = gateway_router(state);

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://malformed-success.invalid/","reason":"malformed success reconciliation","display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(!String::from_utf8_lossy(&body).contains("/private/engine/rootfs.img"));
    assert_eq!(
        payload["message"],
        "Browser Engine failed to start cleanly."
    );
    assert_eq!(payload["code"], "provider_error");
    assert_eq!(payload["outcome"]["state"], "terminal_post_effect_cleanup");
    assert_eq!(close_calls.snapshot().await.len(), 1);
    assert_eq!(reconciliation_calls.count(), 1);
    assert_eq!(
        browser_launch_reconciliation_obligation_count(dir.path()).await,
        0
    );
}

#[tokio::test]
async fn test_browser_provider_crash_blocks_until_terminal_proof_then_allows_new_generation() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let retry_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let terminal_retry_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let (state, close_calls, reconciliation_calls) = browser_engine_reconciliation_test_state(
        dir.path(),
        MockDispatchedBrowserLaunchFailure::PendingThenTerminal,
    )
    .await;
    let app = gateway_router(state);

    let first = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://provider-crash.invalid/","reason":"provider crash reconciliation","display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(first.status(), StatusCode::SERVICE_UNAVAILABLE);
    let first = axum::body::to_bytes(first.into_body(), usize::MAX)
        .await
        .unwrap();
    let first: serde_json::Value = serde_json::from_slice(&first).unwrap();
    assert_eq!(first["outcome"]["state"], "cleanup_pending");
    assert_eq!(
        first["outcome"]["effects"]["page_acquired"],
        serde_json::Value::Null
    );
    assert_eq!(
        first["outcome"]["effects"]["vm_acquired"],
        serde_json::Value::Null
    );
    assert_eq!(
        first["outcome"]["ownership"],
        "launch_reconciliation_pending"
    );
    assert_eq!(close_calls.snapshot().await.len(), 0);
    assert_eq!(
        browser_launch_reconciliation_obligation_count(dir.path()).await,
        1
    );

    let replacement = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", retry_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://replacement.invalid/","reason":"must remain blocked","display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(replacement.status(), StatusCode::SERVICE_UNAVAILABLE);
    let replacement = axum::body::to_bytes(replacement.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(String::from_utf8(replacement.to_vec())
        .unwrap()
        .contains("cleanup is pending"));
    assert!(reconciliation_calls.count() >= 2);
    assert_eq!(
        browser_launch_reconciliation_obligation_count(dir.path()).await,
        1
    );

    let terminal_replacement = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", terminal_retry_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://replacement-after-terminal.invalid/","reason":"terminal proof permits a new generation","display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(terminal_replacement.status(), StatusCode::OK);
    let terminal_replacement = axum::body::to_bytes(terminal_replacement.into_body(), usize::MAX)
        .await
        .unwrap();
    let terminal_replacement: serde_json::Value =
        serde_json::from_slice(&terminal_replacement).unwrap();
    assert_eq!(
        terminal_replacement["engine_page"]["schema"],
        "elastos.browser.engine.page/v1"
    );
    assert_eq!(close_calls.snapshot().await.len(), 0);
    assert!(reconciliation_calls.count() >= 3);
    assert_eq!(
        browser_launch_reconciliation_obligation_count(dir.path()).await,
        0
    );
    assert_eq!(browser_page_session_count(dir.path()).await, 1);
}

#[tokio::test]
async fn test_browser_personal_sign_queues_wallet_inbox_approval() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let browser_token =
        projection_launch_token_for_authority_context(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let browser_wallet_authority =
        runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &browser_token);
    let inbox_token =
        projection_launch_token_for_authority_context(dir.path(), INBOX_CAPSULE_ID, &authority);
    let address = "0x1111111111111111111111111111111111111111";
    let account_id = format!("wallet:eip155:1:{address}");
    let provider = MockWalletProvider {
        challenges: TokioMutex::default(),
        bitcoin_challenges: TokioMutex::default(),
        accounts: TokioMutex::new(vec![json!({
            "account_id": account_id,
            "principal_id": authority.principal_id,
            "proof_binding_id": "proof:wallet:managed:eip155:1:0x1111111111111111111111111111111111111111",
            "chain_namespace": "eip155:1",
            "address": address,
            "proof_type": "managed_evm",
            "signing_available": true,
            "label": "Spending",
            "linked_at": crate::auth::now_ts()
        })]),
        approvals: TokioMutex::default(),
        defaults: TokioMutex::default(),
        ..MockWalletProvider::default()
    };
    let (state, wallet_provider) =
        wallet_test_state_with_recording_provider(dir.path(), provider).await;
    let app = gateway_router(state);

    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/wallet/request-signature")
                .header("x-elastos-home-token", browser_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{
                        "method":"personal_sign",
                        "params":["Sign into Glide","{address}"],
                        "account_id":"wallet:eip155:1:{address}",
                        "chain_namespace":"eip155:1",
                        "address":"{address}",
                        "page_url":"https://glidefinance.io/",
                        "origin":"https://glidefinance.io"
                    }}"#
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        payload["schema"],
        "elastos.browser.wallet-approval-result/v1"
    );
    assert_eq!(
        payload["approval_request"]["intent"],
        "browser_personal_sign"
    );
    assert_eq!(
        payload["approval_request"]["capsule_id"],
        BROWSER_CAPSULE_ID
    );
    wallet_provider
        .assert_v2_account_reads(&browser_wallet_authority, 1)
        .await;
    wallet_provider
        .assert_v2_approval_operations(
            &browser_wallet_authority,
            &[WalletOperationKind::RequestApproval],
        )
        .await;

    let inbox = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/inbox/summary")
                .header("x-elastos-home-token", inbox_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(inbox.status(), StatusCode::OK);
    let inbox_body = axum::body::to_bytes(inbox.into_body(), usize::MAX)
        .await
        .unwrap();
    let inbox_json: serde_json::Value = serde_json::from_slice(&inbox_body).unwrap();
    assert_eq!(inbox_json["notifications"]["attention_count"], 1);
    assert_eq!(
        home_entries_of_kind(&inbox_json["notifications"], "wallet_approval_request")[0]["title"],
        "Sign a message"
    );
}

#[tokio::test]
async fn test_browser_typed_data_sign_queues_wallet_inbox_approval() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let browser_token =
        projection_launch_token_for_authority_context(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let inbox_token =
        projection_launch_token_for_authority_context(dir.path(), INBOX_CAPSULE_ID, &authority);
    let address = "0x1111111111111111111111111111111111111111";
    let account_id = format!("wallet:eip155:20:{address}");
    let provider = MockWalletProvider {
        challenges: TokioMutex::default(),
        bitcoin_challenges: TokioMutex::default(),
        accounts: TokioMutex::new(vec![json!({
            "account_id": account_id,
            "principal_id": authority.principal_id,
            "proof_binding_id": "proof:wallet:managed:eip155:20:0x1111111111111111111111111111111111111111",
            "chain_namespace": "eip155:20",
            "address": address,
            "proof_type": "managed_evm",
            "signing_available": true,
            "label": "Spending",
            "linked_at": crate::auth::now_ts()
        })]),
        approvals: TokioMutex::default(),
        defaults: TokioMutex::default(),
        ..MockWalletProvider::default()
    };
    let app = gateway_router(wallet_test_state_with_provider(dir.path(), provider).await);
    let typed_data = json!({
        "types": {
            "EIP712Domain": [
                { "name": "name", "type": "string" },
                { "name": "chainId", "type": "uint256" }
            ],
            "Message": [
                { "name": "contents", "type": "string" }
            ]
        },
        "primaryType": "Message",
        "domain": { "name": "ElastOS Browser", "chainId": 20 },
        "message": { "contents": "Connect wallet" }
    });

    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/wallet/request-signature")
                .header("x-elastos-home-token", browser_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "method": "eth_signTypedData_v4",
                        "params": [address, typed_data],
                        "account_id": format!("wallet:eip155:20:{address}"),
                        "chain_namespace": "eip155:20",
                        "address": address,
                        "page_url": "https://ela.city/home",
                        "origin": "https://ela.city"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        payload["approval_request"]["intent"],
        "browser_typed_data_sign"
    );
    assert_eq!(
        payload["approval_request"]["resource"],
        "elastos://wallet/eip155:20/sign/browser_typed_data_sign"
    );

    let inbox = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/inbox/summary")
                .header("x-elastos-home-token", inbox_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(inbox.status(), StatusCode::OK);
    let inbox_body = axum::body::to_bytes(inbox.into_body(), usize::MAX)
        .await
        .unwrap();
    let inbox_json: serde_json::Value = serde_json::from_slice(&inbox_body).unwrap();
    assert_eq!(inbox_json["notifications"]["attention_count"], 1);
    assert_eq!(
        home_entries_of_kind(&inbox_json["notifications"], "wallet_approval_request")[0]["title"],
        "Sign typed data"
    );
}

#[tokio::test]
async fn test_browser_wallet_approval_routes_refuse_remote_page_preflight() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));

    let response = app
        .oneshot(
            Request::builder()
                .method("OPTIONS")
                .uri("/api/apps/browser/wallet/request-signature")
                .header("origin", "https://ela.city")
                .header("access-control-request-method", "POST")
                .header(
                    "access-control-request-headers",
                    "content-type,x-elastos-home-token",
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert!(response
        .headers()
        .get("access-control-allow-origin")
        .is_none());
}

struct DelayedFirstRawProvider {
    inner: Arc<dyn Provider>,
    calls: std::sync::atomic::AtomicUsize,
    delay: std::time::Duration,
    late_result_observed: Arc<std::sync::atomic::AtomicBool>,
}

impl DelayedFirstRawProvider {
    fn new(inner: Arc<dyn Provider>) -> Self {
        Self {
            inner,
            calls: std::sync::atomic::AtomicUsize::new(0),
            delay: std::time::Duration::from_millis(250),
            late_result_observed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }
}

#[async_trait::async_trait]
impl Provider for DelayedFirstRawProvider {
    async fn handle(&self, request: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        self.inner.handle(request).await
    }

    fn schemes(&self) -> Vec<&'static str> {
        self.inner.schemes()
    }

    fn name(&self) -> &'static str {
        self.inner.name()
    }

    async fn send_raw(
        &self,
        request: &serde_json::Value,
    ) -> Result<serde_json::Value, ProviderError> {
        if self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) != 0 {
            return self.inner.send_raw(request).await;
        }
        let inner = Arc::clone(&self.inner);
        let request = request.clone();
        let delay = self.delay;
        let late_result_observed = Arc::clone(&self.late_result_observed);
        let (sender, receiver) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            let result = inner.send_raw(&request).await;
            late_result_observed.store(true, std::sync::atomic::Ordering::SeqCst);
            let _ = sender.send(result);
        });
        receiver
            .await
            .map_err(|_| ProviderError::Provider("delayed provider result was discarded".into()))?
    }
}

async fn browser_wallet_read_timeout_test_state(
    cache_dir: &std::path::Path,
    wallet_provider: Arc<dyn Provider>,
    chain_provider: Arc<dyn Provider>,
) -> GatewayState {
    seed_source_browser_capsules(cache_dir);
    let registry = Arc::new(ProviderRegistry::new());
    registry
        .register_sub_provider("wallet", wallet_provider)
        .await
        .unwrap();
    registry
        .register_sub_provider("chain", chain_provider)
        .await
        .unwrap();
    GatewayState {
        provider_registry: Some(registry),
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        carrier_endpoint: None,
        collaboration_discovery_service: None,
        browser_internet: granted_browser_internet(cache_dir),
        walletconnect: Default::default(),
        identity_manager: Arc::new(std::sync::OnceLock::new()),
        cache_dir: cache_dir.to_path_buf(),
        data_dir: cache_dir.to_path_buf(),
    }
}

async fn browser_eth_call(app: axum::Router, token: &str, address: &str) -> (StatusCode, String) {
    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/wallet/read")
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "method": "eth_call",
                        "params": [{
                            "to": "0x2222222222222222222222222222222222222222",
                            "data": "0x70a082310000000000000000000000001111111111111111111111111111111111111111"
                        }, "latest"],
                        "chain_namespace": "eip155:20",
                        "address": address,
                        "page_url": "https://ela.city/",
                        "origin": "https://ela.city"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8(body.to_vec()).unwrap())
}

async fn verify_browser_wallet_read_timeout_boundary(delay_wallet_refresh: bool) {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let browser_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let address = "0x1111111111111111111111111111111111111111";
    let account_id = format!("wallet:eip155:20:{address}");
    let wallet: Arc<dyn Provider> = Arc::new(MockWalletProvider {
        challenges: TokioMutex::default(),
        bitcoin_challenges: TokioMutex::default(),
        accounts: TokioMutex::new(vec![json!({
            "account_id": account_id,
            "principal_id": authority.principal_id,
            "proof_binding_id": "proof:wallet:managed:eip155:20:0x1111111111111111111111111111111111111111",
            "chain_namespace": "eip155:20",
            "address": address,
            "proof_type": "managed_evm",
            "signing_available": true,
            "label": "Spending",
            "linked_at": crate::auth::now_ts()
        })]),
        approvals: TokioMutex::default(),
        defaults: TokioMutex::default(),
        ..MockWalletProvider::default()
    });
    let chain: Arc<dyn Provider> = Arc::new(MockChainProvider);
    let delayed = Arc::new(DelayedFirstRawProvider::new(if delay_wallet_refresh {
        Arc::clone(&wallet)
    } else {
        Arc::clone(&chain)
    }));
    let late_result_observed = Arc::clone(&delayed.late_result_observed);
    let (wallet, chain): (Arc<dyn Provider>, Arc<dyn Provider>) = if delay_wallet_refresh {
        (delayed, chain)
    } else {
        (wallet, delayed)
    };
    let app =
        gateway_router(browser_wallet_read_timeout_test_state(dir.path(), wallet, chain).await);

    // Virtual-clock elapsed proves the route gave up at its own read timeout
    // instead of waiting out the delayed provider. A real-clock bound here can
    // flake under full-suite CPU load.
    let started = tokio::time::Instant::now();
    let (first_status, first_body) = browser_eth_call(app.clone(), &browser_token, address).await;
    assert_eq!(first_status, StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(first_body, "Browser wallet read timed out");
    assert_eq!(started.elapsed(), std::time::Duration::from_millis(100));

    let (second_status, second_body) = browser_eth_call(app.clone(), &browser_token, address).await;
    assert_eq!(second_status, StatusCode::OK, "{second_body}");
    let second_payload: serde_json::Value = serde_json::from_str(&second_body).unwrap();
    assert_eq!(second_payload["method"], "eth_call");
    assert_eq!(
        second_payload["result"],
        "0x0000000000000000000000000000000000000000000000000000000000000042"
    );
    assert!(
        !late_result_observed.load(std::sync::atomic::Ordering::SeqCst),
        "the second read waited for the first provider result"
    );

    // The delayed provider result is discarded, not cancelled. Under a paused
    // clock we need to advance time past the delayed task's sleep, then settle
    // it with bounded yields.
    tokio::time::advance(std::time::Duration::from_millis(500)).await;
    let mut late_observed = false;
    for _ in 0..1_000_000 {
        if late_result_observed.load(std::sync::atomic::Ordering::SeqCst) {
            late_observed = true;
            break;
        }
        tokio::task::yield_now().await;
    }
    assert!(
        late_observed,
        "the discarded delayed provider result should still resolve in the background"
    );

    let auth_state = crate::auth::load_auth_state(dir.path()).unwrap();
    let events = auth_state
        .audit
        .iter()
        .filter(|event| event.event_type.starts_with("browser.chain_read."))
        .collect::<Vec<_>>();
    assert_eq!(events.len(), 4);
    assert_eq!(events[0].event_type, "browser.chain_read.requested");
    assert_eq!(events[1].event_type, "browser.chain_read.completed");
    assert_eq!(events[1].result, "denied");
    assert_eq!(events[0].challenge_id, events[1].challenge_id);
    assert_eq!(events[2].event_type, "browser.chain_read.requested");
    assert_eq!(events[3].event_type, "browser.chain_read.completed");
    assert_eq!(events[3].result, "allowed");
    assert_eq!(events[2].challenge_id, events[3].challenge_id);
    assert_ne!(events[0].challenge_id, events[2].challenge_id);
}

#[tokio::test(start_paused = true)]
async fn test_browser_wallet_read_timeout_does_not_poison_wallet_refresh() {
    verify_browser_wallet_read_timeout_boundary(true).await;
}

#[tokio::test(start_paused = true)]
async fn test_browser_wallet_read_timeout_does_not_poison_chain_dispatch() {
    verify_browser_wallet_read_timeout_boundary(false).await;
}

#[tokio::test]
async fn test_browser_chain_reads_route_through_chain_provider_without_inbox_approval() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let browser_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let browser_wallet_authority =
        runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &browser_token);
    let inbox_token = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &authority);
    let address = "0x1111111111111111111111111111111111111111";
    let account_id = format!("wallet:eip155:20:{address}");
    let provider = MockWalletProvider {
        challenges: TokioMutex::default(),
        bitcoin_challenges: TokioMutex::default(),
        accounts: TokioMutex::new(vec![json!({
            "account_id": account_id,
            "principal_id": authority.principal_id.clone(),
            "proof_binding_id": "proof:wallet:managed:eip155:20:0x1111111111111111111111111111111111111111",
            "chain_namespace": "eip155:20",
            "address": address,
            "proof_type": "managed_evm",
            "signing_available": true,
            "label": "Spending",
            "linked_at": crate::auth::now_ts()
        })]),
        approvals: TokioMutex::default(),
        defaults: TokioMutex::default(),
        ..MockWalletProvider::default()
    };
    let (state, wallet_provider) =
        wallet_chain_test_state_with_recording_wallet_provider(dir.path(), provider).await;
    let app = gateway_router(state);

    let block_response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/wallet/read")
                .header("x-elastos-home-token", browser_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "method": "eth_blockNumber",
                        "params": [],
                        "chain_namespace": "eip155:20",
                        "address": address,
                        "page_url": "https://ela.city/",
                        "origin": "https://ela.city"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(block_response.status(), StatusCode::OK);
    let block_body = axum::body::to_bytes(block_response.into_body(), usize::MAX)
        .await
        .unwrap();
    let block_payload: serde_json::Value = serde_json::from_slice(&block_body).unwrap();
    assert_eq!(
        block_payload["schema"],
        "elastos.browser.wallet-read-result/v1"
    );
    assert_eq!(block_payload["method"], "eth_blockNumber");
    assert_eq!(block_payload["result"], "0x2a");
    assert_eq!(block_payload["requires_approval"], false);
    assert_eq!(block_payload["authority"], "runtime_chain_provider");

    let balance_response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/wallet/read")
                .header("x-elastos-home-token", browser_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "method": "eth_getBalance",
                        "params": [address, "latest"],
                        "chain_namespace": "eip155:20",
                        "address": address,
                        "page_url": "https://ela.city/",
                        "origin": "https://ela.city"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(balance_response.status(), StatusCode::OK);
    let balance_body = axum::body::to_bytes(balance_response.into_body(), usize::MAX)
        .await
        .unwrap();
    let balance_payload: serde_json::Value = serde_json::from_slice(&balance_body).unwrap();
    assert_eq!(balance_payload["method"], "eth_getBalance");
    assert_eq!(balance_payload["result"], "0xde0b6b3a7640000");
    assert_eq!(balance_payload["requires_approval"], false);

    let call_response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/wallet/read")
                .header("x-elastos-home-token", browser_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "method": "eth_call",
                        "params": [{
                            "to": "0x2222222222222222222222222222222222222222",
                            "data": "0x70a082310000000000000000000000001111111111111111111111111111111111111111"
                        }, "latest"],
                        "chain_namespace": "eip155:20",
                        "address": address,
                        "page_url": "https://glidefinance.io/",
                        "origin": "https://glidefinance.io"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(call_response.status(), StatusCode::OK);
    let call_body = axum::body::to_bytes(call_response.into_body(), usize::MAX)
        .await
        .unwrap();
    let call_payload: serde_json::Value = serde_json::from_slice(&call_body).unwrap();
    assert_eq!(call_payload["method"], "eth_call");
    assert_eq!(
        call_payload["result"],
        "0x0000000000000000000000000000000000000000000000000000000000000042"
    );
    assert_eq!(call_payload["requires_approval"], false);

    let estimate_response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/wallet/read")
                .header("x-elastos-home-token", browser_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "method": "eth_estimateGas",
                        "params": [{
                            "from": address,
                            "to": "0x3333333333333333333333333333333333333333",
                            "value": "0x1",
                            "data": "0xa9059cbb0000000000000000000000004444444444444444444444444444444444444444"
                        }],
                        "chain_namespace": "eip155:20",
                        "address": address,
                        "page_url": "https://ela.city/",
                        "origin": "https://ela.city"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(estimate_response.status(), StatusCode::OK);
    let estimate_body = axum::body::to_bytes(estimate_response.into_body(), usize::MAX)
        .await
        .unwrap();
    let estimate_payload: serde_json::Value = serde_json::from_slice(&estimate_body).unwrap();
    assert_eq!(estimate_payload["method"], "eth_estimateGas");
    assert_eq!(estimate_payload["result"], "0x5208");
    assert_eq!(estimate_payload["requires_approval"], false);

    let tx_hash = "0xaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let extra_reads = vec![
        (
            "eth_getTransactionCount",
            json!([address, "pending"]),
            json!("0x7"),
        ),
        ("eth_gasPrice", json!([]), json!("0x3b9aca00")),
        (
            "eth_feeHistory",
            json!(["0x1", "latest", [1.0]]),
            json!({
                "oldestBlock": "0x1",
                "baseFeePerGas": ["0x3b9aca00", "0x3b9aca01"],
                "gasUsedRatio": [0.5],
                "reward": [["0x1"]]
            }),
        ),
        (
            "eth_getCode",
            json!(["0x2222222222222222222222222222222222222222", "latest"]),
            json!("0x60016001"),
        ),
        (
            "eth_getLogs",
            json!([{
                "fromBlock": "0x1",
                "toBlock": "latest",
                "address": "0x2222222222222222222222222222222222222222",
                "topics": []
            }]),
            json!([{
                "address": "0x2222222222222222222222222222222222222222",
                "blockNumber": "0x2a",
                "data": "0x",
                "topics": []
            }]),
        ),
        (
            "eth_getTransactionByHash",
            json!([tx_hash]),
            json!({
                "hash": tx_hash,
                "from": address,
                "to": "0x2222222222222222222222222222222222222222",
                "value": "0x1",
                "blockNumber": "0x2a"
            }),
        ),
        (
            "eth_getTransactionReceipt",
            json!([tx_hash]),
            json!({
                "transactionHash": tx_hash,
                "status": "0x1",
                "blockNumber": "0x2a",
                "logs": []
            }),
        ),
    ];
    for (method, params, expected) in extra_reads {
        let response = app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .method("POST")
                    .uri("/api/apps/browser/wallet/read")
                    .header("x-elastos-home-token", browser_token.clone())
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "method": method,
                            "params": params,
                            "chain_namespace": "eip155:20",
                            "address": address,
                            "page_url": "https://ela.city/",
                            "origin": "https://ela.city"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(
            status,
            StatusCode::OK,
            "{method} failed: {}",
            String::from_utf8_lossy(&body)
        );
        let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(payload["method"], method);
        assert_eq!(payload["result"], expected);
        assert_eq!(payload["requires_approval"], false);
    }
    wallet_provider
        .assert_v2_account_reads(&browser_wallet_authority, 11)
        .await;

    let inbox = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/inbox/summary")
                .header("x-elastos-home-token", inbox_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(inbox.status(), StatusCode::OK);
    let inbox_body = axum::body::to_bytes(inbox.into_body(), usize::MAX)
        .await
        .unwrap();
    let inbox_json: serde_json::Value = serde_json::from_slice(&inbox_body).unwrap();
    assert_eq!(inbox_json["notifications"]["attention_count"], 0);

    let auth_state = crate::auth::load_auth_state(dir.path()).unwrap();
    let read_events: Vec<_> = auth_state
        .audit
        .iter()
        .filter(|event| {
            event.capsule_id.as_deref() == Some(BROWSER_CAPSULE_ID)
                && event.event_type.starts_with("browser.chain_read.")
        })
        .collect();
    assert_eq!(
        read_events.len(),
        22,
        "each Browser chain read must emit requested + completed audit events"
    );
    assert!(
        read_events
            .iter()
            .any(|event| event.event_type == "browser.chain_read.requested"
                && event.result == "requested"
                && event.reason.contains("decision=standing_read_policy")),
        "read-only Browser chain calls may use standing policy, but must be audited"
    );
    assert!(
        read_events
            .iter()
            .any(|event| event.event_type == "browser.chain_read.completed"
                && event.result == "allowed"
                && event
                    .reason
                    .contains("decision=provider_mediated_typed_read")),
        "successful Browser chain reads must record provider-mediated execution"
    );
}

#[tokio::test]
async fn test_browser_eth_send_transaction_queues_wallet_inbox_approval() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let browser_token =
        projection_launch_token_for_authority_context(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let browser_wallet_authority =
        runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &browser_token);
    let inbox_token =
        projection_launch_token_for_authority_context(dir.path(), INBOX_CAPSULE_ID, &authority);
    let address = "0x1111111111111111111111111111111111111111";
    let account_id = format!("wallet:eip155:20:{address}");
    let provider = MockWalletProvider {
        challenges: TokioMutex::default(),
        bitcoin_challenges: TokioMutex::default(),
        accounts: TokioMutex::new(vec![json!({
            "account_id": account_id,
            "principal_id": authority.principal_id,
            "proof_binding_id": "proof:wallet:managed:eip155:20:0x1111111111111111111111111111111111111111",
            "chain_namespace": "eip155:20",
            "address": address,
            "proof_type": "managed_evm",
            "label": "Spending",
            "linked_at": crate::auth::now_ts()
        })]),
        approvals: TokioMutex::default(),
        defaults: TokioMutex::default(),
        ..MockWalletProvider::default()
    };
    let (state, wallet_provider) =
        wallet_chain_test_state_with_recording_wallet_provider(dir.path(), provider).await;
    let app = gateway_router(state);

    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/wallet/request-transaction")
                .header("x-elastos-home-token", browser_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{
                        "method":"eth_sendTransaction",
                        "params":[{{"from":"{address}","to":"0x2222222222222222222222222222222222222222","value":"0x1","data":"0x"}}],
                        "account_id":"wallet:eip155:20:{address}",
                        "chain_namespace":"eip155:20",
                        "address":"{address}",
                        "page_url":"https://glidefinance.io/",
                        "origin":"https://glidefinance.io"
                    }}"#
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        payload["schema"],
        "elastos.browser.wallet-approval-result/v1"
    );
    assert_eq!(payload["approval_request"]["intent"], "transaction_intent");
    assert_eq!(
        payload["approval_request"]["resource"],
        "elastos://chain/esc-mainnet/broadcast_transaction"
    );
    assert_eq!(
        payload["approval_request"]["payload"]["method"],
        "eth_sendTransaction"
    );
    assert_eq!(
        payload["approval_request"]["payload"]["page_url"],
        "https://glidefinance.io/"
    );
    assert_eq!(
        payload["approval_request"]["payload"]["origin"],
        "https://glidefinance.io"
    );
    wallet_provider
        .assert_v2_account_reads(&browser_wallet_authority, 1)
        .await;
    wallet_provider
        .assert_v2_approval_operations(
            &browser_wallet_authority,
            &[WalletOperationKind::RequestApproval],
        )
        .await;

    let inbox = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/inbox/summary")
                .header("x-elastos-home-token", inbox_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(inbox.status(), StatusCode::OK);
    let inbox_body = axum::body::to_bytes(inbox.into_body(), usize::MAX)
        .await
        .unwrap();
    let inbox_json: serde_json::Value = serde_json::from_slice(&inbox_body).unwrap();
    assert_eq!(inbox_json["notifications"]["attention_count"], 1);
    assert_eq!(
        home_entries_of_kind(&inbox_json["notifications"], "wallet_approval_request")[0]["title"],
        "Send transaction"
    );
}

/// "0 ETH" and "a payment" stood above a permission to take every token.
#[tokio::test]
async fn test_browser_calls_only_an_amount_without_an_instruction_a_payment() {
    let address = "0x1111111111111111111111111111111111111111";
    let spend_without_limit = format!("0x095ea7b3{:0>64}{}", "2".repeat(40), "f".repeat(64));
    for (value, data, says) in [
        ("0x1", "0x", "a payment"),
        ("0x10", "", "a payment"),
        ("0x0", "0x", "a transaction without an amount"),
        (
            "0x0",
            spend_without_limit.as_str(),
            "an instruction to a contract",
        ),
        ("0x1", "0xd0e30db0", "an instruction to a contract"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let authority = passkey_authority(dir.path());
        let browser_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
        let account_id = format!("wallet:eip155:20:{address}");
        let provider = MockWalletProvider {
            accounts: TokioMutex::new(vec![json!({
                "account_id": account_id,
                "principal_id": authority.principal_id,
                "proof_binding_id": format!("proof:wallet:managed:eip155:20:{address}"),
                "chain_namespace": "eip155:20",
                "address": address,
                "proof_type": "managed_evm",
                "linked_at": crate::auth::now_ts()
            })]),
            ..MockWalletProvider::default()
        };
        let app = gateway_router(
            wallet_chain_test_state_with_wallet_provider(dir.path(), provider).await,
        );
        let mut transaction = json!({
            "from": address, "to": "0x2222222222222222222222222222222222222222", "value": value,
        });
        if !data.is_empty() {
            transaction["data"] = json!(data);
        }
        let response = app
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .method("POST")
                    .uri("/api/apps/browser/wallet/request-transaction")
                    .header("x-elastos-home-token", browser_token)
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "method": "eth_sendTransaction",
                            "params": [transaction],
                            "account_id": account_id,
                            "chain_namespace": "eip155:20",
                            "address": address,
                            "page_url": "https://glidefinance.io/",
                            "origin": "https://glidefinance.io"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{value} {data}");
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            payload["approval_request"]["reason"],
            format!("Browser asks you to send {says} on Elastos Smart Chain."),
            "{value} {data}"
        );
    }
}

#[tokio::test]
async fn test_browser_eth_send_transaction_allows_external_connector_approval() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let browser_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let address = "0x3333333333333333333333333333333333333333";
    let account_id = format!("wallet:eip155:20:{address}");
    let provider = MockWalletProvider {
        challenges: TokioMutex::default(),
        bitcoin_challenges: TokioMutex::default(),
        accounts: TokioMutex::new(vec![json!({
            "account_id": account_id,
            "principal_id": authority.principal_id,
            "proof_binding_id": "proof:wallet:siwe:eip155:20:0x3333333333333333333333333333333333333333",
            "chain_namespace": "eip155:20",
            "address": address,
            "proof_type": "siwe",
            "connector_id": "wallet-metamask",
            "label": "Family",
            "linked_at": crate::auth::now_ts()
        })]),
        approvals: TokioMutex::default(),
        defaults: TokioMutex::default(),
        ..MockWalletProvider::default()
    };
    let app =
        gateway_router(wallet_chain_test_state_with_wallet_provider(dir.path(), provider).await);

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/wallet/request-transaction")
                .header("x-elastos-home-token", browser_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(
                    r#"{{
                        "method":"eth_sendTransaction",
                        "params":[{{"from":"{address}","to":"0x2222222222222222222222222222222222222222","value":"0x1","data":"0x"}}],
                        "account_id":"wallet:eip155:20:{address}",
                        "chain_namespace":"eip155:20",
                        "address":"{address}",
                        "page_url":"https://glidefinance.io/",
                        "origin":"https://glidefinance.io"
                    }}"#
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["approval_request"]["intent"], "transaction_intent");
    assert_eq!(
        payload["approval_request"]["connector_id"],
        "wallet-metamask"
    );
    assert_eq!(
        payload["approval_request"]["payload"]["method"],
        "eth_sendTransaction"
    );
    assert_eq!(
        payload["approval_request"]["payload"]["page_url"],
        "https://glidefinance.io/"
    );
    assert_eq!(
        payload["approval_request"]["payload"]["origin"],
        "https://glidefinance.io"
    );
}

fn completed_browser_personal_sign_approval(
    context: &elastos_wallet_contract::VerifiedWalletInvocationContext,
    request_id: &str,
    page_url: &str,
    origin: &str,
) -> serde_json::Value {
    json!({
        "request_id": request_id,
        "status": "completed",
        "intent": "browser_personal_sign",
        "requested_by_actor": BROWSER_CAPSULE_ID,
        "capsule_id": BROWSER_CAPSULE_ID,
        "resource": "elastos://wallet/eip155:1/sign/browser_personal_sign",
        "reason": "Browser page requests personal_sign",
        "account_id": "wallet:eip155:1:0x1111111111111111111111111111111111111111",
        "chain_namespace": "eip155:1",
        "address": "0x1111111111111111111111111111111111111111",
        "proof_type": "managed_evm",
        "payload_hash": "0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        "principal_id": context.principal_id(),
        "session_id": context.session_id(),
        "launch_id": context.launch_id(),
        "created_at": 10,
        "expires_at": 20,
        "completed_at": 12,
        "payload": {
            "schema": "elastos.browser.wallet-signature-request/v1",
            "method": "personal_sign",
            "page_url": page_url,
            "origin": origin,
            "principal_id": context.principal_id(),
            "session_id": context.session_id(),
            "requires_wallet_approval": true
        },
        "signed_result": {
            "schema": "elastos.browser.personal-sign-result/v1",
            "request_id": request_id,
            "method": "personal_sign",
            "signature": "0xsigned",
            "signer": "0x1111111111111111111111111111111111111111"
        }
    })
}

#[tokio::test]
async fn test_browser_wallet_approval_status_returns_completed_signature() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let browser_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let runtime_authority =
        runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &browser_token);
    let context = runtime_authority.verified_context();
    let page_url = "https://dapp.example/sign";
    let origin = "https://dapp.example";
    let provider = MockWalletProvider {
        challenges: TokioMutex::default(),
        bitcoin_challenges: TokioMutex::default(),
        accounts: TokioMutex::default(),
        approvals: TokioMutex::new(vec![completed_browser_personal_sign_approval(
            context,
            "wallet-approval:browser",
            page_url,
            origin,
        )]),
        defaults: TokioMutex::default(),
        ..MockWalletProvider::default()
    };
    let app = gateway_router(wallet_test_state_with_provider(dir.path(), provider).await);
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("page_url", page_url)
        .append_pair("origin", origin)
        .finish();

    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri(format!(
                    "/api/apps/browser/wallet/approvals/wallet-approval%3Abrowser?{query}"
                ))
                .header("x-elastos-home-token", browser_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        payload["schema"],
        "elastos.browser.wallet-approval-status/v1"
    );
    assert_eq!(payload["status"], "completed");
    assert_eq!(payload["signature"], "0xsigned");

    let foreign_query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("page_url", "https://attacker.example/sign")
        .append_pair("origin", "https://attacker.example")
        .finish();
    let foreign = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri(format!(
                    "/api/apps/browser/wallet/approvals/wallet-approval%3Abrowser?{foreign_query}"
                ))
                .header("x-elastos-home-token", browser_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(foreign.status(), StatusCode::NOT_FOUND);

    let missing_context = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/browser/wallet/approvals/wallet-approval%3Abrowser")
                .header("x-elastos-home-token", browser_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(missing_context.status(), StatusCode::BAD_REQUEST);
}

fn completed_browser_transaction_approval(
    authority: &RuntimeWalletAuthority,
    request_id: &str,
    signed_transaction: &str,
    transaction_hash: &str,
    reason: &str,
) -> serde_json::Value {
    let context = authority.verified_context();
    let payload = completed_browser_transaction_payload(request_id);
    let operation = WalletProviderOperationV2::RequestApproval {
        account_id: format!("wallet:eip155:20:{MOCK_MANAGED_EVM_ADDRESS}"),
        chain_namespace: "eip155:20".to_string(),
        intent: "transaction_intent".to_string(),
        resource: "elastos://chain/esc-mainnet/broadcast_transaction".to_string(),
        reason: reason.to_string(),
        payload: payload.clone(),
        expires_at: 20,
    };
    let wallet_request =
        WalletProviderRequestV2::new(context, request_id, 1, 2, operation).unwrap();
    // The seeded approval must carry the binding the mock wallet derives for
    // this authority, or attaching the validated Chain outcome is refused as
    // a conflict and the effect never completes.
    let authority_binding = mock_wallet_authority_binding(&wallet_request.authority);
    json!({
        "schema": "elastos.wallet.approval_request/v1",
        "request_id": request_id,
        "wallet_request_sha256": wallet_request.request_sha256,
        "authority_binding": authority_binding,
        "kind": "signature",
        "status": "completed",
        "intent": "transaction_intent",
        "capsule_id": BROWSER_CAPSULE_ID,
        "requested_by_actor": BROWSER_CAPSULE_ID,
        "resource": "elastos://chain/esc-mainnet/broadcast_transaction",
        "reason": reason,
        "account_id": format!("wallet:eip155:20:{MOCK_MANAGED_EVM_ADDRESS}"),
        "chain_namespace": "eip155:20",
        "address": MOCK_MANAGED_EVM_ADDRESS,
        "proof_binding_id": format!("proof:wallet:managed:eip155:20:{MOCK_MANAGED_EVM_ADDRESS}"),
        "proof_type": "managed_evm",
        "payload_hash": "0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        "principal_id": context.principal_id(),
        "session_id": context.session_id(),
        "launch_id": context.launch_id(),
        "created_at": 10,
        "expires_at": 20,
        "completed_at": 12,
        "payload": payload,
        "signed_result": {
            "schema": "elastos.wallet.signed-transaction-result/v1",
            "request_id": request_id,
            "method": "eth_sendTransaction",
            "signed_transaction": signed_transaction,
            "transaction_hash": transaction_hash,
            "signer": MOCK_MANAGED_EVM_ADDRESS,
            "payload_hash": "0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "chain_namespace": "eip155:20"
        }
    })
}

fn completed_browser_transaction_payload(request_id: &str) -> Value {
    let digest = Sha256::digest(request_id.as_bytes());
    let mut nonce = [0u8; 8];
    nonce.copy_from_slice(&digest[..8]);
    let nonce = u64::from_be_bytes(nonce).max(1);
    json!({
        "schema": "elastos.chain.unsigned_transaction_intent/v1",
        "transaction_type": "eip155_legacy",
        "network": { "id": "esc-mainnet", "chain_id": 20 },
        "from": MOCK_MANAGED_EVM_ADDRESS,
        "to": "0x2222222222222222222222222222222222222222",
        "value": "0x1",
        "data": "0x",
        "chain_id": 20,
        "nonce": format!("0x{nonce:x}"),
        "gas_price": "0x3b9aca00",
        "gas_limit": "0x5208",
        "requires_wallet_approval": true,
        "wallet_intent": "transaction_intent"
    })
}

fn completed_browser_signed_transaction(request_id: &str) -> String {
    mock_sign_eip155_transaction(&completed_browser_transaction_payload(request_id)).unwrap()
}

fn completed_browser_transaction_hash(signed_transaction: &str) -> String {
    signed_evm_transaction_hash_for_test(signed_transaction)
}

#[tokio::test]
async fn test_browser_completed_transaction_approval_broadcasts_through_chain_provider() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let browser_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let browser_wallet_authority =
        runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &browser_token);
    let request_id = "wallet-request:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let signed_transaction = completed_browser_signed_transaction(request_id);
    let transaction_hash = completed_browser_transaction_hash(&signed_transaction);
    let provider = MockWalletProvider {
        challenges: TokioMutex::default(),
        bitcoin_challenges: TokioMutex::default(),
        accounts: TokioMutex::default(),
        approvals: TokioMutex::new(vec![completed_browser_transaction_approval(
            &browser_wallet_authority,
            request_id,
            &signed_transaction,
            &transaction_hash,
            "Browser page requests eth_sendTransaction on esc-mainnet",
        )]),
        defaults: TokioMutex::default(),
        ..MockWalletProvider::default()
    };
    let app =
        gateway_router(wallet_chain_test_state_with_wallet_provider(dir.path(), provider).await);

    let status_response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/browser/wallet/approvals/wallet-request%3Abbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
                .header("x-elastos-home-token", browser_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(status_response.status(), StatusCode::OK);
    let status_body = axum::body::to_bytes(status_response.into_body(), usize::MAX)
        .await
        .unwrap();
    let status_json: serde_json::Value = serde_json::from_slice(&status_body).unwrap();
    assert_eq!(status_json["status"], "completed");
    assert_eq!(
        status_json["signed_transaction"],
        signed_transaction.as_str()
    );
    assert!(status_json["transaction_hash"].is_null());

    let broadcast_response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/wallet/broadcast-transaction")
                .header("x-elastos-home-token", browser_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"request_id":"wallet-request:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(broadcast_response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(broadcast_response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        payload["schema"],
        "elastos.browser.transaction-broadcast/v1"
    );
    assert_eq!(payload["transaction_hash"], transaction_hash.as_str());
    assert_eq!(payload["recorded"], true);

    let recorded_status = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/browser/wallet/approvals/wallet-request%3Abbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb")
                .header("x-elastos-home-token", browser_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(recorded_status.status(), StatusCode::OK);
    let recorded_body = axum::body::to_bytes(recorded_status.into_body(), usize::MAX)
        .await
        .unwrap();
    let recorded_json: serde_json::Value = serde_json::from_slice(&recorded_body).unwrap();
    assert_eq!(recorded_json["transaction_hash"], transaction_hash.as_str());

    let second_broadcast_response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/wallet/broadcast-transaction")
                .header("x-elastos-home-token", browser_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"request_id":"wallet-request:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(second_broadcast_response.status(), StatusCode::OK);
    let second_body = axum::body::to_bytes(second_broadcast_response.into_body(), usize::MAX)
        .await
        .unwrap();
    let second_payload: serde_json::Value = serde_json::from_slice(&second_body).unwrap();
    assert_eq!(
        second_payload["transaction_hash"],
        transaction_hash.as_str()
    );
    assert_eq!(second_payload["already_recorded"], true);
}

#[tokio::test]
async fn test_browser_transaction_broadcast_record_failure_does_not_rebroadcast_on_retry() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let browser_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let browser_wallet_authority =
        runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &browser_token);
    let request_id = "wallet-request:cccccccccccccccccccccccccccccccc";
    let signed_transaction = completed_browser_signed_transaction(request_id);
    let transaction_hash = completed_browser_transaction_hash(&signed_transaction);
    reset_mock_chain_broadcast_count(&signed_transaction);
    let provider = MockWalletProvider {
        challenges: TokioMutex::default(),
        bitcoin_challenges: TokioMutex::default(),
        accounts: TokioMutex::default(),
        approvals: TokioMutex::new(vec![completed_browser_transaction_approval(
            &browser_wallet_authority,
            request_id,
            &signed_transaction,
            &transaction_hash,
            "Browser page requests eth_sendTransaction on esc-mainnet; record-fails",
        )]),
        defaults: TokioMutex::default(),
        ..MockWalletProvider::default()
    };
    let app =
        gateway_router(wallet_chain_test_state_with_wallet_provider(dir.path(), provider).await);

    let first_response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/wallet/broadcast-transaction")
                .header("x-elastos-home-token", browser_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"request_id":"wallet-request:cccccccccccccccccccccccccccccccc"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(first_response.status(), StatusCode::OK);
    let first_body = axum::body::to_bytes(first_response.into_body(), usize::MAX)
        .await
        .unwrap();
    let first_json: serde_json::Value = serde_json::from_slice(&first_body).unwrap();
    assert_eq!(first_json["completion_status"], "pending");
    assert!(first_json["completion_error"]
        .as_str()
        .is_some_and(|message| message.contains("projection")));
    assert_eq!(mock_chain_broadcast_count(&signed_transaction), 1);

    let retry_response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/wallet/broadcast-transaction")
                .header("x-elastos-home-token", browser_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"request_id":"wallet-request:cccccccccccccccccccccccccccccccc"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(retry_response.status(), StatusCode::OK);
    let retry_body = axum::body::to_bytes(retry_response.into_body(), usize::MAX)
        .await
        .unwrap();
    let retry_json: serde_json::Value = serde_json::from_slice(&retry_body).unwrap();
    assert_eq!(retry_json["completion_status"], "complete");
    assert_eq!(mock_chain_broadcast_count(&signed_transaction), 1);
}

#[tokio::test]
async fn test_browser_uncertain_broadcast_reconciles_by_wallet_hash_without_rebroadcast() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let browser_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let browser_wallet_authority =
        runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &browser_token);
    let request_id = "wallet-request:11111111111111111111111111111111";
    let signed_transaction = completed_browser_signed_transaction(request_id);
    let transaction_hash = completed_browser_transaction_hash(&signed_transaction);
    reset_mock_chain_broadcast_count(&signed_transaction);
    mark_mock_chain_broadcast_uncertain(&signed_transaction, true);
    let provider = MockWalletProvider {
        challenges: TokioMutex::default(),
        bitcoin_challenges: TokioMutex::default(),
        accounts: TokioMutex::default(),
        approvals: TokioMutex::new(vec![completed_browser_transaction_approval(
            &browser_wallet_authority,
            request_id,
            &signed_transaction,
            &transaction_hash,
            "Browser uncertain broadcast recovery",
        )]),
        defaults: TokioMutex::default(),
        ..MockWalletProvider::default()
    };
    let state = wallet_chain_test_state_with_wallet_provider(dir.path(), provider).await;
    let app = gateway_router(state.clone());

    let first = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/wallet/broadcast-transaction")
                .header("x-elastos-home-token", browser_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(r#"{{"request_id":"{request_id}"}}"#)))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(first.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(mock_chain_broadcast_count(&signed_transaction), 1);
    let effect_store = transaction_effect_store_for_test(
        &state,
        browser_wallet_authority.verified_context().principal_id(),
    );
    assert!(effect_store["effects"]
        .as_array()
        .unwrap()
        .iter()
        .all(|effect| effect.get("signed_transaction").is_none()));

    let retry = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/wallet/broadcast-transaction")
                .header("x-elastos-home-token", browser_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(r#"{{"request_id":"{request_id}"}}"#)))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(retry.status(), StatusCode::OK);
    let body = axum::body::to_bytes(retry.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["transaction_hash"], transaction_hash.as_str());
    assert_eq!(payload["completion_status"], "complete");
    assert_eq!(mock_chain_broadcast_count(&signed_transaction), 1);
}

#[tokio::test]
async fn test_browser_chain_provider_unavailable_recovers_after_restart_without_broadcast() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let browser_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let browser_wallet_authority =
        runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &browser_token);
    let request_id = "wallet-request:55555555555555555555555555555555";
    let signed_transaction = completed_browser_signed_transaction(request_id);
    let transaction_hash = completed_browser_transaction_hash(&signed_transaction);
    reset_mock_chain_broadcast_count(&signed_transaction);
    let approval = completed_browser_transaction_approval(
        &browser_wallet_authority,
        request_id,
        &signed_transaction,
        &transaction_hash,
        "Browser provider-unavailable recovery",
    );
    let unavailable_provider = MockWalletProvider {
        challenges: TokioMutex::default(),
        bitcoin_challenges: TokioMutex::default(),
        accounts: TokioMutex::default(),
        approvals: TokioMutex::new(vec![approval.clone()]),
        defaults: TokioMutex::default(),
        ..MockWalletProvider::default()
    };
    let unavailable_app =
        gateway_router(wallet_test_state_with_provider(dir.path(), unavailable_provider).await);

    let first = unavailable_app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/wallet/broadcast-transaction")
                .header("x-elastos-home-token", browser_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(r#"{{"request_id":"{request_id}"}}"#)))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(first.status(), StatusCode::SERVICE_UNAVAILABLE);
    let first_body = axum::body::to_bytes(first.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&first_body).contains("chain provider unavailable"));
    assert_eq!(mock_chain_broadcast_count(&signed_transaction), 0);

    let restarted_provider = MockWalletProvider {
        challenges: TokioMutex::default(),
        bitcoin_challenges: TokioMutex::default(),
        accounts: TokioMutex::default(),
        approvals: TokioMutex::new(vec![approval]),
        defaults: TokioMutex::default(),
        ..MockWalletProvider::default()
    };
    let restarted_app = gateway_router(
        wallet_chain_test_state_with_wallet_provider(dir.path(), restarted_provider).await,
    );
    let recovered = restarted_app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/wallet/broadcast-transaction")
                .header("x-elastos-home-token", browser_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(r#"{{"request_id":"{request_id}"}}"#)))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(recovered.status(), StatusCode::OK);
    let recovered_body = axum::body::to_bytes(recovered.into_body(), usize::MAX)
        .await
        .unwrap();
    let recovered_json: serde_json::Value = serde_json::from_slice(&recovered_body).unwrap();
    assert_eq!(
        recovered_json["transaction_hash"],
        transaction_hash.as_str()
    );
    assert_eq!(recovered_json["completion_status"], "complete");
    assert_eq!(mock_chain_broadcast_count(&signed_transaction), 0);
}

#[tokio::test]
async fn test_browser_stale_wallet_operation_binding_is_rejected_before_broadcast() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let browser_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let browser_wallet_authority =
        runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &browser_token);
    let request_id = "wallet-request:66666666666666666666666666666666";
    let signed_transaction = completed_browser_signed_transaction(request_id);
    let transaction_hash = completed_browser_transaction_hash(&signed_transaction);
    reset_mock_chain_broadcast_count(&signed_transaction);
    let mut approval = completed_browser_transaction_approval(
        &browser_wallet_authority,
        request_id,
        &signed_transaction,
        &transaction_hash,
        "Browser stale operation binding",
    );
    approval["wallet_request_sha256"] = json!(format!("request:sha256:{}", "d".repeat(64)));
    let provider = MockWalletProvider {
        challenges: TokioMutex::default(),
        bitcoin_challenges: TokioMutex::default(),
        accounts: TokioMutex::default(),
        approvals: TokioMutex::new(vec![approval]),
        defaults: TokioMutex::default(),
        ..MockWalletProvider::default()
    };
    let app =
        gateway_router(wallet_chain_test_state_with_wallet_provider(dir.path(), provider).await);

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/wallet/broadcast-transaction")
                .header("x-elastos-home-token", browser_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(r#"{{"request_id":"{request_id}"}}"#)))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&body).contains("stale or substituted"));
    assert_eq!(mock_chain_broadcast_count(&signed_transaction), 0);
}

#[tokio::test]
async fn test_browser_indeterminate_broadcast_never_rebroadcasts_without_chain_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let browser_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let browser_wallet_authority =
        runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &browser_token);
    let request_id = "wallet-request:22222222222222222222222222222222";
    let signed_transaction = completed_browser_signed_transaction(request_id);
    let transaction_hash = completed_browser_transaction_hash(&signed_transaction);
    reset_mock_chain_broadcast_count(&signed_transaction);
    mark_mock_chain_broadcast_uncertain(&signed_transaction, false);
    let provider = MockWalletProvider {
        challenges: TokioMutex::default(),
        bitcoin_challenges: TokioMutex::default(),
        accounts: TokioMutex::default(),
        approvals: TokioMutex::new(vec![completed_browser_transaction_approval(
            &browser_wallet_authority,
            request_id,
            &signed_transaction,
            &transaction_hash,
            "Browser indeterminate broadcast",
        )]),
        defaults: TokioMutex::default(),
        ..MockWalletProvider::default()
    };
    let app =
        gateway_router(wallet_chain_test_state_with_wallet_provider(dir.path(), provider).await);

    for attempt in 0..2 {
        let response = app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .method("POST")
                    .uri("/api/apps/browser/wallet/broadcast-transaction")
                    .header("x-elastos-home-token", browser_token.clone())
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(format!(r#"{{"request_id":"{request_id}"}}"#)))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        if attempt == 1 {
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            assert!(String::from_utf8_lossy(&body).contains("will not rebroadcast"));
        }
        assert_eq!(mock_chain_broadcast_count(&signed_transaction), 1);
    }
}

#[tokio::test]
async fn test_browser_wallet_hash_mismatch_fails_before_chain_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let browser_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let browser_wallet_authority =
        runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &browser_token);
    let request_id = "wallet-request:33333333333333333333333333333333";
    let signed_transaction = completed_browser_signed_transaction(request_id);
    let wallet_hash = "0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    reset_mock_chain_broadcast_count(&signed_transaction);
    let provider = MockWalletProvider {
        challenges: TokioMutex::default(),
        bitcoin_challenges: TokioMutex::default(),
        accounts: TokioMutex::default(),
        approvals: TokioMutex::new(vec![completed_browser_transaction_approval(
            &browser_wallet_authority,
            request_id,
            &signed_transaction,
            wallet_hash,
            "Browser receipt mismatch",
        )]),
        defaults: TokioMutex::default(),
        ..MockWalletProvider::default()
    };
    let app =
        gateway_router(wallet_chain_test_state_with_wallet_provider(dir.path(), provider).await);

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/wallet/broadcast-transaction")
                .header("x-elastos-home-token", browser_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(r#"{{"request_id":"{request_id}"}}"#)))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&body).contains("exact signed transaction"));
    assert_eq!(mock_chain_broadcast_count(&signed_transaction), 0);
}

#[tokio::test]
async fn test_browser_audit_failure_is_pending_and_retry_does_not_rebroadcast() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let browser_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let browser_wallet_authority =
        runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &browser_token);
    let request_id = "wallet-request:44444444444444444444444444444444";
    let signed_transaction = completed_browser_signed_transaction(request_id);
    let transaction_hash = completed_browser_transaction_hash(&signed_transaction);
    reset_mock_chain_broadcast_count(&signed_transaction);
    let provider = MockWalletProvider {
        challenges: TokioMutex::default(),
        bitcoin_challenges: TokioMutex::default(),
        accounts: TokioMutex::default(),
        approvals: TokioMutex::new(vec![completed_browser_transaction_approval(
            &browser_wallet_authority,
            request_id,
            &signed_transaction,
            &transaction_hash,
            "Browser audit-fails once",
        )]),
        defaults: TokioMutex::default(),
        ..MockWalletProvider::default()
    };
    let app =
        gateway_router(wallet_chain_test_state_with_wallet_provider(dir.path(), provider).await);

    for (attempt, expected_status) in [(0, "pending"), (1, "complete")] {
        let response = app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .method("POST")
                    .uri("/api/apps/browser/wallet/broadcast-transaction")
                    .header("x-elastos-home-token", browser_token.clone())
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(format!(r#"{{"request_id":"{request_id}"}}"#)))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(payload["completion_status"], expected_status);
        if attempt == 0 {
            assert!(payload["completion_error"]
                .as_str()
                .is_some_and(|message| message.contains("audit")));
        }
        assert_eq!(mock_chain_broadcast_count(&signed_transaction), 1);
    }
}

async fn external_browser_transaction_app(
    data_dir: &std::path::Path,
    transaction_hash: &str,
    reason: &str,
) -> (axum::Router, String, String) {
    let authority = passkey_authority(data_dir);
    let browser_token = app_token_for_authority(data_dir, BROWSER_CAPSULE_ID, &authority);
    let browser_wallet_authority =
        runtime_wallet_authority_for_app_token(data_dir, BROWSER_CAPSULE_ID, &browser_token);
    let context = browser_wallet_authority.verified_context();
    let request_id = "wallet-request:77777777777777777777777777777777";
    let payload = json!({
        "schema": "elastos.chain.unsigned_transaction_intent/v1",
        "network": { "id": "esc-mainnet" },
        "from": "0x3333333333333333333333333333333333333333",
        "to": "0x2222222222222222222222222222222222222222",
        "value": "0x1",
        "data": "0x",
        "wallet_intent": "transaction_intent"
    });
    let wallet_request = WalletProviderRequestV2::new(
        context,
        request_id,
        1,
        2,
        WalletProviderOperationV2::RequestApproval {
            account_id: "wallet:eip155:20:0x3333333333333333333333333333333333333333".to_string(),
            chain_namespace: "eip155:20".to_string(),
            intent: "transaction_intent".to_string(),
            resource: "elastos://chain/esc-mainnet/broadcast_transaction".to_string(),
            reason: reason.to_string(),
            payload: payload.clone(),
            expires_at: 20,
        },
    )
    .unwrap();
    // Same rule as completed_browser_transaction_approval: the seeded approval
    // carries the binding the mock wallet derives for this authority.
    let authority_binding = mock_wallet_authority_binding(&wallet_request.authority);
    let provider = MockWalletProvider {
        challenges: TokioMutex::default(),
        bitcoin_challenges: TokioMutex::default(),
        accounts: TokioMutex::default(),
        approvals: TokioMutex::new(vec![json!({
            "schema": "elastos.wallet.approval_request/v1",
            "request_id": request_id,
            "wallet_request_sha256": wallet_request.request_sha256,
            "authority_binding": authority_binding,
            "kind": "signature",
            "status": "completed",
            "intent": "transaction_intent",
            "capsule_id": BROWSER_CAPSULE_ID,
            "requested_by_actor": BROWSER_CAPSULE_ID,
            "resource": "elastos://chain/esc-mainnet/broadcast_transaction",
            "reason": reason,
            "account_id": "wallet:eip155:20:0x3333333333333333333333333333333333333333",
            "chain_namespace": "eip155:20",
            "address": "0x3333333333333333333333333333333333333333",
            "proof_binding_id": "proof:wallet:siwe:eip155:20:0x3333333333333333333333333333333333333333",
            "proof_type": "siwe",
            "connector_id": "wallet-metamask",
            "payload_hash": "0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
            "payload": payload,
            "principal_id": context.principal_id(),
            "session_id": context.session_id(),
            "launch_id": context.launch_id(),
            "created_at": 10,
            "expires_at": 20,
            "completed_at": 12,
            "signed_result": {
                "schema": "elastos.wallet.external-transaction-result/v1",
                "request_id": request_id,
                "method": "eth_sendTransaction",
                "transaction_hash": transaction_hash,
                "signer": "0x3333333333333333333333333333333333333333",
                "chain_namespace": "eip155:20",
                "payload_hash": "0xbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
            }
        })]),
        defaults: TokioMutex::default(),
        ..MockWalletProvider::default()
    };
    (
        gateway_router(wallet_chain_test_state_with_wallet_provider(data_dir, provider).await),
        browser_token,
        request_id.to_string(),
    )
}

#[tokio::test]
async fn test_browser_requested_audit_failure_prevents_managed_chain_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let browser_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let browser_wallet_authority =
        runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &browser_token);
    let request_id = "wallet-request:88888888888888888888888888888888";
    let signed_transaction = completed_browser_signed_transaction(request_id);
    let transaction_hash = completed_browser_transaction_hash(&signed_transaction);
    reset_mock_chain_broadcast_count(&signed_transaction);
    let provider = MockWalletProvider {
        challenges: TokioMutex::default(),
        bitcoin_challenges: TokioMutex::default(),
        accounts: TokioMutex::default(),
        approvals: TokioMutex::new(vec![completed_browser_transaction_approval(
            &browser_wallet_authority,
            request_id,
            &signed_transaction,
            &transaction_hash,
            "Browser requested-audit-fails",
        )]),
        defaults: TokioMutex::default(),
        ..MockWalletProvider::default()
    };
    let app =
        gateway_router(wallet_chain_test_state_with_wallet_provider(dir.path(), provider).await);

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/wallet/broadcast-transaction")
                .header("x-elastos-home-token", browser_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(r#"{{"request_id":"{request_id}"}}"#)))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(String::from_utf8_lossy(&body).contains("requested audit"));
    assert_eq!(mock_chain_broadcast_count(&signed_transaction), 0);
}

#[tokio::test]
async fn test_browser_external_transaction_completes_only_after_chain_confirmation() {
    let dir = tempfile::tempdir().unwrap();
    let tx_hash = "0xdddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";
    let (app, browser_token, request_id) = external_browser_transaction_app(
        dir.path(),
        tx_hash,
        "Browser page requests eth_sendTransaction on esc-mainnet",
    )
    .await;

    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/browser/wallet/approvals/wallet-request%3A77777777777777777777777777777777")
                .header("x-elastos-home-token", browser_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["status"], "completed");
    assert_eq!(payload["transaction_hash"], tx_hash);
    assert!(payload.get("signed_transaction").is_none());

    let broadcast = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/wallet/broadcast-transaction")
                .header("x-elastos-home-token", browser_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(r#"{{"request_id":"{request_id}"}}"#)))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(broadcast.status(), StatusCode::OK);
    let body = axum::body::to_bytes(broadcast.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["transaction_hash"], tx_hash);
    assert_eq!(payload["recorded"], false);
    assert_eq!(payload["already_recorded"], false);
    assert_eq!(payload["completion_status"], "complete");
    assert_eq!(
        payload["receipt"]["transaction"]["from"],
        "0x3333333333333333333333333333333333333333"
    );

    let replay = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/wallet/broadcast-transaction")
                .header("x-elastos-home-token", browser_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(r#"{{"request_id":"{request_id}"}}"#)))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(replay.status(), StatusCode::OK);
    let body = axum::body::to_bytes(replay.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["already_recorded"], true);
    assert_eq!(payload["completion_status"], "complete");
}

#[tokio::test]
async fn test_browser_external_transaction_remains_indeterminate_without_chain_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let transaction_hash = "0xeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
    let (app, browser_token, request_id) = external_browser_transaction_app(
        dir.path(),
        transaction_hash,
        "Browser external transaction without Chain evidence",
    )
    .await;

    for _ in 0..2 {
        let response = app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .method("POST")
                    .uri("/api/apps/browser/wallet/broadcast-transaction")
                    .header("x-elastos-home-token", browser_token.clone())
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(format!(r#"{{"request_id":"{request_id}"}}"#)))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert!(String::from_utf8_lossy(&body).contains("never rebroadcasts"));
    }
}

/// A connector broadcasts through its own RPC, so the hash it returns can
/// reach the Chain's sources seconds later. That first answer is "not yet":
/// the creator and buyer paths wait on it, and asking again completes the
/// same transaction.
#[tokio::test]
async fn test_browser_external_transaction_seen_late_by_the_chain_completes_on_the_next_ask() {
    let dir = tempfile::tempdir().unwrap();
    let transaction_hash = "0x9999999999999999999999999999999999999999999999999999999999999999";
    let (app, browser_token, request_id) = external_browser_transaction_app(
        dir.path(),
        transaction_hash,
        "Browser external transaction seen late by the Chain",
    )
    .await;
    let broadcast = || {
        app.clone().oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/wallet/broadcast-transaction")
                .header("x-elastos-home-token", browser_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(format!(r#"{{"request_id":"{request_id}"}}"#)))
                .unwrap(),
        )
    };

    hide_mock_chain_transaction(transaction_hash, true);
    let response = broadcast().await.unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let error = (status, String::from_utf8_lossy(&body).into_owned());
    assert!(chain_has_not_seen_transaction(&error), "{error:?}");

    hide_mock_chain_transaction(transaction_hash, false);
    let response = broadcast().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["transaction_hash"], transaction_hash);
    assert_eq!(payload["completion_status"], "complete");
}

#[tokio::test]
async fn test_browser_external_transaction_rejects_chain_hash_and_from_substitution() {
    for (transaction_hash, expected_error) in [
        (
            "0xffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
            "payload hash mismatch",
        ),
        (
            "0xcccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
            "originating account mismatch",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let (app, browser_token, request_id) = external_browser_transaction_app(
            dir.path(),
            transaction_hash,
            "Browser external transaction substitution",
        )
        .await;
        let response = app
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .method("POST")
                    .uri("/api/apps/browser/wallet/broadcast-transaction")
                    .header("x-elastos-home-token", browser_token)
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(format!(r#"{{"request_id":"{request_id}"}}"#)))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert!(
            String::from_utf8_lossy(&body).contains(expected_error),
            "unexpected substitution response: {}",
            String::from_utf8_lossy(&body)
        );
    }
}

#[tokio::test]
async fn test_browser_page_runtime_routes_are_runtime_scoped() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let app = gateway_router(browser_engine_attached_test_state(dir.path()).await);

    let open = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"glidefinance.io","reason":"runtime scoped page route test","viewport":{"width":900,"height":520},"display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(open.status(), StatusCode::OK);
    let body = axum::body::to_bytes(open.into_body(), usize::MAX)
        .await
        .unwrap();
    let opened: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let page_id = opened["engine_page"]["page_id"].as_str().unwrap();
    let cleanup_id = browser_cleanup_id(&opened);
    let encoded_page_id = page_id.replace(':', "%3A");

    let status = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri(format!("/api/apps/browser/pages/{encoded_page_id}/status"))
                .header("x-elastos-home-token", token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(status.status(), StatusCode::OK);
    let body = axum::body::to_bytes(status.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["schema"], "elastos.browser.page-status/v1");
    assert_eq!(payload["page_id"], page_id);
    assert_eq!(payload["direct_network"], false);
    assert_eq!(
        payload["display_session"]["schema"],
        "elastos.browser.display-session/v1"
    );
    assert_eq!(
        payload["display_session"]["media_transport"],
        "runtime_relay"
    );
    assert_eq!(payload["display_session"]["offerer"], "engine");
    assert_eq!(
        payload["display_session"]["ice_connection_policy"],
        "engine_relay_only"
    );
    assert!(payload["display_session"].get("ice_servers").is_none());
    assert_eq!(payload["webrtc_connection_state"], "connected");

    let diagnostics = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri(format!(
                    "/api/apps/browser/pages/{encoded_page_id}/diagnostics"
                ))
                .header("x-elastos-home-token", token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(diagnostics.status(), StatusCode::OK);
    let body = axum::body::to_bytes(diagnostics.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["schema"], "elastos.browser.page-diagnostics/v1");
    assert_eq!(payload["page_id"], page_id);
    assert_eq!(payload["direct_network"], false);
    assert_eq!(payload["image_count"], 3);
    assert_eq!(payload["broken_image_count"], 1);
    assert_eq!(payload["viewport_width"], 1280);
    assert_eq!(payload["viewport_height"], 720);
    assert_eq!(payload["clickable_count"], 1);
    assert_eq!(payload["clickable_elements"][0]["text"], "Directory");
    assert_eq!(
        payload["clickable_elements"][0]["href"],
        "https://glidefinance.io/directory"
    );

    let input = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{encoded_page_id}/input"))
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"event":{"type":"click","x":12,"y":34}}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(input.status(), StatusCode::OK);
    let body = axum::body::to_bytes(input.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["schema"], "elastos.browser.input-result/v1");
    assert_eq!(payload["page_id"], page_id);
    assert_eq!(payload["accepted"], true);

    let close = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{encoded_page_id}/close"))
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body(cleanup_id))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(close.status(), StatusCode::OK);
    let body = axum::body::to_bytes(close.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["schema"], "elastos.browser.close-result/v1");
    assert_eq!(payload["page_id"], page_id);
    assert_eq!(payload["closed"], true);

    let input_after_close = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{encoded_page_id}/input"))
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"event":{"type":"click","x":12,"y":34}}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(input_after_close.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_browser_ordinary_close_and_replay_keep_failed_profile_durability() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let app = gateway_router(browser_engine_attached_test_state(dir.path()).await);
    let opened =
        open_mock_browser_page_result(app.clone(), &token, "inject failed profile durability")
            .await;
    let page_id = opened["engine_page"]["page_id"]
        .as_str()
        .unwrap()
        .to_string();
    let cleanup_id = browser_cleanup_id(&opened).to_string();
    let encoded_page_id = page_id.replace(':', "%3A");
    assert_eq!(page_id, "page:mock-failed-profile-durability");

    let close = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{encoded_page_id}/close"))
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body(&cleanup_id))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(close.status(), StatusCode::OK);
    let body = axum::body::to_bytes(close.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["schema"], "elastos.browser.close-result/v1");
    assert_eq!(payload["page_id"], page_id);
    assert_eq!(payload["closed"], true);
    assert_eq!(payload["terminal_effects"]["child_absent"], true);
    assert_eq!(payload["profile_durability"], "failed");

    let replay = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{encoded_page_id}/close"))
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body(&cleanup_id))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(replay.status(), StatusCode::OK);
    let replay_body = axum::body::to_bytes(replay.into_body(), usize::MAX)
        .await
        .unwrap();
    let replay: serde_json::Value = serde_json::from_slice(&replay_body).unwrap();
    assert_eq!(replay["schema"], "elastos.browser.close-result/v1");
    assert_eq!(replay["already_closed"], true);
    assert_eq!(replay["closed"], false);
    assert_eq!(replay["profile_durability"], "failed");

    let input_after_close = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{encoded_page_id}/input"))
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"event":{"type":"click","x":12,"y":34}}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(input_after_close.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_browser_page_routes_require_page_owner() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority_with_name(dir.path(), Some("owner"));
    let other = passkey_authority_with_name_role(
        dir.path(),
        Some("other"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let owner_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &owner);
    let other_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &other);
    let app = gateway_router(browser_engine_attached_test_state(dir.path()).await);
    let opened =
        open_mock_browser_page_result(app.clone(), &owner_token, "principal-owned page route test")
            .await;
    let page_id = opened["engine_page"]["page_id"].as_str().unwrap();
    let cleanup_id = browser_cleanup_id(&opened);
    let encoded_page_id = page_id.replace(':', "%3A");

    let status = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri(format!("/api/apps/browser/pages/{encoded_page_id}/status"))
                .header("x-elastos-home-token", other_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(status.status(), StatusCode::NOT_FOUND);

    let diagnostics = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri(format!(
                    "/api/apps/browser/pages/{encoded_page_id}/diagnostics"
                ))
                .header("x-elastos-home-token", other_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(diagnostics.status(), StatusCode::NOT_FOUND);

    let heartbeat = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!(
                    "/api/apps/browser/pages/{encoded_page_id}/heartbeat"
                ))
                .header("x-elastos-home-token", other_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(heartbeat.status(), StatusCode::NOT_FOUND);

    let input = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{encoded_page_id}/input"))
                .header("x-elastos-home-token", other_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"event":{"type":"click","x":12,"y":34}}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(input.status(), StatusCode::NOT_FOUND);

    let webrtc = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{encoded_page_id}/webrtc"))
                .header("x-elastos-home-token", other_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"type":"offer","sdp":"v=0\r\ns=ElastOS Browser Test\r\n"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(webrtc.status(), StatusCode::NOT_FOUND);

    let close = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{encoded_page_id}/close"))
                .header("x-elastos-home-token", other_token)
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body(cleanup_id))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(close.status(), StatusCode::NOT_FOUND);

    let owner_status = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri(format!("/api/apps/browser/pages/{encoded_page_id}/status"))
                .header("x-elastos-home-token", owner_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(owner_status.status(), StatusCode::OK);

    let owner_close = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{encoded_page_id}/close"))
                .header("x-elastos-home-token", owner_token)
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body(cleanup_id))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(owner_close.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_browser_close_failure_retires_runtime_page_session() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let app = gateway_router(browser_engine_attached_test_state(dir.path()).await);
    let opened = open_mock_browser_page_result(app.clone(), &token, "simulate close failure").await;
    let page_id = opened["engine_page"]["page_id"].as_str().unwrap();
    let cleanup_id = browser_cleanup_id(&opened);
    let encoded_page_id = page_id.replace(':', "%3A");

    let close = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{encoded_page_id}/close"))
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body(cleanup_id))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(close.status(), StatusCode::INTERNAL_SERVER_ERROR);

    let status_after_failed_close = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri(format!("/api/apps/browser/pages/{encoded_page_id}/status"))
                .header("x-elastos-home-token", token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(status_after_failed_close.status(), StatusCode::NOT_FOUND);
    assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 1);
    assert!(browser_principal_has_live_sessions(dir.path(), &authority.principal_id).await);
}

#[tokio::test]
async fn test_browser_no_first_frame_cleanup_retries_exact_effect_without_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let owner_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let replacement_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let engine_close_calls = Arc::new(TokioMutex::new(Vec::new()));
    let exit_close_calls = BrowserCloseCallRecorder::new();
    let ownership = Arc::new(MockBrowserOwnershipCounts::default());
    let app = gateway_router(
        browser_engine_retrying_close_test_state(
            dir.path(),
            engine_close_calls.clone(),
            MockBrowserEngineCloseFailure::Transport,
            2,
            Some(MockExitClosePlan {
                close_calls: exit_close_calls.clone(),
                close_failures: 0,
                close_hangs: 0,
                close_started: None,
            }),
            Some(ownership.clone()),
        )
        .await,
    );
    let opened =
        open_mock_browser_page_result(app.clone(), &owner_token, "no first frame cleanup").await;
    let page_id = opened["engine_page"]["page_id"].as_str().unwrap();
    let cleanup_id = browser_cleanup_id(&opened);
    assert_eq!(
        opened["runtime_cleanup"]["schema"],
        "elastos.browser.cleanup-handle/v1"
    );
    assert_eq!(ownership.first_video_frame_count(), 0);
    assert_eq!(ownership.snapshot(), (1, 1, 1, 1, 1));

    let close_body = json!({
        "schema": "elastos.browser.close-request/v2",
        "cleanup_id": cleanup_id,
    });
    let first_close = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                .header("x-elastos-home-token", owner_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(close_body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(first_close.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(browser_page_session_count(dir.path()).await, 0);
    assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 1);
    assert_eq!(browser_stream_cleanup_obligation_count(dir.path()).await, 0);
    assert_eq!(engine_close_calls.lock().await.len(), 1);
    assert_eq!(exit_close_calls.snapshot().await.len(), 1);
    assert_eq!(ownership.snapshot(), (1, 1, 1, 0, 1));

    let replacement = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", replacement_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://replacement.invalid/","reason":"must remain blocked","display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(replacement.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(browser_page_session_count(dir.path()).await, 0);
    assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 1);
    assert_eq!(engine_close_calls.lock().await.len(), 2);
    assert_eq!(ownership.snapshot(), (1, 1, 1, 0, 1));

    let terminal_close = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                .header("x-elastos-home-token", owner_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(close_body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(terminal_close.status(), StatusCode::OK);
    let terminal_body = axum::body::to_bytes(terminal_close.into_body(), usize::MAX)
        .await
        .unwrap();
    let terminal: serde_json::Value = serde_json::from_slice(&terminal_body).unwrap();
    assert_eq!(terminal["cleanup_id"], cleanup_id);
    assert_eq!(engine_close_calls.lock().await.len(), 3);
    assert_eq!(browser_page_session_count(dir.path()).await, 0);
    assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 0);
    assert_eq!(browser_stream_cleanup_obligation_count(dir.path()).await, 0);
    assert_eq!(ownership.first_video_frame_count(), 0);
    assert!(!browser_principal_has_live_sessions(dir.path(), &authority.principal_id).await);
    assert_eq!(ownership.snapshot(), (1, 0, 0, 0, 0));

    let status = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri(format!("/api/apps/browser/pages/{page_id}/status"))
                .header("x-elastos-home-token", owner_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(status.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_browser_pending_cleanup_rejects_foreign_authority_and_effect_substitution() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority_with_name(dir.path(), Some("cleanup-owner"));
    let foreign = passkey_authority_with_name_role(
        dir.path(),
        Some("cleanup-foreign"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let owner_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &owner);
    let foreign_launch_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &owner);
    let foreign_principal_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &foreign);
    let close_calls = Arc::new(TokioMutex::new(Vec::new()));
    let state = browser_engine_retrying_close_test_state(
        dir.path(),
        close_calls.clone(),
        MockBrowserEngineCloseFailure::Transport,
        1,
        None,
        None,
    )
    .await;
    let registry = state.provider_registry.as_ref().unwrap().clone();
    let app = gateway_router(state);
    let opened =
        open_mock_browser_page_result(app.clone(), &owner_token, "exact cleanup substitution")
            .await;
    let page_id = opened["engine_page"]["page_id"].as_str().unwrap();
    let cleanup_id = browser_cleanup_id(&opened);
    let close_body = json!({
        "schema": "elastos.browser.close-request/v2",
        "cleanup_id": cleanup_id,
    });

    let first_close = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                .header("x-elastos-home-token", owner_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(close_body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(first_close.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(close_calls.lock().await.len(), 1);

    for token in [&foreign_principal_token, &foreign_launch_token] {
        let response = app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .method("POST")
                    .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                    .header("x-elastos-home-token", token)
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(close_body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    let foreign_page = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/pages/page%3Aforeign/close")
                .header("x-elastos-home-token", owner_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(close_body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(foreign_page.status(), StatusCode::NOT_FOUND);

    let substituted = json!({
        "schema": "elastos.browser.close-request/v2",
        "cleanup_id": "browser-cleanup:substituted",
    });
    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                .header("x-elastos-home-token", owner_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(substituted.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(close_calls.lock().await.len(), 1);

    let foreign_provider_close_calls = Arc::new(TokioMutex::new(Vec::new()));
    registry
        .unregister_sub_provider("browser-engine")
        .await
        .unwrap();
    registry
        .register_sub_provider(
            "browser-engine",
            Arc::new(MockForeignIdentityBrowserEngineProvider {
                close_calls: foreign_provider_close_calls.clone(),
            }),
        )
        .await
        .unwrap();
    let substituted_provider = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                .header("x-elastos-home-token", owner_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(close_body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        substituted_provider.status(),
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(close_calls.lock().await.len(), 1);
    assert_eq!(foreign_provider_close_calls.lock().await.len(), 0);
    assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 1);

    let restored_close_calls = Arc::new(TokioMutex::new(Vec::new()));
    registry
        .unregister_sub_provider("browser-engine")
        .await
        .unwrap();
    registry
        .register_sub_provider(
            "browser-engine",
            Arc::new(MockRetryingBrowserEngineProvider::new(
                restored_close_calls.clone(),
                MockBrowserEngineCloseFailure::Transport,
                0,
            )),
        )
        .await
        .unwrap();
    let terminal = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                .header("x-elastos-home-token", owner_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(close_body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(terminal.status(), StatusCode::OK);
    assert_eq!(restored_close_calls.lock().await.len(), 1);
    assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 0);
}

#[tokio::test]
async fn test_browser_close_transport_and_exit_failures_retry_independent_cleanup_obligations() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let owner_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let retry_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let engine_close_calls = Arc::new(TokioMutex::new(Vec::new()));
    let exit_close_calls = BrowserCloseCallRecorder::new();
    let app = gateway_router(
        browser_engine_retrying_close_test_state(
            dir.path(),
            engine_close_calls.clone(),
            MockBrowserEngineCloseFailure::Transport,
            1,
            Some(MockExitClosePlan {
                close_calls: exit_close_calls.clone(),
                close_failures: 1,
                close_hangs: 0,
                close_started: None,
            }),
            None,
        )
        .await,
    );
    let open_body = r#"{"url":"https://cleanup-owner.invalid/","reason":"independent cleanup test","remote_exit_id":"mock-remote-carrier-exit","display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm"}"#;
    let open = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", owner_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(open_body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(open.status(), StatusCode::OK);
    let open = axum::body::to_bytes(open.into_body(), usize::MAX)
        .await
        .unwrap();
    let open: serde_json::Value = serde_json::from_slice(&open).unwrap();
    let page_id = open["engine_page"]["page_id"].as_str().unwrap();
    let cleanup_id = browser_cleanup_id(&open);

    let close = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                .header("x-elastos-home-token", owner_token)
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body(cleanup_id))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(close.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 1);
    assert_eq!(browser_stream_cleanup_obligation_count(dir.path()).await, 1);
    assert_eq!(engine_close_calls.lock().await.len(), 1);
    assert_eq!(exit_close_calls.snapshot().await.len(), 1);

    let retry_open = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", retry_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://cleanup-retry.invalid/","reason":"retry independent cleanup","remote_exit_id":"mock-remote-carrier-exit","display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(retry_open.status(), StatusCode::OK);
    assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 0);
    assert_eq!(browser_stream_cleanup_obligation_count(dir.path()).await, 0);
    assert_eq!(engine_close_calls.lock().await.len(), 2);
    assert_eq!(exit_close_calls.snapshot().await.len(), 2);
    let retry_open = axum::body::to_bytes(retry_open.into_body(), usize::MAX)
        .await
        .unwrap();
    let retry_open: serde_json::Value = serde_json::from_slice(&retry_open).unwrap();
    let retry_page_id = retry_open["engine_page"]["page_id"].as_str().unwrap();
    let retry_cleanup_id = browser_cleanup_id(&retry_open);

    let terminal_close = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{retry_page_id}/close"))
                .header("x-elastos-home-token", retry_token)
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body(retry_cleanup_id))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(terminal_close.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_browser_close_adapter_error_retries_until_terminal_receipt() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let owner_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let retry_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let close_calls = Arc::new(TokioMutex::new(Vec::new()));
    let app = gateway_router(
        browser_engine_retrying_close_test_state(
            dir.path(),
            close_calls.clone(),
            MockBrowserEngineCloseFailure::Adapter,
            1,
            None,
            None,
        )
        .await,
    );
    let opened =
        open_mock_browser_page_result(app.clone(), &owner_token, "adapter cleanup retry").await;
    let page_id = opened["engine_page"]["page_id"].as_str().unwrap();
    let cleanup_id = browser_cleanup_id(&opened);
    let close = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                .header("x-elastos-home-token", owner_token)
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body(cleanup_id))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(close.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 1);
    assert_eq!(close_calls.lock().await.len(), 1);

    let retry_opened =
        open_mock_browser_page_result(app.clone(), &retry_token, "adapter cleanup terminal retry")
            .await;
    let retry_page = retry_opened["engine_page"]["page_id"].as_str().unwrap();
    let retry_cleanup_id = browser_cleanup_id(&retry_opened);
    assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 0);
    assert_eq!(close_calls.lock().await.len(), 2);

    let close_retry_page = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{retry_page}/close"))
                .header("x-elastos-home-token", retry_token)
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body(retry_cleanup_id))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(close_retry_page.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_browser_close_typed_already_absent_is_terminal_without_retry_obligation() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let close_calls = Arc::new(TokioMutex::new(Vec::new()));
    let app = gateway_router(
        browser_engine_retrying_close_test_state(
            dir.path(),
            close_calls.clone(),
            MockBrowserEngineCloseFailure::AlreadyClosed,
            1,
            None,
            None,
        )
        .await,
    );
    let opened =
        open_mock_browser_page_result(app.clone(), &token, "typed already absent cleanup").await;
    let page_id = opened["engine_page"]["page_id"].as_str().unwrap();
    let cleanup_id = browser_cleanup_id(&opened);
    let close = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body(cleanup_id))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(close.status(), StatusCode::OK);
    let close_body = axum::body::to_bytes(close.into_body(), usize::MAX)
        .await
        .unwrap();
    let close: serde_json::Value = serde_json::from_slice(&close_body).unwrap();
    assert_eq!(close["closed"], true);
    assert_eq!(close["cleanup_id"], cleanup_id);
    assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 0);
    assert_eq!(close_calls.lock().await.len(), 1);
}

/// A page was closed while the clock was an hour ahead. The clock is right
/// again: the next page closes, and the one after it opens and closes too.
#[tokio::test]
async fn browser_opens_and_closes_again_after_the_clock_was_put_back() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let close_calls = Arc::new(TokioMutex::new(Vec::new()));
    let app = gateway_router(
        browser_engine_retrying_close_test_state(
            dir.path(),
            close_calls.clone(),
            MockBrowserEngineCloseFailure::Adapter,
            0,
            None,
            None,
        )
        .await,
    );
    let receipts = dir.path().join("Runtime/BrowserLifecycle/reaped-pages");
    for turn in 0..3 {
        let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
        let opened = open_mock_browser_page_result(app.clone(), &token, "clock was put back").await;
        let page_id = opened["engine_page"]["page_id"].as_str().unwrap();
        let close = app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .method("POST")
                    .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                    .header("x-elastos-home-token", token)
                    .header(CONTENT_TYPE, "application/json")
                    .body(browser_close_body(browser_cleanup_id(&opened)))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = close.status();
        let body = axum::body::to_bytes(close.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(status, StatusCode::OK, "close {turn}: {body:?}");
        assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 0);
        let saved = std::fs::read_dir(&receipts)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect::<Vec<_>>();
        assert_eq!(saved.len(), turn + 1);
        if turn == 0 {
            let mut receipt: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&saved[0]).unwrap()).unwrap();
            let hour_ahead = receipt["reaped_at_unix_ms"].as_u64().unwrap() + 3_600_000;
            receipt["reaped_at_unix_ms"] = hour_ahead.into();
            std::fs::write(&saved[0], serde_json::to_vec(&receipt).unwrap()).unwrap();
        }
    }
    assert_eq!(close_calls.lock().await.len(), 3);
}

async fn assert_browser_unproved_cleanup_retains_exact_ownership(
    failure: MockBrowserEngineCloseFailure,
) {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let owner_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let replacement_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let close_calls = Arc::new(TokioMutex::new(Vec::new()));
    let state = browser_engine_retrying_close_test_state(
        dir.path(),
        close_calls.clone(),
        failure,
        3,
        None,
        None,
    )
    .await;
    let app = gateway_router(state.clone());
    let opened =
        open_mock_browser_page_result(app.clone(), &owner_token, "unproved cleanup ownership")
            .await;
    let page_id = opened["engine_page"]["page_id"].as_str().unwrap();
    let cleanup_id = browser_cleanup_id(&opened);
    let principal_id =
        runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &owner_token)
            .home_launch_context()
            .principal_id()
            .to_string();
    let close = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                .header("x-elastos-home-token", owner_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body(cleanup_id))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(close.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(browser_page_session_count(dir.path()).await, 0);
    assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 1);
    assert_eq!(browser_stream_cleanup_obligation_count(dir.path()).await, 0);
    assert!(browser_principal_has_live_sessions(dir.path(), &principal_id).await);
    let expected_binding = close_calls.lock().await[0]["runtime_cleanup"].clone();

    let reset = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/profile/reset")
                .header("x-elastos-home-token", owner_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reset.status(), StatusCode::CONFLICT);
    assert_eq!(close_calls.lock().await.len(), 1);

    let replacement = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", replacement_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://replacement-pending.invalid/","reason":"pending cleanup blocks replacement","display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(replacement.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 1);
    assert_eq!(close_calls.lock().await.len(), 2);

    let close_retry = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                .header("x-elastos-home-token", owner_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body(cleanup_id))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(close_retry.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 1);
    let requests = close_calls.lock().await.clone();
    assert_eq!(requests.len(), 3);
    assert!(requests
        .iter()
        .all(|request| request["runtime_cleanup"] == expected_binding));
    drop(state);
    clear_browser_lifecycle_memory_for_restart(dir.path()).await;

    let restarted_close_calls = Arc::new(TokioMutex::new(Vec::new()));
    let restarted_state = browser_engine_retrying_close_test_state(
        dir.path(),
        restarted_close_calls.clone(),
        failure,
        1,
        None,
        None,
    )
    .await;
    assert!(browser_principal_has_live_sessions(dir.path(), &principal_id).await);
    assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 1);
    assert!(!cleanup_stale_browser_pages(&restarted_state).await);
    assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 1);
    assert!(browser_principal_has_live_sessions(dir.path(), &principal_id).await);
    assert!(cleanup_stale_browser_pages(&restarted_state).await);
    assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 0);
    assert!(!browser_principal_has_live_sessions(dir.path(), &principal_id).await);
    let requests = restarted_close_calls.lock().await.clone();
    assert_eq!(requests.len(), 2);
    assert!(requests
        .iter()
        .all(|request| request["runtime_cleanup"] == expected_binding));

    let app = gateway_router(restarted_state);
    let exact_retry = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                .header("x-elastos-home-token", owner_token)
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body(cleanup_id))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(exact_retry.status(), StatusCode::OK);
    let exact_retry = axum::body::to_bytes(exact_retry.into_body(), usize::MAX)
        .await
        .unwrap();
    let exact_retry: serde_json::Value = serde_json::from_slice(&exact_retry).unwrap();
    assert_eq!(exact_retry["already_closed"], true);
    assert_eq!(exact_retry["page_id"], page_id);
    assert_eq!(exact_retry["cleanup_id"], cleanup_id);
    assert_eq!(restarted_close_calls.lock().await.len(), 2);

    let replacement = open_mock_browser_page_result(
        app.clone(),
        &replacement_token,
        "matching terminal proof permits replacement",
    )
    .await;
    let replacement_page = replacement["engine_page"]["page_id"].as_str().unwrap();
    let replacement_close = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{replacement_page}/close"))
                .header("x-elastos-home-token", replacement_token)
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body(browser_cleanup_id(&replacement)))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(replacement_close.status(), StatusCode::OK);
}

#[tokio::test]
async fn test_browser_close_after_engine_restart_fail_closed_retains_exact_pending_ownership() {
    assert_browser_unproved_cleanup_retains_exact_ownership(
        MockBrowserEngineCloseFailure::RestartFailClosed,
    )
    .await;
}

#[tokio::test]
async fn test_browser_close_after_engine_retained_owner_unavailable_retains_exact_pending_ownership(
) {
    assert_browser_unproved_cleanup_retains_exact_ownership(
        MockBrowserEngineCloseFailure::RetainedOwnerUnavailable,
    )
    .await;
}

#[tokio::test]
async fn test_browser_close_wrong_or_incomplete_receipt_retains_exact_pending_ownership() {
    for failure in [
        MockBrowserEngineCloseFailure::MismatchedTerminalBinding,
        MockBrowserEngineCloseFailure::IncompleteTerminalReceipt,
    ] {
        assert_browser_unproved_cleanup_retains_exact_ownership(failure).await;
    }
}

#[tokio::test(start_paused = true)]
async fn test_browser_stale_page_unavailable_owner_retains_exact_cleanup_for_retry() {
    for failure in [
        MockBrowserEngineCloseFailure::RestartFailClosed,
        MockBrowserEngineCloseFailure::RetainedOwnerUnavailable,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let authority = passkey_authority(dir.path());
        let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
        let close_calls = Arc::new(TokioMutex::new(Vec::new()));
        let state = browser_engine_retrying_close_test_state(
            dir.path(),
            close_calls.clone(),
            failure,
            2,
            None,
            None,
        )
        .await;
        let app = gateway_router(state.clone());
        let opened =
            open_mock_browser_page_result(app.clone(), &token, "stale missing owner").await;
        let page_id = opened["engine_page"]["page_id"].as_str().unwrap();
        let cleanup_id = browser_cleanup_id(&opened);

        tokio::time::advance(ACTIVE_HEARTBEAT_STALE_TTL + Duration::from_millis(1)).await;
        assert!(cleanup_stale_browser_pages(&state).await);
        assert_eq!(browser_page_session_count(dir.path()).await, 0);
        assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 1);
        assert_eq!(close_calls.lock().await.len(), 1);
        assert!(!cleanup_stale_browser_pages(&state).await);
        assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 1);
        assert!(cleanup_stale_browser_pages(&state).await);
        assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 0);
        let requests = close_calls.lock().await.clone();
        assert_eq!(requests.len(), 3);
        assert!(requests
            .iter()
            .all(|request| request["runtime_cleanup"] == requests[0]["runtime_cleanup"]));

        let close = app
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .method("POST")
                    .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                    .header("x-elastos-home-token", token)
                    .header(CONTENT_TYPE, "application/json")
                    .body(browser_close_body(cleanup_id))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(close.status(), StatusCode::OK);
        let close = axum::body::to_bytes(close.into_body(), usize::MAX)
            .await
            .unwrap();
        let close: serde_json::Value = serde_json::from_slice(&close).unwrap();
        assert_eq!(close["already_closed"], true);
        assert_eq!(close["cleanup_id"], cleanup_id);
        assert_eq!(close_calls.lock().await.len(), 3);
    }
}

#[tokio::test]
async fn test_browser_close_lost_response_retries_exact_terminal_receipt_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let browser_instance = "browser:0123456789abcdef0123456789abcdef";
    let different_browser_instance = "browser:fedcba9876543210fedcba9876543210";
    let authority = passkey_authority(dir.path());
    let owner_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let refreshed_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let foreign_owner_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let owner_launch_id =
        runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &owner_token)
            .verified_context()
            .launch_id()
            .to_string();
    let refreshed_launch_id =
        runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &refreshed_token)
            .verified_context()
            .launch_id()
            .to_string();
    assert_ne!(owner_launch_id, refreshed_launch_id);
    let close_calls = Arc::new(TokioMutex::new(Vec::new()));
    let state = browser_engine_retrying_close_test_state(
        dir.path(),
        close_calls.clone(),
        MockBrowserEngineCloseFailure::Adapter,
        0,
        None,
        None,
    )
    .await;
    let app = gateway_router(state.clone());
    let opened = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", owner_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "url": "glidefinance.io",
                        "reason": "lost close response from refreshed Browser owner",
                        "browser_instance": browser_instance,
                        "viewport": {"width": 900, "height": 520},
                        "display_mode": "webrtc_remote_display",
                        "guarantee_level": "mechanism_microvm"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let opened_status = opened.status();
    let opened = axum::body::to_bytes(opened.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(opened_status, StatusCode::OK);
    let opened: serde_json::Value = serde_json::from_slice(&opened).unwrap();
    let page_id = opened["engine_page"]["page_id"].as_str().unwrap();
    let cleanup_id = browser_cleanup_id(&opened);
    let lost_response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                .header("x-elastos-home-token", refreshed_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body_with_instance(
                    cleanup_id,
                    Some(browser_instance),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(lost_response.status(), StatusCode::OK);
    assert_eq!(close_calls.lock().await.len(), 1);
    drop(lost_response);
    drop(app);
    drop(state);

    let restarted_close_calls = Arc::new(TokioMutex::new(Vec::new()));
    let restarted_state = browser_engine_retrying_close_test_state(
        dir.path(),
        restarted_close_calls.clone(),
        MockBrowserEngineCloseFailure::Adapter,
        0,
        None,
        None,
    )
    .await;
    let app = gateway_router(restarted_state);
    let unrelated_exact_instance_retry = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                .header("x-elastos-home-token", foreign_owner_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body_with_instance(
                    cleanup_id,
                    Some(browser_instance),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        unrelated_exact_instance_retry.status(),
        StatusCode::NOT_FOUND
    );

    let different_instance_retry = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                .header("x-elastos-home-token", foreign_owner_token)
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body_with_instance(
                    cleanup_id,
                    Some(different_browser_instance),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(different_instance_retry.status(), StatusCode::NOT_FOUND);

    let exact_retry = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                .header("x-elastos-home-token", refreshed_token)
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body_with_instance(
                    cleanup_id,
                    Some(browser_instance),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(exact_retry.status(), StatusCode::OK);
    let exact_retry = axum::body::to_bytes(exact_retry.into_body(), usize::MAX)
        .await
        .unwrap();
    let exact_retry: serde_json::Value = serde_json::from_slice(&exact_retry).unwrap();
    assert_eq!(exact_retry["page_id"], page_id);
    assert_eq!(exact_retry["cleanup_id"], cleanup_id);
    assert_eq!(exact_retry["closed"], false);
    assert_eq!(exact_retry["already_closed"], true);
    assert_eq!(exact_retry["browser_instance"], browser_instance);
    assert!(restarted_close_calls.lock().await.is_empty());
}

#[tokio::test]
async fn test_browser_terminal_receipt_survives_delete_failure_restart_and_generic_retry() {
    let dir = tempfile::tempdir().unwrap();
    let browser_instance = "browser:0123456789abcdef0123456789abcdef";
    let authority = passkey_authority(dir.path());
    let owner_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let refreshed_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let close_calls = Arc::new(TokioMutex::new(Vec::new()));
    let state = browser_engine_retrying_close_test_state(
        dir.path(),
        close_calls.clone(),
        MockBrowserEngineCloseFailure::Adapter,
        0,
        None,
        None,
    )
    .await;
    let app = gateway_router(state.clone());
    let opened = open_mock_browser_page_result_with_instance(
        app.clone(),
        &owner_token,
        "durable terminal receipt before ownership deletion",
        Some(browser_instance),
    )
    .await;
    let page_id = opened["engine_page"]["page_id"]
        .as_str()
        .unwrap()
        .to_string();
    let cleanup_id = browser_cleanup_id(&opened).to_string();

    set_browser_engine_cleanup_delete_failure(dir.path(), &cleanup_id, true);
    let first_close = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                .header("x-elastos-home-token", refreshed_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body_with_instance(
                    &cleanup_id,
                    Some(browser_instance),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(first_close.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(close_calls.lock().await.len(), 1);
    assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 1);

    set_browser_engine_cleanup_delete_failure(dir.path(), &cleanup_id, false);
    drop(state);
    clear_browser_lifecycle_memory_for_restart(dir.path()).await;

    let restarted_close_calls = Arc::new(TokioMutex::new(Vec::new()));
    let restarted_state = browser_engine_retrying_close_test_state(
        dir.path(),
        restarted_close_calls.clone(),
        MockBrowserEngineCloseFailure::Adapter,
        0,
        None,
        None,
    )
    .await;
    let restarted_app = gateway_router(restarted_state.clone());
    let reconciler = start_controlled_browser_lifecycle_reconciler(restarted_state)
        .expect("restarted Runtime reconciler");
    reconciler.wait_for_completed_sweeps(1).await;
    assert_eq!(restarted_close_calls.lock().await.len(), 1);
    assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 0);
    reconciler.cancel();
    reconciler.join().await.expect("Runtime shutdown");

    let exact_retry = restarted_app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                .header("x-elastos-home-token", refreshed_token)
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body_with_instance(
                    &cleanup_id,
                    Some(browser_instance),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(exact_retry.status(), StatusCode::OK);
    let exact_retry: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(exact_retry.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(exact_retry["already_closed"], true);
    assert_eq!(exact_retry["browser_instance"], browser_instance);
}

#[tokio::test(start_paused = true)]
async fn test_browser_close_after_stale_reap_returns_only_exact_already_absent_receipt() {
    let dir = tempfile::tempdir().unwrap();
    let browser_instance = "browser:0123456789abcdef0123456789abcdef";
    let different_browser_instance = "browser:fedcba9876543210fedcba9876543210";
    let authority = passkey_authority(dir.path());
    let owner_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let refreshed_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let foreign_owner_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let close_calls = Arc::new(TokioMutex::new(Vec::new()));
    let state = browser_engine_retrying_close_test_state(
        dir.path(),
        close_calls.clone(),
        MockBrowserEngineCloseFailure::Adapter,
        0,
        None,
        None,
    )
    .await;
    let app = gateway_router(state.clone());
    let opened = open_mock_browser_page_result_with_instance(
        app.clone(),
        &owner_token,
        "stale reaped close receipt",
        Some(browser_instance),
    )
    .await;
    let page_id = opened["engine_page"]["page_id"].as_str().unwrap();
    let cleanup_id = browser_cleanup_id(&opened);

    tokio::time::advance(ACTIVE_HEARTBEAT_STALE_TTL + Duration::from_millis(1)).await;
    assert!(cleanup_stale_browser_pages(&state).await);
    assert_eq!(browser_page_session_count(dir.path()).await, 0);
    assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 0);
    assert_eq!(close_calls.lock().await.len(), 1);
    drop(app);
    drop(state);

    let restarted_close_calls = Arc::new(TokioMutex::new(Vec::new()));
    let restarted_state = browser_engine_retrying_close_test_state(
        dir.path(),
        restarted_close_calls.clone(),
        MockBrowserEngineCloseFailure::Adapter,
        0,
        None,
        None,
    )
    .await;
    let app = gateway_router(restarted_state);

    let foreign_owner = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                .header("x-elastos-home-token", foreign_owner_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body(cleanup_id))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(foreign_owner.status(), StatusCode::NOT_FOUND);
    let mismatched_cleanup = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                .header("x-elastos-home-token", owner_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body("browser-cleanup:mismatched"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mismatched_cleanup.status(), StatusCode::NOT_FOUND);

    let refreshed_close = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                .header("x-elastos-home-token", refreshed_token)
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body_with_instance(
                    cleanup_id,
                    Some(browser_instance),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(refreshed_close.status(), StatusCode::OK);
    let refreshed_close = axum::body::to_bytes(refreshed_close.into_body(), usize::MAX)
        .await
        .unwrap();
    let refreshed_close: serde_json::Value = serde_json::from_slice(&refreshed_close).unwrap();
    assert_eq!(refreshed_close["already_closed"], true);
    assert_eq!(refreshed_close["browser_instance"], browser_instance);

    let unrelated_exact_instance = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                .header("x-elastos-home-token", foreign_owner_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body_with_instance(
                    cleanup_id,
                    Some(browser_instance),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unrelated_exact_instance.status(), StatusCode::NOT_FOUND);

    let different_instance = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                .header("x-elastos-home-token", foreign_owner_token)
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body_with_instance(
                    cleanup_id,
                    Some(different_browser_instance),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(different_instance.status(), StatusCode::NOT_FOUND);

    let close = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                .header("x-elastos-home-token", owner_token)
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body(cleanup_id))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(close.status(), StatusCode::OK);
    let close_body = axum::body::to_bytes(close.into_body(), usize::MAX)
        .await
        .unwrap();
    let close: serde_json::Value = serde_json::from_slice(&close_body).unwrap();
    assert_eq!(close["schema"], "elastos.browser.close-result/v1");
    assert_eq!(close["page_id"], page_id);
    assert_eq!(close["cleanup_id"], cleanup_id);
    assert_eq!(close["closed"], false);
    assert_eq!(close["already_closed"], true);
    assert_eq!(close["browser_instance"], browser_instance);
    assert_eq!(close["cleanup"]["action"], "already_absent");
    assert!(restarted_close_calls.lock().await.is_empty());
}

#[tokio::test]
async fn test_browser_refresh_recovers_and_closes_exact_instance_bound_page() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let owner_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let refreshed_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let owner_launch_id =
        runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &owner_token)
            .verified_context()
            .launch_id()
            .to_string();
    let refreshed_launch_id =
        runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &refreshed_token)
            .verified_context()
            .launch_id()
            .to_string();
    assert_ne!(owner_launch_id, refreshed_launch_id);
    let browser_instance = "browser:0123456789abcdef0123456789abcdef";
    let app = gateway_router(browser_engine_attached_test_state(dir.path()).await);

    let opened = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", owner_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "url": "glidefinance.io",
                        "reason": "Browser refresh recovery",
                        "browser_instance": browser_instance,
                        "viewport": {"width": 900, "height": 520},
                        "display_mode": "webrtc_remote_display",
                        "guarantee_level": "mechanism_microvm"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let opened_status = opened.status();
    let opened_body = axum::body::to_bytes(opened.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(
        opened_status,
        StatusCode::OK,
        "Browser open failed: {}",
        String::from_utf8_lossy(&opened_body)
    );
    let opened: serde_json::Value = serde_json::from_slice(&opened_body).unwrap();
    let page_id = opened["engine_page"]["page_id"].as_str().unwrap();
    let cleanup_id = browser_cleanup_id(&opened);

    let foreign = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/browser/summary?browser_instance=browser%3Afedcba9876543210fedcba9876543210")
                .header("x-elastos-home-token", refreshed_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(foreign.status(), StatusCode::OK);
    let foreign: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(foreign.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(foreign["sessions"]["recoverable_page"].is_null());

    let summary = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri(format!(
                    "/api/apps/browser/summary?browser_instance={browser_instance}"
                ))
                .header("x-elastos-home-token", refreshed_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(summary.status(), StatusCode::OK);
    let summary: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(summary.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(summary["sessions"]["recoverable_page"]["state"], "active");
    assert_eq!(summary["sessions"]["recoverable_page"]["page_id"], page_id);
    assert_eq!(
        summary["sessions"]["recoverable_page"]["cleanup"]["id"],
        cleanup_id
    );

    let wrong_instance_close = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                .header("x-elastos-home-token", refreshed_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body_with_instance(
                    cleanup_id,
                    Some("browser:fedcba9876543210fedcba9876543210"),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(wrong_instance_close.status(), StatusCode::NOT_FOUND);
    assert_eq!(browser_page_session_count(dir.path()).await, 1);

    let close = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                .header("x-elastos-home-token", refreshed_token)
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body_with_instance(
                    cleanup_id,
                    Some(browser_instance),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(close.status(), StatusCode::OK);
    let close: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(close.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(close["browser_instance"], browser_instance);
    assert_eq!(browser_page_session_count(dir.path()).await, 0);
    assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 0);
    assert_eq!(browser_stream_cleanup_obligation_count(dir.path()).await, 0);
}

#[tokio::test]
async fn test_browser_close_provider_unavailable_keeps_bounded_engine_cleanup_obligation() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let runtime_authority =
        runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &token);
    let owner_launch_id = runtime_authority.verified_context().launch_id().to_string();
    let reservation = reserve_browser_launch(
        dir.path(),
        &authority.principal_id,
        BrowserLaunchLifecycle {
            owner_launch_id,
            browser_instance: None,
            url: "https://provider-unavailable.invalid/".to_string(),
            exit_id: "local-runtime".to_string(),
            engine_route_provider: "mock-browser-engine".to_string(),
            selected_engine_adapter: Some("mock-adapter".to_string()),
            service_selection: None,
            profile_key_hash: browser_lifecycle_hash("provider-unavailable-profile"),
            vm_key_hash: browser_lifecycle_hash("provider-unavailable-vm"),
        },
    )
    .await
    .unwrap();
    let cleanup = complete_browser_launch(
        dir.path(),
        &reservation,
        BrowserLaunchEffect {
            page_id: "page:provider-unavailable".to_string(),
            engine_provider: "browser-engine-adapter".to_string(),
            engine_protocol_version: BROWSER_ENGINE_PROTOCOL_VERSION.to_string(),
            engine_adapter: "mock-adapter".to_string(),
            engine: "mock-engine".to_string(),
            provider_cleanup: serde_json::json!({
                "schema": BROWSER_ENGINE_CLEANUP_BINDING_SCHEMA,
                "page_id": "page:provider-unavailable",
                "generation": reservation.generation(),
                "stream_id": "stream:provider-unavailable",
                "adapter": "mock-adapter",
                "engine": "mock-engine",
            }),
            browser_page: serde_json::json!({"page_id": "page:provider-unavailable"}),
            viewer_turn_capability: None,
            stream_cleanup: None,
        },
    )
    .await
    .unwrap();
    let app = gateway_router(test_state(dir.path()));

    let close = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/pages/page%3Aprovider-unavailable/close")
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body(&cleanup.id))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(close.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 1);

    let status = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/browser/pages/page%3Aprovider-unavailable/status")
                .header("x-elastos-home-token", token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(status.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_browser_webrtc_signal_requires_open_page() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let app = gateway_router(browser_engine_attached_test_state(dir.path()).await);

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/pages/page%3Amock-browser-engine/webrtc")
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"type":"offer","sdp":"v=0\r\ns=ElastOS Browser Test\r\n"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = String::from_utf8(body.to_vec()).unwrap();
    assert!(body.contains("browser session is not active"));
}

#[tokio::test]
async fn test_browser_webrtc_signal_is_runtime_scoped() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let app = gateway_router(browser_engine_attached_test_state(dir.path()).await);
    let page_id =
        open_mock_browser_page(app.clone(), &token, "Browser WebRTC offer route test").await;
    let encoded_page_id = page_id.replace(':', "%3A");

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{encoded_page_id}/webrtc"))
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"type":"offer","sdp":"v=0\r\ns=ElastOS Browser Test\r\n"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["schema"], "elastos.browser.webrtc-answer/v1");
    assert_eq!(payload["page_id"], page_id);
    assert_eq!(payload["type"], "answer");
    assert!(payload["sdp"].as_str().unwrap().starts_with("v=0"));
}

#[tokio::test]
async fn test_browser_webrtc_offer_rejects_embedded_candidates() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let app = gateway_router(browser_engine_attached_test_state(dir.path()).await);
    let page_id = open_mock_browser_page(
        app.clone(),
        &token,
        "Browser WebRTC invalid offer route test",
    )
    .await;
    let encoded_page_id = page_id.replace(':', "%3A");

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{encoded_page_id}/webrtc"))
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"type":"offer","sdp":"v=0\r\na=candidate:1 1 udp 2113937151 host.local 56929 typ host generation 0 network-cost 999\r\n"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = String::from_utf8(body.to_vec()).unwrap();
    assert!(body.contains("ICE candidates through candidate messages"));
}

#[tokio::test]
async fn test_browser_webrtc_answer_signal_is_runtime_scoped() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let app = gateway_router(browser_engine_attached_test_state(dir.path()).await);
    let page_id =
        open_mock_browser_page(app.clone(), &token, "Browser WebRTC answer route test").await;
    let encoded_page_id = page_id.replace(':', "%3A");

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{encoded_page_id}/webrtc"))
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"type":"answer","sdp":"v=0\r\ns=ElastOS Browser Test\r\n"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["schema"], "elastos.browser.webrtc-signal-ack/v1");
    assert_eq!(payload["page_id"], page_id);
    assert_eq!(payload["type"], "answer");
}

#[tokio::test]
async fn test_browser_webrtc_candidate_signal_is_runtime_scoped() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let app = gateway_router(browser_engine_attached_test_state(dir.path()).await);
    let page_id =
        open_mock_browser_page(app.clone(), &token, "Browser WebRTC candidate route test").await;
    let encoded_page_id = page_id.replace(':', "%3A");

    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{encoded_page_id}/webrtc"))
                .header("x-elastos-home-token", token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"type":"candidate","candidate":{"candidate":"candidate:1 1 udp 2113937151 host.local 56929 typ host generation 0 network-cost 999","sdpMid":"0","sdpMLineIndex":0}}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["schema"], "elastos.browser.webrtc-signal-ack/v1");
    assert_eq!(payload["type"], "candidate");

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{encoded_page_id}/webrtc"))
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"type":"end_of_candidates"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["schema"], "elastos.browser.webrtc-signal-ack/v1");
    assert_eq!(payload["type"], "end_of_candidates");
}

#[tokio::test]
async fn test_browser_webrtc_signal_preserves_provider_error() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let app = gateway_router(browser_engine_attached_test_state(dir.path()).await);
    let page_id =
        open_mock_browser_page(app.clone(), &token, "Browser WebRTC provider error test").await;
    let encoded_page_id = page_id.replace(':', "%3A");

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{encoded_page_id}/webrtc"))
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"type":"offer","sdp":"v=0\r\ns=simulate-provider-error\r\n"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = String::from_utf8(body.to_vec()).unwrap();
    assert!(body.contains("browser page not found"));
    assert!(!body.contains("invalid WebRTC answer schema"));
}

#[tokio::test]
#[cfg(unix)]
async fn test_browser_open_runtime_stream_socket_accepts_and_closes_fail_closed() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let app = gateway_router(browser_engine_attached_test_state(dir.path()).await);

    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://glidefinance.io/","reason":"open browser page","display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();

    let stream_id = payload["stream_session"]["stream_id"].as_str().unwrap();
    let socket_path = browser_runtime_stream_socket_path(dir.path(), stream_id).unwrap();
    // Keep the router's consent owner alive while the listener handles the stream.
    // Give listener cancellation a turn before testing that it still accepts.
    tokio::task::yield_now().await;
    let mut stream = UnixStream::connect(&socket_path).await.unwrap();
    let mut byte = [0_u8; 1];
    let read = tokio::time::timeout(std::time::Duration::from_secs(2), stream.read(&mut byte))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(read, 0);
}

#[tokio::test]
#[cfg(unix)]
async fn test_browser_open_runtime_stream_relays_to_exit_ipc_without_host_network() {
    let dir = tempfile::tempdir().unwrap();
    let relay_path = dir.path().join("mock-exit-relay.sock");
    let relay_listener = UnixListener::bind(&relay_path).unwrap();
    let relay_task = tokio::spawn(async move {
        for (stream_id, target, host, request, response) in [
            (
                "stream:proxy:first",
                "tls://example.com:443",
                "example.com",
                *b"ping",
                *b"pong",
            ),
            (
                "stream:proxy:second",
                "tls://ipfs.ela.city:443",
                "ipfs.ela.city",
                *b"next",
                *b"done",
            ),
        ] {
            let (mut relay, _addr) = relay_listener.accept().await.unwrap();
            let mut header = Vec::new();
            loop {
                let mut byte = [0_u8; 1];
                relay.read_exact(&mut byte).await.unwrap();
                if byte[0] == b'\n' {
                    break;
                }
                header.push(byte[0]);
            }
            let header: serde_json::Value = serde_json::from_slice(&header).unwrap();
            assert_eq!(header["schema"], "elastos.exit.relay-open/v1");
            assert_eq!(header["stream_id"], stream_id);
            assert_eq!(header["target"], target);
            assert_eq!(header["host"], host);
            let mut received = [0_u8; 4];
            relay.read_exact(&mut received).await.unwrap();
            assert_eq!(received, request);
            tokio::io::AsyncWriteExt::write_all(&mut relay, &response)
                .await
                .unwrap();
        }
    });

    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let app = gateway_router(
        browser_engine_attached_test_state_with_relay(
            dir.path(),
            Some(relay_path.to_string_lossy().to_string()),
            true,
        )
        .await,
    );

    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"url":"https://glidefinance.io/","reason":"open browser page","display_mode":"webrtc_remote_display","guarantee_level":"mechanism_microvm"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(payload["stream_session"].get("adapter_ipc").is_none());
    assert!(payload["stream_session"].get("relay_ipc").is_none());

    let stream_id = payload["stream_session"]["stream_id"].as_str().unwrap();
    let socket_path = browser_runtime_stream_socket_path(dir.path(), stream_id).unwrap();
    for (stream_id, target, host, request, expected) in [
        (
            "stream:proxy:first",
            "tls://example.com:443",
            "example.com",
            *b"ping",
            *b"pong",
        ),
        (
            "stream:proxy:second",
            "tls://ipfs.ela.city:443",
            "ipfs.ela.city",
            *b"next",
            *b"done",
        ),
    ] {
        let mut stream = UnixStream::connect(&socket_path).await.unwrap();
        let mut open = serde_json::to_vec(&serde_json::json!({
            "schema": "elastos.exit.relay-open/v1",
            "stream_id": stream_id,
            "target": target,
            "scheme": "tls",
            "host": host,
            "reason": "test browser proxy request",
        }))
        .unwrap();
        open.push(b'\n');
        tokio::io::AsyncWriteExt::write_all(&mut stream, &open)
            .await
            .unwrap();
        tokio::io::AsyncWriteExt::write_all(&mut stream, &request)
            .await
            .unwrap();
        let mut response = [0_u8; 4];
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            stream.read_exact(&mut response),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(response, expected);
    }
    relay_task.await.unwrap();
}

#[tokio::test]
async fn test_browser_net_provider_fails_closed_without_adapter_provider() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let browser_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let system_token = app_token_for_authority(dir.path(), SYSTEM_CAPSULE_ID, &authority);
    seed_source_browser_capsules(dir.path());
    let app = gateway_router(GatewayState {
        provider_registry: Some(Arc::new(ProviderRegistry::new())),
        collaboration_chat_product_port: None,
        collaboration_presence_product_port: None,
        carrier_endpoint: None,
        collaboration_discovery_service: None,
        browser_internet: granted_browser_internet(dir.path()),
        walletconnect: Default::default(),
        identity_manager: Arc::new(std::sync::OnceLock::new()),
        cache_dir: dir.path().to_path_buf(),
        data_dir: dir.path().to_path_buf(),
    });

    let forbidden = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/provider/net/http")
                .header("x-elastos-home-token", system_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"url":"https://glidefinance.io/"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(forbidden.status(), StatusCode::FORBIDDEN);

    let unavailable = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/provider/net/http")
                .header("x-elastos-home-token", browser_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"url":"https://glidefinance.io/"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unavailable.status(), StatusCode::GONE);
    let body = axum::body::to_bytes(unavailable.into_body(), usize::MAX)
        .await
        .unwrap();
    let message = String::from_utf8(body.to_vec()).unwrap();
    assert!(message.contains("/api/provider/net/http is disabled"));
}

#[tokio::test]
async fn test_browser_net_provider_error_status_maps_to_fail_closed_http() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let browser_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let app = gateway_router(net_test_state(dir.path()).await);

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/provider/net/http")
                .header("x-elastos-home-token", browser_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"schema":"elastos.browser.net-request/v1","url":"https://glidefinance.io/","method":"GET"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::GONE);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let message = String::from_utf8(body.to_vec()).unwrap();
    assert!(message.contains("/api/provider/net/http is disabled"));
}

#[tokio::test]
async fn test_browser_net_http_is_retired_even_with_internal_exit_provider() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let browser_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let app = gateway_router(net_exit_test_state(dir.path()).await);

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/provider/net/http")
                .header("x-elastos-home-token", browser_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"schema":"elastos.browser.net-request/v1","url":"https://glidefinance.io/","method":"GET","reason":"open browser address"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::GONE);
}

#[tokio::test]
async fn test_browser_net_stream_provider_route_is_disabled() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let browser_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let app = gateway_router(net_exit_test_state(dir.path()).await);

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/provider/net/stream")
                .header("x-elastos-home-token", browser_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"target":"tls://glidefinance.io:443","reason":"open browser stream"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::GONE);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let message = String::from_utf8(body.to_vec()).unwrap();
    assert!(message.contains("/api/provider/net/stream is disabled"));
    assert!(message.contains("/api/apps/browser/open"));
}

#[tokio::test]
async fn test_raw_browser_engine_and_exit_provider_proxy_routes_are_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let browser_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let app = gateway_router(browser_engine_test_state(dir.path()).await);

    for route in [
        "/api/provider/browser-engine/launch",
        "/api/provider/browser-engine/page_status",
        "/api/provider/exit/open_stream",
    ] {
        let response = app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .method("POST")
                    .uri(route)
                    .header("x-elastos-home-token", browser_token.clone())
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "route: {route}");
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let message = String::from_utf8(body.to_vec()).unwrap();
        assert!(
            message.contains("Gateway provider not found"),
            "route {route} returned {message}"
        );
    }
}

#[tokio::test]
async fn test_browser_account_access_creates_review_only_inbox_handoff_without_disclosure() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let browser_token =
        projection_launch_token_for_authority_context(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let wallet_token =
        projection_launch_token_for_authority_context(dir.path(), WALLET_CAPSULE_ID, &authority);
    let inbox_token =
        projection_launch_token_for_authority_context(dir.path(), INBOX_CAPSULE_ID, &authority);
    let address = "0x1111111111111111111111111111111111111111";
    let account_id = format!("wallet:eip155:20:{address}");
    let provider = MockWalletProvider {
        challenges: TokioMutex::default(),
        bitcoin_challenges: TokioMutex::default(),
        accounts: TokioMutex::new(vec![json!({
            "account_id": account_id,
            "principal_id": authority.principal_id,
            "proof_binding_id": "proof:wallet:managed:browser-consent",
            "chain_namespace": "eip155:20",
            "address": address,
            "proof_type": "managed_evm",
            "signing_available": true,
            "signing_status": "managed_key_available",
            "linked_at": crate::auth::now_ts(),
        })]),
        approvals: TokioMutex::default(),
        defaults: TokioMutex::default(),
        ..MockWalletProvider::default()
    };
    let app = gateway_router(wallet_test_state_with_provider(dir.path(), provider).await);
    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/wallet/request-accounts")
                .header("x-elastos-home-token", browser_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "chain_namespace": "eip155:20",
                        "page_url": "https://dapp.example/connect",
                        "origin": "https://dapp.example",
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let created: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        created["schema"],
        "elastos.browser.account-access-request-result/v1"
    );
    assert_eq!(created["requires_approval"], true);
    assert_eq!(created["approval_request"]["status"], "pending");
    assert!(
        created.get("address").is_none(),
        "unapproved account-access response disclosed an address"
    );
    assert!(created.get("account_id").is_none());
    assert!(created["approval_request"].get("address").is_none());
    assert!(created["approval_request"].get("account_id").is_none());
    let request_id = created["approval_request"]["request_id"]
        .as_str()
        .unwrap()
        .to_string();

    // The clock goes back by an hour after the site asked. The person still
    // reads at the first look what the site wants.
    let back = crate::auth::now_ts() - 60 * 60;
    let clock = crate::test_clock::arm(back, back);
    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/wallet/wallet/summary")
                .header("x-elastos-home-token", wallet_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    drop(clock);
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let summary: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let review = &summary["wallet_approvals"]["approval_requests"]
        .as_array()
        .unwrap()
        .iter()
        .find(|request| request["request_id"] == request_id)
        .unwrap()["review"];
    assert_eq!(review["kind"], "account_access");
    assert_eq!(review["origin"], "https://dapp.example");
    assert_eq!(
        review["chain_namespaces"],
        json!(["eip155:20", "eip155:8453"])
    );
    assert_eq!(review["address"], address);

    let inbox = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/inbox/summary")
                .header("x-elastos-home-token", inbox_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(inbox.status(), StatusCode::OK);
    let body = axum::body::to_bytes(inbox.into_body(), usize::MAX)
        .await
        .unwrap();
    let inbox: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let notification = inbox["notifications"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["kind"] == "wallet_approval_request")
        .unwrap();
    assert_eq!(
        notification["title"],
        "Share your wallet address with this site"
    );
    assert_eq!(
        notification["action_ref"]["action_id"],
        format!("wallet-review-request:{request_id}")
    );

    let crafted_direct_approval = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/inbox/actions")
                .header("x-elastos-home-token", inbox_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "action_id": format!("wallet-approve-request:{request_id}"),
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_ne!(crafted_direct_approval.status(), StatusCode::OK);
    let body = axum::body::to_bytes(crafted_direct_approval.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&body).contains("Review Browser account access in Wallet"));
}

#[tokio::test]
async fn test_browser_account_access_never_asks_for_an_account_of_another_wallet() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let browser_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let address = "0x3333333333333333333333333333333333333333";
    let account_id = format!("wallet:eip155:20:{address}");
    let provider = MockWalletProvider {
        challenges: TokioMutex::default(),
        bitcoin_challenges: TokioMutex::default(),
        accounts: TokioMutex::new(vec![json!({
            "account_id": account_id,
            "principal_id": authority.principal_id,
            "proof_binding_id": "proof:wallet:siwe:eip155:20:0x3333333333333333333333333333333333333333",
            "chain_namespace": "eip155:20",
            "address": address,
            "proof_type": "siwe",
            "connector_id": "wallet-metamask",
            "label": "Family",
            "linked_at": crate::auth::now_ts()
        })]),
        approvals: TokioMutex::default(),
        defaults: TokioMutex::default(),
        ..MockWalletProvider::default()
    };
    let app = gateway_router(wallet_test_state_with_provider(dir.path(), provider).await);
    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/wallet/request-accounts")
                .header("x-elastos-home-token", browser_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "chain_namespace": "eip155:20",
                        "page_url": "https://dapp.example/connect",
                        "origin": "https://dapp.example",
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = String::from_utf8(body.to_vec()).unwrap();
    assert!(body.contains("requires a principal-owned EVM account"));
    assert!(!body.contains(address), "the refusal disclosed an address");
}

#[tokio::test]
async fn test_browser_account_access_asks_for_the_managed_account_when_another_wallet_is_the_default(
) {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let browser_token =
        projection_launch_token_for_authority_context(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let wallet_token =
        projection_launch_token_for_authority_context(dir.path(), WALLET_CAPSULE_ID, &authority);
    let managed_address = "0x1111111111111111111111111111111111111111";
    let connector_address = "0x3333333333333333333333333333333333333333";
    let managed_account_id = format!("wallet:eip155:20:{managed_address}");
    let connector_account_id = format!("wallet:eip155:20:{connector_address}");
    let provider = MockWalletProvider {
        challenges: TokioMutex::default(),
        bitcoin_challenges: TokioMutex::default(),
        accounts: TokioMutex::new(vec![
            json!({
                "account_id": managed_account_id,
                "principal_id": authority.principal_id,
                "proof_binding_id": "proof:wallet:managed:browser-consent",
                "chain_namespace": "eip155:20",
                "address": managed_address,
                "proof_type": "managed_evm",
                "signing_available": true,
                "signing_status": "managed_key_available",
                "linked_at": crate::auth::now_ts(),
            }),
            json!({
                "account_id": connector_account_id,
                "principal_id": authority.principal_id,
                "proof_binding_id": "proof:wallet:siwe:eip155:20:0x3333333333333333333333333333333333333333",
                "chain_namespace": "eip155:20",
                "address": connector_address,
                "proof_type": "siwe",
                "connector_id": "wallet-metamask",
                "label": "Family",
                "linked_at": crate::auth::now_ts()
            }),
        ]),
        approvals: TokioMutex::default(),
        defaults: TokioMutex::new(vec![json!({
            "principal_id": authority.principal_id,
            "chain_namespace": "eip155:20",
            "intent": "browser_connect",
            "account_id": connector_account_id,
            "set_at": crate::auth::now_ts()
        })]),
        ..MockWalletProvider::default()
    };
    let app = gateway_router(wallet_test_state_with_provider(dir.path(), provider).await);
    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/wallet/request-accounts")
                .header("x-elastos-home-token", browser_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "chain_namespace": "eip155:20",
                        "page_url": "https://dapp.example/connect",
                        "origin": "https://dapp.example",
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);

    let summary = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/wallet/wallet/summary")
                .header("x-elastos-home-token", wallet_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(summary.status(), StatusCode::OK);
    let body = axum::body::to_bytes(summary.into_body(), usize::MAX)
        .await
        .unwrap();
    let summary: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let review = &summary["wallet_approvals"]["approval_requests"][0]["review"];
    assert_eq!(review["kind"], "account_access");
    assert_eq!(review["address"], managed_address);
    assert_ne!(review["address"], connector_address);
}

#[tokio::test]
async fn test_browser_account_access_status_returns_only_exact_origin_bound_grant() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let browser_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let mut headers = HeaderMap::new();
    headers.insert(HOST, HeaderValue::from_static("localhost:61180"));
    headers.insert("origin", HeaderValue::from_static("null"));
    headers.insert(
        "x-elastos-home-token",
        HeaderValue::from_str(&browser_token).unwrap(),
    );
    let launch =
        require_home_launch_token_binding(dir.path(), &headers, &[BROWSER_CAPSULE_ID]).unwrap();
    let runtime_authority = runtime_wallet_authority(dir.path(), &launch).unwrap();
    let request_id = "wallet-approval:browser-consent-completed";
    let tampered_request_id = "wallet-approval:browser-consent-tampered";
    let grant_expires_at = crate::auth::now_ts().saturating_add(600);
    let exact = completed_browser_account_access_approval(
        runtime_authority.verified_context(),
        request_id,
        grant_expires_at,
    );
    let mut tampered = completed_browser_account_access_approval(
        runtime_authority.verified_context(),
        tampered_request_id,
        grant_expires_at,
    );
    tampered["signed_result"]["origin"] = json!("https://attacker.example");
    let provider = MockWalletProvider {
        challenges: TokioMutex::default(),
        bitcoin_challenges: TokioMutex::default(),
        accounts: TokioMutex::default(),
        approvals: TokioMutex::new(vec![exact, tampered]),
        defaults: TokioMutex::default(),
        ..MockWalletProvider::default()
    };
    let app = gateway_router(wallet_test_state_with_provider(dir.path(), provider).await);
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("page_url", "https://dapp.example/connect")
        .append_pair("origin", "https://dapp.example")
        .finish();
    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri(format!(
                    "/api/apps/browser/wallet/approvals/{request_id}?{query}"
                ))
                .header("x-elastos-home-token", browser_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let status: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(status["status"], "completed");
    assert_eq!(status["account_access"]["permission"], "eth_accounts");
    assert_eq!(status["account_access"]["origin"], "https://dapp.example");
    assert_eq!(
        status["account_access"]["address"],
        "0x1111111111111111111111111111111111111111"
    );
    assert!(status.get("signed_result").is_none());
    assert!(status.get("signature").is_none());

    let tampered = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri(format!(
                    "/api/apps/browser/wallet/approvals/{tampered_request_id}?{query}"
                ))
                .header("x-elastos-home-token", browser_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(tampered.status(), StatusCode::SERVICE_UNAVAILABLE);

    let missing_context = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri(format!("/api/apps/browser/wallet/approvals/{request_id}"))
                .header("x-elastos-home-token", browser_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(missing_context.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn test_browser_account_access_status_reads_the_clock_once_under_a_step() {
    // The clock steps 60 s forward between the request-grant check and the
    // completed-result grant check. Both checks must consume one value: the
    // grant, 60 s inside its ceiling, stays valid.
    completed_account_access_is_given(60, |asked| (asked, asked + 60)).await;
}

#[tokio::test]
async fn test_browser_account_access_status_stands_when_the_clock_was_set_back() {
    // The site asked for as long as it may, and then the clock went back.
    for back in [2, 60 * 60] {
        completed_account_access_is_given(12 * 60 * 60 - 1, |asked| (asked - back, asked - back))
            .await;
    }
}

/// A site asked, and the person said yes. It gets the address for `lasts`
/// seconds from then, with one reading of a clock that shows `clock`.
async fn completed_account_access_is_given(lasts: u64, clock: impl Fn(u64) -> (u64, u64)) {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let browser_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let mut headers = HeaderMap::new();
    headers.insert(HOST, HeaderValue::from_static("localhost:61180"));
    headers.insert("origin", HeaderValue::from_static("null"));
    headers.insert(
        "x-elastos-home-token",
        HeaderValue::from_str(&browser_token).unwrap(),
    );
    let launch =
        require_home_launch_token_binding(dir.path(), &headers, &[BROWSER_CAPSULE_ID]).unwrap();
    let runtime_authority = runtime_wallet_authority(dir.path(), &launch).unwrap();
    let request_id = "wallet-approval:browser-consent-clock";
    let first = crate::auth::now_ts();
    let grant_expires_at = first.saturating_add(lasts);
    let exact = completed_browser_account_access_approval(
        runtime_authority.verified_context(),
        request_id,
        grant_expires_at,
    );
    let provider = MockWalletProvider {
        challenges: TokioMutex::default(),
        bitcoin_challenges: TokioMutex::default(),
        accounts: TokioMutex::default(),
        approvals: TokioMutex::new(vec![exact]),
        defaults: TokioMutex::default(),
        ..MockWalletProvider::default()
    };
    let app = gateway_router(wallet_test_state_with_provider(dir.path(), provider).await);
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("page_url", "https://dapp.example/connect")
        .append_pair("origin", "https://dapp.example")
        .finish();
    let (now, later) = clock(first);
    let clock = crate::test_clock::arm(now, later);
    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri(format!(
                    "/api/apps/browser/wallet/approvals/{request_id}?{query}"
                ))
                .header("x-elastos-home-token", browser_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let reads = crate::test_clock::reads();
    drop(clock);
    assert_eq!(
        reads, 1,
        "the account-access completion must read the clock once"
    );
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let status: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(status["status"], "completed");
    assert_eq!(status["account_access"]["permission"], "eth_accounts");
    assert_eq!(
        status["account_access"]["grant_expires_at"].as_u64(),
        Some(grant_expires_at)
    );
    // Browser's Engine asks the same about the length as Home does.
    let asked = status["account_access"]["asked_at"].as_u64().unwrap();
    assert!(grant_expires_at <= asked + 12 * 60 * 60);
}

#[tokio::test]
async fn test_browser_readiness_denial_precedes_profile_and_launch_effects() {
    for (readiness_data, reason) in [
        (
            json!({"schema":"elastos.browser.engine-readiness/v1","adapter_id":"mock-browser-engine",
                "readiness":{"state":"unavailable","reason":"artifact_invalid"}}),
            "artifact_invalid",
        ),
        (
            json!({"schema":"elastos.browser.engine-readiness/v1","adapter_id":"foreign-engine",
                "readiness":{"state":"ready"}}),
            "readiness_unsupported",
        ),
        (
            json!({"schema":"elastos.browser.engine-readiness/v9","adapter_id":"mock-browser-engine",
                "readiness":{"state":"ready"}}),
            "readiness_unsupported",
        ),
        (
            json!({"schema":"elastos.browser.engine-readiness/v1","adapter_id":"mock-browser-engine",
                "readiness":{"state":"ready", "unexpected_authority":true}}),
            "readiness_unsupported",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let authority = passkey_authority(dir.path());
        let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
        let state = net_exit_test_state(dir.path()).await;
        install_browser_home_fixture(dir.path());
        let inventory = MockBrowserEngineProvider
            .send_raw(&json!({"op":"status","principal_id":"person:readiness"}))
            .await
            .unwrap()["data"]
            .clone();
        let calls = Arc::new(TokioMutex::new(Vec::new()));
        state
            .provider_registry
            .as_ref()
            .unwrap()
            .register_sub_provider(
                "browser-engine",
                Arc::new(BrowserCompatibilityFixture {
                    inventory,
                    calls: calls.clone(),
                    readiness_by_adapter: HashMap::from([(
                        "mock-browser-engine".to_string(),
                        json!({"status":"ok","data":readiness_data}),
                    )]),
                }),
            )
            .await
            .unwrap();
        let response = gateway_router(state)
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .method("POST")
                    .uri("/api/apps/browser/open")
                    .header("x-elastos-home-token", token)
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "url":"https://readiness.invalid/", "adapter_id":"mock-browser-engine",
                            "display_mode":"webrtc_remote_display", "guarantee_level":"mechanism_microvm"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let result: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(result["code"], "engine_not_ready");
        assert_eq!(result["reason"], reason);
        assert_eq!(result["stage"], "engine_readiness");
        assert_eq!(result["outcome"]["state"], "terminal_pre_effect_failure");
        let calls = calls.lock().await;
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0]["op"], "status");
        assert_eq!(calls[1]["op"], "readiness");
        assert!(calls.iter().all(|call| call.get("profile").is_none()));
        assert_eq!(browser_page_session_count(dir.path()).await, 0);
        assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 0);
        assert_eq!(browser_stream_cleanup_obligation_count(dir.path()).await, 0);
        assert!(!dir.path().join("browser-lifecycle").exists());
        assert!(!dir.path().join("browser-streams").exists());
    }
}

/// The Engine files cannot be loaded while an update holds the installation.
#[cfg(unix)]
#[tokio::test]
async fn browser_names_the_update_when_its_engine_waits_for_it() {
    for (phase, code) in [
        ("downloading", "browser_update_finishing"),
        ("failed", "engine_not_ready"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let authority = passkey_authority(dir.path());
        let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
        let state = net_exit_test_state(dir.path()).await;
        install_browser_home_fixture(dir.path());
        crate::update_controller::publish_phase_for_test(dir.path(), phase, "99.0.0");
        let inventory = MockBrowserEngineProvider
            .send_raw(&json!({"op":"status","principal_id":"person:readiness"}))
            .await
            .unwrap()["data"]
            .clone();
        let readiness = json!({"schema":"elastos.browser.engine-readiness/v1","adapter_id":"mock-browser-engine",
            "readiness":{"state":"unavailable","reason":"preparation_required"}});
        state
            .provider_registry
            .as_ref()
            .unwrap()
            .register_sub_provider(
                "browser-engine",
                Arc::new(BrowserCompatibilityFixture {
                    inventory,
                    calls: Arc::default(),
                    readiness_by_adapter: HashMap::from([(
                        "mock-browser-engine".to_string(),
                        json!({"status":"ok","data":readiness}),
                    )]),
                }),
            )
            .await
            .unwrap();
        let open = json!({"url":"https://readiness.invalid/", "adapter_id":"mock-browser-engine",
            "display_mode":"webrtc_remote_display", "guarantee_level":"mechanism_microvm"});
        let response = gateway_router(state)
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .method("POST")
                    .uri("/api/apps/browser/open")
                    .header("x-elastos-home-token", token)
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(open.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let result: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(result["code"], code, "{result}");
        assert_eq!(result["outcome"]["state"], "terminal_pre_effect_failure");
        assert_eq!(browser_page_session_count(dir.path()).await, 0);
    }
}

const DISPLAY_ATTACH_TEST_OLD: &str = "display:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const DISPLAY_ATTACH_TEST_NEW: &str = "display:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const DISPLAY_ATTACH_TEST_REQUEST: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

struct DisplayAttachRouteProvider {
    signals: Arc<TokioMutex<Vec<serde_json::Value>>>,
    lose_first_reply: std::sync::atomic::AtomicBool,
    gate: TokioMutex<Option<tokio::sync::oneshot::Receiver<()>>>,
    entered: tokio::sync::Notify,
}

#[async_trait::async_trait]
impl Provider for DisplayAttachRouteProvider {
    async fn handle(&self, request: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        MockBrowserEngineProvider.handle(request).await
    }
    fn schemes(&self) -> Vec<&'static str> {
        vec!["browser-engine"]
    }
    fn name(&self) -> &'static str {
        "mock-browser-engine"
    }
    async fn send_raw(
        &self,
        request: &serde_json::Value,
    ) -> Result<serde_json::Value, ProviderError> {
        if request["op"] == "webrtc_signal" {
            self.signals.lock().await.push(request.clone());
            if request["signal"]["type"] == "display_attach" {
                assert_eq!(
                    request["signal"]["schema"],
                    "elastos.browser.display-attach-request/v1"
                );
                assert!(request.get("channel").is_none());
                let gate = self.gate.lock().await.take();
                self.entered.notify_one();
                if let Some(gate) = gate {
                    gate.await.unwrap();
                }
                if self
                    .lose_first_reply
                    .swap(false, std::sync::atomic::Ordering::SeqCst)
                {
                    return Err(ProviderError::Provider(
                        "private-control-path credential=secret".to_string(),
                    ));
                }
                return Ok(json!({"status":"ok", "data":{
                    "schema":"elastos.browser.display-attach-result/v1", "page_id":request["page_id"],
                    "request_id":request["signal"]["request_id"], "previous_display_generation":request["signal"]["display_generation"],
                    "display_generation":DISPLAY_ATTACH_TEST_NEW,
                    "initial_offer":{"schema":"elastos.browser.webrtc-offer/v1","type":"offer","sdp":"v=0\r\nm=video 9 UDP/TLS/RTP/SAVPF 96\r\n","candidates":[]},
                    "audio_offer":{"schema":"elastos.browser.webrtc-offer/v1","type":"offer","sdp":"v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\n","candidates":[]}
                }}));
            }
            return Ok(
                json!({"status":"ok","data":{"schema":"elastos.browser.webrtc-signal-ack/v1",
                "page_id":request["page_id"],"type":request["signal"]["type"],"accepted":true,
                "display_generation":request["signal"].get("display_generation").cloned().unwrap_or(json!(DISPLAY_ATTACH_TEST_OLD))}}),
            );
        }
        let mut response = MockBrowserEngineProvider.send_raw(request).await?;
        if request["op"] == "launch" {
            response["data"]["display_session"]["display_generation"] =
                json!(DISPLAY_ATTACH_TEST_OLD);
        }
        if request["op"] == "status" {
            // A provider cannot disable or supply Runtime's parser feature flag.
            response["data"]["display_attach_supported"] = json!(false);
        }
        Ok(response)
    }
}

async fn display_attach_test_app(
    dir: &std::path::Path,
    lose_first_reply: bool,
    gate: Option<tokio::sync::oneshot::Receiver<()>>,
) -> (axum::Router, Arc<DisplayAttachRouteProvider>) {
    let provider = Arc::new(DisplayAttachRouteProvider {
        signals: Arc::new(TokioMutex::new(Vec::new())),
        lose_first_reply: std::sync::atomic::AtomicBool::new(lose_first_reply),
        gate: TokioMutex::new(gate),
        entered: tokio::sync::Notify::new(),
    });
    let registry = Arc::new(ProviderRegistry::new());
    registry
        .register_sub_provider("net", Arc::new(MockNetProvider))
        .await
        .unwrap();
    registry
        .register_sub_provider(
            "exit",
            Arc::new(MockAttachedExitProvider {
                relay_ipc_path: None,
                stream_id: mock_attached_stream_id(dir),
            }),
        )
        .await
        .unwrap();
    registry
        .register_sub_provider("browser-engine", provider.clone())
        .await
        .unwrap();
    let mut state = test_state(dir);
    install_browser_home_fixture(dir);
    state.provider_registry = Some(registry);
    state.browser_internet = granted_browser_internet(dir);
    (gateway_router(state), provider)
}

fn display_attach_test_body() -> serde_json::Value {
    json!({"type":"display_attach","request_id":DISPLAY_ATTACH_TEST_REQUEST,"display_generation":DISPLAY_ATTACH_TEST_OLD})
}

async fn display_attach_post(
    app: axum::Router,
    token: &str,
    page_id: &str,
    body: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!(
                    "/api/apps/browser/pages/{}/webrtc",
                    page_id.replace(':', "%3A")
                ))
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&body)
            .unwrap_or_else(|_| json!({"error":String::from_utf8_lossy(&body)})),
    )
}

#[tokio::test]
async fn display_attach_route_reconciles_uncertain_then_replays_and_preserves_recovery_authority() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let (app, provider) = display_attach_test_app(dir.path(), true, None).await;
    let opened =
        open_mock_browser_page_result(app.clone(), &token, "display attach recovery").await;
    let page_id = opened["engine_page"]["page_id"].as_str().unwrap();
    assert_eq!(
        opened["engine_page"]["display_session"]["display_generation"],
        DISPLAY_ATTACH_TEST_OLD
    );
    // Existing 2.1 initial clients can omit generation even with a new guest.
    let legacy = json!({"type":"answer","sdp":"v=0\r\ns=legacy\r\n"});
    assert_eq!(
        display_attach_post(app.clone(), &token, page_id, legacy.clone())
            .await
            .0,
        StatusCode::OK
    );
    let (status, uncertain) =
        display_attach_post(app.clone(), &token, page_id, display_attach_test_body()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(uncertain["code"], "display_attach_uncertain");
    assert!(!uncertain.to_string().contains("secret"));
    assert!(!uncertain.to_string().contains("private-control"));
    let pending_summary = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/browser/summary")
                .header("x-elastos-home-token", &token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let pending_summary: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(pending_summary.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        pending_summary["sessions"]["recoverable_page"]["display_attachment"],
        json!({
            "schema":"elastos.browser.display-attachment/v1", "state":"pending", "request_id":DISPLAY_ATTACH_TEST_REQUEST,
            "previous_display_generation":DISPLAY_ATTACH_TEST_OLD
        })
    );
    let mut different = display_attach_test_body();
    different["request_id"] = json!("b".repeat(32));
    assert_eq!(
        display_attach_post(app.clone(), &token, page_id, different)
            .await
            .1["code"],
        "display_attach_busy"
    );
    let (status, receipt) =
        display_attach_post(app.clone(), &token, page_id, display_attach_test_body()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(receipt["display_generation"], DISPLAY_ATTACH_TEST_NEW);
    let replay =
        display_attach_post(app.clone(), &token, page_id, display_attach_test_body()).await;
    assert_eq!(replay, (StatusCode::OK, receipt.clone()));
    assert_eq!(provider.signals.lock().await.len(), 3);
    assert_eq!(
        display_attach_post(app.clone(), &token, page_id, legacy)
            .await
            .1["code"],
        "display_generation_mismatch"
    );
    for kind in ["answer", "candidate", "end_of_candidates"] {
        let mut signal = match kind {
            "answer" => json!({"type":kind,"sdp":"v=0\r\ns=new\r\n"}),
            "candidate" => {
                json!({"type":kind,"candidate":{"candidate":"candidate:1 1 udp 1 127.0.0.1 10000 typ relay","sdpMLineIndex":0}})
            }
            _ => json!({"type":kind}),
        };
        signal["display_generation"] = json!(DISPLAY_ATTACH_TEST_OLD);
        assert_eq!(
            display_attach_post(app.clone(), &token, page_id, signal.clone())
                .await
                .1["code"],
            "display_generation_mismatch"
        );
        signal["display_generation"] = json!(DISPLAY_ATTACH_TEST_NEW);
        assert_eq!(
            display_attach_post(app.clone(), &token, page_id, signal)
                .await
                .0,
            StatusCode::OK
        );
    }
    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/browser/summary")
                .header("x-elastos-home-token", token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let summary: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(summary["engine_adapter"]["display_attach_supported"], true);
    let recovered = &summary["sessions"]["recoverable_page"];
    assert_eq!(recovered["page_id"], page_id);
    assert_eq!(recovered["display_attachment"]["state"], "ready");
    assert_eq!(
        recovered["engine_page"]["display_session"]["display_generation"],
        DISPLAY_ATTACH_TEST_NEW
    );
    assert_eq!(
        recovered["engine_page"]["display_session"]["initial_offer"],
        receipt["initial_offer"]
    );
    assert_eq!(
        recovered["engine_page"]["stream_id"],
        opened["engine_page"]["stream_id"]
    );
    assert_eq!(recovered["cleanup"], opened["runtime_cleanup"]);
    assert_eq!(summary["sessions"]["active_sessions"], 1);
    assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 0);
}

#[tokio::test]
async fn display_attach_route_legacy_and_foreign_are_rejected_before_provider_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let foreign = passkey_authority_with_name_role(
        dir.path(),
        Some("Attach Guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &owner);
    let foreign_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &foreign);
    let app = gateway_router(browser_engine_attached_test_state(dir.path()).await);
    let page_id = open_mock_browser_page(app.clone(), &token, "legacy attach unsupported").await;
    let response =
        display_attach_post(app.clone(), &token, &page_id, display_attach_test_body()).await;
    assert_eq!(response.0, StatusCode::NOT_IMPLEMENTED);
    assert_eq!(response.1["code"], "display_attach_unsupported");
    assert_eq!(
        display_attach_post(
            app.clone(),
            &foreign_token,
            &page_id,
            display_attach_test_body()
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    let mut malformed = display_attach_test_body();
    malformed["channel"] = json!("video");
    assert_eq!(
        display_attach_post(app.clone(), &token, &page_id, malformed)
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        display_attach_post(app, &token, &page_id, json!({"type":"answer","sdp":"v=0"}))
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(browser_page_session_count(dir.path()).await, 1);
}

#[tokio::test]
async fn display_attach_route_concurrent_request_is_bounded_and_close_wins_late_completion() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &owner);
    let (release, gate) = tokio::sync::oneshot::channel();
    let (app, provider) = display_attach_test_app(dir.path(), false, Some(gate)).await;
    let opened =
        open_mock_browser_page_result(app.clone(), &token, "close during display attach").await;
    let page_id = opened["engine_page"]["page_id"]
        .as_str()
        .unwrap()
        .to_string();
    let pending = tokio::spawn({
        let app = app.clone();
        let token = token.clone();
        let page_id = page_id.clone();
        async move { display_attach_post(app, &token, &page_id, display_attach_test_body()).await }
    });
    tokio::time::timeout(Duration::from_secs(2), provider.entered.notified())
        .await
        .unwrap();
    let mut different = display_attach_test_body();
    different["request_id"] = json!("b".repeat(32));
    assert_eq!(
        display_attach_post(app.clone(), &token, &page_id, different)
            .await
            .1["code"],
        "display_attach_busy"
    );
    assert_eq!(provider.signals.lock().await.len(), 1);
    let close = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!(
                    "/api/apps/browser/pages/{}/close",
                    page_id.replace(':', "%3A")
                ))
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body(
                    opened["runtime_cleanup"]["id"].as_str().unwrap(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(close.status(), StatusCode::OK);
    release.send(()).unwrap();
    let late = pending.await.unwrap();
    assert_eq!(late.0, StatusCode::CONFLICT);
    assert_eq!(late.1["code"], "display_owner_changed");
    assert_eq!(browser_page_session_count(dir.path()).await, 0);
    assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 0);
}

#[tokio::test]
async fn display_attach_route_same_id_joins_one_provider_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &owner);
    let (release, gate) = tokio::sync::oneshot::channel();
    let (app, provider) = display_attach_test_app(dir.path(), false, Some(gate)).await;
    let opened = open_mock_browser_page_result(app.clone(), &token, "same id attach join").await;
    let page_id = opened["engine_page"]["page_id"]
        .as_str()
        .unwrap()
        .to_string();
    let first = tokio::spawn({
        let app = app.clone();
        let token = token.clone();
        let page_id = page_id.clone();
        async move { display_attach_post(app, &token, &page_id, display_attach_test_body()).await }
    });
    tokio::time::timeout(Duration::from_secs(2), provider.entered.notified())
        .await
        .unwrap();
    let second = tokio::spawn({
        let app = app.clone();
        let token = token.clone();
        let page_id = page_id.clone();
        async move { display_attach_post(app, &token, &page_id, display_attach_test_body()).await }
    });
    // A cached answer after release would also give two equal replies.
    let waiting = || {
        super::super::gateway_browser::display_attach_waiters(
            dir.path(),
            &owner.principal_id,
            &page_id,
            DISPLAY_ATTACH_TEST_REQUEST,
        )
    };
    tokio::time::timeout(Duration::from_secs(2), async {
        while waiting() != 2 {
            assert!(!second.is_finished());
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(provider.signals.lock().await.len(), 1);
    release.send(()).unwrap();
    let first = first.await.unwrap();
    let second = second.await.unwrap();
    assert_eq!(first.0, StatusCode::OK);
    assert_eq!(second, first);
    assert_eq!(provider.signals.lock().await.len(), 1);
}

#[tokio::test]
async fn display_attach_route_survives_leader_disconnect() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &owner);
    let (release, gate) = tokio::sync::oneshot::channel();
    let (app, provider) = display_attach_test_app(dir.path(), false, Some(gate)).await;
    let opened =
        open_mock_browser_page_result(app.clone(), &token, "leader disconnect attach").await;
    let page_id = opened["engine_page"]["page_id"]
        .as_str()
        .unwrap()
        .to_string();
    let first = tokio::spawn({
        let app = app.clone();
        let token = token.clone();
        let page_id = page_id.clone();
        async move { display_attach_post(app, &token, &page_id, display_attach_test_body()).await }
    });
    tokio::time::timeout(Duration::from_secs(2), provider.entered.notified())
        .await
        .unwrap();
    first.abort();
    let ended = tokio::time::timeout(Duration::from_secs(2), first).await;
    assert!(ended.unwrap().unwrap_err().is_cancelled());
    let second = tokio::spawn({
        let app = app.clone();
        let token = token.clone();
        let page_id = page_id.clone();
        async move { display_attach_post(app, &token, &page_id, display_attach_test_body()).await }
    });
    release.send(()).unwrap();
    let second = second.await.unwrap();
    assert_eq!(second.0, StatusCode::OK);
    assert_eq!(second.1["display_generation"], DISPLAY_ATTACH_TEST_NEW);
    assert_eq!(provider.signals.lock().await.len(), 1);
}

#[tokio::test]
async fn display_attach_route_late_same_id_uses_cached_outcome() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &owner);
    let (app, provider) = display_attach_test_app(dir.path(), false, None).await;
    let opened = open_mock_browser_page_result(app.clone(), &token, "late same id cache").await;
    let page_id = opened["engine_page"]["page_id"]
        .as_str()
        .unwrap()
        .to_string();
    let first =
        display_attach_post(app.clone(), &token, &page_id, display_attach_test_body()).await;
    assert_eq!(first.0, StatusCode::OK);
    let second =
        display_attach_post(app.clone(), &token, &page_id, display_attach_test_body()).await;
    assert_eq!(second, first);
    assert_eq!(provider.signals.lock().await.len(), 1);
}

#[derive(Default)]
struct OperatorTestProvider {
    inspection: InspectionTestProvider,
    inputs: tokio::sync::Mutex<Vec<serde_json::Value>>,
    delay: std::sync::atomic::AtomicBool,
    mismatch: std::sync::atomic::AtomicBool,
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
}
#[async_trait::async_trait]
impl Provider for OperatorTestProvider {
    fn schemes(&self) -> Vec<&'static str> {
        vec!["browser-engine"]
    }
    fn name(&self) -> &'static str {
        "mock-browser-engine"
    }
    async fn handle(&self, request: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        MockBrowserEngineProvider.handle(request).await
    }
    async fn send_raw(
        &self,
        request: &serde_json::Value,
    ) -> Result<serde_json::Value, ProviderError> {
        if request["op"] == "inspect" {
            return self.inspection.send_raw(request).await;
        }
        if request["op"] != "input" {
            return MockBrowserEngineProvider.send_raw(request).await;
        }
        let event = &request["event"];
        self.inputs.lock().await.push(event.clone());
        if event["type"] == "operator_ref" && self.delay.load(std::sync::atomic::Ordering::SeqCst) {
            self.entered.notify_one();
            self.release.notified().await;
        }
        let result = if event["type"] == "operator_lease" {
            json!({"schema":"elastos.browser.input-result/v1","page_id":request["page_id"],"admission_id":event["admission_id"],"accepted":true,"writer_acquired":event["command"]=="acquire"})
        } else if event["type"] == "operator_ref" {
            json!({"schema":"elastos.browser.ref-input-result/v1","page_id":request["page_id"],"request_id":if self.mismatch.load(std::sync::atomic::Ordering::SeqCst){json!("c".repeat(32))}else{event["request_id"].clone()},"admission_id":event["admission_id"],"document_generation":event["document_generation"],"accepted":true})
        } else {
            json!({"schema":"elastos.browser.input-result/v1","page_id":request["page_id"],"accepted":true})
        };
        Ok(json!({"status":"ok","data":result}))
    }
}

async fn operator_request(
    app: axum::Router,
    method: &str,
    uri: &str,
    session: &str,
    capability: Option<&str>,
    body: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let mut request = axum::http::Request::builder()
        .method(method)
        .uri(uri)
        .header(AUTHORIZATION, format!("Bearer {session}"))
        .header(CONTENT_TYPE, "application/json");
    if let Some(capability) = capability {
        request = request.header("x-elastos-capability", capability);
    }
    let response = app
        .oneshot(request.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 65536)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({})),
    )
}
async fn owner_operator_request(
    app: axum::Router,
    method: &str,
    uri: &str,
    owner: &str,
) -> StatusCode {
    app.oneshot(
        test_browser_request("localhost:61180", "null")
            .method(method)
            .uri(uri)
            .header("x-elastos-home-token", owner)
            .body(Body::empty())
            .unwrap(),
    )
    .await
    .unwrap()
    .status()
}

#[tokio::test]
async fn test_browser_operator_admission_separate_session_quota_replay_and_handoff() {
    use elastos_runtime::{
        primitives::audit::AuditLog,
        session::{SessionRegistry, SessionType},
    };
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority_with_name(dir.path(), Some("operator-owner"));
    let owner = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let foreign_launch = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let sessions = Arc::new(SessionRegistry::new(Arc::new(AuditLog::new())));
    let _service = register_browser_operator_sessions(dir.path(), sessions.clone());
    // Use the actual local attach exchange; the Browser grant does not mint or
    // impersonate this separately authenticated Runtime session.
    let attached = crate::api::handlers::attach::attach(
        State(crate::api::handlers::attach::AttachState {
            data_dir: Some(dir.path().into()),
            session_registry: sessions.clone(),
            secret: "private-test-attach".into(),
            shells: crate::api::handlers::attach::AttachShells::default(),
        }),
        Json(crate::api::handlers::attach::AttachRequest {
            home_token: None,
            secret: "private-test-attach".into(),
            scope: "client".into(),
            principal: String::new(),
            app: None,
        }),
    )
    .await
    .into_response();
    assert_eq!(attached.status(), StatusCode::OK);
    let attached: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(attached.into_body(), 1024)
            .await
            .unwrap(),
    )
    .unwrap();
    let operator = sessions
        .validate_token(attached["token"].as_str().unwrap())
        .await
        .unwrap();
    let foreign = sessions.create_session(SessionType::Capsule, None).await;
    let state = browser_engine_attached_test_state(dir.path()).await;
    let provider = Arc::new(OperatorTestProvider::default());
    state
        .provider_registry
        .as_ref()
        .unwrap()
        .unregister_sub_provider("browser-engine")
        .await
        .unwrap();
    state
        .provider_registry
        .as_ref()
        .unwrap()
        .register_sub_provider("browser-engine", provider.clone())
        .await
        .unwrap();
    let app = gateway_router(state);
    let opened = open_mock_browser_page_result(app.clone(), &owner, "operator admission").await;
    let page = opened["engine_page"]["page_id"].as_str().unwrap();
    let uri = format!("/api/apps/browser/pages/{page}/operator-requests");
    let inspected = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page}/inspect"))
                .header("x-elastos-home-token", &owner)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"schema":"elastos.browser.inspect-request/v1"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(inspected.status(), StatusCode::OK);

    let request = json!({"schema":"elastos.browser.operator-request/v1","document_generation":"a".repeat(32),"actions":["click","type"],"duration_ms":30000,"max_actions":2,"reason":"Complete the form"});
    assert_eq!(
        operator_request(app.clone(), "POST", &uri, &owner, None, request.clone())
            .await
            .0,
        StatusCode::UNAUTHORIZED
    );
    let pending = operator_request(app.clone(), "POST", &uri, &operator.token, None, request).await;
    assert_eq!(pending.0, StatusCode::OK);
    let id = pending.1["request_id"].as_str().unwrap();
    let decision = format!("{uri}/{id}");
    assert_eq!(
        owner_operator_request(app.clone(), "POST", &decision, &foreign_launch).await,
        StatusCode::NOT_FOUND
    );
    assert!(provider.inputs.lock().await.is_empty());
    assert_eq!(
        owner_operator_request(app.clone(), "POST", &decision, &owner).await,
        StatusCode::OK
    );
    let grant = operator_request(
        app.clone(),
        "GET",
        &decision,
        &operator.token,
        None,
        json!({}),
    )
    .await
    .1;
    let capability = grant["capability"].as_str().unwrap();
    let mut event = json!({"schema":"elastos.browser.ref-input/v1","request_id":"b".repeat(32),"admission_id":id,"document_generation":"a".repeat(32),"ref":format!("{}:0","b".repeat(32)),"action":"click"});
    let input_uri = format!("/api/apps/browser/pages/{page}/input");
    assert_eq!(
        operator_request(
            app.clone(),
            "POST",
            &input_uri,
            &foreign.token,
            Some(capability),
            json!({"event":event})
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    let mut foreign_ref = event.clone();
    foreign_ref["ref"] = json!(format!("{}:0", "c".repeat(32)));
    assert_eq!(
        operator_request(
            app.clone(),
            "POST",
            &input_uri,
            &operator.token,
            Some(capability),
            json!({"event":foreign_ref})
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        provider.inputs.lock().await.len(),
        1,
        "foreign ref never reaches the provider"
    );
    let clicked = operator_request(
        app.clone(),
        "POST",
        &input_uri,
        &operator.token,
        Some(capability),
        json!({"event":event}),
    )
    .await;
    assert_eq!(clicked.0, StatusCode::OK);
    assert_eq!(clicked.1["accepted"], true);
    assert_eq!(
        operator_request(
            app.clone(),
            "POST",
            &input_uri,
            &operator.token,
            Some(capability),
            json!({"event":event})
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(provider.inputs.lock().await.len(), 2); // one lease + one actual input
    event["action"] = json!("type");
    event["text"] = json!("hello");
    assert_eq!(
        operator_request(
            app.clone(),
            "POST",
            &input_uri,
            &operator.token,
            Some(capability),
            json!({"event":event})
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    event["request_id"] = json!("d".repeat(32));
    assert_eq!(
        operator_request(
            app.clone(),
            "POST",
            &input_uri,
            &operator.token,
            Some(capability),
            json!({"event":event})
        )
        .await
        .0,
        StatusCode::OK
    );
    event["request_id"] = json!("e".repeat(32));
    assert_eq!(
        operator_request(
            app.clone(),
            "POST",
            &input_uri,
            &operator.token,
            Some(capability),
            json!({"event":event})
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    let before = provider.inputs.lock().await.len();
    let human = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(&input_uri)
                .header("x-elastos-home-token", &owner)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"event":{"type":"click","x":10,"y":20}}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(human.status(), StatusCode::OK);
    let inputs = provider.inputs.lock().await;
    assert_eq!(inputs[before]["command"], "release");
    assert_eq!(inputs[before + 1]["type"], "click");
    drop(inputs);
    assert_eq!(
        operator_request(
            app.clone(),
            "POST",
            &input_uri,
            &operator.token,
            Some(capability),
            json!({"event":event})
        )
        .await
        .0,
        StatusCode::FORBIDDEN
    );
    // Each lifecycle boundary rejects before another Engine input. Keep the
    // original Runtime service alive to prove replacement, not merely drop.
    let mut replacement = None;
    for boundary in ["expiry", "revoke", "session", "runtime"] {
        let candidate = sessions.create_session(SessionType::Capsule, None).await;
        let request = json!({"schema":"elastos.browser.operator-request/v1",
            "document_generation":"a".repeat(32),"actions":["click"],
            "duration_ms":if boundary == "expiry" {2000} else {30000},
            "max_actions":1,"reason":"Check writer lifetime"});
        let pending =
            operator_request(app.clone(), "POST", &uri, &candidate.token, None, request).await;
        assert_eq!(pending.0, StatusCode::OK);
        let id = pending.1["request_id"].as_str().unwrap();
        let decision = format!("{uri}/{id}");
        assert_eq!(
            owner_operator_request(app.clone(), "POST", &decision, &owner).await,
            StatusCode::OK
        );
        let grant = operator_request(
            app.clone(),
            "GET",
            &decision,
            &candidate.token,
            None,
            json!({}),
        )
        .await
        .1;
        let capability = grant["capability"].as_str().unwrap();
        let expected = match boundary {
            "expiry" => {
                tokio::time::sleep(std::time::Duration::from_millis(2050)).await;
                StatusCode::FORBIDDEN
            }
            "revoke" => {
                assert_eq!(
                    owner_operator_request(app.clone(), "DELETE", &decision, &owner).await,
                    StatusCode::OK
                );
                StatusCode::FORBIDDEN
            }
            "session" => {
                sessions.invalidate_session(&candidate.token).await;
                StatusCode::UNAUTHORIZED
            }
            "runtime" => {
                replacement = Some(register_browser_operator_sessions(
                    dir.path(),
                    sessions.clone(),
                ));
                StatusCode::NOT_FOUND
            }
            _ => unreachable!(),
        };
        let before = provider.inputs.lock().await.len();
        let event = json!({"schema":"elastos.browser.ref-input/v1","request_id":"f".repeat(32),
            "admission_id":id,"document_generation":"a".repeat(32),
            "ref":format!("{}:0","b".repeat(32)),"action":"click"});
        assert_eq!(
            operator_request(
                app.clone(),
                "POST",
                &input_uri,
                &candidate.token,
                Some(capability),
                json!({"event":event})
            )
            .await
            .0,
            expected,
            "{boundary}"
        );
        assert_eq!(
            provider.inputs.lock().await.len(),
            before,
            "{boundary} dispatched input"
        );
        if boundary != "runtime" {
            assert_eq!(
                owner_operator_request(app.clone(), "DELETE", &decision, &owner).await,
                StatusCode::OK
            );
        }
    }
    drop(replacement);
    assert_eq!(browser_page_session_count(dir.path()).await, 1);
}

/// Mismatched outcome ids are uncertain: the Runtime revokes, and says why.
#[tokio::test]
async fn test_browser_operator_uncertain_input_is_revoked_by_the_runtime() {
    use elastos_runtime::capability::manager::ValidationError;
    use elastos_runtime::capability::{RequestStatus, Settler};
    use elastos_runtime::{primitives::audit::AuditLog, session::SessionRegistry};
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority_with_name(dir.path(), Some("operator-uncertain-owner"));
    let owner = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let sessions = Arc::new(SessionRegistry::new(Arc::new(AuditLog::new())));
    let service = register_browser_operator_sessions(dir.path(), sessions.clone());
    let operator = sessions
        .create_session(elastos_runtime::session::SessionType::Capsule, None)
        .await;
    let state = browser_engine_attached_test_state(dir.path()).await;
    let provider = Arc::new(OperatorTestProvider::default());
    let registry = state.provider_registry.as_ref().unwrap();
    registry
        .unregister_sub_provider("browser-engine")
        .await
        .unwrap();
    registry
        .register_sub_provider("browser-engine", provider.clone())
        .await
        .unwrap();
    let app = gateway_router(state);
    let opened = open_mock_browser_page_result(app.clone(), &owner, "operator uncertain").await;
    let page = opened["engine_page"]["page_id"].as_str().unwrap();
    let uri = format!("/api/apps/browser/pages/{page}/operator-requests");
    let inspect = test_browser_request("localhost:61180", "null")
        .method("POST")
        .uri(format!("/api/apps/browser/pages/{page}/inspect"))
        .header("x-elastos-home-token", &owner)
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(
            r#"{"schema":"elastos.browser.inspect-request/v1"}"#,
        ))
        .unwrap();
    assert_eq!(
        app.clone().oneshot(inspect).await.unwrap().status(),
        StatusCode::OK
    );
    let pending=operator_request(app.clone(),"POST",&uri,&operator.token,None,json!({"schema":"elastos.browser.operator-request/v1","document_generation":"a".repeat(32),"actions":["click"],"duration_ms":30000,"max_actions":1,"reason":"Click control"})).await.1;
    let id = pending["request_id"].as_str().unwrap();
    let decision = format!("{uri}/{id}");
    let approved = owner_operator_request(app.clone(), "POST", &decision, &owner).await;
    assert_eq!(approved, StatusCode::OK);
    let grant = operator_request(
        app.clone(),
        "GET",
        &decision,
        &operator.token,
        None,
        json!({}),
    );
    let capability = grant.await.1["capability"].as_str().unwrap().to_string();
    provider
        .mismatch
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let input_uri = format!("/api/apps/browser/pages/{page}/input");
    let event = json!({"schema":"elastos.browser.ref-input/v1","request_id":"b".repeat(32),"admission_id":id,"document_generation":"a".repeat(32),"ref":format!("{}:0","b".repeat(32)),"action":"click"});
    let token = operator.token.clone();
    let body = json!({ "event": event });
    let result = operator_request(app, "POST", &input_uri, &token, Some(&capability), body).await;
    assert_eq!(result.1["outcome"], "uncertain", "{result:?}");
    let (request, validated) = service.admission_for_test(id).await;
    match request.status {
        RequestStatus::Denied { reason, settled_by } => {
            assert_eq!(
                (reason.as_str(), settled_by),
                ("Browser input outcome uncertain", Settler::Runtime)
            );
        }
        other => panic!("admission request is not denied: {other:?}"),
    }
    // Revocation is checked before the spent use, so this error names it.
    assert!(
        matches!(validated, Err(ValidationError::TokenRevoked)),
        "{validated:?}"
    );
}

#[tokio::test]
async fn test_browser_operator_admission_at_capacity_retires_spent_grants() {
    use elastos_runtime::capability::pending::MAX_PENDING_REQUESTS;
    use elastos_runtime::primitives::audit::AuditLog;
    use elastos_runtime::session::{SessionRegistry, SessionType};
    let dir = tempfile::tempdir().unwrap();
    let sessions = Arc::new(SessionRegistry::new(Arc::new(AuditLog::new())));
    let service = register_browser_operator_sessions(dir.path(), sessions.clone());
    let operator = sessions.create_session(SessionType::Capsule, None).await;
    service
        .seed_spent_grants_for_test(MAX_PENDING_REQUESTS)
        .await;
    // Capacity cleanup drops records older than 0 s. Wait on the clock (a
    // condition with a deadline, no sleep) until the seeded ones are.
    let seeded = elastos_common::SecureTimestamp::now().unix_secs;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while elastos_common::SecureTimestamp::now().unix_secs <= seeded {
        assert!(
            std::time::Instant::now() < deadline,
            "the clock passed the seeded second"
        );
        tokio::task::yield_now().await;
    }
    let app = gateway_router(browser_engine_attached_test_state(dir.path()).await);
    let uri = "/api/apps/browser/pages/page-1/operator-requests";
    let request = json!({"schema":"elastos.browser.operator-request/v1","document_generation":"a".repeat(32),"actions":["click"],"duration_ms":30000,"max_actions":1,"reason":"Click control"});
    let (status, body) = operator_request(app, "POST", uri, &operator.token, None, request).await;
    assert_eq!(
        (status, body["status"].clone()),
        (StatusCode::OK, json!("pending")),
        "operator admission retires spent grants at capacity and admits the request"
    );
}

/// A production-shaped live admission record is kept at capacity: its token
/// names `.../operator/{id}` while its record names the page's `input`.
#[tokio::test]
async fn test_browser_operator_admission_at_capacity_keeps_a_live_grant() {
    use elastos_runtime::capability::pending::MAX_PENDING_REQUESTS;
    use elastos_runtime::capability::{Action, RequestStatus, ResourceId, Settler};
    use elastos_runtime::primitives::audit::AuditLog;
    use elastos_runtime::session::{SessionRegistry, SessionType};
    let dir = tempfile::tempdir().unwrap();
    let sessions = Arc::new(SessionRegistry::new(Arc::new(AuditLog::new())));
    let service = register_browser_operator_sessions(dir.path(), sessions.clone());
    let operator = sessions.create_session(SessionType::Capsule, None).await;
    let (live, token) = service
        .seed_live_grant_for_test(operator.id.as_str(), "page-1")
        .await;
    service
        .seed_spent_grants_for_test(MAX_PENDING_REQUESTS - 1)
        .await;
    let seeded = elastos_common::SecureTimestamp::now().unix_secs;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while elastos_common::SecureTimestamp::now().unix_secs <= seeded {
        assert!(
            std::time::Instant::now() < deadline,
            "the clock passed the seeded second"
        );
        tokio::task::yield_now().await;
    }
    let app = gateway_router(browser_engine_attached_test_state(dir.path()).await);
    let uri = "/api/apps/browser/pages/page-1/operator-requests";
    let request = json!({"schema":"elastos.browser.operator-request/v1","document_generation":"a".repeat(32),"actions":["click"],"duration_ms":30000,"max_actions":1,"reason":"Click control"});
    let (status, body) = operator_request(app, "POST", uri, &operator.token, None, request).await;
    assert_eq!(
        (status, body["status"].clone()),
        (StatusCode::OK, json!("pending")),
        "the new admission is admitted after the spent grants are retired"
    );

    let record = service
        .pending_for_test()
        .get_request(&live)
        .await
        .expect("capacity cleanup keeps the live operator grant's record");
    assert!(
        record.is_granted(),
        "the live operator grant is still granted at capacity"
    );
    let resource = ResourceId::new(format!("elastos://browser/pages/page-1/operator/{live}"));
    let valid = service
        .capabilities_for_test()
        .validate(&token, operator.id.as_str(), Action::Write, &resource, None)
        .await;
    valid.expect("the live operator grant's token still validates");

    service
        .pending_for_test()
        .revoke_request_by(&live, "Revoked by user", Settler::Shell)
        .await;
    let record = service
        .pending_for_test()
        .get_request(&live)
        .await
        .expect("revocation by request id still finds the record");
    assert!(
        matches!(record.status, RequestStatus::Denied { .. }),
        "revocation by request id marks the record denied"
    );
}

#[tokio::test]
async fn test_browser_operator_late_input_cannot_publish_after_owner_close() {
    use elastos_runtime::{
        primitives::audit::AuditLog,
        session::{SessionRegistry, SessionType},
    };
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority_with_name(dir.path(), Some("operator-close-owner"));
    let owner = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let sessions = Arc::new(SessionRegistry::new(Arc::new(AuditLog::new())));
    let _service = register_browser_operator_sessions(dir.path(), sessions.clone());
    let operator = sessions.create_session(SessionType::Capsule, None).await;
    let state = browser_engine_attached_test_state(dir.path()).await;
    let provider = Arc::new(OperatorTestProvider::default());
    state
        .provider_registry
        .as_ref()
        .unwrap()
        .unregister_sub_provider("browser-engine")
        .await
        .unwrap();
    state
        .provider_registry
        .as_ref()
        .unwrap()
        .register_sub_provider("browser-engine", provider.clone())
        .await
        .unwrap();
    let app = gateway_router(state);
    let opened = open_mock_browser_page_result(app.clone(), &owner, "operator close").await;
    let page = opened["engine_page"]["page_id"].as_str().unwrap();
    let uri = format!("/api/apps/browser/pages/{page}/operator-requests");
    let inspected = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page}/inspect"))
                .header("x-elastos-home-token", &owner)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"schema":"elastos.browser.inspect-request/v1"}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(inspected.status(), StatusCode::OK);

    let pending=operator_request(app.clone(),"POST",&uri,&operator.token,None,json!({"schema":"elastos.browser.operator-request/v1","document_generation":"a".repeat(32),"actions":["click"],"duration_ms":30000,"max_actions":1,"reason":"Click control"})).await.1;
    let id = pending["request_id"].as_str().unwrap();
    let decision = format!("{uri}/{id}");
    assert_eq!(
        owner_operator_request(app.clone(), "POST", &decision, &owner).await,
        StatusCode::OK
    );
    let grant = operator_request(
        app.clone(),
        "GET",
        &decision,
        &operator.token,
        None,
        json!({}),
    )
    .await
    .1;
    let capability = grant["capability"].as_str().unwrap().to_string();
    provider
        .delay
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let input_uri = format!("/api/apps/browser/pages/{page}/input");
    let event = json!({"schema":"elastos.browser.ref-input/v1","request_id":"b".repeat(32),"admission_id":id,"document_generation":"a".repeat(32),"ref":format!("{}:0","b".repeat(32)),"action":"click"});
    let input_app = app.clone();
    let session_token = operator.token.clone();
    let pending = tokio::spawn(async move {
        operator_request(
            input_app,
            "POST",
            &input_uri,
            &session_token,
            Some(&capability),
            json!({"event":event}),
        )
        .await
    });
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        provider.entered.notified(),
    )
    .await
    .unwrap();
    let closed=app.oneshot(test_browser_request("localhost:61180","null").method("POST").uri(format!("/api/apps/browser/pages/{page}/close")).header("x-elastos-home-token",&owner).header(CONTENT_TYPE,"application/json").body(Body::from(json!({"schema":"elastos.browser.close-request/v2","cleanup_id":browser_cleanup_id(&opened)}).to_string())).unwrap()).await.unwrap();
    assert_eq!(closed.status(), StatusCode::OK);
    provider.release.notify_one();
    let result = pending.await.unwrap();
    assert_eq!(result.0, StatusCode::CONFLICT);
    assert_eq!(result.1["accepted"], false);
    assert_eq!(result.1["outcome"], "uncertain");
    assert_eq!(browser_page_session_count(dir.path()).await, 0);
}

#[tokio::test]
async fn test_browser_operator_inspection_fill_bootstrap_and_detach_scope() {
    use elastos_runtime::{
        primitives::audit::AuditLog,
        session::{SessionRegistry, SessionType},
    };
    use std::sync::atomic::Ordering;
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority_with_name(dir.path(), Some("operator-fill-owner"));
    let owner = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let sessions = Arc::new(SessionRegistry::new(Arc::new(AuditLog::new())));
    let service = register_browser_operator_sessions(dir.path(), sessions.clone());
    let operator = sessions.create_session(SessionType::Capsule, None).await;
    let foreign = sessions.create_session(SessionType::Capsule, None).await;
    let state = browser_engine_attached_test_state(dir.path()).await;
    let provider = Arc::new(OperatorTestProvider::default());
    state
        .provider_registry
        .as_ref()
        .unwrap()
        .unregister_sub_provider("browser-engine")
        .await
        .unwrap();
    state
        .provider_registry
        .as_ref()
        .unwrap()
        .register_sub_provider("browser-engine", provider.clone())
        .await
        .unwrap();
    let app = gateway_router(state);
    let opened =
        open_mock_browser_page_result(app.clone(), &owner, "operator reference fill").await;
    let page = opened["engine_page"]["page_id"].as_str().unwrap();
    let uri = format!("/api/apps/browser/pages/{page}/operator-requests");
    // The visible owner's invitation obtains exact generation; the operator has
    // a separate Runtime session and creates its own request, not a supplied ID.
    let invitation_response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page}/inspect"))
                .header("x-elastos-home-token", &owner)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"schema":"elastos.browser.inspect-request/v1","limit":1}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(invitation_response.status(), StatusCode::OK);
    let invitation: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(invitation_response.into_body(), 32768)
            .await
            .unwrap(),
    )
    .unwrap();
    for inspect in [false, true] {
        let mut request = json!({"schema":"elastos.browser.operator-request/v1", "document_generation":invitation["document_generation"],
            "actions":["click","fill"],"duration_ms":30000,"max_actions":3,"reason":"Replace then clear the invited field"});
        if inspect {
            request["inspect"] = json!(true);
        }
        let pending =
            operator_request(app.clone(), "POST", &uri, &operator.token, None, request).await;
        assert_eq!(pending.0, StatusCode::OK);
        let id = pending.1["request_id"].as_str().unwrap();
        let decision = format!("{uri}/{id}");
        let read_uri = format!("{decision}/inspect");
        let read_body = json!({"schema":"elastos.browser.inspect-request/v1"});
        let before = provider.inspection.calls.load(Ordering::SeqCst);
        assert_ne!(
            operator_request(
                app.clone(),
                "POST",
                &read_uri,
                &operator.token,
                Some("forged"),
                read_body.clone()
            )
            .await
            .0,
            StatusCode::OK
        );
        assert_eq!(provider.inspection.calls.load(Ordering::SeqCst), before);
        assert_eq!(
            owner_operator_request(app.clone(), "POST", &decision, &owner).await,
            StatusCode::OK
        );
        let grant = operator_request(
            app.clone(),
            "GET",
            &decision,
            &operator.token,
            None,
            json!({}),
        )
        .await
        .1;
        let writer = grant["capability"].as_str().unwrap();
        assert_eq!(
            operator_request(
                app.clone(),
                "POST",
                &read_uri,
                &operator.token,
                Some(writer),
                read_body.clone()
            )
            .await
            .0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(provider.inspection.calls.load(Ordering::SeqCst), before);
        if !inspect {
            assert!(
                grant["inspection_capability"].is_null(),
                "old approval does not silently grant reads"
            );
        } else {
            let reader = grant["inspection_capability"].as_str().unwrap();
            assert_ne!(reader, writer);
            assert_eq!(
                operator_request(
                    app.clone(),
                    "POST",
                    &read_uri,
                    &foreign.token,
                    Some(reader),
                    read_body.clone()
                )
                .await
                .0,
                StatusCode::NOT_FOUND
            );
            assert_eq!(provider.inspection.calls.load(Ordering::SeqCst), before);
            let inspected = operator_request(
                app.clone(),
                "POST",
                &read_uri,
                &operator.token,
                Some(reader),
                read_body.clone(),
            )
            .await;
            assert_eq!(inspected.0, StatusCode::OK, "{:?}", inspected.1);
            assert_eq!(
                inspected.1["nodes"][0]["name"],
                "Actual Engine page content"
            );
            let input_uri = format!("/api/apps/browser/pages/{page}/input");
            let mut event = json!({"schema":"elastos.browser.ref-input/v1","request_id":"d".repeat(32),
                "admission_id":id,"document_generation":inspected.1["document_generation"],
                "ref":inspected.1["nodes"][0]["ref"],"action":"fill","text":"Replaced 🦊"});
            assert_ne!(
                operator_request(
                    app.clone(),
                    "POST",
                    &input_uri,
                    &operator.token,
                    Some(reader),
                    json!({"event":event})
                )
                .await
                .0,
                StatusCode::OK
            );
            for (request_id, text) in [("d", "Replaced 🦊"), ("e", "")] {
                event["request_id"] = json!(request_id.repeat(32));
                event["text"] = json!(text);
                let result = operator_request(
                    app.clone(),
                    "POST",
                    &input_uri,
                    &operator.token,
                    Some(writer),
                    json!({"event":event}),
                )
                .await;
                assert_eq!(result.0, StatusCode::OK, "{:?}", result.1);
                let count = provider.inputs.lock().await.len();
                assert_eq!(
                    operator_request(
                        app.clone(),
                        "POST",
                        &input_uri,
                        &operator.token,
                        Some(writer),
                        json!({"event":event})
                    )
                    .await
                    .0,
                    StatusCode::OK
                );
                assert_eq!(
                    provider.inputs.lock().await.len(),
                    count,
                    "receipt replay has one provider dispatch"
                );
            }
            let inputs = provider.inputs.lock().await;
            let fills: Vec<_> = inputs
                .iter()
                .filter(|e| e["type"] == "operator_ref")
                .collect();
            assert_eq!(fills.len(), 2);
            assert_eq!(fills[0]["action"], "fill");
            assert_eq!(fills[1]["text"], "");
            drop(inputs);
            // A late provider read loses disclosure authority when detached.
            provider.inspection.delay.store(true, Ordering::SeqCst);
            let late_app = app.clone();
            let late_uri = read_uri.clone();
            let late_session = operator.token.clone();
            let late_cap = reader.to_owned();
            let delayed = tokio::spawn(async move {
                operator_request(
                    late_app,
                    "POST",
                    &late_uri,
                    &late_session,
                    Some(&late_cap),
                    json!({"schema":"elastos.browser.inspect-request/v1"}),
                )
                .await
            });
            tokio::time::timeout(
                std::time::Duration::from_secs(2),
                provider.inspection.entered.notified(),
            )
            .await
            .unwrap();
            assert_eq!(
                operator_request(
                    app.clone(),
                    "POST",
                    &format!("{decision}/detach"),
                    &foreign.token,
                    None,
                    json!({})
                )
                .await
                .0,
                StatusCode::NOT_FOUND
            );
            assert_eq!(
                operator_request(
                    app.clone(),
                    "POST",
                    &format!("{decision}/detach"),
                    &operator.token,
                    None,
                    json!({})
                )
                .await
                .0,
                StatusCode::OK
            );
            provider.inspection.release.notify_one();
            let late = delayed.await.unwrap();
            assert_eq!(late.0, StatusCode::FORBIDDEN);
            assert!(late.1.get("nodes").is_none());
            let count = provider.inputs.lock().await.len();
            event["request_id"] = json!("f".repeat(32));
            assert_ne!(
                operator_request(
                    app.clone(),
                    "POST",
                    &input_uri,
                    &operator.token,
                    Some(writer),
                    json!({"event":event})
                )
                .await
                .0,
                StatusCode::OK
            );
            assert_eq!(provider.inputs.lock().await.len(), count);
            assert_eq!(
                operator_request(
                    app.clone(),
                    "POST",
                    &read_uri,
                    &operator.token,
                    Some(reader),
                    read_body
                )
                .await
                .0,
                StatusCode::FORBIDDEN
            );
        }
        assert_eq!(
            operator_request(
                app.clone(),
                "POST",
                &format!("{decision}/detach"),
                &operator.token,
                None,
                json!({})
            )
            .await
            .0,
            StatusCode::OK
        );
        assert_eq!(
            browser_page_session_count(dir.path()).await,
            1,
            "operator detach preserves the owner's page"
        );
    }
    // One that leaves before the owner answers takes its request with it.
    let request = json!({"schema":"elastos.browser.operator-request/v1", "document_generation":invitation["document_generation"],
        "actions":["click"],"duration_ms":30000,"max_actions":1,"reason":"Press the button"});
    let pending = operator_request(app.clone(), "POST", &uri, &operator.token, None, request).await;
    assert_eq!(pending.0, StatusCode::OK);
    let id = pending.1["request_id"].as_str().unwrap();
    let open = service.pending_for_test().list_pending().await;
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].id.as_str(), id);
    let detach = format!("{uri}/{id}/detach");
    let left = operator_request(app, "POST", &detach, &operator.token, None, json!({})).await;
    assert_eq!(left.0, StatusCode::OK);
    let open = service.pending_for_test().list_pending().await;
    assert!(open.is_empty(), "nobody waits for the owner's answer");
}

#[tokio::test]
async fn test_browser_open_provider_transport_preserves_remote_cause() {
    use crate::api::gateway::gateway_browser::{
        browser_provider_resource_response, browser_provider_resource_result,
        BrowserProviderResourceCall,
    };

    let dir = tempfile::tempdir().unwrap();
    let state = browser_engine_attached_test_state(dir.path()).await;
    let call = || BrowserProviderResourceCall {
        scheme: "browser-engine",
        resource: "elastos://browser-engine/launch".to_string(),
        request: json!({"op": "launch", "lifecycle_generation": "test-generation"}),
    };
    // The real remote-binding validator rejects this missing requester before
    // dispatch. Its private cause must survive the adapter's public message.
    let failure = browser_provider_resource_result(&state, call())
        .await
        .unwrap_err();
    assert_eq!(failure.status, StatusCode::SERVICE_UNAVAILABLE);
    let diagnostic = format!("{:#}", failure.diagnostic);
    assert!(
        diagnostic.contains("Browser requester required"),
        "{diagnostic}"
    );
    assert!(
        diagnostic.contains("Remote Runtime Engine ownership is unavailable"),
        "{diagnostic}"
    );
    let (status, message) = browser_provider_resource_response(&state, call())
        .await
        .unwrap_err();
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(message, "Remote Runtime Engine ownership is unavailable");
}

#[tokio::test]
async fn browser_open_repairs_missing_helpers_after_viewer_load() {
    browser_open_repairs_helpers_after_viewer_load(false, true, None).await;
}

#[tokio::test]
async fn browser_open_repairs_stale_helpers_after_viewer_load() {
    browser_open_repairs_helpers_after_viewer_load(true, true, Some("browser-vm-product")).await;
}

#[tokio::test]
async fn browser_open_fresh_linux_home_refuses_before_helper_acquisition() {
    browser_open_repairs_helpers_after_viewer_load(false, false, None).await;
}

#[tokio::test]
async fn browser_open_fresh_linux_home_refuses_before_helper_acquisition_with_padded_adapter() {
    browser_open_repairs_helpers_after_viewer_load(false, false, Some(" browser-vm-product "))
        .await;
}

async fn browser_open_repairs_helpers_after_viewer_load(
    stale: bool,
    enabled: bool,
    adapter_id: Option<&str>,
) {
    use sha2::Digest as _;
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().canonicalize().unwrap();
    std::fs::create_dir_all(data.join("config")).unwrap();
    std::fs::write(
        data.join("config/browser-engine-adapter.json"),
        serde_json::to_vec(
            &json!({"adapters":[{"kind":"chromium_microvm","supervisor":{
                "program":data.join("bin/browser-vz-engine-supervisor")
            }}]}),
        )
        .unwrap(),
    )
    .unwrap();
    let helpers = [
        ("browser-vz-engine-supervisor", "bin/browser-vz-engine-supervisor",
         b"#!/bin/sh\nprintf '%s' '{\"schema\":\"elastos.browser.vm-host-capabilities/v1\",\"available\":false}'\n".as_slice()),
        ("browser-vm-linux-network", "scripts/browser-vm-linux-network.py", b"# admitted network helper\n".as_slice()),
    ];
    let mut manifest = json!({"schema":"elastos.components/v1", "capsules":{},
        "profiles":{"browser-host":{"components":["browser-vz-engine-supervisor","browser-vm-linux-network"]}},
        "external":{}});
    let mut artifacts = HashMap::new();
    for (name, relative, bytes) in helpers {
        let digest = Sha256::digest(bytes);
        let cid = cid::Cid::new_v1(
            0x55,
            cid::multihash::Multihash::<64>::wrap(0x12, &digest).unwrap(),
        )
        .to_string();
        manifest["external"][name] = json!({"install_path":relative,"platforms":{"*":{
            "release_path":name,"checksum":format!("sha256:{digest:x}"),"size":bytes.len(),"cid":cid
        }}});
        artifacts.insert(cid, bytes.to_vec());
        let path = data.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        crate::test_support::write_from_child(&path, bytes, 0o755);
    }
    std::fs::write(
        data.join("components.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    let owner = passkey_authority_with_name(&data, Some("helper-repair"));
    // The viewer already holds its launch token. Open must repair independently
    // of the capsule's earlier Home launch preparation.
    let token = app_token_for_authority(&data, BROWSER_CAPSULE_ID, &owner);
    let authority = runtime_wallet_authority_for_app_token(&data, BROWSER_CAPSULE_ID, &token);
    let state = browser_engine_attached_test_state_with_relay(&data, None, false).await;
    if enabled {
        // Admit helper repair through a signed release without installing an
        // image: host refusal must follow repair before image preparation.
        let components = std::fs::read(data.join("components.json")).unwrap();
        let records = crate::capsule_record::records_matching_components(
            &components,
            &elastos_runtime::signature::SigningKey::from_bytes(&[0x71; 32]),
        );
        crate::installed_release::tests::sign_recorded_test_install(&data, Some(records));
    }
    let source = if enabled {
        crate::sources::load_trusted_sources(&data)
            .unwrap()
            .default_source()
            .unwrap()
            .clone()
    } else {
        serde_json::from_value(json!({"name":"fixture",
            "publisher_dids":[elastos_identity::derive_did(&[217;32]).1],
            "connect_ticket":"", "publisher_node_id":""}))
        .unwrap()
    };
    let (_, server, serving) =
        crate::setup::tests::carrier_cid_source(&data, &source, artifacts).await;
    for (_, relative, bytes) in helpers {
        if stale {
            std::fs::write(data.join(relative), vec![b'x'; bytes.len()]).unwrap();
        } else {
            std::fs::remove_file(data.join(relative)).unwrap();
        }
    }
    if !enabled {
        std::fs::remove_file(data.join("config/browser-engine-adapter.json")).unwrap();
    }
    let input = serde_json::from_value(
        json!({"url":"https://example.com/", "adapter_id":adapter_id,
        "display_mode":"webrtc_remote_display", "guarantee_level":"mechanism_microvm"}),
    )
    .unwrap();
    let result = super::super::gateway_browser::execute_browser_open(
        &state,
        authority.home_launch_context(),
        authority,
        input,
        Some(token),
        Some("null".into()),
        "linux-arm64",
    )
    .await;
    // This fixture deliberately has no host capability. Repair must finish
    // before that refusal, while image acquisition and VM effects stay gated.
    let failure = result.unwrap_err();
    assert_eq!(
        failure.status_value()["code"],
        "browser_host_setup_required"
    );
    for (_, relative, bytes) in helpers {
        if enabled {
            assert_eq!(
                std::fs::read(data.join(relative)).ok().as_deref(),
                Some(bytes),
                "Open must repair {relative}"
            );
        } else {
            assert!(!data.join(relative).exists());
        }
    }
    assert!(!data.join("browser-vm").exists());
    server.close().await;
    assert_eq!(serving.await.unwrap().len(), if enabled { 2 } else { 0 });
}

pub(super) fn internet_test_state(dir: &std::path::Path) -> GatewayState {
    internet_test_state_with_store(
        dir,
        Arc::new(elastos_runtime::capability::CapabilityStore::new()),
    )
}

fn internet_test_state_with_store(
    dir: &std::path::Path,
    store: Arc<elastos_runtime::capability::CapabilityStore>,
) -> GatewayState {
    use elastos_runtime::capability::CapabilityManager;
    use elastos_runtime::primitives::{audit::AuditLog, metrics::MetricsManager};
    let mut state = test_state(dir);
    state.browser_internet = Arc::new(BrowserInternetService::new(Some(Arc::new(
        CapabilityManager::new(
            store,
            Arc::new(AuditLog::new()),
            Arc::new(MetricsManager::new()),
        ),
    ))));
    state
}

pub(super) async fn internet_route(
    app: &Router,
    token: &str,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let request = test_browser_request("localhost:61180", "null")
        .method(if body.is_some() { "POST" } else { "GET" })
        .uri(path)
        .header("x-elastos-home-token", token)
        .header(CONTENT_TYPE, "application/json")
        .body(body.map_or_else(Body::empty, |value| Body::from(value.to_string())))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), 65536)
        .await
        .unwrap();
    let value = serde_json::from_slice(&bytes)
        .unwrap_or_else(|_| json!({"message":String::from_utf8_lossy(&bytes)}));
    (status, value)
}

pub(super) async fn internet_allow(
    app: &Router,
    dir: &std::path::Path,
    browser: &str,
    inbox: &str,
) {
    let (status, pending) = internet_route(
        app,
        browser,
        "/api/apps/browser/internet",
        Some(json!({"action":"request"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{pending}");
    let step = gateway_passkey_step_up::issue_passkey_step_up_token_for_test(
        dir,
        inbox,
        INBOX_CAPSULE_ID,
        "browser.internet.grant",
        &pending["request"],
    )
    .unwrap();
    let (status, result) = internet_route(app,inbox,"/api/apps/inbox/actions",Some(json!({
        "action_id":format!("browser-internet-allow:{}",pending["request"]["request_id"].as_str().unwrap()),"step_up_token":step}))).await;
    assert_eq!(status, StatusCode::OK, "{result}");
}

/// The person said yes with the passkey, and the program that signs is away. The yes is
/// not used up: the same one counts when it is back.
#[tokio::test]
async fn browser_internet_keeps_a_yes_that_nobody_could_sign() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let browser = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &owner);
    let inbox = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &owner);
    let signer = crate::saved_permission::SignerThatLeaves::here([5; 32]);
    let mut state = internet_test_state(dir.path());
    let manager = Some(Arc::new(signer.manager()));
    state.browser_internet = Arc::new(BrowserInternetService::new(manager));
    let app = gateway_router(state);
    let page = "/api/apps/browser/internet";
    let ask = Some(json!({"action":"request"}));
    let (_, pending) = internet_route(&app, &browser, page, ask).await;
    let step = gateway_passkey_step_up::issue_passkey_step_up_token_for_test(
        dir.path(),
        &inbox,
        INBOX_CAPSULE_ID,
        "browser.internet.grant",
        &pending["request"],
    )
    .unwrap();
    let id = pending["request"]["request_id"].as_str().unwrap();
    let yes = json!({"action_id":format!("browser-internet-allow:{id}"),"step_up_token":step});
    for when in ["away", "leaves after the look", "here"] {
        let away = when != "here";
        match when {
            "leaves after the look" => signer.leaves_after_a_look(),
            _ => signer.leaves(away),
        }
        let (status, answer) =
            internet_route(&app, &inbox, "/api/apps/inbox/actions", Some(yes.clone())).await;
        assert_eq!(status == StatusCode::OK, !away, "{when}: {status} {answer}");
        let (_, now) = internet_route(&app, &browser, page, None).await;
        assert_eq!(now["status"] == "granted", !away, "{when}: {now}");
    }
}

pub(super) async fn internet_stop(app: &Router, dir: &std::path::Path, inbox: &str) {
    let (_, granted) = internet_route(app, inbox, "/api/apps/browser/internet", None).await;
    let step = gateway_passkey_step_up::issue_passkey_step_up_token_for_test(
        dir,
        inbox,
        INBOX_CAPSULE_ID,
        "browser.internet.revoke",
        &granted["request"],
    )
    .unwrap();
    let (status, result) = internet_route(
        app,
        inbox,
        "/api/apps/inbox/actions",
        Some(json!({"action_id":format!("browser-internet-turn-off:{}",granted["request"]["grant_id"].as_str().unwrap()),"step_up_token":step})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    let (_, current) = internet_route(app, inbox, "/api/apps/browser/internet", None).await;
    assert_eq!(current["status"], "revoked");
}

async fn internet_home_launch_token(
    state: &GatewayState,
    home: &str,
    target: &str,
    platform: &str,
) -> String {
    let request = test_browser_request("localhost:61180", "http://localhost:61180")
        .header("x-elastos-home-token", home)
        .body(Body::empty())
        .unwrap();
    let Json(launch) = home_launch(
        State(state.clone()),
        request.headers().clone(),
        Json(HomeLaunchRequest {
            source: String::new(),
            target: target.to_string(),
            query: BTreeMap::new(),
        }),
        platform,
    )
    .await
    .unwrap_or_else(|(status, error)| panic!("Home launch failed: {status} {}", error.0["error"]));
    let told = serde_json::to_string(&launch).unwrap();
    let Some(drawn) = launch.drawn else {
        panic!("Home draws every app: {told}");
    };
    drawn.app_token
}

#[tokio::test]
async fn browser_internet_end_accepts_only_its_home_launched_browser_frame() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let home = app_token_for_authority(dir.path(), HOME_CAPSULE_ID, &owner);
    let inbox = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &owner);
    let state = internet_test_state(dir.path());
    write_test_browser_capsule(
        dir.path(),
        "assistant",
        "app",
        "Test Assistant capsule",
        None,
    );
    for app in ["assistant", BROWSER_CAPSULE_ID, SYSTEM_CAPSULE_ID] {
        write_test_wasm_entrypoint(dir.path(), app);
    }
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let _runtime = start_fake_runtime(dir.path(), bus, "browser").await;
    let app = gateway_router(state.clone());
    crate::setup::release_closure_tests::install_this_program(dir.path());
    crate::setup::release_closure_tests::sign_installed_route_capsules(
        dir.path(),
        &[BROWSER_CAPSULE_ID, SYSTEM_CAPSULE_ID, "assistant"],
    );
    let browser =
        internet_home_launch_token(&state, &home, BROWSER_CAPSULE_ID, "darwin-arm64").await;
    let second = internet_home_launch_token(&state, &home, BROWSER_CAPSULE_ID, "linux-arm64").await;
    let system = internet_home_launch_token(&state, &home, SYSTEM_CAPSULE_ID, "darwin-arm64").await;
    let direct_system = app_token_for_authority(dir.path(), SYSTEM_CAPSULE_ID, &owner);
    let assistant = internet_home_launch_token(&state, &home, "assistant", "darwin-arm64").await;
    let launch =
        require_carried_home_launch_token(dir.path(), &browser, &[BROWSER_CAPSULE_ID]).unwrap();
    assert_eq!(launch.launch_context.authority_actor, HOME_CAPSULE_ID);
    assert_eq!(launch.launch_context.executable_actor, BROWSER_CAPSULE_ID);
    assert_eq!(launch.launch_context.selected_resource, BROWSER_CAPSULE_ID);
    internet_allow(&app, dir.path(), &browser, &inbox).await;
    let first_authority =
        runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &browser);
    let second_authority =
        runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &second);
    assert_ne!(
        first_authority.verified_context().launch_id(),
        second_authority.verified_context().launch_id()
    );
    let first_effect =
        gateway_browser_internet::effect_for_authority(&state, &first_authority, false)
            .await
            .unwrap();
    let second_effect =
        gateway_browser_internet::effect_for_authority(&state, &second_authority, false)
            .await
            .unwrap();
    let consent = std::fs::read(dir.path().join("browser-internet.json")).unwrap();

    // Age the real Home projection using this isolated fixture's signing key.
    let codec = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let mut payload = decode_home_launch_token_payload_for_test(&browser);
    let now = now_ts();
    payload["iat"] = json!(now - HOME_LAUNCH_TOKEN_TTL_SECS - 1);
    payload["exp"] = json!(now - 1);
    let (key, _) = elastos_identity::load_or_create_did(dir.path()).unwrap();
    let expired = codec.encode(
        crate::signature_envelope::sign_envelope(
            &key,
            &serde_json::to_vec(&payload).unwrap(),
            HOME_LAUNCH_TOKEN_DOMAIN,
        )
        .unwrap(),
    );
    assert_eq!(
        require_carried_home_launch_token(dir.path(), &expired, &[BROWSER_CAPSULE_ID])
            .unwrap_err()
            .to_string(),
        "home launch token expired"
    );
    let foreign_dir = tempfile::tempdir().unwrap();
    let foreign = app_token_for_authority(
        foreign_dir.path(),
        BROWSER_CAPSULE_ID,
        &passkey_authority(foreign_dir.path()),
    );
    for (case, token, origin) in [
        ("System", &system, "null"),
        ("direct System", &direct_system, "null"),
        ("Home", &home, "http://localhost:61180"),
        ("Assistant", &assistant, "null"),
        ("expired", &expired, "null"),
        ("foreign Home", &foreign, "null"),
    ] {
        let response = app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", origin)
                    .method("POST")
                    .uri("/api/apps/browser/internet")
                    .header("x-elastos-home-token", token)
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"action":"end"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(response.status().is_client_error(), "{case} end accepted");
        assert!(
            first_effect.fence.enter().await.is_ok(),
            "{case} ended Browser"
        );
        assert!(
            second_effect.fence.enter().await.is_ok(),
            "{case} ended another Browser"
        );
        assert_eq!(
            std::fs::read(dir.path().join("browser-internet.json")).unwrap(),
            consent
        );
    }
    for _ in 0..2 {
        let (status, result) = internet_route(
            &app,
            &browser,
            "/api/apps/browser/internet",
            Some(json!({"action":"end"})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{result}");
        assert_eq!(result["status"], "ended");
    }
    assert!(*first_effect.cancelled.borrow());
    assert!(first_effect.fence.enter().await.is_err());
    assert!(
        gateway_browser_internet::effect_for_authority(&state, &first_authority, false)
            .await
            .is_err()
    );
    assert!(!*second_effect.cancelled.borrow());
    assert!(second_effect.fence.enter().await.is_ok());
    assert!(
        gateway_browser_internet::effect_for_authority(&state, &second_authority, false)
            .await
            .is_ok()
    );
    assert_eq!(
        std::fs::read(dir.path().join("browser-internet.json")).unwrap(),
        consent
    );
    let (status, summary) = internet_route(&app, &inbox, "/api/apps/browser/internet", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(summary["status"], "granted");
    internet_stop(&app, dir.path(), &inbox).await;
    assert!(
        *second_effect.cancelled.borrow(),
        "Inbox stops the remaining launch"
    );
}

/// Inbox shows the request to owners only. A guest reads whom to ask, and an
/// owner is asked as before.
#[tokio::test]
async fn a_guest_who_opens_browser_is_told_to_ask_the_owner() {
    const URL: &str = "/api/apps/browser/internet";
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let guest = passkey_authority_with_name_role(
        dir.path(),
        Some("guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let owner = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &owner);
    let guest = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &guest);
    let app = gateway_router(internet_test_state(dir.path()));
    let ask = || Some(json!({"action": "request"}));
    let (status, refused) = internet_route(&app, &guest, URL, ask()).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    assert_eq!(refused["code"], "browser_internet_owner_required");
    assert_eq!(
        refused["message"],
        "Ask an admin of this Home to allow Browser."
    );
    assert!(!dir.path().join("browser-internet.json").exists());
    for asked in [false, true] {
        if asked {
            let (status, body) = internet_route(&app, &owner, URL, ask()).await;
            assert_eq!(status, StatusCode::OK, "{body}");
        }
        let (_, seen) = internet_route(&app, &guest, URL, None).await;
        assert_eq!(seen["ask_owner"], true, "{seen}");
        let (_, seen) = internet_route(&app, &owner, URL, None).await;
        assert!(seen.get("ask_owner").is_none(), "{seen}");
        assert_eq!(seen["status"], if asked { "requested" } else { "off" });
    }
}

#[tokio::test]
async fn browser_internet_allow_is_bound_to_current_request_and_consent_has_no_token() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let browser = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let inbox = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &authority);
    let inbox_revoke = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &authority);
    let app = gateway_router(internet_test_state(dir.path()));
    let (_, a) = internet_route(
        &app,
        &browser,
        "/api/apps/browser/internet",
        Some(json!({"action":"request"})),
    )
    .await;
    let token_a = gateway_passkey_step_up::issue_passkey_step_up_token_for_test(
        dir.path(),
        &inbox,
        INBOX_CAPSULE_ID,
        "browser.internet.grant",
        &a["request"],
    )
    .unwrap();
    let (status,denied) = internet_route(&app,&inbox,"/api/apps/inbox/actions",Some(json!({
        "action_id":format!("browser-internet-deny:{}",a["request"]["request_id"].as_str().unwrap())}))).await;
    assert_eq!(status, StatusCode::OK, "{denied}");
    let (_, b) = internet_route(
        &app,
        &browser,
        "/api/apps/browser/internet",
        Some(json!({"action":"request"})),
    )
    .await;
    assert_ne!(a["request"]["request_id"], b["request"]["request_id"]);
    assert!(b["request"]["expires_at"].as_u64().unwrap() > now_ts());
    let (status,replayed) = internet_route(&app,&inbox,"/api/apps/inbox/actions",Some(json!({
        "action_id":format!("browser-internet-allow:{}",b["request"]["request_id"].as_str().unwrap()),"step_up_token":token_a}))).await;
    assert_ne!(
        status,
        StatusCode::OK,
        "stale approval succeeded: {replayed}"
    );
    internet_allow(&app, dir.path(), &browser, &inbox).await;
    let (status,_) = internet_route(&app,&inbox,"/api/apps/inbox/actions",Some(json!({
        "action_id":format!("browser-internet-deny:{}",b["request"]["request_id"].as_str().unwrap())}))).await;
    assert_ne!(
        status,
        StatusCode::OK,
        "Deny cannot replace a granted decision"
    );
    let record = std::fs::read_to_string(dir.path().join("browser-internet.json")).unwrap();
    let secret: String = serde_json::from_slice(
        &std::fs::read(dir.path().join("browser-internet-token.json")).unwrap(),
    )
    .unwrap();
    let value: Value = serde_json::from_str(&record).unwrap();
    assert_eq!(value["status"], "granted");
    assert!(value.get("token").is_none());
    assert!(!record.contains(&secret));
    assert!(!record.contains(&token_a));
    internet_stop(&app, dir.path(), &inbox_revoke).await;
    let (status, _) = internet_route(
        &app,
        &browser,
        "/api/apps/browser/open",
        Some(json!({"url":"https://example.com/", "display_mode":"webrtc_remote_display", "guarantee_level":"mechanism_microvm"})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

struct InternetDialFixture {
    paused: tokio::sync::Notify,
    resume: tokio::sync::Notify,
    calls: std::sync::atomic::AtomicUsize,
    before: bool,
}
#[async_trait::async_trait]
impl Provider for InternetDialFixture {
    fn name(&self) -> &'static str {
        "internet-dial-fixture"
    }
    fn schemes(&self) -> Vec<&'static str> {
        vec!["browser-engine"]
    }
    async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("raw only".into()))
    }
    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        assert_ne!(request["op"], "launch", "unfenced Browser launch");
        MockBrowserEngineProvider.send_raw(request).await
    }
    async fn send_raw_fenced(
        &self,
        request: &Value,
        fence: Option<elastos_runtime::provider::dispatch::DispatchFence>,
    ) -> Result<Value, ProviderError> {
        if request["op"] != "launch" {
            return self.send_raw(request).await;
        }
        let fence = fence.expect("Runtime supplies the grant generation");
        // The route has done its first check. The provider models either queued
        // dispatch or an already accepted call, independently of the caller task.
        if self.before {
            self.paused.notify_one();
            self.resume.notified().await;
        }
        let guard = fence.enter().await.map_err(ProviderError::Provider)?;
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        drop(guard);
        if !self.before {
            self.paused.notify_one();
            self.resume.notified().await;
        }
        MockBrowserEngineProvider.send_raw(request).await
    }
}

async fn internet_stop_barrier(before: bool) {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let browser = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let inbox = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &authority);
    let inbox_revoke = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &authority);
    let mut state = internet_test_state(dir.path());
    seed_source_browser_capsules(dir.path());
    install_browser_home_fixture(dir.path());
    let registry = Arc::new(ProviderRegistry::new());
    registry
        .register_sub_provider("net", Arc::new(MockNetProvider))
        .await
        .unwrap();
    registry
        .register_sub_provider(
            "exit",
            Arc::new(MockAttachedExitProvider {
                relay_ipc_path: None,
                stream_id: mock_attached_stream_id(dir.path()),
            }),
        )
        .await
        .unwrap();
    let provider = Arc::new(InternetDialFixture {
        paused: Default::default(),
        resume: Default::default(),
        calls: Default::default(),
        before,
    });
    registry
        .register_sub_provider("browser-engine", provider.clone())
        .await
        .unwrap();
    state.provider_registry = Some(registry);
    let app = gateway_router(state);
    let (status, _) = internet_route(
        &app,
        &browser,
        "/api/apps/browser/open",
        Some(json!({"url":"https://example.com/", "display_mode":"webrtc_remote_display", "guarantee_level":"mechanism_microvm"})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(provider.calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    internet_allow(&app, dir.path(), &browser, &inbox).await;
    let call_app = app.clone();
    let call_token = browser.clone();
    let call = tokio::spawn(async move {
        internet_route(
            &call_app,
            &call_token,
            "/api/apps/browser/open",
            Some(json!({"url":"https://example.com/", "display_mode":"webrtc_remote_display", "guarantee_level":"mechanism_microvm"})),
        )
        .await
    });
    tokio::time::timeout(Duration::from_secs(5), provider.paused.notified())
        .await
        .unwrap();
    internet_stop(&app, dir.path(), &inbox_revoke).await;
    provider.resume.notify_one();
    let (status, _) = tokio::time::timeout(Duration::from_secs(5), call)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        provider.calls.load(std::sync::atomic::Ordering::SeqCst),
        usize::from(!before)
    );
    if before {
        assert_ne!(status, StatusCode::OK);
    } else {
        assert_eq!(status, StatusCode::OK);
    }
    let (status, _) = internet_route(
        &app,
        &browser,
        "/api/apps/browser/open",
        Some(json!({"url":"https://example.com/", "display_mode":"webrtc_remote_display", "guarantee_level":"mechanism_microvm"})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn browser_internet_stop_prevents_dispatch_after_first_check() {
    internet_stop_barrier(true).await;
}
#[tokio::test]
async fn browser_internet_stop_allows_already_accepted_provider_call_to_finish() {
    internet_stop_barrier(false).await;
}

#[cfg(unix)]
#[tokio::test]
async fn browser_internet_stop_cancels_copies_and_refuses_racing_registration() {
    use gateway_browser::browser_attach_runtime_stream_path;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let browser = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &owner);
    let inbox = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &owner);
    let inbox_revoke = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &owner);
    let state = internet_test_state(dir.path());
    let app = gateway_router(state.clone());
    internet_allow(&app, dir.path(), &browser, &inbox).await;
    let authority =
        runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &browser);
    let effect = gateway_browser_internet::effect_for_authority(&state, &authority, false)
        .await
        .unwrap();
    let relay_path = dir.path().join("relay.sock");
    let relay = tokio::net::UnixListener::bind(&relay_path).unwrap();
    let receipt = json!({"schema":"elastos.exit.stream-session/v1","byte_transport":"adapter_ipc","stream_id":"stream:internet-copy",
        "target":"tls://example.com:443","relay_ipc":{"schema":"elastos.exit.relay-ipc/v1","kind":"unix_socket","path":relay_path,"stream_id":"stream:internet-copy"}});
    let attached =
        browser_attach_runtime_stream_path(dir.path(), receipt.clone(), None, effect.clone())
            .await
            .unwrap();
    let path = attached["adapter_ipc"]["runtime_stream_path"]
        .as_str()
        .unwrap();
    assert_eq!(
        attached["relay_ipc"]["path"], path,
        "Engine receives the guarded listener"
    );
    let mut guest = tokio::net::UnixStream::connect(path).await.unwrap();
    guest.write_all(b"{\"schema\":\"elastos.exit.relay-open/v1\",\"stream_id\":\"stream:internet-copy\",\"target\":\"tls://example.com:443\",\"scheme\":\"tls\",\"host\":\"example.com\"}\n").await.unwrap();
    let (mut provider, _) = tokio::time::timeout(Duration::from_secs(5), relay.accept())
        .await
        .unwrap()
        .unwrap();
    let mut open = Vec::new();
    loop {
        let byte = provider.read_u8().await.unwrap();
        open.push(byte);
        if byte == b'\n' {
            break;
        }
    }
    internet_stop(&app, dir.path(), &inbox_revoke).await;
    let mut byte = [0u8; 1];
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(1), guest.read(&mut byte))
            .await
            .unwrap()
            .unwrap(),
        0
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(1), provider.read(&mut byte))
            .await
            .unwrap()
            .unwrap(),
        0
    );
    assert!(!std::path::Path::new(path).exists());
    let mut racing = receipt;
    racing["stream_id"] = json!("stream:internet-racing");
    assert!(
        browser_attach_runtime_stream_path(dir.path(), racing, None, effect)
            .await
            .is_err()
    );
    internet_allow(&app, dir.path(), &browser, &inbox).await;
    // A fresh approval grants new dispatch; it cannot revive the old generation.
    assert!(
        gateway_browser_internet::effect_for_authority(&state, &authority, false)
            .await
            .unwrap()
            .fence
            .enter()
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn browser_internet_allow_and_turn_off_through_symlinked_home() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("elastos");
    let real = root.path().join("volume");
    std::fs::create_dir(&real).unwrap();
    std::os::unix::fs::symlink(&real, &data).unwrap();
    let owner = passkey_authority(&real);
    let browser = app_token_for_authority(&real, BROWSER_CAPSULE_ID, &owner);
    let inbox = app_token_for_authority(&real, INBOX_CAPSULE_ID, &owner);
    let revoke = app_token_for_authority(&real, INBOX_CAPSULE_ID, &owner);
    let state = internet_test_state(&real);
    let authority = runtime_wallet_authority_for_app_token(&real, BROWSER_CAPSULE_ID, &browser);
    // The identity fixture signs in the original Home. Both Inbox actions
    // go through the gateway opened with the linked data directory.
    for alias in [data.join("."), data] {
        let mut linked = state.clone();
        linked.data_dir = alias;
        let app = gateway_router(linked);
        internet_allow(&app, &real, &browser, &inbox).await;
        let effect = gateway_browser_internet::effect_for_authority(&state, &authority, false)
            .await
            .unwrap();
        let (dispatch, copy) = effect.register_copy().await.unwrap();
        drop(dispatch);
        let mut cancelled = effect.cancelled.clone();
        let drain = async move {
            tokio::time::timeout(
                Duration::from_secs(3),
                cancelled.wait_for(|stopped| *stopped),
            )
            .await
            .unwrap()
            .unwrap();
            drop(copy);
        };
        tokio::join!(internet_stop(&app, &real, &revoke), drain);
        assert!(effect.register_copy().await.is_err());
        assert_eq!(
            std::fs::read(real.join("browser-internet-token.json")).unwrap(),
            b"null"
        );
    }
}

#[tokio::test]
async fn browser_internet_cancelled_stop_keeps_copies_for_retry() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let browser = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &owner);
    let inbox = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &owner);
    let inbox_revoke = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &owner);
    let state = internet_test_state(dir.path());
    let app = gateway_router(state.clone());
    internet_allow(&app, dir.path(), &browser, &inbox).await;
    let authority =
        runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &browser);
    let effect = gateway_browser_internet::effect_for_authority(&state, &authority, false)
        .await
        .unwrap();
    let (dispatch, copy) = effect.register_copy().await.unwrap();
    let (_, granted) =
        internet_route(&app, &inbox_revoke, "/api/apps/browser/internet", None).await;
    let step = gateway_passkey_step_up::issue_passkey_step_up_token_for_test(
        dir.path(),
        &inbox_revoke,
        INBOX_CAPSULE_ID,
        "browser.internet.revoke",
        &granted["request"],
    )
    .unwrap();
    let app_stop = app.clone();
    let token_stop = inbox_revoke.clone();
    let stop = tokio::spawn(async move {
        internet_route(
            &app_stop,
            &token_stop,
            "/api/apps/browser/internet",
            Some(json!({"action":"revoke","step_up_token":step})),
        )
        .await
    });
    let mut cancelled = effect.cancelled.clone();
    tokio::time::timeout(
        Duration::from_secs(1),
        cancelled.wait_for(|stopped| *stopped),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(
        !stop.is_finished(),
        "Stop must wait for the dispatch barrier"
    );
    stop.abort();
    let _ = stop.await;
    drop(dispatch);
    let recorded = std::fs::read(dir.path().join("browser-internet.json")).unwrap();
    let (_, pending) =
        internet_route(&app, &inbox_revoke, "/api/apps/browser/internet", None).await;
    assert_eq!(
        pending["stop_pending"], true,
        "System can retry unfinished cleanup"
    );
    let app_retry = app.clone();
    let token_retry = inbox_revoke.clone();
    let (status, _) = internet_route(
        &app,
        &browser,
        "/api/apps/browser/internet",
        Some(json!({"action":"request"})),
    )
    .await;
    assert_ne!(
        status,
        StatusCode::OK,
        "a fresh request cannot erase incomplete Stop"
    );
    let mut retry = tokio::spawn(async move {
        internet_route(
            &app_retry,
            &token_retry,
            "/api/apps/browser/internet",
            Some(json!({"action":"revoke"})),
        )
        .await
    });
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut retry)
            .await
            .is_err(),
        "retry must retain the first Stop's copy obligation"
    );
    retry.abort();
    let _ = retry.await;
    let app_retry = app.clone();
    let token_retry = inbox_revoke.clone();
    let mut retry = tokio::spawn(async move {
        internet_route(
            &app_retry,
            &token_retry,
            "/api/apps/browser/internet",
            Some(json!({"action":"revoke"})),
        )
        .await
    });
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut retry)
            .await
            .is_err(),
        "abort during copy drain must preserve the obligation"
    );
    drop(copy);
    let (status, body) = tokio::time::timeout(Duration::from_secs(1), retry)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        std::fs::read(dir.path().join("browser-internet.json")).unwrap(),
        recorded,
        "retry keeps the original revoker and timestamp"
    );
}

#[tokio::test]
async fn browser_internet_guest_cannot_answer_and_ending_one_launch_keeps_home_consent() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let guest = passkey_authority_with_name_role(
        dir.path(),
        Some("Guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let browser = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &owner);
    let inbox = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &owner);
    let guest_inbox = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &guest);
    let state = internet_test_state(dir.path());
    let app = gateway_router(state.clone());
    let (_, pending) = internet_route(
        &app,
        &browser,
        "/api/apps/browser/internet",
        Some(json!({"action":"request"})),
    )
    .await;
    for action in ["allow", "deny"] {
        let (status,_) = internet_route(&app,&guest_inbox,"/api/apps/inbox/actions",Some(json!({"action_id":format!("browser-internet-{action}:{}",pending["request"]["request_id"].as_str().unwrap())}))).await;
        assert_ne!(status, StatusCode::OK);
    }
    internet_allow(&app, dir.path(), &browser, &inbox).await;
    let first = runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &browser);
    let effect = gateway_browser_internet::effect_for_authority(&state, &first, false)
        .await
        .unwrap();
    let (status, _) = internet_route(
        &app,
        &browser,
        "/api/apps/browser/internet",
        Some(json!({"action":"end"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(effect.fence.enter().await.is_err());
    assert!(
        gateway_browser_internet::effect_for_authority(&state, &first, false)
            .await
            .is_err()
    );
    let second = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &guest);
    let second = runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &second);
    assert!(
        gateway_browser_internet::effect_for_authority(&state, &second, false)
            .await
            .unwrap()
            .fence
            .enter()
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn browser_exit_auto_revocation_drains_active_permits() {
    use crate::carrier::BrowserExitPermit;
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let owner = passkey_authority(data);
    let browser = app_token_for_authority(data, BROWSER_CAPSULE_ID, &owner);
    let inbox = app_token_for_authority(data, INBOX_CAPSULE_ID, &owner);
    let state = internet_test_state(data);
    let app = gateway_router(state.clone());
    internet_allow(&app, data, &browser, &inbox).await;
    let authority = runtime_wallet_authority_for_app_token(data, BROWSER_CAPSULE_ID, &browser);
    let active = gateway_browser_internet::effect_for_authority(&state, &authority, false)
        .await
        .unwrap();
    let permit = BrowserExitPermit::admit(data).unwrap();
    std::fs::remove_file(data.join("browser-internet-token.json")).unwrap();
    let check = gateway_browser_internet::effect_for_authority(&state, &authority, false);
    tokio::pin!(check);
    tokio::select! {
        _ = &mut check => panic!("returned before the Exit permit drained"),
        () = permit.cancelled() => {}
    }
    assert!(BrowserExitPermit::admit(data).is_err());
    drop(permit);
    assert!(check.await.is_err());
    assert!(*active.cancelled.borrow());
    assert_eq!(
        std::fs::read(data.join("browser-exit-enabled.json")).unwrap(),
        b"false"
    );
    assert!(BrowserExitPermit::admit(data).is_err());
    let (_, summary) = internet_route(&app, &inbox, "/api/apps/browser/internet", None).await;
    assert_eq!(summary["status"], "revoked");
    assert_eq!(summary["stop_pending"], false);
}

#[tokio::test]
async fn browser_exit_legacy_off_survives_a_new_permission_request() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let owner = passkey_authority(data);
    let inbox = app_token_for_authority(data, INBOX_CAPSULE_ID, &owner);
    let app = gateway_router(internet_test_state(data));
    std::fs::write(
        data.join("browser-internet.json"),
        json!({"status":"revoked","token_id":"old","by_principal_id":"owner","at":1}).to_string(),
    )
    .unwrap();
    let (status, result) = internet_route(
        &app,
        &inbox,
        "/api/apps/browser/internet",
        Some(json!({"action":"request"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["status"], "requested");
    assert!(crate::carrier::BrowserExitPermit::admit(data).is_err());
}

#[tokio::test]
async fn browser_exit_inbox_keeps_off_during_and_after_a_local_request() {
    for expired in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let owner = passkey_authority(data);
        let inbox = app_token_for_authority(data, INBOX_CAPSULE_ID, &owner);
        let services = app_token_for_authority(data, SERVICES_CAPSULE_ID, &owner);
        let app = gateway_router(internet_test_state(data));
        std::fs::create_dir_all(data.join("config")).unwrap();
        std::fs::write(data.join("config/exit-provider.json"), "{}").unwrap();
        home_system::select_local_browser_exit(&app, &services, true).await;
        let expires_at = if expired { 0 } else { now_ts() + 1800 };
        std::fs::write(
            data.join("browser-internet.json"),
            json!({"status":"requested","request_id":"req","expires_at":expires_at,"at":1})
                .to_string(),
        )
        .unwrap();
        for enabled in [false, true] {
            std::fs::write(data.join("browser-exit-enabled.json"), enabled.to_string()).unwrap();
            let (_, summary) = internet_route(&app, &inbox, "/api/apps/inbox/summary", None).await;
            let entry = summary["notifications"]["entries"]
                .as_array()
                .unwrap()
                .iter()
                .find(|e| e["id"] == "browser-internet:permission")
                .unwrap();
            let off = if expired {
                assert_eq!(entry["kind"], "browser_internet_decision");
                if !enabled {
                    assert_eq!(entry["action_ref"]["action_id"], "browser-internet-request");
                    continue;
                }
                &entry["action_ref"]
            } else {
                assert_eq!(entry["kind"], "browser_internet_request");
                assert_eq!(
                    entry["action_ref"]["action_id"],
                    "browser-internet-allow:req"
                );
                if !enabled {
                    assert!(entry.get("secondary_action_ref").is_none());
                    assert_eq!(entry["asked_in"], "browser");
                    continue;
                }
                assert!(
                    entry.get("asked_in").is_none(),
                    "Inbox has both answers: {entry}"
                );
                &entry["secondary_action_ref"]
            };
            assert_eq!(off["action_id"], "browser-internet-turn-off:shared");
            let (status, body) = internet_route(
                &app,
                &inbox,
                "/api/apps/inbox/actions",
                Some(json!({"action_id":off["action_id"]})),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(
                std::fs::read(data.join("browser-exit-enabled.json")).unwrap(),
                b"false"
            );
            assert!(crate::carrier::BrowserExitPermit::admit(data).is_err());
        }
    }
}

#[tokio::test]
async fn browser_exit_inbox_can_stop_sharing_without_a_local_grant() {
    use crate::carrier::BrowserExitPermit;
    const URL: &str = "/api/apps/browser/internet";
    for refused in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let owner = passkey_authority(data);
        let inbox = app_token_for_authority(data, INBOX_CAPSULE_ID, &owner);
        let browser = app_token_for_authority(data, BROWSER_CAPSULE_ID, &owner);
        let app = gateway_router(internet_test_state(data));
        let services = app_token_for_authority(data, SERVICES_CAPSULE_ID, &owner);
        std::fs::create_dir_all(data.join("config")).unwrap();
        std::fs::write(data.join("config/exit-provider.json"), "{}").unwrap();
        home_system::select_local_browser_exit(&app, &services, true).await;
        if refused {
            std::fs::write(
                data.join("browser-internet.json"),
                json!({"status":"refused","request_id":"req","by_principal_id":"owner","at":1})
                    .to_string(),
            )
            .unwrap();
        }
        let (_, summary) = internet_route(&app, &inbox, "/api/apps/inbox/summary", None).await;
        let action = &summary["notifications"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["id"] == "browser-internet:permission")
            .expect("the owner can stop sharing from Inbox")["action_ref"]["action_id"];
        assert_eq!(action, "browser-internet-turn-off:shared");
        let off = json!({"action":"revoke"});
        let (status, _) = internet_route(&app, &browser, URL, Some(off.clone())).await;
        assert_ne!(status, StatusCode::OK);
        let (status, _) = internet_route(
            &app,
            &inbox,
            "/api/apps/inbox/actions",
            Some(json!({"action_id":"browser-internet-turn-off:stale"})),
        )
        .await;
        assert_ne!(status, StatusCode::OK);
        let permit = BrowserExitPermit::admit(data).unwrap();
        tokio::select! {
            result = internet_route(&app, &inbox, URL, Some(off.clone())) => panic!("Stop returned before drain: {result:?}"),
            () = permit.cancelled() => {}
        }
        drop(permit);
        let (status, _) =
            internet_route(&app, &browser, URL, Some(json!({"action":"request"}))).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, body) = internet_route(
            &app,
            &inbox,
            "/api/apps/inbox/actions",
            Some(json!({"action_id":action})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            std::fs::read(data.join("browser-exit-enabled.json")).unwrap(),
            b"false"
        );
        assert!(BrowserExitPermit::admit(data).is_err());
    }
}

#[tokio::test]
async fn browser_exit_interrupted_shared_off_offers_retry_with_or_without_browser() {
    use crate::carrier::BrowserExitPermit;
    const URL: &str = "/api/apps/browser/internet";
    const RETRY: &str = "browser-internet-turn-off:shared-retry";
    for installed in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let owner = passkey_authority(data);
        let inbox = app_token_for_authority(data, INBOX_CAPSULE_ID, &owner);
        let app = gateway_router(internet_test_state(data));
        let services = app_token_for_authority(data, SERVICES_CAPSULE_ID, &owner);
        std::fs::create_dir_all(data.join("config")).unwrap();
        std::fs::write(data.join("config/exit-provider.json"), "{}").unwrap();
        home_system::select_local_browser_exit(&app, &services, true).await;
        let permit = BrowserExitPermit::admit(data).unwrap();
        let stop = internet_route(&app, &inbox, URL, Some(json!({"action": "revoke"})));
        tokio::select! {
            result = stop => panic!("Stop returned before drain: {result:?}"),
            () = permit.cancelled() => {}
        }
        let (_, pending) = internet_route(&app, &inbox, URL, None).await;
        assert_eq!(pending["status"], "revoked", "installed={installed}");
        assert_eq!(pending["stop_pending"], true, "installed={installed}");
        if !installed {
            std::fs::rename(
                data.join("capsules/browser"),
                data.join("uninstalled-browser"),
            )
            .unwrap();
        }
        let (_, summary) = internet_route(&app, &inbox, "/api/apps/inbox/summary", None).await;
        let entry = summary["notifications"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["id"] == "browser-internet:permission")
            .expect("pending shared Off stays in Inbox");
        assert_eq!(
            entry["action_ref"]["action_id"], RETRY,
            "installed={installed}"
        );
        assert_eq!(entry["title"], "Browser access", "installed={installed}");
        assert_eq!(
            entry["body"], "Browser cannot open websites. Turned off.",
            "installed={installed}"
        );
        assert!(entry.get("secondary_action_ref").is_none());
        drop(permit);
        let (status, body) = internet_route(
            &app,
            &inbox,
            "/api/apps/inbox/actions",
            Some(json!({"action_id": RETRY})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (_, stopped) = internet_route(&app, &inbox, URL, None).await;
        assert_eq!(stopped["stop_pending"], false, "installed={installed}");
        assert!(BrowserExitPermit::admit(data).is_err());
    }
}

#[tokio::test]
async fn browser_exit_interrupted_stop_without_local_page_keeps_inbox_retry() {
    use crate::carrier::BrowserExitPermit;
    use elastos_runtime::capability::{token::TokenId, CapabilityStore};
    const URL: &str = "/api/apps/browser/internet";
    for abort in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let owner = passkey_authority(data);
        let inbox = app_token_for_authority(data, INBOX_CAPSULE_ID, &owner);
        let browser = app_token_for_authority(data, BROWSER_CAPSULE_ID, &owner);
        let store = Arc::new(CapabilityStore::new());
        let app = gateway_router(internet_test_state_with_store(data, store.clone()));
        internet_allow(&app, data, &browser, &inbox).await;
        let inbox = app_token_for_authority(data, INBOX_CAPSULE_ID, &owner);
        let (_, granted) = internet_route(&app, &inbox, URL, None).await;
        let id = TokenId::from_hex(granted["request"]["grant_id"].as_str().unwrap()).unwrap();
        assert!(!store.is_token_revoked(&id).await);
        let step = gateway_passkey_step_up::issue_passkey_step_up_token_for_test(
            data,
            &inbox,
            INBOX_CAPSULE_ID,
            "browser.internet.revoke",
            &granted["request"],
        )
        .unwrap();
        let permit = BrowserExitPermit::admit(data).unwrap();
        let stop = internet_route(
            &app,
            &inbox,
            URL,
            Some(json!({"action":"revoke","step_up_token":step})),
        );
        if abort {
            tokio::select! {
                _ = stop => panic!("Stop returned before drain"),
                () = permit.cancelled() => {}
            }
        } else {
            assert_eq!(stop.await.0, StatusCode::CONFLICT);
            assert!(store.is_token_revoked(&id).await);
        }
        assert!(BrowserExitPermit::admit(data).is_err());
        let (_, pending) = internet_route(&app, &inbox, URL, None).await;
        assert_eq!(pending["stop_pending"], true);
        let (status, _) =
            internet_route(&app, &browser, URL, Some(json!({"action":"request"}))).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (_, summary) = internet_route(&app, &inbox, "/api/apps/inbox/summary", None).await;
        let action = format!(
            "browser-internet-turn-off:{}",
            granted["request"]["grant_id"].as_str().unwrap()
        );
        assert!(summary["notifications"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["action_ref"]["action_id"] == action));
        drop(permit);
        let (_, pending) = internet_route(&app, &inbox, URL, None).await;
        assert_eq!(pending["stop_pending"], true, "cleanup still needs a retry");
        let (status, result) = internet_route(
            &app,
            &inbox,
            "/api/apps/inbox/actions",
            Some(json!({"action_id":action})),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{result}");
        assert_eq!(
            std::fs::read(data.join("browser-internet-token.json")).unwrap(),
            b"null"
        );
        assert!(store.is_token_revoked(&id).await);
        let (_, stopped) = internet_route(&app, &inbox, URL, None).await;
        assert_eq!(stopped["stop_pending"], false);
        let (_, fresh) =
            internet_route(&app, &browser, URL, Some(json!({"action":"request"}))).await;
        assert_eq!(fresh["status"], "requested");
    }
}

#[tokio::test]
async fn browser_exit_failed_off_write_keeps_stop_retryable_and_admission_closed() {
    use crate::carrier::BrowserExitPermit;
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let owner = passkey_authority(data);
    let inbox = app_token_for_authority(data, INBOX_CAPSULE_ID, &owner);
    let mut state = test_state(data);
    state.browser_internet = granted_browser_internet(data);
    let app = gateway_router(state);
    let (_, granted) = internet_route(&app, &inbox, "/api/apps/browser/internet", None).await;
    let step = gateway_passkey_step_up::issue_passkey_step_up_token_for_test(
        data,
        &inbox,
        INBOX_CAPSULE_ID,
        "browser.internet.revoke",
        &granted["request"],
    )
    .unwrap();
    let permit = BrowserExitPermit::admit(data).unwrap();
    let path = data.join("browser-exit-enabled.json");
    std::fs::create_dir(&path).unwrap();
    let (status, result) = internet_route(
        &app,
        &inbox,
        "/api/apps/browser/internet",
        Some(json!({"action":"revoke","step_up_token":step})),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{result}");
    assert!(permit.check().is_err());
    drop(permit);
    std::fs::remove_dir(&path).unwrap();
    assert!(BrowserExitPermit::admit(data).is_err());
    let (_, current) = internet_route(&app, &inbox, "/api/apps/browser/internet", None).await;
    assert_eq!(current, granted);
    let retry = app_token_for_authority(data, INBOX_CAPSULE_ID, &owner);
    internet_stop(&app, data, &retry).await;
    assert_eq!(std::fs::read(&path).unwrap(), b"false");
}

#[tokio::test]
async fn browser_exit_failed_allow_write_leaves_exit_off() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let owner = passkey_authority(data);
    let inbox = app_token_for_authority(data, INBOX_CAPSULE_ID, &owner);
    let browser = app_token_for_authority(data, BROWSER_CAPSULE_ID, &owner);
    let app = gateway_router(internet_test_state(data));
    let (_, pending) = internet_route(
        &app,
        &browser,
        "/api/apps/browser/internet",
        Some(json!({"action":"request"})),
    )
    .await;
    let step = gateway_passkey_step_up::issue_passkey_step_up_token_for_test(
        data,
        &inbox,
        INBOX_CAPSULE_ID,
        "browser.internet.grant",
        &pending["request"],
    )
    .unwrap();
    let path = data.join("browser-exit-enabled.json");
    // Fail the second write. Consent can be durable, but Exit must stay closed.
    std::fs::create_dir(&path).unwrap();
    let id = pending["request"]["request_id"].as_str().unwrap();
    let (status, _) = internet_route(
        &app,
        &inbox,
        "/api/apps/inbox/actions",
        Some(json!({"action_id":format!("browser-internet-allow:{id}"),"step_up_token":step})),
    )
    .await;
    assert_ne!(status, StatusCode::OK);
    let (_, current) = internet_route(&app, &inbox, "/api/apps/browser/internet", None).await;
    assert_eq!(current["status"], "granted");
    std::fs::remove_dir(&path).unwrap();
    assert!(crate::carrier::BrowserExitPermit::admit(data).is_err());
    let retry = app_token_for_authority(data, INBOX_CAPSULE_ID, &owner);
    internet_stop(&app, data, &retry).await;
    let allow = app_token_for_authority(data, INBOX_CAPSULE_ID, &owner);
    internet_allow(&app, data, &browser, &allow).await;
    crate::carrier::BrowserExitPermit::admit(data).unwrap();
}

#[tokio::test]
async fn browser_internet_stop_reports_failed_revoke_list_and_survives_restart() {
    use elastos_runtime::capability::{CapabilityManager, CapabilityStore};
    use elastos_runtime::primitives::{audit::AuditLog, metrics::MetricsManager};
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let browser = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &owner);
    let inbox = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &owner);
    let inbox_revoke = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &owner);
    let store_path = dir.path().join("fixture-capabilities");
    let store = Arc::new(
        CapabilityStore::with_persistence(&store_path)
            .await
            .unwrap(),
    );
    let manager = Arc::new(
        CapabilityManager::load_or_generate(
            &store_path,
            store,
            Arc::new(AuditLog::new()),
            Arc::new(MetricsManager::new()),
        )
        .unwrap(),
    );
    let mut state = internet_test_state(dir.path());
    state.browser_internet = Arc::new(BrowserInternetService::new(Some(manager)));
    let app = gateway_router(state);
    internet_allow(&app, dir.path(), &browser, &inbox).await;
    std::fs::create_dir(store_path.join("revoked_tokens")).unwrap();
    let (_, granted) =
        internet_route(&app, &inbox_revoke, "/api/apps/browser/internet", None).await;
    let step = gateway_passkey_step_up::issue_passkey_step_up_token_for_test(
        dir.path(),
        &inbox_revoke,
        INBOX_CAPSULE_ID,
        "browser.internet.revoke",
        &granted["request"],
    )
    .unwrap();
    let (status, result) = internet_route(
        &app,
        &inbox_revoke,
        "/api/apps/browser/internet",
        Some(json!({"action":"revoke","step_up_token":step})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["revoke_list"], "not_persisted");
    assert_eq!(result["status"], "revoked");
    assert_eq!(result["token_retired"], true);
    let record: Value =
        serde_json::from_slice(&std::fs::read(dir.path().join("browser-internet.json")).unwrap())
            .unwrap();
    assert_eq!(record["status"], "revoked");
    assert!(record.get("token").is_none());
    assert_eq!(
        std::fs::read(dir.path().join("browser-internet-token.json")).unwrap(),
        b"null"
    );
    std::fs::remove_dir(store_path.join("revoked_tokens")).unwrap();
    let (_, retry) = internet_route(
        &app,
        &inbox_revoke,
        "/api/apps/browser/internet",
        Some(json!({"action":"revoke"})),
    )
    .await;
    assert_eq!(retry["revoke_list"], "persisted");
    drop(app);
    let store = Arc::new(
        CapabilityStore::with_persistence(&store_path)
            .await
            .unwrap(),
    );
    let manager = Arc::new(
        CapabilityManager::load_or_generate(
            &store_path,
            store,
            Arc::new(AuditLog::new()),
            Arc::new(MetricsManager::new()),
        )
        .unwrap(),
    );
    let mut state = internet_test_state(dir.path());
    state.browser_internet = Arc::new(BrowserInternetService::new(Some(manager)));
    let app = gateway_router(state);
    let (status, _) = internet_route(
        &app,
        &browser,
        "/api/apps/browser/open",
        Some(json!({"url":"https://example.com/", "display_mode":"webrtc_remote_display", "guarantee_level":"mechanism_microvm"})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn browser_internet_unjoined_home_uses_runtime_authority() {
    use elastos_runtime::capability::{CapabilityManager, CapabilityStore};
    use elastos_runtime::primitives::{audit::AuditLog, metrics::MetricsManager};
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let browser = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &owner);
    let inbox = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &owner);
    let manager = Arc::new(CapabilityManager::new(
        Arc::new(CapabilityStore::new()),
        Arc::new(AuditLog::new()),
        Arc::new(MetricsManager::new()),
    ));
    let context = GatewayCollaborationContext {
        capability_manager: Some(manager),
        ..Default::default()
    };
    let mut state = test_state(dir.path());
    state.browser_internet = super::super::gateway_server::browser_internet_service(&context);
    let app = gateway_router(state.clone());
    internet_allow(&app, dir.path(), &browser, &inbox).await;
    let authority =
        runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &browser);
    assert!(
        gateway_browser_internet::effect_for_authority(&state, &authority, false)
            .await
            .unwrap()
            .fence
            .enter()
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn browser_internet_ungranted_http_and_chain_read_are_refused_at_gateway() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let browser = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &owner);
    let app = gateway_router(internet_test_state(dir.path()));
    let (status, body) = internet_route(
        &app,
        &browser,
        "/api/provider/net/http",
        Some(json!({"url":"https://example.com/","method":"GET"})),
    )
    .await;
    assert_eq!(status, StatusCode::GONE, "{body}");
    let (status, body) =
        browser_eth_call(app, &browser, "0x1111111111111111111111111111111111111111").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
}

#[tokio::test]
async fn browser_internet_guest_instances_cannot_exhaust_owner_capacity() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let guest = passkey_authority_with_name_role(
        dir.path(),
        Some("Guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let browser = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &owner);
    let inbox = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &owner);
    let state = internet_test_state(dir.path());
    let app = gateway_router(state.clone());
    internet_allow(&app, dir.path(), &browser, &inbox).await;
    for _ in 0..256 {
        let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &guest);
        let authority =
            runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &token);
        assert!(
            gateway_browser_internet::effect_for_authority(&state, &authority, false)
                .await
                .is_ok()
        );
    }
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &guest);
    let authority = runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &token);
    assert!(
        gateway_browser_internet::effect_for_authority(&state, &authority, false)
            .await
            .is_err()
    );
    let authority =
        runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &browser);
    assert!(
        gateway_browser_internet::effect_for_authority(&state, &authority, false)
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn review559_legacy_net_routes_are_gone_with_or_without_a_grant() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let browser = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &owner);
    let inbox = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &owner);
    let app = gateway_router(internet_test_state(dir.path()));
    for granted in [false, true] {
        if granted {
            internet_allow(&app, dir.path(), &browser, &inbox).await;
        }
        for operation in ["http", "connect", "resolve", "stream"] {
            let (status, _) = internet_route(&app, &browser, &format!("/api/provider/net/{operation}"), Some(json!({"url":"https://example.com/", "target":"tls://example.com:443", "host":"example.com"}))).await;
            assert_eq!(status, StatusCode::GONE, "{operation} grant={granted}");
        }
    }
}

#[tokio::test]
async fn browser_internet_decisions_stay_in_inbox_as_read_history() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let browser = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let inbox = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &authority);
    let inbox_revoke = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &authority);
    let app = gateway_router(internet_test_state(dir.path()));
    let (_, pending) = internet_route(
        &app,
        &browser,
        "/api/apps/browser/internet",
        Some(json!({"action":"request"})),
    )
    .await;
    let (_, summary) = internet_route(&app, &inbox, "/api/apps/inbox/summary", None).await;
    let entry = summary["notifications"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["kind"] == "browser_internet_request")
        .unwrap();
    let notification_id = entry["id"].clone();
    assert_eq!(entry["title"], "Let Browser open websites?");
    assert_eq!(entry["body"], "Browser opens websites from this computer, or through another connection you chose in Browser settings. Websites can see the address they are opened from. You can turn this off at any time here in Inbox.");
    // The question stands in Browser's window. It waits there and is no news.
    assert_eq!(entry["asked_in"], "browser");
    assert_eq!(entry["read"], false);
    assert_eq!(summary["notifications"]["unread_count"], 0);
    assert_eq!(summary["notifications"]["attention_count"], 0);
    let action = format!(
        "browser-internet-deny:{}",
        pending["request"]["request_id"].as_str().unwrap()
    );
    let (status, _) = internet_route(
        &app,
        &inbox,
        "/api/apps/inbox/actions",
        Some(json!({"action_id":action})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    for expected in ["refused", "granted", "revoked"] {
        if expected == "granted" {
            internet_allow(&app, dir.path(), &browser, &inbox).await;
        }
        if expected == "revoked" {
            let (status, _) = internet_route(
                &app,
                &inbox_revoke,
                "/api/apps/browser/internet",
                Some(json!({"action":"revoke"})),
            )
            .await;
            assert_ne!(status, StatusCode::OK);
            internet_stop(&app, dir.path(), &inbox_revoke).await;
        }
        let record: Value = serde_json::from_slice(
            &std::fs::read(dir.path().join("browser-internet.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(record["status"], expected);
        let (_, summary) = internet_route(&app, &inbox, "/api/apps/inbox/summary", None).await;
        let entries = summary["notifications"]["entries"].as_array().unwrap();
        let entry = entries
            .iter()
            .find(|e| e["kind"] == "browser_internet_decision")
            .expect("decided Browser permission stays in Inbox");
        assert_eq!(
            entry["id"], notification_id,
            "the selected request keeps its identity after the answer"
        );
        assert_eq!(entry["read"], true);
        assert_eq!(entry["asked_in"], Value::Null, "a decision stays in Inbox");
        assert_eq!(entry["severity"], "info");
        assert_eq!(entry["created_at"], record["at"]);
        assert!(entry["action_ref"]["action_id"]
            .as_str()
            .unwrap()
            .starts_with("browser-internet-"));
        let body = entry["body"].as_str().unwrap();
        assert_eq!(
            body,
            match expected {
                "granted" => "Browser can open websites. Allowed with your passkey.",
                "refused" => "Browser cannot open websites. Not allowed.",
                _ => "Browser cannot open websites. Turned off.",
            }
        );
        assert_eq!(summary["notifications"]["unread_count"], 0);
        assert_eq!(summary["notifications"]["attention_count"], 0);
        assert!(!entries
            .iter()
            .any(|e| e["kind"] == "browser_internet_request"));
    }
}

#[tokio::test]
async fn browser_internet_summary_never_creates_or_renews_a_request() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let browser = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let inbox = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &authority);
    let app = gateway_router(internet_test_state(dir.path()));
    let (_, fresh) = internet_route(&app, &browser, "/api/apps/browser/internet", None).await;
    assert_eq!(fresh["status"], "off", "restoring a window is read-only");
    assert!(!dir.path().join("browser-internet.json").exists());
    let (_, pending) = internet_route(
        &app,
        &browser,
        "/api/apps/browser/internet",
        Some(json!({"action":"request"})),
    )
    .await;
    assert_eq!(pending["status"], "requested");
    let path = dir.path().join("browser-internet.json");
    let mut record: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    record["expires_at"] = json!(0);
    std::fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
    let (_, expired) = internet_route(&app, &browser, "/api/apps/browser/internet", None).await;
    assert_eq!(expired["status"], "requested");
    assert_eq!(expired["request"], Value::Null);
    let (_, summary) = internet_route(&app, &inbox, "/api/apps/inbox/summary", None).await;
    assert_eq!(summary["notifications"]["unread_count"], 0);
    assert_eq!(
        serde_json::from_slice::<Value>(&std::fs::read(path).unwrap()).unwrap(),
        record
    );
}

#[tokio::test]
async fn browser_internet_expired_request_keeps_inbox_allow_with_fresh_passkey() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let browser = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &owner);
    let inbox = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &owner);
    let app = gateway_router(internet_test_state(dir.path()));
    let (_, pending) = internet_route(
        &app,
        &browser,
        "/api/apps/browser/internet",
        Some(json!({"action":"request"})),
    )
    .await;
    let old_step = gateway_passkey_step_up::issue_passkey_step_up_token_for_test(
        dir.path(),
        &inbox,
        INBOX_CAPSULE_ID,
        "browser.internet.grant",
        &pending["request"],
    )
    .unwrap();
    let path = dir.path().join("browser-internet.json");
    let mut record: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    record["expires_at"] = json!(0);
    std::fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
    let (_, summary) = internet_route(&app, &inbox, "/api/apps/inbox/summary", None).await;
    let entry = summary["notifications"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == "browser-internet:permission")
        .expect("expired Browser request keeps an Allow entry in Inbox");
    assert_eq!(entry["kind"], "browser_internet_decision");
    assert_eq!(entry["action_ref"]["action_id"], "browser-internet-request");
    assert_eq!(summary["notifications"]["unread_count"], 0);
    assert_eq!(
        serde_json::from_slice::<Value>(&std::fs::read(&path).unwrap()).unwrap(),
        record,
        "reading Inbox does not renew the request"
    );
    let old_action = format!(
        "browser-internet-allow:{}",
        pending["request"]["request_id"].as_str().unwrap()
    );
    let (status, _) = internet_route(
        &app,
        &inbox,
        "/api/apps/inbox/actions",
        Some(json!({"action_id":old_action,"step_up_token":old_step})),
    )
    .await;
    assert_ne!(status, StatusCode::OK, "expiry still blocks the old Allow");
    let (_, fresh) = internet_route(
        &app,
        &inbox,
        "/api/apps/browser/internet",
        Some(json!({"action":"request"})),
    )
    .await;
    assert_ne!(
        fresh["request"]["request_id"],
        pending["request"]["request_id"]
    );
    let action = format!(
        "browser-internet-allow:{}",
        fresh["request"]["request_id"].as_str().unwrap()
    );
    let (status, _) = internet_route(
        &app,
        &inbox,
        "/api/apps/inbox/actions",
        Some(json!({"action_id":action})),
    )
    .await;
    assert_ne!(
        status,
        StatusCode::OK,
        "fresh Allow still requires a passkey"
    );
    let step = gateway_passkey_step_up::issue_passkey_step_up_token_for_test(
        dir.path(),
        &inbox,
        INBOX_CAPSULE_ID,
        "browser.internet.grant",
        &fresh["request"],
    )
    .unwrap();
    let (status, result) = internet_route(
        &app,
        &inbox,
        "/api/apps/inbox/actions",
        Some(json!({"action_id":action,"step_up_token":step})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
}

#[tokio::test]
async fn browser_internet_grant_identifies_the_answered_request_for_continuation() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let browser = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &authority);
    let inbox = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &authority);
    let app = gateway_router(internet_test_state(dir.path()));
    let (_, pending) = internet_route(
        &app,
        &browser,
        "/api/apps/browser/internet",
        Some(json!({"action":"request"})),
    )
    .await;
    internet_allow(&app, dir.path(), &browser, &inbox).await;
    let (_, granted) = internet_route(&app, &browser, "/api/apps/browser/internet", None).await;
    assert_eq!(granted["status"], "granted");
    assert_eq!(granted["request_id"], pending["request"]["request_id"]);
    let path = dir.path().join("browser-internet.json");
    let mut legacy: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    legacy.as_object_mut().unwrap().remove("request_id");
    std::fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
    let (_, older_grant) = internet_route(&app, &browser, "/api/apps/browser/internet", None).await;
    assert_eq!(
        older_grant["status"], "granted",
        "existing grants remain valid"
    );
    assert_eq!(older_grant["request_id"], Value::Null);
}

#[tokio::test]
async fn browser_internet_inbox_manages_exact_grant_and_optional_app() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let browser = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &owner);
    let inbox = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &owner);
    let system = app_token_for_authority(dir.path(), SYSTEM_CAPSULE_ID, &owner);
    let state = internet_test_state(dir.path());
    let app = gateway_router(state.clone());
    internet_allow(&app, dir.path(), &browser, &inbox).await;
    let (_, summary) = internet_route(&app, &inbox, "/api/apps/inbox/summary", None).await;
    let entry = summary["notifications"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == "browser-internet:permission")
        .unwrap();
    let action = entry["action_ref"]["action_id"]
        .as_str()
        .expect("active grant has Turn Off")
        .to_string();
    assert!(action.starts_with("browser-internet-turn-off:"));
    let (_, granted) = internet_route(&app, &inbox, "/api/apps/browser/internet", None).await;
    for actor in [&browser, &system] {
        let step = gateway_passkey_step_up::issue_passkey_step_up_token_for_test(
            dir.path(),
            actor,
            if actor == &browser {
                BROWSER_CAPSULE_ID
            } else {
                SYSTEM_CAPSULE_ID
            },
            "browser.internet.revoke",
            &granted["request"],
        )
        .unwrap();
        let (status, _) = internet_route(
            &app,
            actor,
            "/api/apps/browser/internet",
            Some(json!({"action":"revoke","step_up_token":step})),
        )
        .await;
        assert_ne!(status, StatusCode::OK, "only Inbox may revoke");
    }
    let (status, _) = internet_route(
        &app,
        &inbox,
        "/api/apps/inbox/actions",
        Some(json!({"action_id":action})),
    )
    .await;
    assert_ne!(status, StatusCode::OK, "Turn Off requires passkey");
    let step = gateway_passkey_step_up::issue_passkey_step_up_token_for_test(
        dir.path(),
        &inbox,
        INBOX_CAPSULE_ID,
        "browser.internet.revoke",
        &granted["request"],
    )
    .unwrap();
    let (status, _) = internet_route(
        &app,
        &inbox,
        "/api/apps/inbox/actions",
        Some(json!({"action_id":"browser-internet-turn-off:stale","step_up_token":step})),
    )
    .await;
    assert_ne!(status, StatusCode::OK, "stale grant cannot revoke");
    let (status, result) = internet_route(
        &app,
        &inbox,
        "/api/apps/inbox/actions",
        Some(json!({"action_id":action,"step_up_token":step})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    let (_, off) = internet_route(&app, &inbox, "/api/apps/inbox/summary", None).await;
    let entry = off["notifications"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == "browser-internet:permission")
        .unwrap();
    assert_eq!(entry["body"], "Browser cannot open websites. Turned off.");
    assert_eq!(entry["action_ref"]["action_id"], "browser-internet-request");
    assert_eq!(off["notifications"]["unread_count"], 0);
    internet_allow(&app, dir.path(), &inbox, &inbox).await;
    // Removing the optional app hides the retained record without changing it.
    std::fs::rename(
        dir.path().join("capsules/browser"),
        dir.path().join("uninstalled-browser"),
    )
    .unwrap();
    let (_, absent) = internet_route(&app, &inbox, "/api/apps/inbox/summary", None).await;
    assert!(!absent["notifications"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| e["id"] == "browser-internet:permission"));
}

#[tokio::test]
async fn browser_home_renewal_keeps_launch_page_and_close_binding() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let state = browser_engine_attached_test_state(dir.path()).await;
    write_test_wasm_entrypoint(dir.path(), BROWSER_CAPSULE_ID);
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let _runtime = start_fake_runtime(dir.path(), bus, "browser").await;
    crate::setup::release_closure_tests::install_this_program(dir.path());
    crate::setup::release_closure_tests::sign_installed_route_capsules(
        dir.path(),
        &[BROWSER_CAPSULE_ID],
    );
    let home = app_token_for_authority(dir.path(), HOME_CAPSULE_ID, &authority);
    let browser_instance = "browser:0123456789abcdef0123456789abcdef";
    // Browser launches use a supported host explicitly; this test runs on Linux x86-64 too.
    let launch_app = Router::new()
        .route(
            "/api/apps/home/launch",
            axum::routing::post(|state, headers, input| async move {
                home_launch(state, headers, input, "darwin-arm64").await
            }),
        )
        .with_state(state.clone());
    let app = gateway_router(state);
    async fn launch(app: &Router, home: &str, previous: Option<&str>) -> String {
        let mut request = test_browser_request("localhost:61180", "http://localhost:61180")
            .method("POST")
            .uri("/api/apps/home/launch")
            .header("x-elastos-home-token", home)
            .header(CONTENT_TYPE, "application/json");
        if let Some(previous) = previous {
            request = request.header("x-elastos-browser-renew-token", previous);
        }
        let response = app
            .clone()
            .oneshot(
                request
                    .body(Body::from(json!({"target":"browser"}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 32768)
            .await
            .unwrap();
        assert_eq!(
            status,
            StatusCode::OK,
            "{}",
            String::from_utf8_lossy(&bytes)
        );
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["launch_status"], "launched", "{body}");
        body["app_token"].as_str().unwrap().to_string()
    }
    let owner_token = launch(&launch_app, &home, None).await;
    let opened = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", &owner_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "url": "glidefinance.io",
                        "reason": "Browser refresh recovery",
                        "browser_instance": browser_instance,
                        "viewport": {"width": 900, "height": 520},
                        "display_mode": "webrtc_remote_display",
                        "guarantee_level": "mechanism_microvm"
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let opened_status = opened.status();
    let opened_body = axum::body::to_bytes(opened.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(
        opened_status,
        StatusCode::OK,
        "Browser open failed: {}",
        String::from_utf8_lossy(&opened_body)
    );
    let opened: serde_json::Value = serde_json::from_slice(&opened_body).unwrap();
    let page_id = opened["engine_page"]["page_id"].as_str().unwrap();
    let cleanup_id = browser_cleanup_id(&opened);

    let refreshed_token = launch(&launch_app, &home, Some(&owner_token)).await;
    assert_ne!(
        owner_token, refreshed_token,
        "the credential changes even within the same second"
    );
    let launch_id = |token: &str| {
        runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, token)
            .verified_context()
            .launch_id()
            .to_string()
    };
    assert_eq!(
        launch_id(&owner_token),
        launch_id(&refreshed_token),
        "renewal preserves the page, Internet-use and cleanup owner"
    );
    for (method, suffix, body) in [
        ("GET", "status", None),
        ("POST", "heartbeat", Some(json!({}))),
    ] {
        let response = app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .method(method)
                    .uri(format!("/api/apps/browser/pages/{page_id}/{suffix}"))
                    .header("x-elastos-home-token", &refreshed_token)
                    .header(CONTENT_TYPE, "application/json")
                    .body(body.map_or_else(Body::empty, |value| Body::from(value.to_string())))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "renewed {suffix}");
    }
    let foreign_token = launch(&launch_app, &home, None).await;
    let foreign = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/browser/summary?browser_instance=browser%3Afedcba9876543210fedcba9876543210")
                .header("x-elastos-home-token", foreign_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(foreign.status(), StatusCode::OK);
    let foreign: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(foreign.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(foreign["sessions"]["recoverable_page"].is_null());

    let summary = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri(format!(
                    "/api/apps/browser/summary?browser_instance={browser_instance}"
                ))
                .header("x-elastos-home-token", refreshed_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(summary.status(), StatusCode::OK);
    let summary: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(summary.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(summary["sessions"]["recoverable_page"]["state"], "active");
    assert_eq!(summary["sessions"]["recoverable_page"]["page_id"], page_id);
    assert_eq!(
        summary["sessions"]["recoverable_page"]["cleanup"]["id"],
        cleanup_id
    );

    let wrong_instance_close = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                .header("x-elastos-home-token", refreshed_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body_with_instance(
                    cleanup_id,
                    Some("browser:fedcba9876543210fedcba9876543210"),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(wrong_instance_close.status(), StatusCode::NOT_FOUND);
    assert_eq!(browser_page_session_count(dir.path()).await, 1);

    let close = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/browser/pages/{page_id}/close"))
                .header("x-elastos-home-token", refreshed_token)
                .header(CONTENT_TYPE, "application/json")
                .body(browser_close_body_with_instance(
                    cleanup_id,
                    Some(browser_instance),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(close.status(), StatusCode::OK);
    let close: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(close.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(close["browser_instance"], browser_instance);
    assert_eq!(browser_page_session_count(dir.path()).await, 0);
    assert_eq!(browser_engine_cleanup_obligation_count(dir.path()).await, 0);
    assert_eq!(browser_stream_cleanup_obligation_count(dir.path()).await, 0);
}

/// After readiness the Engine is asked nothing until launch. A program changed
/// in that gap, or one that lost its right to run with the same bytes, is
/// refused, and the Engine never receives the launch message.
async fn local_launch_refuses_after_readiness(tool: &str, tamper: fn(&std::path::Path)) {
    local_launch_refuses_at("open_stream", tool, tamper).await;
}

#[tokio::test]
async fn local_open_names_the_tool_refused_before_or_after_the_image_probe() {
    // The mock id differs from the configured one, so a second lookup
    // cannot recover a refusal lost by the adapter.
    for during in ["status", "readiness"] {
        local_launch_refuses_at(during, "turnserver", |data| {
            std::fs::write(data.join("bin/turnserver"), b"changed").unwrap();
        })
        .await;
    }
}

async fn local_launch_refuses_at(during: &'static str, tool: &str, tamper: fn(&std::path::Path)) {
    struct TamperOnStream {
        during: &'static str,
        data: std::path::PathBuf,
        stream_id: String,
        tamper: fn(&std::path::Path),
    }
    #[async_trait::async_trait]
    impl Provider for TamperOnStream {
        fn name(&self) -> &'static str {
            "mock-attached-exit"
        }
        fn schemes(&self) -> Vec<&'static str> {
            vec!["exit"]
        }
        async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
            Err(ProviderError::Provider("raw only".into()))
        }
        async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
            if request["op"] == self.during {
                (self.tamper)(&self.data);
            }
            MockAttachedExitProvider {
                relay_ipc_path: None,
                stream_id: self.stream_id.clone(),
            }
            .send_raw(request)
            .await
        }
    }
    struct RecordingEngine {
        data: std::path::PathBuf,
        during: &'static str,
        tamper: fn(&std::path::Path),
        calls: Arc<TokioMutex<Vec<Value>>>,
    }
    #[async_trait::async_trait]
    impl Provider for RecordingEngine {
        fn name(&self) -> &'static str {
            "mock-browser-engine"
        }
        fn schemes(&self) -> Vec<&'static str> {
            vec!["browser-engine"]
        }
        async fn handle(
            &self,
            request: ResourceRequest,
        ) -> Result<ResourceResponse, ProviderError> {
            MockBrowserEngineProvider.handle(request).await
        }
        async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
            self.calls.lock().await.push(request.clone());
            if request["op"] == self.during {
                (self.tamper)(&self.data);
            }
            MockBrowserEngineProvider.send_raw(request).await
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &owner);
    let authority = runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &token);
    unpack_python3(dir.path());
    let state = browser_engine_attached_test_state(dir.path()).await;
    if tool == "python3" {
        // Home remembers a file only after it has been at rest.
        tokio::time::sleep(std::time::Duration::from_millis(3100)).await;
    }
    let registry = state.provider_registry.as_ref().unwrap().clone();
    registry.unregister_sub_provider("exit").await.unwrap();
    registry
        .register_sub_provider(
            "exit",
            Arc::new(TamperOnStream {
                during,
                data: dir.path().to_path_buf(),
                stream_id: mock_attached_stream_id(dir.path()),
                tamper,
            }),
        )
        .await
        .unwrap();
    let calls = Arc::new(TokioMutex::new(Vec::new()));
    registry
        .unregister_sub_provider("browser-engine")
        .await
        .unwrap();
    registry
        .register_sub_provider(
            "browser-engine",
            Arc::new(RecordingEngine {
                data: dir.path().to_path_buf(),
                during,
                tamper,
                calls: calls.clone(),
            }),
        )
        .await
        .unwrap();
    let input = serde_json::from_value(json!({
        "url": "https://example.com/",
        "adapter_id": "mock-browser-engine",
        "display_mode": "webrtc_remote_display",
        "guarantee_level": "mechanism_microvm"
    }))
    .unwrap();
    let platform = crate::setup::detect_platform();
    let failure = super::super::gateway_browser::execute_browser_open(
        &state,
        authority.home_launch_context(),
        authority,
        input,
        Some(token),
        Some("null".into()),
        &platform,
    )
    .await
    .unwrap_err();
    let body = failure.status_value();
    assert_eq!(body["code"], "browser_host_setup_required", "{body}");
    let expected = if crate::setup::browser_available(&platform) {
        format!("A part of Browser was changed or is damaged: {tool}. Open Browser again, and Home fetches this part anew. If this message stays, close Home, run: elastos setup, then start Home.")
    } else {
        let setup = if cfg!(target_os = "linux") {
            "elastos setup --browser"
        } else {
            "elastos setup"
        };
        format!("A part of Browser was changed or is damaged: {tool}. Home does not fetch it for the Browser Engine that is chosen here. Close Home, remove config/browser-engine-adapter.json from its folder, run: {setup}, then start Home.")
    };
    assert_eq!(body["message"], expected, "{body}");
    let calls = calls.lock().await;
    if during == "status" {
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["op"], "status");
    } else {
        assert!(
            calls.iter().any(|call| call["op"] == "readiness"),
            "the Engine was not asked whether it is ready: {calls:?}"
        );
        if during == "readiness" {
            assert_eq!(calls.len(), 2);
            assert_eq!(calls[0]["op"], "status");
            assert_eq!(calls[1]["op"], "readiness");
        }
    }
    assert!(
        calls.iter().all(|call| call["op"] != "launch"),
        "the Engine received the launch message: {calls:?}"
    );
}

/// After readiness the Engine is asked nothing until launch. A program changed
/// in that gap is refused, and the Engine never receives the launch message.
#[tokio::test]
async fn local_launch_refuses_a_program_changed_after_readiness() {
    local_launch_refuses_after_readiness("turnserver", |data| {
        std::fs::write(data.join("bin/turnserver"), b"changed").unwrap();
    })
    .await;
}

/// The same for a file that a program loads, also when its size and its time of
/// writing are put back: what this opening read earlier says nothing about it.
#[tokio::test]
async fn local_launch_refuses_a_file_beside_a_program_changed_after_readiness() {
    local_launch_refuses_after_readiness("python3", |data| {
        let part = data.join("libexec/python3/lib/part");
        let before = std::fs::metadata(&part).unwrap().modified().unwrap();
        std::fs::write(&part, b"PART").unwrap();
        let file = std::fs::File::options().write(true).open(&part).unwrap();
        file.set_modified(before).unwrap();
    })
    .await;
}

/// Python as its package unpacks: a program and one file that it loads. Returns
/// both. The state of the test then signs this row with the others.
fn unpack_python3(data: &std::path::Path) -> [std::path::PathBuf; 2] {
    let files: &[(&str, &[u8])] = &[("bin/python3", b"python3"), ("lib/part", b"part")];
    let mut row = crate::setup::unpack_browser_tool(data, "python3", files);
    // The release records a package by its CID, and so does the note beside it.
    let cid = crate::installed_release::tests::raw_cid(b"python3");
    std::fs::write(data.join("libexec/python3/.elastos-cid"), &cid).unwrap();
    row["cid"] = json!(cid);
    let platform = crate::setup::detect_platform();
    let list = json!({"external": {"python3": {"platforms": {platform: row}}}, "profiles": {}});
    std::fs::write(data.join("components.json"), list.to_string()).unwrap();
    [0, 1].map(|at| data.join("libexec/python3").join(files[at].0))
}

async fn open_own_browser(
    state: &GatewayState,
    owner: &TestPasskeyAuthority,
    adapter_id: Option<&str>,
) -> Result<Value, Value> {
    let data = &state.data_dir;
    let token = app_token_for_authority(data, BROWSER_CAPSULE_ID, owner);
    let authority = runtime_wallet_authority_for_app_token(data, BROWSER_CAPSULE_ID, &token);
    let input = json!({"url": "https://example.com/", "adapter_id": adapter_id,
        "display_mode": "webrtc_remote_display", "guarantee_level": "mechanism_microvm"});
    super::super::gateway_browser::execute_browser_open(
        state,
        authority.home_launch_context(),
        authority,
        serde_json::from_value(input).unwrap(),
        Some(token),
        Some("null".into()),
        &crate::setup::detect_platform(),
    )
    .await
    .map_err(|failure| failure.status_value())
}

/// One opening looks at Browser's tools several times: before their repair, before
/// the Engine is asked, after its image is there and before the launch. It reads
/// their files, about 300 MB, once.
#[tokio::test]
async fn one_opening_of_browser_reads_the_files_of_its_tools_once() {
    if !crate::setup::browser_available(&crate::setup::detect_platform()) {
        return; // No Engine of its own, so nothing of it is read.
    }
    let dir = tempfile::tempdir().unwrap();
    let files = unpack_python3(dir.path());
    let owner = passkey_authority(dir.path());
    let state = browser_engine_attached_test_state(dir.path()).await;
    // Home trusts what it has read only for files that have been at rest.
    tokio::time::sleep(std::time::Duration::from_millis(3100)).await;
    let read = || {
        files
            .each_ref()
            .map(|file| crate::setup::browser_file_times_read(file))
    };
    let before = read();
    open_own_browser(&state, &owner, None).await.unwrap();
    assert_eq!(read(), before.map(|times| times + 1));
}

/// Opening Browser from Home (`home_launch`) through its first page launch is
/// one opening: Home reads each unpacked tool file once across both steps.
#[tokio::test]
async fn opening_browser_from_home_through_its_first_page_reads_tools_once() {
    let platform = crate::setup::detect_platform();
    if !crate::setup::browser_available(&platform) {
        return; // No Engine of its own, so nothing of it is read.
    }
    let dir = tempfile::tempdir().unwrap();
    let files = unpack_python3(dir.path());
    let owner = passkey_authority(dir.path());
    let state = browser_engine_attached_test_state(dir.path()).await;
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let _runtime = start_fake_runtime(dir.path(), bus, "browser").await;
    crate::setup::release_closure_tests::sign_installed_route_capsules(
        dir.path(),
        &[BROWSER_CAPSULE_ID],
    );
    // Home trusts what it has read only for files that have been at rest.
    tokio::time::sleep(std::time::Duration::from_millis(3100)).await;
    let read = || {
        files
            .each_ref()
            .map(|file| crate::setup::browser_file_times_read(file))
    };
    let before = read();
    let home_token = app_token_for_authority(dir.path(), HOME_CAPSULE_ID, &owner);
    let launch_platform = platform.clone();
    let launch_app = Router::new()
        .route(
            "/api/apps/home/launch",
            axum::routing::post(move |state, headers, input| {
                let launch_platform = launch_platform.clone();
                async move { home_launch(state, headers, input, &launch_platform).await }
            }),
        )
        .with_state(state.clone());
    let response = launch_app
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .method("POST")
                .uri("/api/apps/home/launch")
                .header("x-elastos-home-token", home_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"target": BROWSER_CAPSULE_ID}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 32768)
        .await
        .unwrap();
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    open_own_browser(&state, &owner, None).await.unwrap();
    assert_eq!(read(), before.map(|times| times + 1));
}

/// The Engine starts only together with Home. When it did not, because a tool was
/// refused then, its route is missing and refreshing Browser never helps. The
/// person reads that Home has to start again.
#[tokio::test]
async fn an_opening_without_the_engine_route_asks_for_a_new_start_of_home() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let state = browser_engine_attached_test_state(dir.path()).await;
    let registry = state.provider_registry.as_ref().unwrap();
    registry
        .unregister_sub_provider("browser-engine")
        .await
        .unwrap();
    let own = crate::setup::browser_available(&crate::setup::detect_platform());
    for adapter in [None, Some("browser-vm-product")] {
        let body = open_own_browser(&state, &owner, adapter).await.unwrap_err();
        if own {
            assert_eq!(body["code"], "browser_host_setup_required", "{body}");
            assert_eq!(
                body["message"],
                "Browser did not start together with Home. Its parts are in order now. Close Home, start it again, then open Browser."
            );
        } else {
            assert_eq!(body["code"], "provider_error", "{body}");
        }
    }
    // An Engine that is not this Home's own keeps its answer.
    let body = open_own_browser(&state, &owner, Some("other"))
        .await
        .unwrap_err();
    assert_eq!(body["code"], "provider_error", "{body}");
}

/// What the person reads must be possible. Home fetches a changed tool at the next
/// opening only for an Engine that it starts itself.
#[tokio::test]
async fn a_changed_tool_promises_a_repair_only_where_opening_browser_repairs() {
    if !crate::setup::browser_available(&crate::setup::detect_platform()) {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let [_, part] = unpack_python3(dir.path());
    let owner = passkey_authority(dir.path());
    let state = browser_engine_attached_test_state(dir.path()).await;
    std::fs::write(&part, b"PART").unwrap();
    let config = dir.path().join("config/browser-engine-adapter.json");
    let own: Value = serde_json::from_slice(&std::fs::read(&config).unwrap()).unwrap();

    // The owner's name for this Home's own Engine. This opening tried to fetch.
    let body = open_own_browser(&state, &owner, Some("fixture-engine"))
        .await
        .unwrap_err();
    assert_eq!(
        body["message"],
        "A part of Browser was changed or is damaged: python3. Home could not fetch it again. Check that this computer is online and has free space, then open Browser again.",
        "{body}"
    );

    // An Engine in another computer is no program of this release: a signed Home
    // refuses that choice itself, whatever the tools are.
    let mut remote = own.clone();
    remote["adapters"][0]["supervisor"]["env"]["ELASTOS_BROWSER_VM_CONTROL_LAUNCHER"] =
        json!(dir.path().join("bin/browser-vm-remote-vz-launcher"));
    std::fs::write(&config, remote.to_string()).unwrap();
    for adapter in [None, Some("browser-vm-product"), Some("fixture-engine")] {
        let body = open_own_browser(&state, &owner, adapter).await.unwrap_err();
        assert_eq!(
            body["message"],
            "Browser is set to start a program that is not part of this Home's release. Close Home, run: elastos setup. Then start Home again.",
            "{body}"
        );
    }

    // A kind of Engine that Home does not start any more: neither the next opening
    // nor setup fetches for it.
    let mut retired = own;
    retired["adapters"][0]["kind"] = json!("chromium_container");
    std::fs::write(&config, retired.to_string()).unwrap();
    let body = open_own_browser(&state, &owner, None).await.unwrap_err();
    let setup = if cfg!(target_os = "linux") {
        "elastos setup --browser"
    } else {
        "elastos setup"
    };
    assert_eq!(
        body["message"],
        format!("A part of Browser was changed or is damaged: python3. Home does not fetch it for the Browser Engine that is chosen here. Close Home, remove config/browser-engine-adapter.json from its folder, run: {setup}, then start Home."),
        "{body}"
    );
}

fn session_browser_tokens(
    data: &std::path::Path,
    owner: &TestPasskeyAuthority,
) -> (AuthSessionGrantV1, String, String, String) {
    let now = now_ts();
    let grant = AuthSessionGrantV1 {
        schema: AuthSessionGrantV1::SCHEMA.to_string(),
        grant_id: format!("grant:{}", uuid_like_token()),
        session_id: format!("auth:{}", uuid_like_token()),
        principal_did: None,
        principal_id: owner.principal_id.clone(),
        proof_binding_id: owner.proof_binding_id.clone(),
        issued_at: now,
        expires_at: now + 3600,
        apps: vec![
            HOME_CAPSULE_ID.to_string(),
            BROWSER_CAPSULE_ID.to_string(),
            INBOX_CAPSULE_ID.to_string(),
        ],
    };
    crate::auth::store_session_grant(data, grant.clone()).unwrap();
    let home = issue_home_launch_token_for_auth_grant(data, HOME_CAPSULE_ID, &grant).unwrap();
    let browser = issue_home_launch_token_for_auth_grant(data, BROWSER_CAPSULE_ID, &grant).unwrap();
    let inbox = issue_home_launch_token_for_auth_grant(data, INBOX_CAPSULE_ID, &grant).unwrap();
    (grant, home, browser, inbox)
}

async fn sign_out_home(app: &Router, home: &str) -> StatusCode {
    app.clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .method("POST")
                .uri("/api/auth/sessions/sign-out")
                .header("x-elastos-home-token", home)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap()
        .status()
}

#[tokio::test]
async fn browser_page_stream_ends_when_that_session_signs_out() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let (_first, home, browser, inbox) = session_browser_tokens(dir.path(), &owner);
    let (_second, _other_home, other_browser, _other_inbox) =
        session_browser_tokens(dir.path(), &owner);
    let state = internet_test_state(dir.path());
    let app = gateway_router(state.clone());
    internet_allow(&app, dir.path(), &browser, &inbox).await;
    let first = runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &browser);
    let second =
        runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &other_browser);
    let first_effect = gateway_browser_internet::effect_for_authority(&state, &first, false)
        .await
        .unwrap();
    let second_effect = gateway_browser_internet::effect_for_authority(&state, &second, false)
        .await
        .unwrap();
    assert!(!*first_effect.cancelled.borrow());
    assert!(!*second_effect.cancelled.borrow());

    assert_eq!(sign_out_home(&app, &home).await, StatusCode::OK);
    assert!(
        *first_effect.cancelled.borrow(),
        "Browser stream of the signed-out session stayed open"
    );
    assert!(
        !*second_effect.cancelled.borrow(),
        "sign-out closed another session's Browser stream"
    );
    assert!(first_effect.fence.enter().await.is_err());
    assert!(second_effect.fence.enter().await.is_ok());
}

#[tokio::test]
async fn browser_page_stream_ends_when_that_session_is_revoked() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let (grant, home, browser, inbox) = session_browser_tokens(dir.path(), &owner);
    let state = internet_test_state(dir.path());
    let app = gateway_router(state.clone());
    internet_allow(&app, dir.path(), &browser, &inbox).await;
    let authority =
        runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &browser);
    let effect = gateway_browser_internet::effect_for_authority(&state, &authority, false)
        .await
        .unwrap();
    let revoked = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .method("POST")
                .uri(format!("/api/auth/sessions/{}/revoke", grant.session_id))
                .header("x-elastos-home-token", &home)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(revoked.status(), StatusCode::OK);
    assert!(
        *effect.cancelled.borrow(),
        "Browser stream of the revoked session stayed open"
    );
}

/// The page's picture and sound use a relay of their own. It carries bytes
/// while its session lives, and closes when that session signs out.
#[tokio::test]
async fn browser_picture_and_sound_end_when_that_session_signs_out() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    struct LaunchingEngine(tokio::sync::mpsc::UnboundedSender<Value>);
    #[async_trait::async_trait]
    impl Provider for LaunchingEngine {
        fn name(&self) -> &'static str {
            "mock-browser-engine"
        }
        fn schemes(&self) -> Vec<&'static str> {
            vec!["browser-engine"]
        }
        async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
            Err(ProviderError::Provider("raw only".into()))
        }
        async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
            if request["op"] == "launch" {
                self.0.send(request["transport_authority"].clone()).unwrap();
                return std::future::pending().await;
            }
            MockBrowserEngineProvider.send_raw(request).await
        }
    }

    let dir = tempfile::tempdir().unwrap();
    write_browser_vz_transport_test_config(dir.path());
    let owner = passkey_authority(dir.path());
    let (_first, home, browser, _inbox) = session_browser_tokens(dir.path(), &owner);
    let (_second, other_home, _other_browser, _other_inbox) =
        session_browser_tokens(dir.path(), &owner);
    let state = browser_engine_attached_test_state(dir.path()).await;
    let registry = state.provider_registry.as_ref().unwrap().clone();
    let (launched, mut launches) = tokio::sync::mpsc::unbounded_channel();
    registry
        .unregister_sub_provider("browser-engine")
        .await
        .unwrap();
    registry
        .register_sub_provider("browser-engine", Arc::new(LaunchingEngine(launched)))
        .await
        .unwrap();
    let app = gateway_router(state);
    let opening = tokio::spawn(
        app.clone().oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/browser/open")
                .header("x-elastos-home-token", browser)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"url":"https://example.com/","display_mode":"webrtc_remote_display",
                        "guarantee_level":"mechanism_microvm"})
                    .to_string(),
                ))
                .unwrap(),
        ),
    );
    let authority = tokio::time::timeout(Duration::from_secs(10), launches.recv())
        .await
        .unwrap()
        .unwrap();
    let port = authority["turn"]["listen_port"].as_u64().unwrap() as u16;
    let viewer = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .unwrap();
    let relay = authority["media"]["runtime_socket_path"].as_str().unwrap();
    let mut page = tokio::net::UnixStream::connect(relay).await.unwrap();
    let (mut viewer, _) = tokio::time::timeout(Duration::from_secs(5), viewer.accept())
        .await
        .unwrap()
        .unwrap();

    // Another session of the same person ends: this page still shows.
    assert_eq!(sign_out_home(&app, &other_home).await, StatusCode::OK);
    let mut frame = [0u8; 5];
    page.write_all(b"frame").await.unwrap();
    viewer.read_exact(&mut frame).await.unwrap();
    assert_eq!(&frame, b"frame");

    assert_eq!(sign_out_home(&app, &home).await, StatusCode::OK);
    let left = tokio::time::timeout(Duration::from_secs(5), viewer.read(&mut frame))
        .await
        .expect("the page still shows after its session signed out");
    assert_eq!(left.unwrap_or(0), 0);
    let left = tokio::time::timeout(Duration::from_secs(5), page.read(&mut frame))
        .await
        .expect("the page's relay stayed open after its session signed out");
    assert_eq!(left.unwrap_or(0), 0);
    assert!(tokio::net::UnixStream::connect(relay).await.is_err());
    opening.abort();
}

#[tokio::test]
async fn browser_page_stream_ends_when_that_person_ends() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let (_grant, _home, browser, inbox) = session_browser_tokens(dir.path(), &owner);
    let state = internet_test_state(dir.path());
    let app = gateway_router(state.clone());
    internet_allow(&app, dir.path(), &browser, &inbox).await;
    let authority =
        runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &browser);
    let effect = gateway_browser_internet::effect_for_authority(&state, &authority, false)
        .await
        .unwrap();
    crate::api::gateway::end_holds_of_principal(&state, &owner.principal_id)
        .await
        .unwrap();
    assert!(
        *effect.cancelled.borrow(),
        "Browser stream of the ended person stayed open"
    );
}

#[tokio::test]
async fn browser_page_stream_of_a_live_session_stays_when_another_session_ends() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let (first, _home, browser, inbox) = session_browser_tokens(dir.path(), &owner);
    let (_second, _other_home, other_browser, _other_inbox) =
        session_browser_tokens(dir.path(), &owner);
    let state = internet_test_state(dir.path());
    let app = gateway_router(state.clone());
    internet_allow(&app, dir.path(), &browser, &inbox).await;
    let first_authority =
        runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &browser);
    let second_authority =
        runtime_wallet_authority_for_app_token(dir.path(), BROWSER_CAPSULE_ID, &other_browser);
    let first_effect =
        gateway_browser_internet::effect_for_authority(&state, &first_authority, false)
            .await
            .unwrap();
    let second_effect =
        gateway_browser_internet::effect_for_authority(&state, &second_authority, false)
            .await
            .unwrap();
    crate::auth::revoke_session_grant(dir.path(), &first.session_id, now_ts()).unwrap();
    crate::api::gateway::end_ended_browser_holds_of_principal(&state, &owner.principal_id).await;
    assert!(
        *first_effect.cancelled.borrow(),
        "Browser stream of the ended session stayed open"
    );
    assert!(
        !*second_effect.cancelled.borrow(),
        "ending one session closed another session's Browser stream"
    );
}

/// After readiness the Engine is asked nothing until launch. A program that
/// keeps its bytes and loses its right to run is refused, and the Engine never
/// receives the launch message.
#[tokio::test]
async fn local_launch_refuses_a_program_that_cannot_run_after_readiness() {
    local_launch_refuses_after_readiness("turnserver", |data| {
        use std::os::unix::fs::PermissionsExt;
        let path = data.join("bin/turnserver");
        let before = std::fs::read(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o111,
            0
        );
    })
    .await;
}

/// A Home whose owner allowed Browser before the update, as 2.0.2 saved it.
struct SavedBrowserPermission {
    dir: tempfile::TempDir,
    state: GatewayState,
    app: Router,
    browser: String,
    inbox: String,
}

impl SavedBrowserPermission {
    fn new() -> Self {
        Self::with_token("browser")
    }

    fn with_token(name: &str) -> Self {
        use crate::saved_permission::fixture;
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let owner = passkey_authority(data);
        let browser = app_token_for_authority(data, BROWSER_CAPSULE_ID, &owner);
        let inbox = app_token_for_authority(data, INBOX_CAPSULE_ID, &owner);
        let mut state = test_state(data);
        state.browser_internet =
            Arc::new(BrowserInternetService::new(Some(fixture::manager(data))));
        std::fs::write(
            data.join("browser-internet-token.json"),
            json!(fixture::saved(name)).to_string(),
        )
        .unwrap();
        std::fs::write(
            data.join("browser-internet.json"),
            json!({"status":"granted", "request_id":"asked-before-the-update",
                "token_id":fixture::token(name).id().to_string(),
                "owner":{"principal_id":owner.principal_id,"proof_binding_id":owner.proof_binding_id},
                "at":1_700_000_000})
            .to_string(),
        )
        .unwrap();
        let app = gateway_router(state.clone());
        Self {
            dir,
            state,
            app,
            browser,
            inbox,
        }
    }

    fn files(&self) -> [Vec<u8>; 2] {
        ["browser-internet.json", "browser-internet-token.json"]
            .map(|name| std::fs::read(self.dir.path().join(name)).unwrap())
    }

    /// What opening a page answers. The permission is the first thing it asks.
    async fn open(&self) -> Value {
        internet_route(
            &self.app,
            &self.browser,
            "/api/apps/browser/open",
            Some(json!({"url":"https://example.com/", "display_mode":"webrtc_remote_display", "guarantee_level":"mechanism_microvm"})),
        )
        .await
        .1
    }

    async fn allowed(&self) -> bool {
        let authority = runtime_wallet_authority_for_app_token(
            self.dir.path(),
            BROWSER_CAPSULE_ID,
            &self.browser,
        );
        match gateway_browser_internet::effect_for_authority(&self.state, &authority, true).await {
            Ok(effect) => effect.fence.enter().await.is_ok(),
            Err(_) => false,
        }
    }

    async fn inbox_entry(&self) -> Value {
        let (_, summary) =
            internet_route(&self.app, &self.inbox, "/api/apps/inbox/summary", None).await;
        summary["notifications"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["id"] == "browser-internet:permission")
            .unwrap()
            .clone()
    }
}

#[tokio::test]
async fn browser_goes_on_with_the_permission_given_before_the_update() {
    use elastos_runtime::capability::CapabilityToken;
    let home = SavedBrowserPermission::new();
    let before = home.files();
    let opened = home.open().await;
    let entry = home.inbox_entry().await;
    assert_eq!(
        entry["body"], "Browser can open websites. Allowed with your passkey.",
        "opening a page answered {opened}"
    );
    assert_ne!(opened["code"], "browser_internet_grant_required");
    assert_eq!(
        entry["created_at"], 1_700_000_000,
        "the answer keeps its date"
    );
    assert!(crate::carrier::BrowserExitPermit::admit(home.dir.path()).is_ok());
    assert!(home.allowed().await);

    // Saved once, for the same person. A later page writes nothing.
    let after = home.files();
    let token: String = serde_json::from_slice(&after[1]).unwrap();
    let token = CapabilityToken::from_base64(&token).unwrap();
    assert_eq!(token.version(), CapabilityToken::CURRENT_VERSION);
    let [mut record, old] =
        [&after[0], &before[0]].map(|bytes| serde_json::from_slice::<Value>(bytes).unwrap());
    assert_eq!(token.capsule(), old["owner"]["principal_id"]);
    assert_eq!(record["token_id"], token.id().to_string());
    record["token_id"] = old["token_id"].clone();
    assert_eq!(record, old);
    home.open().await;
    assert_eq!(home.files(), after);

    // The owner can still turn it off, and then it stays off.
    internet_stop(&home.app, home.dir.path(), &home.inbox).await;
    assert!(!home.allowed().await);
    assert_eq!(
        home.inbox_entry().await["body"],
        "Browser cannot open websites. Turned off."
    );
}

/// The owner allowed Browser while the clock was an hour ahead, and the clock is right again.
#[tokio::test]
async fn browser_goes_on_with_a_permission_from_ahead_of_the_clock() {
    use crate::saved_permission::fixture;
    let home = SavedBrowserPermission::new();
    let ahead = fixture::from_an_hour_ahead("browser");
    std::fs::write(
        home.dir.path().join("browser-internet-token.json"),
        json!(ahead.to_base64().unwrap()).to_string(),
    )
    .unwrap();
    let opened = home.open().await;
    let entry = home.inbox_entry().await;
    assert_eq!(
        entry["body"], "Browser can open websites. Allowed with your passkey.",
        "opening a page answered {opened}"
    );
    assert_eq!(
        entry["created_at"], 1_700_000_000,
        "the answer keeps its date"
    );
    assert!(crate::carrier::BrowserExitPermit::admit(home.dir.path()).is_ok());
    assert!(home.allowed().await);
    let saved = home.files();
    assert!(home.allowed().await);
    assert_eq!(home.files(), saved, "saved once");
    // Turned off, it stays off, and the first token has ended.
    internet_stop(&home.app, home.dir.path(), &home.inbox).await;
    assert!(!home.allowed().await);
    let manager = home.state.browser_internet.capability_manager().unwrap();
    assert!(!manager.can_still_validate(&ahead).await);
}

#[tokio::test]
async fn browser_permission_waits_while_an_update_can_go_back() {
    let home = SavedBrowserPermission::new();
    let before = home.files();
    let update = crate::saved_permission::fixture::update_in_progress(home.dir.path());
    let opened = home.open().await;
    assert_eq!(home.files(), before, "opening a page answered {opened}");
    assert_eq!(opened["code"], "browser_update_finishing");
    assert_eq!(
        opened["message"],
        "Browser opens websites again when the update finishes."
    );
    // Inbox says the same, and the owner can still turn it off there.
    let entry = home.inbox_entry().await;
    assert_eq!(
        entry["body"],
        "Browser opens websites again when the update finishes. Allowed with your passkey."
    );
    let action = entry["action_ref"]["action_id"].as_str().unwrap();
    assert!(action.starts_with("browser-internet-turn-off:"), "{action}");
    assert!(crate::carrier::BrowserExitPermit::admit(home.dir.path()).is_ok());
    assert_eq!(home.files(), before, "the words change nothing");
    drop(update);
    let works = "Browser can open websites. Allowed with your passkey.";
    assert_eq!(home.inbox_entry().await["body"], works);
    assert_eq!(home.files(), before, "the words change nothing");
    assert!(home.allowed().await);
    assert_ne!(home.files(), before);
    assert_eq!(home.inbox_entry().await["body"], works);
}

#[tokio::test]
async fn browser_permission_survives_a_stop_between_its_two_files() {
    let home = SavedBrowserPermission::new();
    // The record is saved first, so a Home that stopped there holds a new id.
    let mut record: Value = serde_json::from_slice(&home.files()[0]).unwrap();
    record["token_id"] = json!("00".repeat(16));
    std::fs::write(
        home.dir.path().join("browser-internet.json"),
        record.to_string(),
    )
    .unwrap();
    assert!(home.allowed().await);
}

#[tokio::test]
async fn browser_does_not_renew_a_permission_that_fails_a_check() {
    use crate::saved_permission::fixture;
    for case in [
        "revoked",
        "epoch",
        "resource",
        "person",
        "owner",
        "signature",
    ] {
        let home = SavedBrowserPermission::with_token(match case {
            "resource" => "walletconnect",
            "person" => "presence_always",
            _ => "browser",
        });
        let data = home.dir.path();
        let before: Value = serde_json::from_slice(&home.files()[0]).unwrap();
        let manager = home.state.browser_internet.capability_manager().unwrap();
        match case {
            "revoked" => manager
                .revoke(*fixture::token("browser").id(), "test")
                .await
                .unwrap(),
            "epoch" => drop(manager.revoke_all("test").unwrap()),
            "owner" => {
                let mut auth = crate::auth::load_auth_state(data).unwrap();
                for person in &mut auth.principals {
                    person.role = crate::auth::RuntimePrincipalRole::Guest;
                }
                crate::auth::save_auth_state(data, &auth, None).unwrap();
            }
            _ => {}
        }
        if case == "signature" {
            // The token ends with its signature as 88 letters.
            use base64::{engine::general_purpose::STANDARD, Engine as _};
            let mut bytes = STANDARD.decode(fixture::saved("browser")).unwrap();
            let letter = bytes.len() - 80;
            bytes[letter] = if bytes[letter] == b'A' { b'B' } else { b'A' };
            std::fs::write(
                data.join("browser-internet-token.json"),
                json!(STANDARD.encode(bytes)).to_string(),
            )
            .unwrap();
        }
        // Before anybody opens a page, Inbox does not say that Browser can. That
        // changes nothing, also while an update could go back.
        if case != "owner" {
            let saved = home.files();
            for updating in [false, true] {
                let update = updating.then(|| fixture::update_in_progress(data));
                let body = home.inbox_entry().await["body"].to_string();
                assert!(
                    body.contains("Browser cannot open websites, because this permission ended."),
                    "{case}: {body}"
                );
                drop(update);
            }
            assert_eq!(home.files(), saved, "{case}");
        }
        assert!(!home.allowed().await, "{case}");
        let [record, token] = home.files();
        assert_eq!(token, b"null", "{case}");
        let record: Value = serde_json::from_slice(&record).unwrap();
        assert_eq!(record["status"], "revoked", "{case}");
        assert_eq!(record["token_id"], before["token_id"], "{case}: renewed");
        assert_eq!(
            record["by_principal_id"], "",
            "{case}: nobody turned it off"
        );
        if case != "owner" {
            let entry = home.inbox_entry().await;
            assert_eq!(
                entry["body"], "Browser cannot open websites. The permission ended.",
                "{case}"
            );
            assert_eq!(entry["action_ref"]["action_id"], "browser-internet-request");
        }
    }
}
