use super::*;
use elastos_runtime::signature::{generate_keypair, SigningKey};

const HOME_CLI_CAPSULE_ID_FOR_TEST: &str = "home-cli";
pub(in crate::api) static HOME_GATEWAY_TEST_ENV_LOCK: TokioMutex<()> = TokioMutex::const_new(());
/// Frame shells are one process slot. These tests take it for the whole test.
pub(super) static FRAME_SHELL_TEST_LOCK: TokioMutex<()> = TokioMutex::const_new(());

pub(in crate::api) struct EnvRestore {
    key: &'static str,
    previous: Option<String>,
}

impl EnvRestore {
    pub(in crate::api) fn set(key: &'static str, value: String) -> Self {
        let previous = std::env::var(key).ok();
        std::env::set_var(key, value);
        Self { key, previous }
    }
}

impl Drop for EnvRestore {
    fn drop(&mut self) {
        match &self.previous {
            Some(value) => std::env::set_var(self.key, value),
            None => std::env::remove_var(self.key),
        }
    }
}

pub(super) async fn home_test_get_json(
    app: &axum::Router,
    uri: &str,
    token: &str,
    origin: &'static str,
) -> (StatusCode, serde_json::Value) {
    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", origin)
                .uri(uri)
                .header("x-elastos-home-token", token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload = serde_json::from_slice(&body).unwrap();
    (status, payload)
}

async fn home_test_get_json_without_origin(
    app: &axum::Router,
    uri: &str,
    token: &str,
) -> (StatusCode, serde_json::Value) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(uri)
                .header(HOST, "localhost:61180")
                .header("x-elastos-home-token", token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload = serde_json::from_slice(&body).unwrap();
    (status, payload)
}

#[tokio::test]
async fn gateway_home_frame_press_requires_home_authority_and_a_managed_runtime() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let app = gateway_router(test_state(dir.path()));
    for (token, expected) in [
        ("invalid", StatusCode::FORBIDDEN),
        (owner.home_token.as_str(), StatusCode::SERVICE_UNAVAILABLE),
    ] {
        let response = app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", "http://localhost:61180")
                    .method("POST")
                    .uri("/api/apps/home/frame/press")
                    .header("x-elastos-home-token", token)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"app":"notes","revision":1,"action":"save"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
    }
}

#[tokio::test]
async fn gateway_home_frame_submit_requires_home_authority_and_a_managed_runtime() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let app = gateway_router(test_state(dir.path()));
    for (token, expected) in [
        ("invalid", StatusCode::FORBIDDEN),
        (owner.home_token.as_str(), StatusCode::SERVICE_UNAVAILABLE),
    ] {
        let response = app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", "http://localhost:61180")
                    .method("POST")
                    .uri("/api/apps/home/frame/submit")
                    .header("x-elastos-home-token", token)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"app":"notes","revision":1,"action":"save","text":"hello"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
    }
}

#[tokio::test]
async fn gateway_home_frame_change_requires_home_authority_and_a_managed_runtime() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let app = gateway_router(test_state(dir.path()));
    for (token, expected) in [
        ("invalid", StatusCode::FORBIDDEN),
        (owner.home_token.as_str(), StatusCode::SERVICE_UNAVAILABLE),
    ] {
        let response = app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", "http://localhost:61180")
                    .method("POST")
                    .uri("/api/apps/home/frame/change")
                    .header("x-elastos-home-token", token)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"app":"notes","revision":1,"action":"save","value":true}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), expected);
    }
}

async fn frame_press_guest() -> (
    Arc<elastos_compute::providers::ComponentProvider>,
    elastos_compute::CapsuleHandle,
) {
    let provider = Arc::new(elastos_compute::providers::ComponentProvider::new());
    let bytes = wat::parse_str(include_str!(
        "../../../../../tests/fixtures/components/v2-resident.wat"
    ))
    .unwrap();
    let manifest_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/components/bus-v1/capsule.json");
    let mut manifest: elastos_common::CapsuleManifest =
        serde_json::from_slice(&std::fs::read(manifest_path).unwrap()).unwrap();
    manifest.bus_contract = Some(elastos_common::ELASTOS_BUS_V2_CONTRACT.into());
    manifest.wit_world_sha256 = Some(elastos_common::elastos_bus_v2_wit_sha256());
    let handle = provider.load_admitted(bytes, manifest).await.unwrap();
    (provider, handle)
}

#[tokio::test]
async fn gateway_home_resident_inputs_deliver_only_the_current_owners_enabled_actions() {
    use elastos_compute::{
        providers::bus2_ui::{Block, Choice},
        ComputeProvider,
    };
    use elastos_runtime::session::{SessionRegistry, SessionType};

    let dir = tempfile::tempdir().unwrap();
    let (provider, handle) = frame_press_guest().await;
    let mut events = provider.testing_observe_inputs(&handle.id).await;
    provider
        .testing_hold_grant(&handle.id, "expiring", "localhost://photo", "read")
        .await;
    ComputeProvider::start(provider.as_ref(), &handle)
        .await
        .unwrap();
    provider.testing_store_v2_frame(
        handle.id.as_str(),
        Some("owner"),
        vec![
            Block::Button {
                action: "save".into(),
                spans: Vec::new(),
                grant: None,
                disabled: false,
            },
            Block::Composer {
                action: "send".into(),
                spans: Vec::new(),
                grant: None,
                disabled: false,
            },
            Block::Composer {
                action: "send-expired".into(),
                spans: Vec::new(),
                grant: Some("expiring".into()),
                disabled: false,
            },
            Block::Button {
                action: "expire".into(),
                spans: Vec::new(),
                grant: Some("expiring".into()),
                disabled: false,
            },
            Block::Choice {
                action: "alerts".into(),
                spans: Vec::new(),
                grant: None,
                disabled: false,
                state: Choice::Toggle(true),
            },
            Block::Choice {
                action: "mode".into(),
                spans: Vec::new(),
                grant: None,
                disabled: false,
                state: Choice::Select {
                    options: vec!["quiet".into(), "loud".into()],
                    selected: "quiet".into(),
                },
            },
            Block::Choice {
                action: "choice-expired".into(),
                spans: Vec::new(),
                grant: Some("expiring".into()),
                disabled: false,
                state: Choice::Toggle(false),
            },
        ],
    );
    let revision = provider
        .read_v2_frame(Some("owner"), handle.id.as_str())
        .await
        .unwrap()
        .revision;
    provider.testing_expire_grant(&handle.id, "expiring").await;

    let storage = elastos_storage::providers::LocalFSProvider::new(dir.path().join("storage"));
    let runtime = Arc::new(crate::runtime::Runtime::with_providers_and_component(
        Arc::new(storage.await.unwrap()),
        Vec::new(),
        Some(provider.clone()),
    ));
    let sessions = Arc::new(SessionRegistry::new(Arc::new(
        elastos_runtime::primitives::audit::AuditLog::new(),
    )));
    let owner = sessions.create_session(SessionType::Shell, None).await;
    let other = sessions.create_session(SessionType::Shell, None).await;
    let ordinary = sessions.create_session(SessionType::Shell, None).await;
    let guest = sessions.create_session(SessionType::Capsule, None).await;
    let shells = crate::api::handlers::attach::AttachShells::default();
    shells.note_frame(&owner.token, "owner");
    shells.note_frame(&other.token, "other");
    let app = crate::api::server::resident_frame_routes(runtime, sessions, shells);
    for (token, revision, action, status, why) in [
        (
            "unknown",
            revision,
            "save",
            StatusCode::UNAUTHORIZED,
            "no session",
        ),
        (
            ordinary.token.as_str(),
            revision,
            "save",
            StatusCode::FORBIDDEN,
            "shell has no frame principal",
        ),
        (
            guest.token.as_str(),
            revision,
            "save",
            StatusCode::FORBIDDEN,
            "guest session",
        ),
        (
            other.token.as_str(),
            revision,
            "save",
            StatusCode::CONFLICT,
            "the frame belongs to another principal",
        ),
        (
            owner.token.as_str(),
            revision + 1,
            "save",
            StatusCode::CONFLICT,
            "the frame revision is stale",
        ),
        (
            owner.token.as_str(),
            revision,
            "expire",
            StatusCode::CONFLICT,
            "the button grant has expired",
        ),
        (
            owner.token.as_str(),
            revision,
            "save",
            StatusCode::OK,
            r#"{"pressed":true}"#,
        ),
        (
            owner.token.as_str(),
            revision,
            "save",
            StatusCode::CONFLICT,
            "the button was already pressed",
        ),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/residents/frame/press")
                    .header(AUTHORIZATION, format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({"app":handle.id.as_str(),"revision":revision,"action":action})
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), status, "{why}");
        let body = axum::body::to_bytes(response.into_body(), 256)
            .await
            .unwrap();
        assert_eq!(body.as_ref(), why.as_bytes());
    }
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), events.recv())
            .await
            .unwrap(),
        Some(("save".into(), None))
    );
    let text = "é".repeat(500); // exactly 1000 UTF-8 bytes
    let oversized = format!("{text}!");
    let payload = |revision, action: &str, value: &str| {
        json!({"app":handle.id.as_str(),"revision":revision,"action":action,"text":value})
            .to_string()
            .into_bytes()
    };
    let mut invalid = payload(revision, "send", "x");
    let offset = invalid.iter().rposition(|byte| *byte == b'x').unwrap();
    invalid[offset] = 0xff;
    for (token, body, status, why) in [
        (
            "unknown",
            payload(revision, "send", &text),
            StatusCode::UNAUTHORIZED,
            "no session",
        ),
        (
            guest.token.as_str(),
            payload(revision, "send", &text),
            StatusCode::FORBIDDEN,
            "guest session",
        ),
        (
            owner.token.as_str(),
            invalid,
            StatusCode::BAD_REQUEST,
            "invalid UTF-8",
        ),
        (
            owner.token.as_str(),
            payload(revision, "send", &oversized),
            StatusCode::CONFLICT,
            "text exceeds 1000 UTF-8 bytes",
        ),
        (
            owner.token.as_str(),
            payload(revision, "save", &text),
            StatusCode::CONFLICT,
            "the frame does not declare this action",
        ),
        (
            owner.token.as_str(),
            payload(revision + 1, "send", &text),
            StatusCode::CONFLICT,
            "the frame revision is stale",
        ),
        (
            other.token.as_str(),
            payload(revision, "send", &text),
            StatusCode::CONFLICT,
            "the frame belongs to another principal",
        ),
        (
            owner.token.as_str(),
            payload(revision, "send-expired", &text),
            StatusCode::CONFLICT,
            "the composer grant has expired",
        ),
        (
            owner.token.as_str(),
            payload(revision, "send", &text),
            StatusCode::OK,
            r#"{"submitted":true}"#,
        ),
        (
            owner.token.as_str(),
            payload(revision, "send", "another value"),
            StatusCode::CONFLICT,
            "the composer already submitted",
        ),
    ] {
        let answer = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/residents/frame/submit")
                    .header(AUTHORIZATION, format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(answer.status(), status, "{why}");
        let answer = axum::body::to_bytes(answer.into_body(), 256).await.unwrap();
        assert_eq!(answer.as_ref(), why.as_bytes());
    }
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), events.recv())
            .await
            .unwrap(),
        Some(("send".into(), Some(json!(text))))
    );
    for (token, revision, action, value, status, why) in [
        (
            "unknown",
            revision,
            "alerts",
            json!(false),
            StatusCode::UNAUTHORIZED,
            "no session",
        ),
        (
            guest.token.as_str(),
            revision,
            "alerts",
            json!(false),
            StatusCode::FORBIDDEN,
            "guest session",
        ),
        (
            other.token.as_str(),
            revision,
            "alerts",
            json!(false),
            StatusCode::CONFLICT,
            "the frame belongs to another principal",
        ),
        (
            owner.token.as_str(),
            revision + 1,
            "alerts",
            json!(false),
            StatusCode::CONFLICT,
            "the frame revision is stale",
        ),
        (
            owner.token.as_str(),
            revision,
            "save",
            json!(false),
            StatusCode::CONFLICT,
            "the frame does not declare this action",
        ),
        (
            owner.token.as_str(),
            revision,
            "missing",
            json!(false),
            StatusCode::CONFLICT,
            "the frame does not declare this action",
        ),
        (
            owner.token.as_str(),
            revision,
            "alerts",
            json!("false"),
            StatusCode::CONFLICT,
            "a toggle value must be a boolean",
        ),
        (
            owner.token.as_str(),
            revision,
            "mode",
            json!("unknown"),
            StatusCode::CONFLICT,
            "the select does not declare this option",
        ),
        (
            owner.token.as_str(),
            revision,
            "choice-expired",
            json!(true),
            StatusCode::CONFLICT,
            "the choice grant has expired",
        ),
        (
            owner.token.as_str(),
            revision,
            "alerts",
            json!(false),
            StatusCode::OK,
            r#"{"changed":true}"#,
        ),
        (
            owner.token.as_str(),
            revision,
            "mode",
            json!("loud"),
            StatusCode::OK,
            r#"{"changed":true}"#,
        ),
        (
            owner.token.as_str(),
            revision,
            "alerts",
            json!(false),
            StatusCode::CONFLICT,
            "the choice already changed",
        ),
        (
            owner.token.as_str(),
            revision,
            "mode",
            json!("loud"),
            StatusCode::CONFLICT,
            "the choice already changed",
        ),
    ] {
        let answer = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/residents/frame/change")
                    .header(AUTHORIZATION, format!("Bearer {token}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        json!({
                            "app": handle.id.as_str(), "revision": revision,
                            "action": action, "value": value,
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(answer.status(), status, "{action}: {why}");
        let answer = axum::body::to_bytes(answer.into_body(), 256).await.unwrap();
        assert_eq!(answer.as_ref(), why.as_bytes());
    }
    for (action, value) in [("alerts", json!(false)), ("mode", json!("loud"))] {
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(3), events.recv())
                .await
                .unwrap(),
            Some((action.into(), Some(value))),
        );
    }
    ComputeProvider::stop(provider.as_ref(), &handle)
        .await
        .unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), events.recv())
            .await
            .unwrap(),
        None,
        "only the accepted press and typed submit reached the guest stream"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn home_frame_comes_from_the_managed_runtime() {
    use elastos_compute::ComputeProvider;

    let _frame_shells = FRAME_SHELL_TEST_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    // Own credential: parallel sign-out tests drop the default principal's shells
    // from the process-wide frame cache.
    let owner = passkey_authority_with_name_role_credential(
        dir.path(),
        None,
        crate::auth::RuntimePrincipalRole::Admin,
        "managed-frame-owner",
    );
    let other = passkey_authority_with_name_role_credential(
        dir.path(),
        Some("Other"),
        crate::auth::RuntimePrincipalRole::Admin,
        "other-home-frame",
    );
    let guest = passkey_authority_with_name_role(
        dir.path(),
        Some("guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let (provider, handle) = frame_press_guest().await;
    provider
        .testing_hold_grant(&handle.id, "grant-frame", "localhost://photo", "read")
        .await;
    provider
        .testing_hold_grant(&handle.id, "grant-expiring", "localhost://photo", "read")
        .await;
    let mut events = provider.testing_observe_inputs(&handle.id).await;
    ComputeProvider::start(provider.as_ref(), &handle)
        .await
        .unwrap();
    let app_id = handle.id.0.clone();
    let app_query = format!("app={app_id}");
    provider.testing_store_v2_frame(
        &app_id,
        Some(owner.principal_id.as_str()),
        vec![
            elastos_compute::providers::bus2_ui::Block::text("<script>alert(1)</script>"),
            elastos_compute::providers::bus2_ui::Block::image("grant-frame", "localhost://photo"),
            elastos_compute::providers::bus2_ui::Block::Button {
                action: "save".into(),
                spans: Vec::new(),
                grant: None,
                disabled: false,
            },
            elastos_compute::providers::bus2_ui::Block::Button {
                action: "expire".into(),
                spans: Vec::new(),
                grant: Some("grant-expiring".into()),
                disabled: false,
            },
            elastos_compute::providers::bus2_ui::Block::Composer {
                action: "send".into(),
                spans: Vec::new(),
                grant: None,
                disabled: false,
            },
        ],
    );
    let storage = elastos_storage::providers::LocalFSProvider::new(dir.path().join("storage"));
    let runtime = Arc::new(crate::runtime::Runtime::with_providers_and_component(
        Arc::new(storage.await.unwrap()),
        Vec::new(),
        Some(provider.clone()),
    ));
    let secret = "frame-attach";
    let (api_url, runtime_task, frame_shells, _frame_audit, _sessions) =
        spawn_frame_runtime(dir.path(), runtime, secret).await;
    write_frame_coords(dir.path(), &api_url, secret);
    let app = gateway_router(test_state(dir.path()));

    let (status, body) = frame_body(&app, &owner.home_token, &app_query).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let owner_frame: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        owner_frame["nodes"][0]["spans"][0]["text"],
        "<script>alert(1)</script>"
    );
    assert_eq!(owner_frame["nodes"][1]["resource"], "localhost://photo");
    assert_eq!(owner_frame["nodes"][1]["empty"], false);
    let revision = owner_frame["revision"]
        .as_u64()
        .expect("Home passes the revision");
    assert_eq!(owner_frame["nodes"][3]["disabled"], false);
    let press = |token: &str, revision, action: &str| {
        test_browser_request("localhost:61180", "http://localhost:61180")
            .method("POST")
            .uri("/api/apps/home/frame/press")
            .header("x-elastos-home-token", token)
            .header("content-type", "application/json")
            .body(Body::from(
                json!({ "app": app_id, "revision": revision, "action": action }).to_string(),
            ))
            .unwrap()
    };
    let answer = app
        .clone()
        .oneshot(press(&owner.home_token, revision, "save"))
        .await
        .unwrap();
    assert_eq!(answer.status(), StatusCode::OK);
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), events.recv())
            .await
            .unwrap(),
        Some(("save".into(), None))
    );
    provider
        .testing_expire_grant(&handle.id, "grant-expiring")
        .await;
    for (token, revision, action, why) in [
        (
            &owner.home_token,
            revision,
            "save",
            "the button was already pressed",
        ),
        (
            &owner.home_token,
            revision + 1,
            "save",
            "the frame revision is stale",
        ),
        (
            &other.home_token,
            revision,
            "save",
            "the frame belongs to another principal",
        ),
        (
            &owner.home_token,
            revision,
            "expire",
            "the button grant has expired",
        ),
    ] {
        let answer = app
            .clone()
            .oneshot(press(token, revision, action))
            .await
            .unwrap();
        assert_eq!(answer.status(), StatusCode::CONFLICT);
        let body = axum::body::to_bytes(answer.into_body(), 256).await.unwrap();
        assert_eq!(body.as_ref(), why.as_bytes());
    }
    assert_eq!(owner_frame["nodes"][4]["kind"], "composer");
    let submit = test_browser_request("localhost:61180", "http://localhost:61180")
        .method("POST")
        .uri("/api/apps/home/frame/submit")
        .header("x-elastos-home-token", &owner.home_token)
        .header("content-type", "application/json")
        .body(Body::from(
            json!({ "app": app_id, "revision": revision, "action": "send", "text": "draft ✓" })
                .to_string(),
        ))
        .unwrap();
    assert_eq!(
        app.clone().oneshot(submit).await.unwrap().status(),
        StatusCode::OK
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), events.recv())
            .await
            .unwrap(),
        Some(("send".into(), Some("draft ✓".into())))
    );
    fn no_grant(value: &serde_json::Value) {
        match value {
            serde_json::Value::Array(items) => {
                for item in items {
                    no_grant(item);
                }
            }
            serde_json::Value::Object(map) => {
                assert!(
                    !map.contains_key("grant"),
                    "a grant id does not reach the page, got {value}"
                );
                for item in map.values() {
                    no_grant(item);
                }
            }
            serde_json::Value::String(text) => {
                assert!(
                    !text.contains("grant-frame"),
                    "a grant id does not reach the page, got {text}"
                );
            }
            _ => {}
        }
    }
    no_grant(&owner_frame);
    assert!(
        !body.contains("grant-frame"),
        "a grant id does not reach the page, got {body}"
    );

    let (other_status, other_body) = frame_body(&app, &other.home_token, &app_query).await;
    assert_eq!(other_status, StatusCode::OK, "{other_body}");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&other_body).unwrap()["nodes"]
            .as_array()
            .map(Vec::len),
        Some(0),
        "another person's session gets nothing"
    );

    let (ignored_status, ignored) = frame_body(
        &app,
        &owner.home_token,
        &format!("app={app_id}&principal={}", other.principal_id),
    )
    .await;
    assert_eq!(ignored_status, StatusCode::OK, "{ignored}");
    assert!(
        ignored.contains("<script>alert(1)</script>"),
        "a query principal is ignored, got {ignored}"
    );
    let bound = frame_shells.frame_tokens();
    let owner_shells: Vec<_> = bound
        .iter()
        .filter(|token| {
            frame_shells.frame_principal(token).as_deref() == Some(owner.principal_id.as_str())
        })
        .cloned()
        .collect();
    assert_eq!(
        owner_shells.len(),
        1,
        "the owner has one frame shell, have {bound:?}"
    );
    let other_shells: Vec<_> = bound
        .iter()
        .filter(|token| {
            frame_shells.frame_principal(token).as_deref() == Some(other.principal_id.as_str())
        })
        .cloned()
        .collect();
    assert_eq!(
        other_shells.len(),
        1,
        "another person binds their own shell, have {bound:?}"
    );
    let named = reqwest::Client::new()
        .get(format!(
            "{api_url}/api/residents/frame?app={app_id}&principal={}",
            other.principal_id
        ))
        .header(AUTHORIZATION, format!("Bearer {}", owner_shells[0]))
        .send()
        .await
        .unwrap();
    let named_body = named.text().await.unwrap();
    assert!(
        named_body.contains("<script>alert(1)</script>"),
        "the bound shell ignores the query principal, got {named_body}"
    );
    assert!(
        !named_body.contains("other-home"),
        "the query principal is not the frame, got {named_body}"
    );
    provider.testing_store_v2_frame(
        &app_id,
        Some(other.principal_id.as_str()),
        vec![elastos_compute::providers::bus2_ui::Block::text(
            "other-home",
        )],
    );
    let stolen = reqwest::Client::new()
        .get(format!(
            "{api_url}/api/residents/frame?app={app_id}&principal={}",
            other.principal_id
        ))
        .header(AUTHORIZATION, format!("Bearer {}", owner_shells[0]))
        .send()
        .await
        .unwrap();
    let stolen_body = stolen.text().await.unwrap();
    assert!(
        !stolen_body.contains("other-home"),
        "this row proves only that the query principal is ignored, got {stolen_body}"
    );

    let (guest_status, guest_body) = frame_body(&app, &guest.home_token, &app_query).await;
    assert_eq!(guest_status, StatusCode::OK, "{guest_body}");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&guest_body).unwrap()["nodes"]
            .as_array()
            .map(Vec::len),
        Some(0),
        "a guest reads their own frame, not this owner's, got {guest_body}"
    );

    let refusal = runtime_frame_refusal(&api_url, secret).await;
    assert!(refusal.contains("no session"), "{refusal}");
    assert!(refusal.contains("guest session"), "{refusal}");
    assert!(refusal.contains("Home app session"), "{refusal}");
    assert_eq!(refusal.matches("Home app session").count(), 2, "{refusal}");

    // The naming check above stored another person's frame. Put the owner's
    // picture back so the revoke is the owner's document.
    provider.testing_store_v2_frame(
        &app_id,
        Some(owner.principal_id.as_str()),
        vec![
            elastos_compute::providers::bus2_ui::Block::text("<script>alert(1)</script>"),
            elastos_compute::providers::bus2_ui::Block::image("grant-frame", "localhost://photo"),
        ],
    );
    let _ = provider
        .deliver_grant_revoked(&handle.id, "grant-frame")
        .await;
    let (_, revoked) = frame_body(&app, &owner.home_token, &app_query).await;
    let revoked_nodes = serde_json::from_str::<serde_json::Value>(&revoked).unwrap();
    assert_eq!(
        revoked_nodes["nodes"][0]["spans"][0]["text"], "<script>alert(1)</script>",
        "the paragraph stays, got {revoked}"
    );
    assert_eq!(revoked_nodes["nodes"][1]["empty"], true, "{revoked}");
    assert_eq!(revoked_nodes["nodes"][1]["resource"], "localhost://photo");
    no_grant(&revoked_nodes);
    assert!(
        !revoked.contains("grant-frame"),
        "a grant id does not reach the page, got {revoked}"
    );

    provider.testing_store_v2_frame(
        &app_id,
        Some(owner.principal_id.as_str()),
        vec![elastos_compute::providers::bus2_ui::Block::text(
            "still here",
        )],
    );
    let (_, still) = frame_body(&app, &owner.home_token, &app_query).await;
    assert!(
        still.contains("still here"),
        "a live guest still answers text, got {still}"
    );
    provider.testing_store_v2_frame(
        &app_id,
        Some(owner.principal_id.as_str()),
        vec![elastos_compute::providers::bus2_ui::Block::text(
            "x".repeat(crate::component::V2_FRAME_ANSWER_MAX),
        )],
    );
    let (_, huge) = frame_body(&app, &owner.home_token, &app_query).await;
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&huge).unwrap()["nodes"]
            .as_array()
            .map(Vec::len),
        Some(0),
        "an answer over the bound stays empty, got {} bytes",
        huge.len()
    );
    ComputeProvider::stop(provider.as_ref(), &handle)
        .await
        .unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(3), events.recv())
            .await
            .expect("the guest stream closed"),
        None,
        "only one press and one text submit reached the guest stream"
    );
    let (_, stopped) = frame_body(&app, &owner.home_token, &app_query).await;
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&stopped).unwrap()["nodes"]
            .as_array()
            .map(Vec::len),
        Some(0),
        "stop clears the node list, got {stopped}"
    );

    let bad_url = spawn_bad_frame_runtime().await;
    write_frame_coords(dir.path(), &bad_url, "bad-attach");
    let (_, malformed) = frame_body(&app, &owner.home_token, &app_query).await;
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&malformed).unwrap()["nodes"]
            .as_array()
            .map(Vec::len),
        Some(0),
        "a malformed answer stays empty, got {malformed}"
    );

    runtime_task.abort();
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    write_frame_coords(dir.path(), &api_url, secret);
    let (_, down) = frame_body(&app, &owner.home_token, &app_query).await;
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&down).unwrap()["nodes"]
            .as_array()
            .map(Vec::len),
        Some(0),
        "a runtime that is down clears the node list, got {down}"
    );
}

#[cfg(unix)]
struct PressFixture {
    runtime: Arc<crate::runtime::Runtime>,
    provider: Arc<elastos_compute::providers::ComponentProvider>,
    handle: elastos_compute::CapsuleHandle,
    old: u64,
    current: u64,
}

#[cfg(unix)]
async fn press_fixture(dir: &std::path::Path, principal: &str) -> PressFixture {
    use elastos_compute::providers::bus2_ui::{Block, Span};
    use elastos_compute::ComputeProvider;

    let provider = Arc::new(elastos_compute::providers::ComponentProvider::new());
    let bytes = wat::parse_str(include_str!(
        "../../../../../tests/fixtures/components/v2-resident.wat"
    ))
    .unwrap();
    let manifest_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/components/bus-v1/capsule.json");
    let mut manifest: elastos_common::CapsuleManifest =
        serde_json::from_slice(&std::fs::read(manifest_path).unwrap()).unwrap();
    manifest.bus_contract = Some(elastos_common::ELASTOS_BUS_V2_CONTRACT.into());
    manifest.wit_world_sha256 = Some(elastos_common::elastos_bus_v2_wit_sha256());
    let handle = provider.load_admitted(bytes, manifest).await.unwrap();
    ComputeProvider::start(provider.as_ref(), &handle)
        .await
        .unwrap();
    let button = Block::Button {
        action: "save".into(),
        spans: vec![Span::Plain("Save".into())],
        grant: None,
        disabled: false,
    };
    provider.testing_store_v2_frame(&handle.id.0, Some(principal), vec![button.clone()]);
    let old = provider
        .read_v2_frame(Some(principal), &handle.id.0)
        .await
        .unwrap()
        .revision;
    provider.testing_store_v2_frame(&handle.id.0, Some(principal), vec![button]);
    let current = provider
        .read_v2_frame(Some(principal), &handle.id.0)
        .await
        .unwrap()
        .revision;
    assert!(current > old);
    let storage = elastos_storage::providers::LocalFSProvider::new(dir.join("storage"));
    let runtime = Arc::new(crate::runtime::Runtime::with_providers_and_component(
        Arc::new(storage.await.unwrap()),
        Vec::new(),
        Some(provider.clone()),
    ));
    PressFixture {
        runtime,
        provider,
        handle,
        old,
        current,
    }
}

#[cfg(unix)]
#[tokio::test]
async fn home_press_requires_home_authority_and_preserves_press_refusals() {
    use elastos_compute::ComputeProvider;

    let _frame_shells = FRAME_SHELL_TEST_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    // Own credential: parallel sign-out tests drop the default principal's shells
    // from the process-wide frame cache.
    let owner = passkey_authority_with_name_role_credential(
        dir.path(),
        None,
        crate::auth::RuntimePrincipalRole::Admin,
        "home-press-owner",
    );
    let other = passkey_authority_with_name_role_credential(
        dir.path(),
        Some("Other"),
        crate::auth::RuntimePrincipalRole::Admin,
        "press-other",
    );
    let guest = passkey_authority_with_name_role(
        dir.path(),
        Some("guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let app_token = app_token_for_authority(dir.path(), "documents", &owner);
    let gui_token = app_token_for_authority(dir.path(), "home-gui", &owner);
    let cli_token = app_token_for_authority(dir.path(), "home-cli", &owner);
    let system_token = app_token_for_authority(dir.path(), "system", &owner);
    let PressFixture {
        runtime,
        provider,
        handle,
        old,
        current,
    } = press_fixture(dir.path(), &owner.principal_id).await;
    let secret = "press-fixture-attach";
    let (api_url, runtime_task, shells, _, sessions) =
        spawn_frame_runtime(dir.path(), runtime, secret).await;
    write_frame_coords(dir.path(), &api_url, secret);
    let app = gateway_router(test_state(dir.path()));
    // A body principal names the owner even for another person's token.
    let body = json!({ "app": handle.id.0, "revision": current, "action": "save",
        "principal": owner.principal_id });
    for (token, origin) in [
        (app_token.as_str(), "http://localhost:61180"),
        (app_token.as_str(), "null"),
        (gui_token.as_str(), "null"),
        (cli_token.as_str(), "null"),
        (system_token.as_str(), "null"),
        (owner.home_token.as_str(), "http://elsewhere.invalid"),
        (owner.home_token.as_str(), "null"),
    ] {
        let (status, answer) = press_body(&app, token, Some(origin), &body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
    }
    assert!(
        shells.frame_tokens().is_empty(),
        "refused callers cannot attach"
    );
    let (status, answer) = press_body(&app, &owner.home_token, None, &body).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
    let (status, answer) = press_body(
        &app,
        &other.home_token,
        Some("http://localhost:61180"),
        &body,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert!(answer.contains("another principal"), "{answer}");
    let (status, answer) = press_body(
        &app,
        &guest.home_token,
        Some("http://localhost:61180"),
        &body,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert!(
        answer.contains("another principal"),
        "a guest press of another person's frame is refused: {answer}"
    );
    let mut stale = body.clone();
    stale["revision"] = json!(old);
    let (status, answer) = press_body(
        &app,
        &owner.home_token,
        Some("http://localhost:61180"),
        &stale,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert!(answer.contains("revision"), "{answer}");

    // The runtime leg independently refuses guest, app, absent and ordinary shell tokens.
    let client = reqwest::Client::new();
    let mut tokens = vec![None, Some(app_token)];
    for scope in ["client", "shell"] {
        let attached: serde_json::Value = client
            .post(format!("{api_url}/api/auth/attach"))
            .json(&json!({"secret": secret, "scope": scope}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        tokens.push(Some(attached["token"].as_str().unwrap().to_string()));
    }
    for (token, expected) in tokens.into_iter().zip([
        StatusCode::UNAUTHORIZED,
        StatusCode::FORBIDDEN,
        StatusCode::FORBIDDEN,
        StatusCode::FORBIDDEN,
    ]) {
        let mut request = client
            .post(format!("{api_url}/api/residents/press"))
            .json(&body);
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        let response = request.send().await.unwrap();
        assert_eq!(
            response.status(),
            expected,
            "{}",
            response.text().await.unwrap()
        );
    }
    let other_shell = shells
        .frame_tokens()
        .into_iter()
        .find(|token| shells.frame_principal(token).as_deref() == Some(other.principal_id.as_str()))
        .unwrap();
    let response = client
        .post(format!("{api_url}/api/residents/press"))
        .bearer_auth(other_shell)
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert!(response.text().await.unwrap().contains("another principal"));
    // End the owner's cached shell: the gateway may retry this pre-dispatch 401 once.
    for token in shells.frame_tokens() {
        if shells.frame_principal(&token).as_deref() == Some(owner.principal_id.as_str()) {
            sessions.invalidate_session(&token).await;
        }
    }
    let (status, answer) = press_body(
        &app,
        &owner.home_token,
        Some("http://localhost:61180"),
        &body,
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{answer}");
    let (status, answer) = press_body(
        &app,
        &owner.home_token,
        Some("http://localhost:61180"),
        &body,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert!(answer.contains("already pressed"), "{answer}");
    ComputeProvider::stop(provider.as_ref(), &handle)
        .await
        .unwrap();
    runtime_task.abort();
    let _ = runtime_task.await;
}

#[cfg(unix)]
#[tokio::test]
async fn home_frame_route_returns_the_press_revision() {
    use elastos_compute::ComputeProvider;

    let _frame_shells = FRAME_SHELL_TEST_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let PressFixture {
        runtime,
        provider,
        handle,
        old,
        current,
    } = press_fixture(dir.path(), &owner.principal_id).await;
    assert!(current > old && current > 0);
    let secret = "frame-revision-attach";
    let (api_url, runtime_task, _, _, _) = spawn_frame_runtime(dir.path(), runtime, secret).await;
    write_frame_coords(dir.path(), &api_url, secret);
    let app = gateway_router(test_state(dir.path()));

    let app_query = format!("app={}", handle.id.0);
    let (status, body) = frame_body(&app, &owner.home_token, &app_query).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let frame: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(frame["revision"], json!(current), "{body}");
    assert_eq!(frame["nodes"][0]["kind"], "button", "{body}");
    assert_eq!(frame["nodes"][0]["action"], "save", "{body}");

    let press_revision = frame["revision"].as_u64().unwrap();
    let press_payload = json!({
        "app": handle.id.0,
        "revision": press_revision,
        "action": "save",
    });
    let (press_status, press_answer) = press_body(
        &app,
        &owner.home_token,
        Some("http://localhost:61180"),
        &press_payload,
    )
    .await;
    assert_eq!(press_status, StatusCode::NO_CONTENT, "{press_answer}");

    let (empty_status, empty_body) = frame_body(&app, &owner.home_token, "app=").await;
    assert_eq!(empty_status, StatusCode::OK, "{empty_body}");
    let empty_frame: serde_json::Value = serde_json::from_str(&empty_body).unwrap();
    assert_eq!(empty_frame["revision"], json!(0), "{empty_body}");
    assert_eq!(empty_frame["nodes"], json!([]), "{empty_body}");

    ComputeProvider::stop(provider.as_ref(), &handle)
        .await
        .unwrap();
    let (stopped_status, stopped_body) = frame_body(&app, &owner.home_token, &app_query).await;
    assert_eq!(stopped_status, StatusCode::OK, "{stopped_body}");
    let stopped_frame: serde_json::Value = serde_json::from_str(&stopped_body).unwrap();
    assert_eq!(stopped_frame["revision"], json!(0), "{stopped_body}");
    assert_eq!(stopped_frame["nodes"], json!([]), "{stopped_body}");

    runtime_task.abort();
    let _ = runtime_task.await;
}

#[test]
fn home_token_error_mapping_keeps_internal_errors_at_500() {
    for message in [
        "auth session grant is not authorized for app",
        "duplicate Cookie headers",
        "invalid Cookie header",
        "duplicate elastos-home-session cookies",
        "request Host header is missing",
        "request Host header is invalid",
    ] {
        assert_eq!(
            home_error_response(anyhow::anyhow!(message)).status(),
            StatusCode::FORBIDDEN,
            "{message}",
        );
    }
    for message in [
        "device launch grant is corrupt",
        "device launch grant is unreadable",
        "internal store error",
        "duplicate internal records",
        "failed to load cookies",
    ] {
        assert_eq!(
            home_error_response(anyhow::anyhow!(message)).status(),
            StatusCode::INTERNAL_SERVER_ERROR,
            "{message}",
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn home_press_and_home_frame_share_token_error_status() {
    // Exercise both handlers with identical host/caller headers. The product
    // router also checks which failures admission masks before the handlers.
    for (case, expected, detail, admission_reaches_handler) in [
        (
            "foreign origin",
            StatusCode::FORBIDDEN,
            "Home browser request",
            false,
        ),
        (
            "null origin",
            StatusCode::FORBIDDEN,
            "Home browser request",
            false,
        ),
        (
            "missing origin",
            StatusCode::FORBIDDEN,
            "Home browser request",
            false,
        ),
        (
            "missing token",
            StatusCode::FORBIDDEN,
            "missing home launch token",
            false,
        ),
        (
            "invalid token",
            StatusCode::FORBIDDEN,
            "invalid home launch token",
            false,
        ),
        (
            "expired token",
            StatusCode::FORBIDDEN,
            "home launch token expired",
            false,
        ),
        (
            "wrong signer",
            StatusCode::FORBIDDEN,
            "invalid home launch token",
            false,
        ),
        (
            "wrong owner grant",
            StatusCode::FORBIDDEN,
            "authority context mismatch",
            false,
        ),
        (
            "duplicate token",
            StatusCode::FORBIDDEN,
            "duplicate home launch token",
            false,
        ),
        (
            "duplicate Cookie",
            StatusCode::FORBIDDEN,
            "duplicate Cookie headers",
            true,
        ),
        (
            "invalid Cookie",
            StatusCode::FORBIDDEN,
            "invalid Cookie header",
            true,
        ),
        (
            "duplicate session cookie",
            StatusCode::FORBIDDEN,
            " cookies",
            true,
        ),
        (
            "conflicting tokens",
            StatusCode::FORBIDDEN,
            "conflicting Home launch-token",
            true,
        ),
        (
            "missing host",
            StatusCode::FORBIDDEN,
            "Home browser request",
            false,
        ),
        (
            "invalid host",
            StatusCode::FORBIDDEN,
            "request Host header is invalid",
            false,
        ),
        (
            "inactive grant",
            StatusCode::FORBIDDEN,
            "auth session is not active",
            false,
        ),
        (
            "mismatched grant",
            StatusCode::FORBIDDEN,
            "authority context mismatch",
            false,
        ),
        (
            "unauthorized grant",
            StatusCode::FORBIDDEN,
            "auth session grant is not authorized",
            false,
        ),
        (
            "corrupt grant",
            StatusCode::INTERNAL_SERVER_ERROR,
            "device launch grant",
            false,
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let context = local_home_launch_token_context(dir.path()).unwrap();
        let token =
            issue_home_launch_token_with_context(dir.path(), HOME_CAPSULE_ID, &context).unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("host", HeaderValue::from_static("localhost:61180"));
        headers.insert("origin", HeaderValue::from_static("http://localhost:61180"));
        headers.insert(
            "x-elastos-home-token",
            HeaderValue::from_str(&token).unwrap(),
        );
        headers.insert("content-type", HeaderValue::from_static("application/json"));
        let cookie_name = home_session_cookie_name(&headers).unwrap();
        let grant_path =
            home_launch_auth_data_dir(dir.path()).join("ElastOS/System/device-launch-grant.json");
        match case {
            "foreign origin" => {
                headers.insert(
                    "origin",
                    HeaderValue::from_static("http://elsewhere.invalid"),
                );
            }
            "null origin" => {
                headers.insert("origin", HeaderValue::from_static("null"));
            }
            "missing origin" => {
                headers.remove("origin");
            }
            "missing token" => {
                headers.remove("x-elastos-home-token");
            }
            "invalid token" => {
                headers.insert("x-elastos-home-token", HeaderValue::from_static("invalid"));
            }
            "expired token" => {
                let expired = issue_expired_home_launch_token_with_context(
                    dir.path(),
                    HOME_CAPSULE_ID,
                    &context,
                )
                .unwrap();
                headers.insert(
                    "x-elastos-home-token",
                    HeaderValue::from_str(&expired).unwrap(),
                );
            }
            "wrong signer" => {
                let other = tempfile::tempdir().unwrap();
                let other_context = local_home_launch_token_context(other.path()).unwrap();
                let other_token = issue_home_launch_token_with_context(
                    other.path(),
                    HOME_CAPSULE_ID,
                    &other_context,
                )
                .unwrap();
                headers.insert(
                    "x-elastos-home-token",
                    HeaderValue::from_str(&other_token).unwrap(),
                );
            }
            "duplicate token" => {
                headers.append(
                    "x-elastos-home-token",
                    HeaderValue::from_str(&token).unwrap(),
                );
            }
            "duplicate Cookie" => {
                headers.append("cookie", HeaderValue::from_static("a=1"));
                headers.append("cookie", HeaderValue::from_static("b=2"));
            }
            "invalid Cookie" => {
                headers.insert("cookie", HeaderValue::from_bytes(b"a=\xff").unwrap());
            }
            "duplicate session cookie" => {
                headers.insert(
                    "cookie",
                    HeaderValue::from_str(&format!("{cookie_name}={token}; {cookie_name}={token}"))
                        .unwrap(),
                );
            }
            "conflicting tokens" => {
                headers.insert(
                    "cookie",
                    HeaderValue::from_str(&format!("{cookie_name}=invalid")).unwrap(),
                );
            }
            "missing host" => {
                headers.remove("host");
            }
            "invalid host" => {
                headers.insert("host", HeaderValue::from_static("user@localhost:61180"));
            }
            "inactive grant" => {
                std::fs::remove_file(&grant_path).unwrap();
            }
            "mismatched grant" | "unauthorized grant" | "wrong owner grant" => {
                let mut grant: serde_json::Value =
                    serde_json::from_slice(&std::fs::read(&grant_path).unwrap()).unwrap();
                if case == "mismatched grant" {
                    grant["grant_id"] = json!("other-grant");
                } else if case == "wrong owner grant" {
                    grant["principal_id"] = json!("device:did:key:other");
                } else {
                    grant["apps"] = json!([]);
                }
                std::fs::write(&grant_path, serde_json::to_vec(&grant).unwrap()).unwrap();
            }
            "corrupt grant" => {
                std::fs::write(&grant_path, b"{").unwrap();
            }
            _ => unreachable!(),
        }
        let handlers = axum::Router::new()
            .route(
                "/api/apps/home/frame",
                axum::routing::get(gateway_home_system::home_v2_frame),
            )
            .route(
                "/api/apps/home/press",
                axum::routing::post(gateway_home_system::home_v2_press),
            )
            .with_state(test_state(dir.path()));
        for (layer, app) in [
            ("handlers", handlers),
            (
                "admission",
                gateway_router_with_api_url(
                    test_state(dir.path()),
                    "http://localhost:61180".to_string(),
                ),
            ),
        ] {
            let mut statuses = Vec::new();
            let mut answers = Vec::new();
            for (method, uri) in [
                ("POST", "/api/apps/home/press"),
                ("GET", "/api/apps/home/frame?app=documents"),
            ] {
                let mut request = Request::builder().method(method).uri(uri);
                *request.headers_mut().unwrap() = headers.clone();
                let body = if method == "GET" {
                    Body::empty()
                } else {
                    Body::from(r#"{"app":"documents","revision":1,"action":"save"}"#)
                };
                let response = app
                    .clone()
                    .oneshot(request.body(body).unwrap())
                    .await
                    .unwrap();
                let status = response.status();
                let answer = axum::body::to_bytes(response.into_body(), usize::MAX)
                    .await
                    .unwrap();
                let answer = String::from_utf8_lossy(&answer);
                statuses.push(status);
                if layer == "handlers" || admission_reaches_handler {
                    assert_eq!(status, expected, "{case}, {layer}, {method}: {answer}");
                    assert!(
                        answer.contains(detail),
                        "{case}, {layer}, {method}: {answer}"
                    );
                } else {
                    assert_eq!(
                        status,
                        StatusCode::FORBIDDEN,
                        "{case}, {layer}, {method}: {answer}"
                    );
                    assert_eq!(
                        answer, "Gateway request requires an admitted host and caller",
                        "{case}, {layer}, {method}"
                    );
                    assert!(!answer.contains("device launch grant"));
                }
                answers.push(answer.into_owned());
            }
            assert_eq!(statuses[0], statuses[1], "{case}, {layer}");
            assert_eq!(answers[0], answers[1], "{case}, {layer}");
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn home_press_refuses_guest_app_and_foreign_origin_before_runtime_access() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let guest = passkey_authority_with_name_role(
        dir.path(),
        Some("guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let app_token = app_token_for_authority(dir.path(), "documents", &owner);
    let gui_token = app_token_for_authority(dir.path(), "home-gui", &owner);
    let cli_token = app_token_for_authority(dir.path(), "home-cli", &owner);
    let system_token = app_token_for_authority(dir.path(), "system", &owner);
    let app = gateway_router(test_state(dir.path()));
    let body = json!({ "app": "documents", "revision": 1, "action": "save" });
    for (token, origin) in [
        (guest.home_token.as_str(), Some("http://elsewhere.invalid")),
        (app_token.as_str(), Some("http://localhost:61180")),
        (app_token.as_str(), Some("null")),
        (gui_token.as_str(), Some("null")),
        (cli_token.as_str(), Some("null")),
        (system_token.as_str(), Some("null")),
        (owner.home_token.as_str(), Some("http://elsewhere.invalid")),
        (owner.home_token.as_str(), Some("null")),
        (owner.home_token.as_str(), None),
    ] {
        assert_press_refuses_before_body(
            &app,
            "/api/apps/home/press",
            Some(token),
            origin,
            StatusCode::FORBIDDEN,
        )
        .await;
        let (status, answer) = press_body(&app, token, origin, &body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{answer}");
    }
    assert_press_refuses_before_body(
        &app,
        "/api/apps/home/press",
        None,
        Some("http://localhost:61180"),
        StatusCode::FORBIDDEN,
    )
    .await;
    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .method("POST")
                .uri("/api/apps/home/press")
                .header("x-elastos-home-token", &owner.home_token)
                .header("content-type", "application/json")
                .body(Body::from(" ".repeat(1025)))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let (status, answer) = press_body(
        &app,
        &owner.home_token,
        Some("http://localhost:61180"),
        &body,
    )
    .await;
    assert_eq!(
        status,
        StatusCode::BAD_GATEWAY,
        "the owner reaches the unavailable Runtime: {answer}"
    );
    let (guest_status, guest_answer) = press_body(
        &app,
        &guest.home_token,
        Some("http://localhost:61180"),
        &body,
    )
    .await;
    assert_eq!(
        guest_status,
        StatusCode::BAD_GATEWAY,
        "a signed-in guest reaches the unavailable Runtime for their own press: {guest_answer}"
    );
}

#[cfg(unix)]
async fn started_v2_resident(
    provider: &Arc<elastos_compute::providers::ComponentProvider>,
) -> elastos_compute::CapsuleHandle {
    use elastos_compute::ComputeProvider;

    let bytes = wat::parse_str(include_str!(
        "../../../../../tests/fixtures/components/v2-resident.wat"
    ))
    .unwrap();
    let manifest_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/components/bus-v1/capsule.json");
    let mut manifest: elastos_common::CapsuleManifest =
        serde_json::from_slice(&std::fs::read(manifest_path).unwrap()).unwrap();
    manifest.bus_contract = Some(elastos_common::ELASTOS_BUS_V2_CONTRACT.into());
    manifest.wit_world_sha256 = Some(elastos_common::elastos_bus_v2_wit_sha256());
    let handle = provider.load_admitted(bytes, manifest).await.unwrap();
    ComputeProvider::start(provider.as_ref(), &handle)
        .await
        .unwrap();
    handle
}

#[cfg(unix)]
async fn register_documents_resident(runtime: &crate::runtime::Runtime, id: &str, principal: &str) {
    runtime.hold_capsule_registry_for_test().await.insert(
        id.to_string(),
        crate::runtime::RunningCapsuleInfo {
            bundle_cid: None,
            id: id.to_string(),
            name: "documents".into(),
            status: "running".into(),
            capsule_type: elastos_common::CapsuleType::Wasm,
            handle: None,
            session_id: id.to_string(),
            principal: Some(principal.to_string()),
            cause: None,
            authority_settled: false,
            wipe_failed: false,
            ended_at: None,
        },
    );
}

#[tokio::test]
async fn gateway_picker_authenticates_before_parsing() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    // Call the handler directly so outer gateway admission cannot mask an extractor error.
    let app = axum::Router::new()
        .route(
            "/picker",
            axum::routing::post(gateway_home_system::home_v2_frame_picker),
        )
        .with_state(test_state(dir.path()));
    for (token, expected, detail) in [
        (
            "invalid",
            StatusCode::FORBIDDEN,
            "invalid home launch token",
        ),
        (
            owner.home_token.as_str(),
            StatusCode::BAD_REQUEST,
            "Failed to parse the request body as JSON",
        ),
    ] {
        let request = test_browser_request("localhost:61180", "http://localhost:61180")
            .method("POST")
            .uri("/picker")
            .header("x-elastos-home-token", token)
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from("{"))
            .unwrap();
        let reply = app.clone().oneshot(request).await.unwrap();
        assert_eq!(reply.status(), expected);
        let body = axum::body::to_bytes(reply.into_body(), 8192).await.unwrap();
        assert!(String::from_utf8_lossy(&body).contains(detail), "{body:?}");
    }
}

#[tokio::test]
async fn resident_picker_authenticates_before_parsing() {
    use crate::api::server;
    let dir = tempfile::tempdir().unwrap();
    let config = server::tests::server_config(&dir).await;
    let sessions = config.session_registry;
    let owner = sessions
        .create_session(elastos_runtime::session::SessionType::Shell, None)
        .await;
    let shells = crate::api::handlers::attach::AttachShells::default();
    shells.note_frame(&owner.token, "owner");
    let app = server::resident_frame_routes(config.runtime, sessions, shells);
    for (token, expected, detail) in [
        ("invalid", StatusCode::UNAUTHORIZED, "no session"),
        (
            owner.token.as_str(),
            StatusCode::BAD_REQUEST,
            "Failed to parse the request body as JSON",
        ),
    ] {
        let request = Request::post("/api/residents/frame/picker")
            .header(AUTHORIZATION, format!("Bearer {token}"))
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from("{"))
            .unwrap();
        let reply = app.clone().oneshot(request).await.unwrap();
        assert_eq!(reply.status(), expected);
        let body = axum::body::to_bytes(reply.into_body(), 8192).await.unwrap();
        assert!(
            String::from_utf8_lossy(&body).starts_with(detail),
            "{body:?}"
        );
    }
    for (content_type, body, expected) in [
        (
            "text/plain",
            "{}".into(),
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
        ),
        (
            "application/json",
            " ".repeat(8193),
            StatusCode::PAYLOAD_TOO_LARGE,
        ),
        (
            "application/json",
            "{}".into(),
            StatusCode::UNPROCESSABLE_ENTITY,
        ),
    ] {
        let request = Request::post("/api/residents/frame/picker")
            .header(AUTHORIZATION, format!("Bearer {}", owner.token))
            .header(CONTENT_TYPE, content_type)
            .body(Body::from(body))
            .unwrap();
        assert_eq!(
            app.clone().oneshot(request).await.unwrap().status(),
            expected
        );
    }
}

#[cfg(unix)]
enum PickerCase {
    Gateway,
    Resident,
    ClosedPipe,
    Spent,
    SignedOut(crate::auth::RuntimePrincipalRole),
    Many,
}

/// An app holds 32 files. The one that makes room for the next ends there and
/// then, and the others end with the person's sign-in.
#[cfg(unix)]
#[tokio::test]
async fn a_shared_file_that_makes_room_ends_and_the_rest_end_at_sign_out() {
    managed_picker_journey(PickerCase::Many).await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_file_the_owner_shared_ends_when_the_owner_signs_out() {
    managed_picker_journey(PickerCase::SignedOut(
        crate::auth::RuntimePrincipalRole::Admin,
    ))
    .await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_file_a_guest_shared_ends_when_the_guest_signs_out() {
    managed_picker_journey(PickerCase::SignedOut(
        crate::auth::RuntimePrincipalRole::Guest,
    ))
    .await;
}

#[cfg(unix)]
#[tokio::test]
async fn picker_revokes_only_the_undelivered_choice_when_the_pipe_closes() {
    managed_picker_journey(PickerCase::ClosedPipe).await;
}

#[cfg(unix)]
#[tokio::test]
async fn picker_reclaims_spent_once_grants_before_selecting() {
    managed_picker_journey(PickerCase::Spent).await;
}

#[cfg(unix)]
#[tokio::test]
async fn gateway_picker_forwards_the_home_choice_to_the_managed_runtime() {
    let _frame_shells = FRAME_SHELL_TEST_LOCK.lock().await;
    managed_picker_journey(PickerCase::Gateway).await;
}

#[cfg(unix)]
#[tokio::test]
async fn resident_picker_uses_parent_files_and_revokes_the_named_apps_read() {
    managed_picker_journey(PickerCase::Resident).await;
}

#[cfg(unix)]
async fn managed_picker_journey(case: PickerCase) {
    let gateway = matches!(case, PickerCase::Gateway);
    use crate::api::server;
    use elastos_compute::providers::{bus2_ui::Block, ComponentProvider};
    use elastos_runtime::capability::Action;

    let home = tempfile::tempdir().unwrap();
    let parent = home.path();
    let role = match &case {
        PickerCase::SignedOut(role) => *role,
        _ => crate::auth::RuntimePrincipalRole::Admin,
    };
    let owner = passkey_authority_with_name_role(parent, None, role);
    let principal = owner.principal_id.as_str();
    let root = crate::auth::store_test_principal_root_protection(parent, principal).localhost_root;
    let child = crate::runtime_control::managed_home_child_data_dir(parent);
    std::fs::create_dir_all(&child).unwrap();
    // The current-thread executor keeps the trusted parent local to this test.
    let _auth = crate::api::gateway::set_test_home_launch_auth_data_dir(parent);
    let chosen = "Documents/Notes 1.md";
    let other = "Pictures/private.png";
    for name in [chosen, other] {
        let uri = format!("{root}/{name}");
        let path = elastos_common::localhost::rooted_localhost_fs_path(
            parent,
            uri.strip_prefix("localhost://").unwrap(),
        )
        .unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        crate::auth::write_principal_root_object(
            parent,
            principal,
            &root,
            &uri,
            &path,
            name.as_bytes(),
        )
        .unwrap();
    }

    let provider = Arc::new(ComponentProvider::new());
    let storage = elastos_storage::providers::LocalFSProvider::new(child.join("storage"))
        .await
        .unwrap();
    let runtime = Arc::new(crate::runtime::Runtime::with_providers_and_component(
        Arc::new(storage),
        vec![],
        Some(provider.clone()),
    ));
    let mut config = server::tests::server_config(&home).await;
    config.runtime = runtime.clone();
    // Attach verifies the Home signature. Runtime storage stays under the child.
    config.data_dir = Some(parent.to_owned());
    let secret = "picker-fixture";
    config.attach_secret = Some(secret.into());
    let store = config.capability_store.clone();
    let manager = config.capability_manager.clone();
    let pending = config.pending_store.clone();
    let providers = Arc::new(ProviderRegistry::new());
    runtime
        .set_provider_registry(
            providers.clone(),
            manager.clone(),
            pending.clone(),
            child.clone(),
        )
        .await;
    runtime
        .configure_capsule_admission(&child, &[], true)
        .await
        .unwrap();
    let name = "picker-reader";
    let folder = child.join(name);
    std::fs::create_dir_all(&folder).unwrap();
    let mut manifest: elastos_common::CapsuleManifest =
        serde_json::from_str(&crate::runtime::tests::component_manifest_json(name)).unwrap();
    manifest.bus_contract = Some(elastos_common::ELASTOS_BUS_V2_CONTRACT.into());
    manifest.wit_world_sha256 = Some(elastos_common::elastos_bus_v2_wit_sha256());
    manifest.asks = vec![elastos_common::ManifestAsk {
        resource: "localhost://Users/self/Documents/*".into(),
        actions: vec![elastos_common::AskAction::Read],
    }];
    std::fs::write(
        folder.join("capsule.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    let bytes = wat::parse_str(include_str!(
        "../../../../../tests/fixtures/components/v2-resident.wat"
    ))
    .unwrap();
    std::fs::write(folder.join(&manifest.entrypoint), bytes).unwrap();
    let identity = "did:key:z6MkPickerPerson";
    let person = crate::resource_bridge::BridgePrincipal::for_test_with_did(principal, identity);
    let (handle, _) = runtime
        .start_local_with_signer(&folder, vec![], Some(person), Some(name), None)
        .await
        .unwrap();
    let id = handle.id.as_str();
    assert_eq!(
        crate::runtime::tests::wait_v2_status(&runtime, id, true)
            .await
            .status,
        "running"
    );
    let present = || {
        provider.testing_store_v2_frame(
            id,
            Some(principal),
            vec![Block::FilePickerIntent {
                action: "attach".into(),
                spans: vec![],
                grant: None,
                disabled: false,
            }],
        )
    };
    present();
    let revision = provider
        .read_v2_frame(Some(principal), id)
        .await
        .unwrap()
        .revision;

    let server = server::build_router(config).unwrap();
    let attach = Request::post("/api/auth/attach")
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({
                "scope":"shell", "secret":secret, "home_token":owner.home_token
            })
            .to_string(),
        ))
        .unwrap();
    let reply = server.clone().oneshot(attach).await.unwrap();
    assert_eq!(reply.status(), StatusCode::OK);
    let body = axum::body::to_bytes(reply.into_body(), 4096).await.unwrap();
    let attached: Value = serde_json::from_slice(&body).unwrap();
    let bearer = format!("Bearer {}", attached["token"].as_str().unwrap());
    let (app, task) = if gateway {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        write_frame_coords(parent, &url, secret);
        let api = server.clone();
        let task = tokio::spawn(async move { axum::serve(listener, api).await.unwrap() });
        (gateway_router(test_state(parent)), Some(task))
    } else {
        (server.clone(), None)
    };
    let answer = |target: &str, choice: Value, revision: u64| {
        let request = if gateway {
            test_browser_request("localhost:61180", "http://localhost:61180")
                .method("POST")
                .uri("/api/apps/home/frame/picker")
                .header("x-elastos-home-token", &owner.home_token)
        } else {
            Request::post("/api/residents/frame/picker")
                .header(AUTHORIZATION, &bearer)
                .header(crate::api::routes::PICKER_SESSION_HEADER, &owner.session_id)
        };
        let request = request
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({"app":target,"revision":revision,"action":"attach","choice":choice})
                    .to_string(),
            ))
            .unwrap();
        let router = app.clone();
        async move {
            let reply = router.oneshot(request).await.unwrap();
            let status = reply.status();
            let body = axum::body::to_bytes(reply.into_body(), 8192).await.unwrap();
            (status, String::from_utf8(body.to_vec()).unwrap())
        }
    };
    let pick = |target: &str, choice: Value| answer(target, choice, revision);
    let browse = json!({"kind":"browse","directory":"Documents"});
    let (status, body) = pick(if gateway { name } else { id }, browse).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap(),
        json!({
            "entries":[{"name":"Notes 1.md","uri":chosen,"directory":false}],"next":null
        })
    );
    let select = |uri: &str| json!({"kind":"selected","uri":uri});
    assert_eq!(
        pick(name, select(other)).await,
        (StatusCode::CONFLICT, "the app cannot read this file".into())
    );
    assert!(pending.list_requests().await.is_empty());
    if matches!(case, PickerCase::Resident) {
        // A choice that names no live sign-in of this person shares nothing.
        for session in [None, Some("auth:someone-else")] {
            let mut request =
                Request::post("/api/residents/frame/picker").header(AUTHORIZATION, &bearer);
            if let Some(session) = session {
                request = request.header(crate::api::routes::PICKER_SESSION_HEADER, session);
            }
            let body =
                json!({"app":name,"revision":revision,"action":"attach","choice":select(chosen)});
            let request = request
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap();
            let reply = server.clone().oneshot(request).await.unwrap();
            assert_eq!(reply.status(), StatusCode::CONFLICT);
            let body = axum::body::to_bytes(reply.into_body(), 8192).await.unwrap();
            assert_eq!(body, "sign in again to share a file");
        }
        assert!(pending.list_requests().await.is_empty());
    }
    if matches!(case, PickerCase::Spent) {
        use elastos_runtime::capability::{
            pending::{MAX_PENDING_PER_SESSION, MAX_PENDING_REQUESTS},
            GrantDuration, ResourceId, TokenConstraints,
        };
        use elastos_runtime::session::SessionId;
        let resource = ResourceId::new("localhost://old");
        for n in 0..MAX_PENDING_REQUESTS {
            let session = if n == 0 {
                id.to_owned()
            } else {
                format!("used-{}", n / MAX_PENDING_PER_SESSION)
            };
            let request = pending
                .create_request(SessionId(session.clone()), resource.clone(), Action::Read)
                .await;
            let token = manager.grant(
                &session,
                resource.clone(),
                Action::Read,
                TokenConstraints::new(0, false, None, Some(1)),
                None,
            );
            pending
                .grant_request(request.id.as_str(), token, GrantDuration::Once)
                .await
                .unwrap();
        }
        let full = pending.list_requests().await;
        assert_eq!(full.len(), MAX_PENDING_REQUESTS);
        // A guest can still hold a spent token for an open stream.
        let held = full.iter().find(|r| r.session_id.as_str() == id).unwrap();
        let token = held.granted_token().unwrap();
        manager
            .validate(token, id, Action::Read, &resource, None)
            .await
            .unwrap();
        let encoded = crate::app_grant_id::id_for_app(token).unwrap();
        provider
            .testing_hold_grant(&handle.id, &encoded, resource.as_str(), "read")
            .await;
        // Store retention protects decisions made in the current second.
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        assert_eq!(
            pick(name, select(chosen)).await,
            (StatusCode::CONFLICT, "the capability store is full".into())
        );
        assert!(pending
            .get_request(held.id.as_str())
            .await
            .unwrap()
            .is_granted());
        runtime.host_state().revoke_grant(&handle.id, &encoded);
        for row in full.iter().filter(|r| r.id != held.id) {
            let token = row.granted_token().unwrap();
            manager
                .validate(
                    token,
                    row.session_id.as_str(),
                    Action::Read,
                    &resource,
                    None,
                )
                .await
                .unwrap();
            assert!(!manager.can_still_validate(token).await);
        }
        assert_eq!(pick(name, json!({"kind":"browse"})).await.0, StatusCode::OK);
        assert!(pending.list_requests().await.iter().all(|r| r.is_granted()));
    }
    assert_eq!(
        pick(name, select(chosen)).await,
        (StatusCode::OK, r#"{"answered":true}"#.into())
    );
    let rows = pending.list_requests().await;
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row.session_id.as_str(), id);
    assert_eq!(row.action, Action::Read);
    assert_eq!(row.resource.as_str(), format!("{root}/{chosen}"));
    let token = row.granted_token().unwrap();
    assert_eq!(token.capsule(), id);
    assert_eq!(token.resource(), &row.resource);
    assert_eq!(token.action(), Action::Read);
    // The grant is this person's, and the app cannot read that from its id.
    assert_eq!(token.principal_did(), Some(identity));
    assert_eq!(row.principal_did.as_deref(), Some(identity));
    assert!(manager.can_still_validate(token).await);
    let grant = crate::app_grant_id::id_for_app(token).unwrap();
    let read = || provider.testing_picker_read(&handle.id, &grant, "elastos://picker/selection");
    assert_eq!(read().await.unwrap(), chosen.as_bytes());
    assert_eq!(
        provider
            .testing_picker_read(&handle.id, &grant, row.resource.as_str())
            .await,
        Err("denied: the grant does not read that resource".into())
    );

    if matches!(case, PickerCase::ClosedPipe) {
        use elastos_runtime::capability::{token::TokenId, RequestStatus, Settler};
        use elastos_runtime::primitives::audit::AuditEvent;
        present();
        let next = provider
            .read_v2_frame(Some(principal), id)
            .await
            .unwrap()
            .revision;
        provider
            .close_next_picker_pipe
            .store(true, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(
            answer(name, select(chosen), next).await,
            (
                StatusCode::CONFLICT,
                "the guest event pipe is closed".into()
            )
        );
        let rows = pending.list_requests().await;
        assert_eq!(rows.len(), 2);
        let failed = rows.iter().find(|r| r.id != row.id).unwrap();
        assert!(
            matches!(&failed.status, RequestStatus::Denied { reason, settled_by: Settler::Runtime }
            if reason == "the guest event pipe is closed"),
            "Runtime should deny the undelivered choice"
        );
        let failed_id = manager
            .audit_log()
            .recent_events(16)
            .into_iter()
            .find_map(|event| match event {
                AuditEvent::CapabilityGrant {
                    token_id,
                    capsule_id,
                    ..
                } if capsule_id == id && token_id != token.id().to_string() => {
                    Some(TokenId::from_hex(&token_id).unwrap())
                }
                _ => None,
            })
            .expect("the second grant was issued before the receiver closed");
        assert!(store.is_token_revoked(&failed_id).await);
        assert!(manager.can_still_validate(token).await);
        assert!(pending
            .get_request(row.id.as_str())
            .await
            .unwrap()
            .is_granted());
        assert_eq!(read().await.unwrap(), chosen.as_bytes());
        assert_eq!(
            answer(name, json!({"kind":"cancelled"}), next).await,
            (StatusCode::OK, r#"{"answered":true}"#.into())
        );
    }

    if matches!(case, PickerCase::Many) {
        for _ in 0..32 {
            present();
            let shown = provider.read_v2_frame(Some(principal), id).await.unwrap();
            assert_eq!(
                answer(name, select(chosen), shown.revision).await,
                (StatusCode::OK, r#"{"answered":true}"#.into())
            );
        }
        let live = || async {
            let rows = pending.list_requests().await;
            assert_eq!(rows.len(), 33);
            let mut live = 0;
            for row in rows.iter().filter(|row| row.is_granted()) {
                live += usize::from(
                    manager
                        .can_still_validate(row.granted_token().unwrap())
                        .await,
                );
            }
            live
        };
        assert!(!manager.can_still_validate(token).await, "the first one");
        assert_eq!(live().await, 32);
        assert_eq!(read().await, Err("denied: the grant is closed".into()));
        let rows = pending.list_requests().await;
        let kept = rows.iter().find(|row| row.is_granted()).unwrap();
        let kept = crate::app_grant_id::id_for_app(kept.granted_token().unwrap()).unwrap();
        let read = || provider.testing_picker_read(&handle.id, &kept, "elastos://picker/selection");
        assert_eq!(read().await.unwrap(), chosen.as_bytes());
        // An ordinary grant pushes out the oldest file as a newer file does.
        let read = |token: &str| {
            let (id, token) = (handle.id.clone(), token.to_owned());
            let provider = provider.clone();
            async move {
                let selection = "elastos://picker/selection";
                provider.testing_picker_read(&id, &token, selection).await
            }
        };
        provider
            .testing_allowed_request(&handle.id, "ordinary", "localhost://Local/a")
            .await;
        assert_eq!(live().await, 31, "an ordinary grant pushed out a file");
        let mut held = Vec::new();
        for row in pending.list_requests().await {
            if let Some(token) = row.granted_token().filter(|_| row.is_granted()) {
                if manager.can_still_validate(token).await {
                    held.push((
                        token.clone(),
                        crate::app_grant_id::id_for_app(token).unwrap(),
                    ));
                }
            }
        }
        let state = test_state(parent);
        crate::auth::revoke_session_grant(
            &state.data_dir,
            &owner.session_id,
            crate::auth::now_ts(),
        )
        .unwrap();
        // Many windows and the app ask at once. None is ahead of the end.
        let (host, files) = (runtime.host_state(), runtime.shared_files());
        let window = |at: usize| {
            let (host, files, provider) = (&host, &files, &provider);
            let (app, read, manager) = (&handle.id, &read, &manager);
            let (right, token) = &held[at];
            async move {
                files.end_signed_out(id, Some(host), Some(provider)).await;
                assert!(!host.guest_holds_grant(app, token), "file {at}");
                assert!(!manager.can_still_validate(right).await, "file {at}");
                read(token).await
            }
        };
        for ended in futures_util::future::join_all((0..held.len()).map(window)).await {
            assert_eq!(ended, Err("denied: the grant is closed".into()));
        }
        assert_eq!(live().await, 0);
        runtime.stop_capsule_by_id(id).await.unwrap();
        return;
    }

    if matches!(case, PickerCase::SignedOut(_)) {
        use elastos_runtime::capability::{RequestStatus, Settler};
        provider.testing_store_v2_frame(
            id,
            Some(principal),
            vec![Block::image(
                runtime.host_state().guest_grant_name(&handle.id, &grant),
                row.resource.as_str(),
            )],
        );
        let screen = || {
            let request = Request::get(format!(
                "/api/residents/frame?app={name}&principal={principal}"
            ))
            .header(AUTHORIZATION, &bearer)
            .body(Body::empty())
            .unwrap();
            let router = server.clone();
            async move {
                let reply = router.oneshot(request).await.unwrap();
                let body = axum::body::to_bytes(reply.into_body(), 8192).await.unwrap();
                serde_json::from_slice::<Value>(&body).unwrap()["nodes"][0]["empty"].clone()
            }
        };
        assert_eq!(screen().await, json!(false));
        // Another owner stays, or the last sign-out would lock Home and end the
        // file for that reason.
        passkey_authority_with_name_role_credential(
            parent,
            Some("Other owner"),
            crate::auth::RuntimePrincipalRole::Admin,
            "other-owner-who-stays",
        );
        let reply = gateway_router(test_state(parent))
            .oneshot(
                test_browser_request("localhost:61180", "http://localhost:61180")
                    .method("POST")
                    .uri("/api/auth/sessions/sign-out")
                    .header("x-elastos-home-token", &owner.home_token)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(reply.status(), StatusCode::OK);
        // The app still runs. Whichever comes first, its next read or the
        // next screen, finds the right gone.
        if matches!(
            case,
            PickerCase::SignedOut(crate::auth::RuntimePrincipalRole::Guest)
        ) {
            assert_eq!(screen().await, json!(true));
        }
        assert_eq!(read().await, Err("denied: the grant is closed".into()));
        assert_eq!(screen().await, json!(true));
        assert!(!manager.can_still_validate(token).await);
        let settled = pending.get_request(row.id.as_str()).await.unwrap();
        assert!(
            matches!(&settled.status, RequestStatus::Denied { reason, settled_by: Settler::Runtime }
                if reason == "the person who shared this file signed out"),
            "{:?}",
            settled.status
        );
        present();
        let next = provider
            .read_v2_frame(Some(principal), id)
            .await
            .unwrap()
            .revision;
        assert_eq!(
            answer(name, select(chosen), next).await,
            (StatusCode::CONFLICT, "sign in again to share a file".into())
        );
        assert_eq!(pending.list_requests().await.len(), 1);
        runtime.stop_capsule_by_id(id).await.unwrap();
        return;
    }

    let answer = server
        .oneshot(
            Request::delete(format!("/api/capability/{}", row.id))
                .header(AUTHORIZATION, &bearer)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(answer.status(), StatusCode::OK);
    assert!(pending
        .get_request(row.id.as_str())
        .await
        .unwrap()
        .is_denied());
    assert!(!manager.can_still_validate(token).await);
    assert_eq!(read().await, Err("denied: the grant is closed".into()));
    assert!(!child.join("localhost").exists());
    runtime.stop_capsule_by_id(id).await.unwrap();
    if let Some(task) = task {
        task.abort();
        let _ = task.await;
    }
}

#[cfg(unix)]
#[tokio::test]
async fn guest_reads_and_presses_their_own_documents_frame() {
    use elastos_compute::providers::bus2_ui::{Block, Span};
    use elastos_compute::ComputeProvider;

    let _frame_shells = FRAME_SHELL_TEST_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let guest = passkey_authority_with_name_role(
        dir.path(),
        Some("guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let provider = Arc::new(elastos_compute::providers::ComponentProvider::new());
    let owner_handle = started_v2_resident(&provider).await;
    let guest_handle = started_v2_resident(&provider).await;
    let note = |text: &str| {
        vec![
            Block::text(text),
            Block::Button {
                action: "save".into(),
                spans: vec![Span::Plain("Save".into())],
                grant: None,
                disabled: false,
            },
        ]
    };
    provider.testing_store_v2_frame(
        &owner_handle.id.0,
        Some(owner.principal_id.as_str()),
        note("owner note"),
    );
    provider.testing_store_v2_frame(
        &guest_handle.id.0,
        Some(guest.principal_id.as_str()),
        note("guest note"),
    );
    let storage = elastos_storage::providers::LocalFSProvider::new(dir.path().join("storage"));
    let runtime = Arc::new(crate::runtime::Runtime::with_providers_and_component(
        Arc::new(storage.await.unwrap()),
        Vec::new(),
        Some(provider.clone()),
    ));
    register_documents_resident(&runtime, &owner_handle.id.0, &owner.principal_id).await;
    register_documents_resident(&runtime, &guest_handle.id.0, &guest.principal_id).await;
    let secret = "guest-documents-frame";
    let (api_url, runtime_task, _, _, _) = spawn_frame_runtime(dir.path(), runtime, secret).await;
    write_frame_coords(dir.path(), &api_url, secret);
    let app = gateway_router(test_state(dir.path()));

    let (guest_status, guest_body) = frame_body(&app, &guest.home_token, "app=documents").await;
    assert_eq!(guest_status, StatusCode::OK, "{guest_body}");
    assert!(
        guest_body.contains("guest note"),
        "the guest sees their own document, got {guest_body}"
    );
    assert!(
        !guest_body.contains("owner note"),
        "the guest does not see the owner's document, got {guest_body}"
    );
    let request = test_browser_request("localhost:61180", "http://localhost:61180");
    let name = home_session_cookie_name(request.headers_ref().unwrap()).unwrap();
    let request = request
        .uri("/api/apps/home/frame?app=documents")
        .header(COOKIE, format!("{name}={}", owner.home_token))
        .body(Body::empty())
        .unwrap();
    let reply = app.clone().oneshot(request).await.unwrap();
    let body = reply.into_body();
    let bytes = axum::body::to_bytes(body, 65536).await.unwrap();
    assert!(String::from_utf8_lossy(&bytes).contains("owner note"));
    gateway_home_system::drop_frame_shells_for(&owner.principal_id).await;
    let (owner_status, owner_body) = frame_body(&app, &owner.home_token, "app=documents").await;
    assert_eq!(owner_status, StatusCode::OK, "{owner_body}");
    assert!(owner_body.contains("owner note"), "{owner_body}");
    assert!(!owner_body.contains("guest note"), "{owner_body}");
    let (foreign_status, foreign_body) = frame_body(
        &app,
        &guest.home_token,
        &format!("app={}", owner_handle.id.0),
    )
    .await;
    assert_eq!(foreign_status, StatusCode::OK, "{foreign_body}");
    assert!(
        !foreign_body.contains("owner note"),
        "naming the owner's resident does not reveal it, got {foreign_body}"
    );

    let guest_frame: serde_json::Value = serde_json::from_str(&guest_body).unwrap();
    let revision = guest_frame["revision"].as_u64().unwrap();
    let press = json!({ "app": "documents", "revision": revision, "action": "save" });
    let (press_status, press_answer) = press_body(
        &app,
        &guest.home_token,
        Some("http://localhost:61180"),
        &press,
    )
    .await;
    assert_eq!(press_status, StatusCode::NO_CONTENT, "{press_answer}");
    let (again_status, again_answer) = press_body(
        &app,
        &guest.home_token,
        Some("http://localhost:61180"),
        &press,
    )
    .await;
    assert_eq!(again_status, StatusCode::CONFLICT, "{again_answer}");
    assert_eq!(again_answer, "the button was already pressed");
    let stolen = json!({
        "app": owner_handle.id.0,
        "revision": revision,
        "action": "save",
    });
    let (stolen_status, stolen_answer) = press_body(
        &app,
        &guest.home_token,
        Some("http://localhost:61180"),
        &stolen,
    )
    .await;
    assert_eq!(stolen_status, StatusCode::CONFLICT, "{stolen_answer}");
    assert_eq!(stolen_answer, "the frame belongs to another principal");
    let owner_frame: serde_json::Value = serde_json::from_str(&owner_body).unwrap();
    let owner_press = json!({
        "app": "documents",
        "revision": owner_frame["revision"].as_u64().unwrap(),
        "action": "save",
    });
    let (owner_press_status, owner_press_answer) = press_body(
        &app,
        &owner.home_token,
        Some("http://localhost:61180"),
        &owner_press,
    )
    .await;
    assert_eq!(
        owner_press_status,
        StatusCode::NO_CONTENT,
        "the owner's button is still unpressed: {owner_press_answer}"
    );

    ComputeProvider::stop(provider.as_ref(), &guest_handle)
        .await
        .unwrap();
    ComputeProvider::stop(provider.as_ref(), &owner_handle)
        .await
        .unwrap();
    runtime_task.abort();
    let _ = runtime_task.await;
}

#[cfg(unix)]
#[tokio::test]
async fn resident_press_requires_shell_principal_and_refuses_stale_and_second_press() {
    use elastos_compute::ComputeProvider;
    use elastos_runtime::session::{SessionRegistry, SessionType};

    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let app_token = app_token_for_authority(dir.path(), "documents", &owner);
    let PressFixture {
        runtime,
        provider,
        handle,
        old,
        current,
    } = press_fixture(dir.path(), &owner.principal_id).await;
    let sessions = Arc::new(SessionRegistry::new(Arc::new(
        elastos_runtime::primitives::audit::AuditLog::new(),
    )));
    let shells = crate::api::handlers::attach::AttachShells::default();
    let shell = sessions.create_session(SessionType::Shell, None).await;
    shells.note_frame(&shell.token, &owner.principal_id);
    let other = sessions.create_session(SessionType::Shell, None).await;
    shells.note_frame(&other.token, "another-person");
    let ordinary = sessions.create_session(SessionType::Shell, None).await;
    let guest = sessions.create_session(SessionType::Capsule, None).await;
    let app = Router::new()
        .route(
            "/api/residents/press",
            post(crate::api::routes::resident_press),
        )
        .layer(Extension(runtime))
        .layer(Extension(sessions))
        .layer(Extension(shells));
    let body = json!({ "app": handle.id.0, "revision": current, "action": "save",
        "principal": owner.principal_id });
    for (token, expected, reason) in [
        (None, StatusCode::UNAUTHORIZED, "no session"),
        (
            Some(guest.token.as_str()),
            StatusCode::FORBIDDEN,
            "guest session",
        ),
        (
            Some(app_token.as_str()),
            StatusCode::FORBIDDEN,
            "Home app session",
        ),
        (
            Some(ordinary.token.as_str()),
            StatusCode::FORBIDDEN,
            "shell has no frame principal",
        ),
        (
            Some(other.token.as_str()),
            StatusCode::CONFLICT,
            "another principal",
        ),
    ] {
        if expected != StatusCode::CONFLICT {
            assert_press_refuses_before_body(&app, "/api/residents/press", token, None, expected)
                .await;
        }
        let (status, answer) = runtime_press_body(&app, token, &body).await;
        assert_eq!(status, expected, "{answer}");
        assert!(answer.contains(reason), "{answer}");
    }
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/residents/press")
                .header("authorization", format!("Bearer {}", shell.token))
                .header("content-type", "application/json")
                .body(Body::from(" ".repeat(1025)))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let mut stale = body.clone();
    stale["revision"] = json!(old);
    let (status, answer) = runtime_press_body(&app, Some(&shell.token), &stale).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(answer, "the frame revision is stale");
    let mut forged = body;
    forged["principal"] = json!("another-person");
    let (status, answer) = runtime_press_body(&app, Some(&shell.token), &forged).await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{answer}");
    let (status, answer) = runtime_press_body(&app, Some(&shell.token), &forged).await;
    assert_eq!(status, StatusCode::CONFLICT, "{answer}");
    assert_eq!(answer, "the button was already pressed");
    ComputeProvider::stop(provider.as_ref(), &handle)
        .await
        .unwrap();
}

/// A refusal owns the response even when the body cannot be read or decoded.
#[cfg(unix)]
async fn assert_press_refuses_before_body(
    app: &axum::Router,
    route: &str,
    token: Option<&str>,
    origin: Option<&str>,
    expected: StatusCode,
) {
    use std::sync::atomic::{AtomicBool, Ordering};

    for (body, content_type) in [
        ("{}".to_string(), "application/json"),
        ("{".to_string(), "application/json"),
        (" ".repeat(2 * 1024 * 1024 + 1), "application/json"),
        ("{}".to_string(), "text/plain"),
    ] {
        let response = app
            .clone()
            .oneshot(
                press_request(route, token, origin)
                    .header("content-type", content_type)
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), expected, "{route} {content_type}");
    }
    let read = Arc::new(AtomicBool::new(false));
    let body = Body::from_stream(futures_lite::stream::unfold(
        Some(read.clone()),
        |state| async move {
            let read = state?;
            read.store(true, Ordering::SeqCst);
            Some((
                Err::<Bytes, _>(std::io::Error::other("unreadable body")),
                None,
            ))
        },
    ));
    let response = app
        .clone()
        .oneshot(
            press_request(route, token, origin)
                .header("content-type", "application/json")
                .body(body)
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), expected, "{route}");
    assert!(
        !read.load(Ordering::SeqCst),
        "{route} polled a refused body"
    );
}

#[cfg(unix)]
fn press_request(
    route: &str,
    token: Option<&str>,
    origin: Option<&str>,
) -> axum::http::request::Builder {
    let mut request = Request::builder()
        .method("POST")
        .uri(route)
        .header("host", "localhost:61180");
    if let Some(origin) = origin {
        request = request.header("origin", origin);
    }
    if let Some(token) = token {
        request = if route == "/api/apps/home/press" {
            request.header("x-elastos-home-token", token)
        } else {
            request.header("authorization", format!("Bearer {token}"))
        };
    }
    request
}

#[cfg(unix)]
async fn runtime_press_body(
    app: &axum::Router,
    token: Option<&str>,
    body: &serde_json::Value,
) -> (StatusCode, String) {
    let mut request = Request::builder()
        .method("POST")
        .uri("/api/residents/press")
        .header("content-type", "application/json");
    if let Some(token) = token {
        request = request.header(AUTHORIZATION, format!("Bearer {token}"));
    }
    let response = app
        .clone()
        .oneshot(request.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

#[cfg(unix)]
async fn press_body(
    app: &axum::Router,
    token: &str,
    origin: Option<&str>,
    body: &serde_json::Value,
) -> (StatusCode, String) {
    let mut request = Request::builder()
        .method("POST")
        .uri("/api/apps/home/press")
        .header(HOST, "localhost:61180")
        .header("content-type", "application/json")
        .header("x-elastos-home-token", token);
    if let Some(origin) = origin {
        request = request.header("origin", origin);
    }
    let response = app
        .clone()
        .oneshot(request.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

#[cfg(unix)]
fn write_frame_coords(dir: &std::path::Path, api_url: &str, secret: &str) {
    write_frame_coords_at(dir, api_url, secret, std::process::id(), 0o600);
}

#[cfg(unix)]
fn write_frame_coords_at(dir: &std::path::Path, api_url: &str, secret: &str, pid: u32, mode: u32) {
    let coords = json!({
        "api_url": api_url,
        "attach_secret": secret,
        "pid": pid,
        "runtime_kind": crate::runtime_control::RUNTIME_KIND_OPERATOR,
        "binary_sha256": "",
        "policy_sha256": "",
    });
    let path = crate::runtime_control::home_runtime_coord_path(dir);
    std::fs::write(&path, serde_json::to_vec_pretty(&coords).unwrap()).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
}

#[cfg(unix)]
fn frame_runtime_router(
    data_dir: &std::path::Path,
    runtime: Arc<crate::runtime::Runtime>,
    secret: &str,
) -> (
    Router,
    crate::api::handlers::attach::AttachShells,
    Arc<elastos_runtime::primitives::audit::AuditLog>,
    Arc<elastos_runtime::session::SessionRegistry>,
) {
    let shells = crate::api::handlers::attach::AttachShells::default();
    let audit = Arc::new(elastos_runtime::primitives::audit::AuditLog::new());
    let sessions = Arc::new(elastos_runtime::session::SessionRegistry::new(
        audit.clone(),
    ));
    let attach = Router::new()
        .route(
            "/api/auth/attach",
            post(crate::api::handlers::attach::attach),
        )
        .with_state(crate::api::handlers::attach::AttachState {
            data_dir: Some(data_dir.into()),
            session_registry: sessions.clone(),
            secret: secret.to_string(),
            shells: shells.clone(),
        });
    let app = Router::new()
        .route("/api/health", get(crate::api::routes::health))
        .merge(attach)
        .merge(crate::api::server::resident_frame_routes(
            runtime,
            sessions.clone(),
            shells.clone(),
        ));
    (app, shells, audit, sessions)
}

#[cfg(unix)]
#[tokio::test]
async fn signed_in_owner_reads_documents_with_cookie_or_header() {
    check_owner_frame(false).await;
}

#[cfg(unix)]
#[tokio::test]
async fn child_frame_uses_the_parent_owner_and_signer() {
    if crate::binaries::run_isolated(std::thread::current().name().unwrap()) {
        check_owner_frame(true).await;
    }
}

#[cfg(unix)]
async fn check_owner_frame(child: bool) {
    use elastos_compute::ComputeProvider;
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    assert!(crate::api::auth_gateway::owner_setup_completed(dir.path()).unwrap());
    let provider = Arc::new(elastos_compute::providers::ComponentProvider::new());
    let handle = started_v2_resident(&provider).await;
    provider.testing_store_v2_frame(
        &handle.id.0,
        Some(&owner.principal_id),
        vec![elastos_compute::providers::bus2_ui::Block::text(
            "owner note",
        )],
    );
    let storage = elastos_storage::providers::LocalFSProvider::new(dir.path().join("storage"))
        .await
        .unwrap();
    let runtime = Arc::new(crate::runtime::Runtime::with_providers_and_component(
        Arc::new(storage),
        Vec::new(),
        Some(provider.clone()),
    ));
    register_documents_resident(&runtime, &handle.id.0, &owner.principal_id).await;
    let child_dir = dir.path().join("child");
    let _trust = child.then(|| {
        std::fs::create_dir(&child_dir).unwrap();
        let signer = load_existing_gateway_runtime_did(dir.path()).unwrap();
        (
            EnvRestore::set(HOME_LAUNCH_TRUSTED_SIGNER_DID_ENV, signer),
            EnvRestore::set(
                HOME_LAUNCH_TRUSTED_AUTH_DATA_DIR_ENV,
                dir.path().to_str().unwrap().into(),
            ),
        )
    });
    let runtime_dir = if child {
        child_dir.as_path()
    } else {
        dir.path()
    };
    let (app, _, _, _) = frame_runtime_router(runtime_dir, runtime, "frame-secret");
    for cookie in [false, true] {
        let mut request = test_browser_request("localhost:61180", "http://localhost:61180")
            .body(Body::empty())
            .unwrap();
        let headers = request.headers_mut();
        if cookie {
            let name = home_session_cookie_name(headers).unwrap();
            headers.insert(
                "cookie",
                format!("{name}={}", owner.home_token).parse().unwrap(),
            );
        } else {
            headers.insert("x-elastos-home-token", owner.home_token.parse().unwrap());
        }
        let (_context, token) =
            gateway_home_token::require_frame_launch(dir.path(), headers).unwrap();
        let body = gateway_home_system::frame_attach_body("frame-secret", &token);
        let response = app
            .clone()
            .oneshot(
                axum::http::Request::post("/api/auth/attach")
                    .header("content-type", "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let shell: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap(),
        )
        .unwrap();
        let response = app
            .clone()
            .oneshot(
                axum::http::Request::get("/api/residents/frame?app=documents&principal=ignored")
                    .header(
                        AUTHORIZATION,
                        format!("Bearer {}", shell["token"].as_str().unwrap()),
                    )
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let frame: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), 65536)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(frame["nodes"][0]["spans"][0]["text"], "owner note");
    }
    ComputeProvider::stop(provider.as_ref(), &handle)
        .await
        .unwrap();
}

#[cfg(unix)]
async fn spawn_frame_runtime(
    data_dir: &std::path::Path,
    runtime: Arc<crate::runtime::Runtime>,
    secret: &str,
) -> (
    String,
    tokio::task::JoinHandle<()>,
    crate::api::handlers::attach::AttachShells,
    Arc<elastos_runtime::primitives::audit::AuditLog>,
    Arc<elastos_runtime::session::SessionRegistry>,
) {
    let (app, shells, audit, sessions) = frame_runtime_router(data_dir, runtime, secret);
    let (api_url, task) = serve_app_runtime(app).await;
    (api_url, task, shells, audit, sessions)
}

#[cfg(unix)]
async fn serve_app_runtime(app: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_url = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    (api_url, task)
}

/// A frame read that has begun in the app Runtime stands still there until the
/// test lets it go on. What the test does meanwhile happens during the read,
/// however long it takes: the app Runtime's own wait cannot end first.
#[cfg(unix)]
#[derive(Default)]
struct HeldFrameRead {
    hold_next: std::sync::atomic::AtomicBool,
    begun: tokio::sync::Notify,
    go_on: tokio::sync::Notify,
}

#[cfg(unix)]
impl HeldFrameRead {
    fn in_front_of(app: Router) -> (Arc<Self>, Router) {
        use futures_util::FutureExt as _;
        use std::sync::atomic::Ordering;
        let held = Arc::new(Self::default());
        let reads = held.clone();
        let hold = move |request: axum::extract::Request, next: axum::middleware::Next| {
            let reads = reads.clone();
            async move {
                let is_read = request.uri().path() == "/api/residents/frame";
                let mut answer = Box::pin(next.run(request));
                if !is_read || !reads.hold_next.swap(false, Ordering::SeqCst) {
                    return answer.await;
                }
                let early = (&mut answer).now_or_never();
                reads.begun.notify_one();
                reads.go_on.notified().await;
                match early {
                    Some(answer) => answer,
                    None => answer.await,
                }
            }
        };
        (held, app.layer(axum::middleware::from_fn(hold)))
    }

    /// Runs `read` and comes back when it stands still in the app Runtime.
    async fn begin<T: Send + 'static>(
        &self,
        read: impl std::future::Future<Output = T> + Send + 'static,
    ) -> tokio::task::JoinHandle<T> {
        self.hold_next
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let read = tokio::spawn(read);
        self.begun.notified().await;
        read
    }
}

#[cfg(unix)]
fn shell_created(audit: &elastos_runtime::primitives::audit::AuditLog) -> usize {
    use elastos_runtime::primitives::audit::AuditEvent;
    audit
        .recent_events(4_000)
        .iter()
        .filter(|event| {
            matches!(
                event,
                AuditEvent::SessionCreated { session_type, .. } if session_type == "shell"
            )
        })
        .count()
}

/// Newest session rows, labeled the way the ring shows them: `created:shell`
/// or `created:capsule`. A client attach is a capsule session.
#[cfg(unix)]
fn recent_session_labels(
    audit: &elastos_runtime::primitives::audit::AuditLog,
    limit: usize,
) -> Vec<String> {
    use elastos_runtime::primitives::audit::AuditEvent;
    audit
        .recent_events(limit)
        .into_iter()
        .filter_map(|event| match event {
            AuditEvent::SessionCreated { session_type, .. } => {
                Some(format!("created:{session_type}"))
            }
            _ => None,
        })
        .collect()
}

#[cfg(unix)]
#[tokio::test]
async fn a_frame_poll_that_gets_401_attaches_once_more() {
    let _frame_shells = FRAME_SHELL_TEST_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    // Own credential: parallel sign-out tests drop the default principal's shells
    // from the process-wide frame cache.
    let owner = passkey_authority_with_name_role_credential(
        dir.path(),
        None,
        crate::auth::RuntimePrincipalRole::Admin,
        "frame-poll-401",
    );
    let storage = elastos_storage::providers::LocalFSProvider::new(dir.path().join("storage"));
    let runtime = Arc::new(crate::runtime::Runtime::with_providers_and_component(
        Arc::new(storage.await.unwrap()),
        Vec::new(),
        None,
    ));
    let secret = "frame-attach-401";
    let (api_url, task, shells, audit, sessions) =
        spawn_frame_runtime(dir.path(), runtime, secret).await;
    write_frame_coords(dir.path(), &api_url, secret);
    let app = gateway_router(test_state(dir.path()));
    let (status, body) = frame_body(&app, &owner.home_token, "app=app-frame").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(shell_created(&audit), 1);
    let token = shells.frame_tokens()[0].clone();
    sessions.invalidate_session(&token).await;
    let (status, body) = frame_body(&app, &owner.home_token, "app=app-frame").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(shell_created(&audit), 2, "a 401 mints one new shell");
    assert_eq!(shells.frame_tokens().len(), 1);
    let (status, _) = frame_body(&app, &owner.home_token, "app=app-frame").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(shell_created(&audit), 2, "the new shell is reused");
    task.abort();
}

#[cfg(unix)]
#[tokio::test]
async fn a_thousand_frame_polls_keep_one_shell_and_a_restart_mints_once() {
    let _frame_shells = FRAME_SHELL_TEST_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    // Parallel sign-out tests evict the default principal from the process-wide
    // frame cache even when their Home data lives in a different directory.
    let owner = passkey_authority_with_name_role_credential(
        dir.path(),
        None,
        crate::auth::RuntimePrincipalRole::Admin,
        "thousand-frame-polls",
    );
    let storage = elastos_storage::providers::LocalFSProvider::new(dir.path().join("storage"));
    let runtime = Arc::new(crate::runtime::Runtime::with_providers_and_component(
        Arc::new(storage.await.unwrap()),
        Vec::new(),
        None,
    ));
    let secret = "frame-attach-poll";
    let (api_url, task, shells, audit, _sessions) =
        spawn_frame_runtime(dir.path(), runtime, secret).await;
    write_frame_coords(dir.path(), &api_url, secret);
    let app = gateway_router(test_state(dir.path()));
    let (first_status, second_status) = tokio::join!(
        frame_body(&app, &owner.home_token, "app=app-frame"),
        frame_body(&app, &owner.home_token, "app=app-frame"),
    );
    assert_eq!(first_status.0, StatusCode::OK, "{}", first_status.1);
    assert_eq!(second_status.0, StatusCode::OK, "{}", second_status.1);
    assert_eq!(shell_created(&audit), 1, "concurrent polls mint one shell");
    for _ in 0..1_000 {
        let (status, body) = frame_body(&app, &owner.home_token, "app=app-frame").await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    let first = shells.frame_tokens();
    assert_eq!(
        first.len(),
        1,
        "a thousand polls keep one shell, have {first:?}"
    );
    // A poll reuses the shell. It does not attach a client session, so the
    // ring still holds that one shell and nothing else.
    let shells_in_ring = shell_created(&audit);
    let recent = recent_session_labels(&audit, 6);
    assert_eq!(
        shells_in_ring, 1,
        "a thousand polls keep the one shell, recent {recent:?}"
    );
    assert_eq!(
        recent,
        vec!["created:shell".to_string()],
        "a poll does not attach a client session, recent {recent:?}"
    );
    let frame_token = first[0].clone();
    let client = reqwest::Client::new();
    for _ in 0..9 {
        client
            .post(format!("{api_url}/api/auth/attach"))
            .json(&json!({ "secret": secret, "scope": "shell" }))
            .send()
            .await
            .unwrap();
    }
    let (kept_status, kept_body) = frame_body(&app, &owner.home_token, "app=app-frame").await;
    assert_eq!(kept_status, StatusCode::OK, "{kept_body}");
    assert!(
        shells.frame_principal(&frame_token).is_some(),
        "ordinary attach callers do not evict the frame shell"
    );
    task.abort();

    let storage = elastos_storage::providers::LocalFSProvider::new(dir.path().join("storage-2"));
    let restarted = Arc::new(crate::runtime::Runtime::with_providers_and_component(
        Arc::new(storage.await.unwrap()),
        Vec::new(),
        None,
    ));
    let (next_url, next_task, next_shells, next_audit, _next_sessions) =
        spawn_frame_runtime(dir.path(), restarted, "frame-attach-next").await;
    write_frame_coords(dir.path(), &next_url, "frame-attach-next");
    for _ in 0..2 {
        let (status, body) = frame_body(&app, &owner.home_token, "app=app-frame").await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    let second = next_shells.frame_tokens();
    assert_eq!(
        second.len(),
        1,
        "a restarted Runtime keeps one shell, have {second:?}"
    );
    assert_eq!(
        shell_created(&next_audit),
        1,
        "a restart mints the shell once"
    );
    assert_ne!(first, second, "a restart gets a new token");
    next_task.abort();

    let storage = elastos_storage::providers::LocalFSProvider::new(dir.path().join("storage-3"));
    let third = Arc::new(crate::runtime::Runtime::with_providers_and_component(
        Arc::new(storage.await.unwrap()),
        Vec::new(),
        None,
    ));
    let (evict_url, evict_task, evict_shells, _, _) =
        spawn_frame_runtime(dir.path(), third, "frame-attach-evict").await;
    evict_shells.note_frame("not-a-session", "person");
    let missed = reqwest::Client::new()
        .get(format!("{evict_url}/api/residents/frame?app=a&principal=p"))
        .header(AUTHORIZATION, "Bearer not-a-session")
        .send()
        .await
        .unwrap();
    assert_eq!(missed.status(), StatusCode::UNAUTHORIZED);
    assert!(
        evict_shells.frame_principal("not-a-session").is_none(),
        "a validate miss drops the token"
    );
    let client = reqwest::Client::new();
    let mut tokens = Vec::new();
    for _ in 0..9 {
        let value = client
            .post(format!("{evict_url}/api/auth/attach"))
            .json(&json!({ "secret": "frame-attach-evict", "scope": "shell" }))
            .send()
            .await
            .unwrap()
            .json::<serde_json::Value>()
            .await
            .unwrap();
        tokens.push(value["token"].as_str().unwrap().to_string());
    }
    for token in [tokens[0].as_str(), tokens.last().unwrap().as_str()] {
        let refused = client
            .get(format!("{evict_url}/api/residents/frame?app=a&principal=p"))
            .header(AUTHORIZATION, format!("Bearer {token}"))
            .send()
            .await
            .unwrap();
        assert_eq!(refused.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            refused.text().await.unwrap(),
            "shell has no frame principal"
        );
    }
    evict_task.abort();
}

#[cfg(unix)]
#[tokio::test]
async fn a_hostile_frame_stops_reading_past_the_bound() {
    let _frame_shells = FRAME_SHELL_TEST_LOCK.lock().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut buf = [0u8; 2048];
                let Ok(n) = socket.read(&mut buf).await else {
                    return;
                };
                let text = String::from_utf8_lossy(&buf[..n]);
                if text.contains("POST /api/auth/attach") {
                    let body = r#"{"token":"stall-shell"}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                    return;
                }
                let head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    1024 * 1024
                );
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket
                    .write_all(&vec![b'x'; crate::component::V2_FRAME_ANSWER_MAX + 1])
                    .await;
                tokio::time::sleep(std::time::Duration::from_secs(30)).await;
            });
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    write_frame_coords(dir.path(), &api_url, "stall-secret");
    let app = gateway_router(test_state(dir.path()));
    // A read past the bound waits for the 30 s of this server or for Home's own
    // limit. Neither can end while the clock stands still.
    let (status, body) = timeout_on_a_still_clock(
        std::time::Duration::from_millis(800),
        frame_body(&app, &owner.home_token, "app=app-frame"),
    )
    .await
    .expect("the gateway read past 48 KiB");
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&body).unwrap()["nodes"]
            .as_array()
            .map(Vec::len),
        Some(0),
        "{body}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_frame_poll_sends_nothing_to_a_dead_or_open_runtime() {
    let _frame_shells = FRAME_SHELL_TEST_LOCK.lock().await;
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_url = format!("http://{}", listener.local_addr().unwrap());
    let count = hits.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let mut buf = [0u8; 1024];
                let _ = socket.read(&mut buf).await;
                let _ = socket
                    .write_all(
                        b"HTTP/1.1 401 Unauthorized\r\ncontent-length: 0\r\nconnection: close\r\n\r\n",
                    )
                    .await;
            });
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let app = gateway_router(test_state(dir.path()));
    let empty = |body: &str| {
        serde_json::from_str::<serde_json::Value>(body).unwrap()["nodes"]
            .as_array()
            .map(Vec::len)
    };
    write_frame_coords_at(dir.path(), &api_url, "dead-secret", 0, 0o600);
    let (status, body) = frame_body(&app, &owner.home_token, "app=app-frame").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(empty(&body), Some(0), "{body}");
    assert_eq!(
        hits.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "a dead pid is not contacted"
    );

    write_frame_coords_at(
        dir.path(),
        &api_url,
        "open-secret",
        std::process::id(),
        0o644,
    );
    let (status, body) = frame_body(&app, &owner.home_token, "app=app-frame").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(empty(&body), Some(0), "{body}");
    assert_eq!(
        hits.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "a coords file that is not mode 0600 is not contacted"
    );

    write_frame_coords_at(
        dir.path(),
        &api_url,
        "live-secret",
        std::process::id(),
        0o600,
    );
    let (status, body) = frame_body(&app, &owner.home_token, "app=app-frame").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        hits.load(std::sync::atomic::Ordering::SeqCst) >= 1,
        "a live private file is contacted"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn an_evicted_frame_shell_gets_401_and_the_poll_attaches_once() {
    let _frame_shells = FRAME_SHELL_TEST_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    // Own credential: parallel sign-out tests drop the default principal's shells
    // from the process-wide frame cache.
    let owner = passkey_authority_with_name_role_credential(
        dir.path(),
        None,
        crate::auth::RuntimePrincipalRole::Admin,
        "evicted-frame-shell",
    );
    let storage = elastos_storage::providers::LocalFSProvider::new(dir.path().join("storage"));
    let runtime = Arc::new(crate::runtime::Runtime::with_providers_and_component(
        Arc::new(storage.await.unwrap()),
        Vec::new(),
        None,
    ));
    let secret = "frame-attach-evict-shell";
    let (api_url, task, shells, audit, _sessions) =
        spawn_frame_runtime(dir.path(), runtime, secret).await;
    write_frame_coords(dir.path(), &api_url, secret);
    let app = gateway_router(test_state(dir.path()));
    let (status, body) = frame_body(&app, &owner.home_token, "app=kept").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let old = shells.frame_tokens()[0].clone();
    let client = reqwest::Client::new();
    for _ in 0..crate::api::handlers::attach::FRAME_SHELL_CAP {
        client
            .post(format!("{api_url}/api/auth/attach"))
            .json(&gateway_home_system::frame_attach_body(
                secret,
                &owner.home_token,
            ))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
    }
    let refused = client
        .get(format!(
            "{api_url}/api/residents/frame?app=kept&principal=person"
        ))
        .header(AUTHORIZATION, format!("Bearer {old}"))
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(refused.text().await.unwrap(), "no session");
    let minted = shell_created(&audit);
    let (status, body) = frame_body(&app, &owner.home_token, "app=kept").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        shell_created(&audit),
        minted + 1,
        "an evicted shell attaches once more"
    );
    let (status, body) = frame_body(&app, &owner.home_token, "app=kept").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(shell_created(&audit), minted + 1, "the new shell is reused");
    task.abort();
}

#[cfg(unix)]
#[tokio::test]
async fn thirty_three_principals_each_get_their_frame_again() {
    use elastos_compute::ComputeProvider;

    let _frame_shells = FRAME_SHELL_TEST_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let mut people = Vec::new();
    for n in 0..33 {
        people.push(passkey_authority_with_name_role_credential(
            dir.path(),
            Some(&format!("Person {n}")),
            crate::auth::RuntimePrincipalRole::Admin,
            &format!("frame-slot-{n}"),
        ));
    }
    let provider = Arc::new(elastos_compute::providers::ComponentProvider::new());
    let bytes = wat::parse_str(include_str!(
        "../../../../../tests/fixtures/components/v2-resident.wat"
    ))
    .unwrap();
    let manifest_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/components/bus-v1/capsule.json");
    let mut manifest: elastos_common::CapsuleManifest =
        serde_json::from_slice(&std::fs::read(manifest_path).unwrap()).unwrap();
    manifest.bus_contract = Some(elastos_common::ELASTOS_BUS_V2_CONTRACT.into());
    manifest.wit_world_sha256 = Some(elastos_common::elastos_bus_v2_wit_sha256());
    let handle = provider.load_admitted(bytes, manifest).await.unwrap();
    ComputeProvider::start(provider.as_ref(), &handle)
        .await
        .unwrap();
    let app_id = handle.id.0.clone();
    let storage = elastos_storage::providers::LocalFSProvider::new(dir.path().join("storage"));
    let runtime = Arc::new(crate::runtime::Runtime::with_providers_and_component(
        Arc::new(storage.await.unwrap()),
        Vec::new(),
        Some(provider.clone()),
    ));
    let secret = "frame-thirty-three";
    let (api_url, task, shells, audit, sessions) =
        spawn_frame_runtime(dir.path(), runtime, secret).await;
    write_frame_coords(dir.path(), &api_url, secret);
    let app = gateway_router(test_state(dir.path()));
    let query = format!("app={app_id}");
    let show = |text: &str, principal: &str| {
        provider.testing_store_v2_frame(
            &app_id,
            Some(principal),
            vec![elastos_compute::providers::bus2_ui::Block::text(
                text.to_string(),
            )],
        );
    };
    for (n, person) in people.iter().enumerate() {
        let text = format!("own-{n}");
        show(&text, person.principal_id.as_str());
        let (status, body) = frame_body(&app, &person.home_token, &query).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(
            body.contains(&text),
            "principal {n} did not get their frame, got {body}"
        );
    }
    assert_eq!(
        crate::api::handlers::attach::FRAME_SHELL_CAP,
        32,
        "the frame cap is the gateway slot count"
    );
    assert_eq!(sessions.session_count().await, 32);
    assert_eq!(shells.frame_tokens().len(), 32);
    let minted = shell_created(&audit);
    show("kept-1", people[1].principal_id.as_str());
    let (status, body) = frame_body(&app, &people[1].home_token, &query).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(body.contains("kept-1"), "{body}");
    assert_eq!(
        shell_created(&audit),
        minted,
        "a shell still inside the 32 is not minted again"
    );
    show("back-0", people[0].principal_id.as_str());
    let (first, second) = tokio::join!(
        frame_body(&app, &people[0].home_token, &query),
        frame_body(&app, &people[0].home_token, &query),
    );
    assert_eq!(first.0, StatusCode::OK, "{}", first.1);
    assert_eq!(second.0, StatusCode::OK, "{}", second.1);
    assert!(first.1.contains("back-0"), "{}", first.1);
    assert!(second.1.contains("back-0"), "{}", second.1);
    assert_eq!(
        shell_created(&audit),
        minted + 1,
        "two polls mint one shell"
    );
    assert_eq!(sessions.session_count().await, 32);
    for (n, person) in people.iter().enumerate() {
        let text = format!("back-{n}");
        show(&text, person.principal_id.as_str());
        let (status, body) = frame_body(&app, &person.home_token, &query).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(
            body.contains(&text),
            "principal {n} did not get their frame after the slot was taken, got {body}"
        );
    }
    assert_eq!(sessions.session_count().await, 32);
    ComputeProvider::stop(provider.as_ref(), &handle)
        .await
        .unwrap();
    task.abort();
}

#[cfg(unix)]
#[tokio::test]
async fn ordinary_attaches_do_not_change_a_frame_answer() {
    use elastos_compute::ComputeProvider;

    let _frame_shells = FRAME_SHELL_TEST_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    // Own credential: parallel sign-out tests drop the default principal's shells
    // from the process-wide frame cache.
    let owner = passkey_authority_with_name_role_credential(
        dir.path(),
        None,
        crate::auth::RuntimePrincipalRole::Admin,
        "ordinary-attaches",
    );
    let provider = Arc::new(elastos_compute::providers::ComponentProvider::new());
    let bytes = wat::parse_str(include_str!(
        "../../../../../tests/fixtures/components/v2-resident.wat"
    ))
    .unwrap();
    let manifest_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/components/bus-v1/capsule.json");
    let mut manifest: elastos_common::CapsuleManifest =
        serde_json::from_slice(&std::fs::read(manifest_path).unwrap()).unwrap();
    manifest.bus_contract = Some(elastos_common::ELASTOS_BUS_V2_CONTRACT.into());
    manifest.wit_world_sha256 = Some(elastos_common::elastos_bus_v2_wit_sha256());
    let handle = provider.load_admitted(bytes, manifest).await.unwrap();
    ComputeProvider::start(provider.as_ref(), &handle)
        .await
        .unwrap();
    let app_id = handle.id.0.clone();
    provider.testing_store_v2_frame(
        &app_id,
        Some(owner.principal_id.as_str()),
        vec![elastos_compute::providers::bus2_ui::Block::text(
            "owner-frame",
        )],
    );
    let storage = elastos_storage::providers::LocalFSProvider::new(dir.path().join("storage"));
    let runtime = Arc::new(crate::runtime::Runtime::with_providers_and_component(
        Arc::new(storage.await.unwrap()),
        Vec::new(),
        Some(provider.clone()),
    ));
    let secret = "frame-ordinary-attach";
    let (api_url, task, shells, _audit, _sessions) =
        spawn_frame_runtime(dir.path(), runtime, secret).await;
    write_frame_coords(dir.path(), &api_url, secret);
    let app = gateway_router(test_state(dir.path()));
    let query = format!("app={app_id}");
    let (status, first_body) = frame_body(&app, &owner.home_token, &query).await;
    assert_eq!(status, StatusCode::OK, "{first_body}");
    assert!(first_body.contains("owner-frame"), "{first_body}");
    let frame_token = shells.frame_tokens()[0].clone();
    let client = reqwest::Client::new();
    let mut ordinary = Vec::new();
    for _ in 0..9 {
        let value = client
            .post(format!("{api_url}/api/auth/attach"))
            .json(&json!({ "secret": secret, "scope": "shell" }))
            .send()
            .await
            .unwrap()
            .json::<serde_json::Value>()
            .await
            .unwrap();
        ordinary.push(value["token"].as_str().unwrap().to_string());
    }
    let (status, body) = frame_body(&app, &owner.home_token, &query).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body, first_body,
        "ordinary attaches do not change the frame"
    );
    assert!(shells.frame_principal(&frame_token).is_some());
    async fn ordinary_answer(
        client: &reqwest::Client,
        api_url: &str,
        token: &str,
    ) -> (StatusCode, String) {
        let response = client
            .get(format!(
                "{api_url}/api/residents/frame?app=app-frame&principal=p"
            ))
            .header(AUTHORIZATION, format!("Bearer {token}"))
            .send()
            .await
            .unwrap();
        let status = response.status();
        let text = response.text().await.unwrap();
        (status, text)
    }
    let first_ordinary = ordinary_answer(&client, &api_url, &ordinary[0]).await;
    let last_ordinary = ordinary_answer(&client, &api_url, ordinary.last().unwrap()).await;
    assert_eq!(first_ordinary, last_ordinary);
    assert_eq!(first_ordinary.0, StatusCode::FORBIDDEN);
    assert_eq!(first_ordinary.1, "shell has no frame principal");
    for _ in 0..9 {
        client
            .post(format!("{api_url}/api/auth/attach"))
            .json(&gateway_home_system::frame_attach_body(
                secret,
                &owner.home_token,
            ))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
    }
    let after_frames = ordinary_answer(&client, &api_url, &ordinary[0]).await;
    assert_eq!(
        after_frames, first_ordinary,
        "frame attaches do not change an ordinary shell"
    );
    let (status, body) = frame_body(&app, &owner.home_token, &query).await;
    assert_eq!(body, first_body, "{status}");
    ComputeProvider::stop(provider.as_ref(), &handle)
        .await
        .unwrap();
    task.abort();
}

#[cfg(unix)]
#[tokio::test]
async fn forty_runtime_restarts_keep_at_most_32_frame_shells() {
    let _frame_shells = FRAME_SHELL_TEST_LOCK.lock().await;
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = std::sync::Arc::clone(&hits);
    let app = Router::new().route(
        "/api/auth/attach",
        post(move || {
            let seen = std::sync::Arc::clone(&seen);
            async move {
                let n = seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Json(json!({ "token": format!("shell-{n}") }))
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    for n in 0..40 {
        let secret = format!("rev-{n:02}");
        let token = super::super::gateway_home_system::testing_frame_shell(
            &api_url,
            &secret,
            "person:local:p",
        )
        .await;
        assert!(token.is_some(), "restart {n} did not attach");
        let keys = super::super::gateway_home_system::frame_shell_keys().await;
        assert!(keys.len() <= 32, "restart {n} kept {} shells", keys.len());
        assert!(
            keys.iter().all(|key| key.contains(&secret)),
            "restart {n} kept an older runtime: {keys:?}"
        );
    }
    let keys = super::super::gateway_home_system::frame_shell_keys().await;
    assert_eq!(keys.len(), 1, "{keys:?}");
    assert!(keys[0].contains("rev-39"), "{keys:?}");
}

/// The app Runtime is another program and does not hear of a sign-out. A first
/// read it was holding must still bring the signed-out page nothing, whether the
/// app painted meanwhile or the wait ran out without a picture.
#[cfg(unix)]
#[tokio::test]
async fn signing_out_ends_a_first_frame_read_in_the_app_runtime() {
    use elastos_compute::providers::bus2_ui::{Block, Span};
    use elastos_compute::ComputeProvider;

    let _frame_shells = FRAME_SHELL_TEST_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let person = |name: &str| {
        passkey_authority_with_name_role_credential(
            dir.path(),
            Some(name),
            crate::auth::RuntimePrincipalRole::Admin,
            name,
        )
    };
    let provider = Arc::new(elastos_compute::providers::ComponentProvider::new());
    let storage = elastos_storage::providers::LocalFSProvider::new(dir.path().join("storage"));
    let runtime = Arc::new(crate::runtime::Runtime::with_providers_and_component(
        Arc::new(storage.await.unwrap()),
        Vec::new(),
        Some(provider.clone()),
    ));
    let secret = "frame-first-read-sign-out";
    let (routes, _, _, _) = frame_runtime_router(dir.path(), runtime.clone(), secret);
    let (held, routes) = HeldFrameRead::in_front_of(routes);
    let (api_url, task) = serve_app_runtime(routes).await;
    write_frame_coords(dir.path(), &api_url, secret);
    let app = gateway_router(test_state(dir.path()));

    for (name, leaves, paints) in [
        ("first-read-stays", false, true),
        ("first-read-leaves", true, true),
        ("first-read-leaves-unpainted", true, false),
    ] {
        let owner = person(name);
        let principal = owner.principal_id.as_str();
        let handle = started_v2_resident(&provider).await;
        register_documents_resident(&runtime, handle.id.as_str(), principal).await;
        let read = {
            let (app, token) = (app.clone(), owner.home_token.clone());
            held.begin(async move { frame_body(&app, &token, "app=documents").await })
                .await
        };
        assert!(!read.is_finished(), "{name}: the read waits for the paint");
        if leaves {
            let request = test_browser_request("localhost:61180", "http://localhost:61180")
                .method("POST")
                .uri("/api/auth/sessions/sign-out")
                .header("x-elastos-home-token", owner.home_token.as_str())
                .body(Body::empty())
                .unwrap();
            let left = app.clone().oneshot(request).await.unwrap();
            assert_eq!(left.status(), StatusCode::OK);
        }
        if paints {
            provider.testing_store_v2_frame(
                handle.id.as_str(),
                Some(principal),
                vec![Block::Paragraph {
                    spans: vec![Span::Plain("private words".into())],
                }],
            );
        }
        held.go_on.notify_one();
        let (status, body) = read.await.unwrap();
        assert_eq!(body.contains("private words"), !leaves, "{name}: {body}");
        assert_eq!(status == StatusCode::OK, !leaves, "{name}: {status} {body}");
        ComputeProvider::stop(provider.as_ref(), &handle)
            .await
            .unwrap();
    }
    task.abort();
}

/// An app that ended with an error tells its own person why, in the app's words
/// when it gave any. A stopped app has nothing to tell, and nobody hears of
/// another person's app.
#[cfg(unix)]
#[tokio::test]
async fn an_app_that_ended_with_an_error_tells_only_its_person_why() {
    const NOTHING: &str = r#"{"nodes":[],"revision":0}"#;
    let _frame_shells = FRAME_SHELL_TEST_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let person = |name: &str| {
        passkey_authority_with_name_role_credential(
            dir.path(),
            Some(name),
            crate::auth::RuntimePrincipalRole::Admin,
            name,
        )
    };
    let (owner, other) = (person("ended-owner"), person("ended-other"));
    let storage = elastos_storage::providers::LocalFSProvider::new(dir.path().join("storage"));
    let runtime = Arc::new(crate::runtime::Runtime::with_providers_and_component(
        Arc::new(storage.await.unwrap()),
        Vec::new(),
        Some(Arc::new(
            elastos_compute::providers::ComponentProvider::new(),
        )),
    ));
    let secret = "frame-of-an-ended-app";
    let (api_url, task, _, _, _) = spawn_frame_runtime(dir.path(), runtime.clone(), secret).await;
    write_frame_coords(dir.path(), &api_url, secret);
    let app = gateway_router(test_state(dir.path()));
    let said = format!("the app ended: denied: {}", "é".repeat(900));
    for (status, cause, told) in [
        (
            "failed",
            "the app ended: denied: you said no",
            Some("The app ended: denied: you said no".to_string()),
        ),
        (
            "failed",
            said.as_str(),
            Some(format!("The app ended: denied: {}", "é".repeat(292))),
        ),
        (
            "failed",
            "abnormal worker exit",
            Some("The app ended because of an error.".to_string()),
        ),
        ("stopped", "stopped: user", None),
        ("stopped", "completed", None),
    ] {
        register_documents_resident(&runtime, "ended-app", &owner.principal_id).await;
        {
            let mut rows = runtime.hold_capsule_registry_for_test().await;
            let row = rows.get_mut("ended-app").unwrap();
            row.status = status.into();
            row.cause = Some(cause.into());
            row.ended_at = Some(std::time::Instant::now());
        }
        for query in ["app=ended-app", "app=ended-app&after=3"] {
            let (code, body) = frame_body(&app, &owner.home_token, query).await;
            assert_eq!(code, StatusCode::OK, "{body}");
            let answer: serde_json::Value = serde_json::from_str(&body).unwrap();
            match &told {
                Some(why) => {
                    assert_eq!(
                        answer,
                        json!({"revision": 0, "nodes": [], "ended": why}),
                        "{cause}"
                    )
                }
                None => assert_eq!(body, NOTHING, "{cause}"),
            }
            let (code, body) = frame_body(&app, &other.home_token, query).await;
            assert_eq!((code, body.as_str()), (StatusCode::OK, NOTHING), "{cause}");
        }
    }
    task.abort();
}

/// A document opening starts a new app under one name. Asked by the opening's
/// own id, Home answers with that one's frame or with nothing.
#[cfg(unix)]
#[tokio::test]
async fn a_frame_asked_by_opening_is_never_an_earlier_ones() {
    use elastos_compute::providers::bus2_ui::{Block, Span};
    use elastos_compute::ComputeProvider;

    const NOTHING: &str = r#"{"nodes":[],"revision":0}"#;
    let _frame_shells = FRAME_SHELL_TEST_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let person = |name: &str| {
        passkey_authority_with_name_role_credential(
            dir.path(),
            Some(name),
            crate::auth::RuntimePrincipalRole::Admin,
            name,
        )
    };
    let (owner, other) = (person("opening-owner"), person("opening-other"));
    let principal = owner.principal_id.as_str();
    let provider = Arc::new(elastos_compute::providers::ComponentProvider::new());
    let storage = elastos_storage::providers::LocalFSProvider::new(dir.path().join("storage"));
    let runtime = Arc::new(crate::runtime::Runtime::with_providers_and_component(
        Arc::new(storage.await.unwrap()),
        Vec::new(),
        Some(provider.clone()),
    ));
    let secret = "frame-by-opening";
    let (routes, _, _, _) = frame_runtime_router(dir.path(), runtime.clone(), secret);
    let (held, routes) = HeldFrameRead::in_front_of(routes);
    let (api_url, task) = serve_app_runtime(routes).await;
    write_frame_coords(dir.path(), &api_url, secret);
    let app = gateway_router(test_state(dir.path()));
    let paint = |id: &str, text: &str| {
        let spans = vec![Span::Plain(text.into())];
        provider.testing_store_v2_frame(id, Some(principal), vec![Block::Paragraph { spans }]);
    };
    let ask = |token: &str, opening: &str| {
        let (app, token) = (app.clone(), token.to_string());
        let query = format!("app={opening}");
        async move { frame_body(&app, &token, &query).await }
    };

    let first = started_v2_resident(&provider).await;
    register_documents_resident(&runtime, first.id.as_str(), principal).await;
    paint(first.id.as_str(), "first document");
    let (_, body) = ask(&owner.home_token, first.id.as_str()).await;
    assert!(body.contains("first document"), "{body}");

    // The next document replaces it and is slower than one read waits.
    let second = started_v2_resident(&provider).await;
    register_documents_resident(&runtime, second.id.as_str(), principal).await;
    ComputeProvider::stop(provider.as_ref(), &first)
        .await
        .unwrap();
    runtime
        .hold_capsule_registry_for_test()
        .await
        .remove(first.id.as_str());
    let (status, body) = ask(&owner.home_token, second.id.as_str()).await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, NOTHING));
    let read = held.begin(ask(&owner.home_token, second.id.as_str())).await;
    paint(second.id.as_str(), "second document");
    held.go_on.notify_one();
    let (_, body) = read.await.unwrap();
    assert!(body.contains("second document"), "{body}");

    // The opening that is over has nothing, and an id is not a permission.
    let (_, body) = ask(&owner.home_token, first.id.as_str()).await;
    assert_eq!(body, NOTHING);
    let (_, body) = ask(&other.home_token, second.id.as_str()).await;
    assert_eq!(body, NOTHING);
    task.abort();
}

/// Signing out drops that person's cached frame shell. Another person's
/// shell stays.
#[cfg(unix)]
#[tokio::test]
async fn a_signed_out_session_leaves_no_frame_shell() {
    let _frame_shells = FRAME_SHELL_TEST_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let attach = Router::new().route(
        "/api/auth/attach",
        post(|| async { Json(json!({ "token": "shell-out" })) }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, attach).await.unwrap();
    });
    let shells = super::super::gateway_home_system::testing_frame_shell;
    let mine = shells(&api_url, "sign-out", owner.principal_id.as_str()).await;
    assert_eq!(mine.as_deref(), Some("shell-out"));
    let theirs = shells(&api_url, "sign-out", "person:local:someone-else").await;
    assert_eq!(theirs.as_deref(), Some("shell-out"));
    let app = gateway_router(test_state(dir.path()));
    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .method("POST")
                .uri("/api/auth/sessions/sign-out")
                .header("x-elastos-home-token", owner.home_token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let keys = super::super::gateway_home_system::frame_shell_keys().await;
    assert!(
        keys.iter()
            .all(|key| !key.ends_with(owner.principal_id.as_str())),
        "the signed-out session's shell stays cached: {keys:?}"
    );
    assert!(
        keys.iter()
            .any(|key| key.ends_with("person:local:someone-else")),
        "another person's shell is kept: {keys:?}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_hanging_attach_for_one_principal_does_not_delay_another() {
    let _frame_shells = FRAME_SHELL_TEST_LOCK.lock().await;
    super::super::gateway_home_system::reset_frame_flight_waits();
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let armed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let release = std::sync::Arc::new(tokio::sync::Notify::new());
    let seen = std::sync::Arc::clone(&hits);
    let hold = std::sync::Arc::clone(&release);
    let ready = std::sync::Arc::clone(&armed);
    let app = Router::new().route(
        "/api/auth/attach",
        post(move || {
            let seen = std::sync::Arc::clone(&seen);
            let hold = std::sync::Arc::clone(&hold);
            let ready = std::sync::Arc::clone(&ready);
            async move {
                let n = seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if n == 0 {
                    let wait = hold.notified();
                    tokio::pin!(wait);
                    wait.as_mut().enable();
                    ready.store(true, std::sync::atomic::Ordering::SeqCst);
                    wait.await;
                }
                Json(json!({ "token": format!("shell-{n}") }))
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let shells = super::super::gateway_home_system::testing_frame_shell;
    let url = api_url.clone();
    let first = tokio::spawn(async move { shells(&url, "hang-secret", "person:local:p1").await });
    let limit = std::time::Duration::from_secs(2);
    let reached = comes_without_a_later_look(limit, async || {
        armed.load(std::sync::atomic::Ordering::SeqCst)
    })
    .await;
    assert!(reached, "p1 did not reach its attach");
    let url = api_url.clone();
    let second = tokio::spawn(async move { shells(&url, "hang-secret", "person:local:p1").await });
    let shared = comes_without_a_later_look(limit, async || {
        super::super::gateway_home_system::frame_flight_waits() > 0
    })
    .await;
    assert!(shared, "the second p1 poll did not share the attach");
    let started = tokio::time::Instant::now();
    let other = timeout_on_a_still_clock(
        std::time::Duration::from_millis(500),
        super::super::gateway_home_system::testing_frame_shell(
            &api_url,
            "hang-secret",
            "person:local:p2",
        ),
    )
    .await;
    release.notify_waiters();
    let other = other.expect("p2 waited on p1's attach");
    assert!(
        started.elapsed() < std::time::Duration::from_millis(500),
        "p2 took {:?}",
        started.elapsed()
    );
    assert_eq!(
        hits.load(std::sync::atomic::Ordering::SeqCst),
        2,
        "two polls of p1 must be one attach"
    );
    let first = first.await.unwrap();
    let second = second.await.unwrap();
    assert_eq!(first, second);
    assert_eq!(first.as_deref(), Some("shell-0"));
    assert_eq!(other.as_deref(), Some("shell-1"));
}

#[cfg(unix)]
#[tokio::test]
async fn an_aborted_attach_drops_its_flight_and_the_next_poll_gets_the_frame() {
    let _frame_shells = FRAME_SHELL_TEST_LOCK.lock().await;
    super::super::gateway_home_system::testing_clear_flights();
    super::super::gateway_home_system::reset_frame_flight_waits();
    let hold = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let release = std::sync::Arc::new(tokio::sync::Notify::new());
    let seen = std::sync::Arc::clone(&hits);
    let gate = std::sync::Arc::clone(&hold);
    let parked = std::sync::Arc::clone(&release);
    let app = Router::new().route(
        "/api/auth/attach",
        post(move || {
            let seen = std::sync::Arc::clone(&seen);
            let gate = std::sync::Arc::clone(&gate);
            let parked = std::sync::Arc::clone(&parked);
            async move {
                let n = seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if gate.load(std::sync::atomic::Ordering::SeqCst) {
                    let wait = parked.notified();
                    tokio::pin!(wait);
                    wait.as_mut().enable();
                    wait.await;
                }
                Json(json!({ "token": format!("shell-{n}") }))
            }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let count = super::super::gateway_home_system::frame_flight_count;
    async fn until(ready: impl Fn() -> bool) {
        let limit = std::time::Duration::from_secs(2);
        let ready = comes_without_a_later_look(limit, async || ready()).await;
        assert!(ready, "timed out");
    }
    let url = api_url.clone();
    let leader = tokio::spawn(async move {
        super::super::gateway_home_system::testing_frame_shell(
            &url,
            "abort-secret",
            "person:local:p",
        )
        .await
    });
    until(|| count() == 1).await;
    let url = api_url.clone();
    let waiter = tokio::spawn(async move {
        super::super::gateway_home_system::testing_frame_shell(
            &url,
            "abort-secret",
            "person:local:p",
        )
        .await
    });
    until(|| super::super::gateway_home_system::frame_flight_waits() >= 1).await;
    leader.abort();
    let waiter = tokio::time::timeout(std::time::Duration::from_secs(2), waiter)
        .await
        .expect("the waiter was not woken")
        .unwrap();
    assert_eq!(waiter, None, "a dropped attach has no token");
    until(|| count() == 0).await;
    hold.store(false, std::sync::atomic::Ordering::SeqCst);
    let next = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        super::super::gateway_home_system::testing_frame_shell(
            &api_url,
            "abort-secret",
            "person:local:p",
        ),
    )
    .await
    .expect("the next poll waited on the dropped attach");
    assert!(next.is_some(), "the next poll gets its frame");
    until(|| count() == 0).await;

    hold.store(true, std::sync::atomic::Ordering::SeqCst);
    let url = api_url.clone();
    let held = tokio::spawn(async move {
        super::super::gateway_home_system::testing_frame_shell(&url, "prefix-a", "person:local:p")
            .await
    });
    until(|| count() == 1).await;
    let waits = super::super::gateway_home_system::frame_flight_waits();
    let url = api_url.clone();
    let old = tokio::spawn(async move {
        super::super::gateway_home_system::testing_frame_shell(&url, "prefix-a", "person:local:p")
            .await
    });
    until(|| super::super::gateway_home_system::frame_flight_waits() > waits).await;
    hold.store(false, std::sync::atomic::Ordering::SeqCst);
    let changed = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        super::super::gateway_home_system::testing_frame_shell(
            &api_url,
            "prefix-b",
            "person:local:p",
        ),
    )
    .await
    .expect("a new prefix did not attach");
    let old = tokio::time::timeout(std::time::Duration::from_secs(2), old)
        .await
        .expect("a new prefix did not wake the held flight")
        .unwrap();
    assert_eq!(old, None, "a cleared flight has no token");
    assert!(changed.is_some());
    assert_eq!(count(), 0, "a new prefix clears the held flight");
    held.abort();
    until(|| count() == 0).await;

    hold.store(true, std::sync::atomic::Ordering::SeqCst);
    for n in 0..50 {
        let url = api_url.clone();
        let task = tokio::spawn(async move {
            super::super::gateway_home_system::testing_frame_shell(&url, "fifty", "person:local:p")
                .await
        });
        until(|| count() == 1).await;
        task.abort();
        until(|| count() == 0).await;
        assert_eq!(count(), 0, "abort {n} left a flight");
    }
    assert_eq!(count(), 0, "50 aborts left a flight");
}

#[cfg(unix)]
async fn spawn_bad_frame_runtime() -> String {
    let app = Router::new()
        .route("/api/health", get(|| async { "ok" }))
        .route(
            "/api/auth/attach",
            post(|| async { Json(json!({ "token": "shell-token" })) }),
        )
        .route("/api/residents/frame", get(|| async { "{" }));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    api_url
}

#[cfg(unix)]
async fn runtime_frame_refusal(api_url: &str, secret: &str) -> String {
    let client = reqwest::Client::new();
    let url = format!("{api_url}/api/residents/frame?app=app-frame&principal=person");
    let nobody = client.get(&url).send().await.unwrap();
    let nobody_body = nobody.text().await.unwrap();
    let guest = client
        .post(format!("{api_url}/api/auth/attach"))
        .json(&json!({ "secret": secret, "scope": "client" }))
        .send()
        .await
        .unwrap()
        .json::<serde_json::Value>()
        .await
        .unwrap();
    let guest_body = client
        .get(&url)
        .header(
            AUTHORIZATION,
            format!("Bearer {}", guest["token"].as_str().unwrap()),
        )
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let home_app = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(
        serde_json::to_vec(&json!({
            "payload": { "schema": "elastos.home.launch-token/v4" },
            "signature": "not-a-shell",
            "signer_did": "did:key:z"
        }))
        .unwrap(),
    );
    let home_v1 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(
        serde_json::to_vec(&json!({
            "v": 1,
            "payload_b64": base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(
                serde_json::to_vec(&json!({
                    "schema": "elastos.home.launch-token/v4"
                }))
                .unwrap(),
            ),
            "signatures": [],
            "signer_did": "did:key:z"
        }))
        .unwrap(),
    );
    let home_body = client
        .get(&url)
        .header(AUTHORIZATION, format!("Bearer {home_app}"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    let home_v1_body = client
        .get(&url)
        .header(AUTHORIZATION, format!("Bearer {home_v1}"))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    format!("{nobody_body}\n{guest_body}\n{home_body}\n{home_v1_body}")
}

async fn frame_body(app: &axum::Router, token: &str, query: &str) -> (StatusCode, String) {
    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri(format!("/api/apps/home/frame?{query}"))
                .header("x-elastos-home-token", token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8_lossy(&body).into_owned())
}

pub(super) async fn home_test_post_json(
    app: &axum::Router,
    uri: &str,
    token: &str,
    origin: &'static str,
    payload: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", origin)
                .method("POST")
                .uri(uri)
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(payload.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload = serde_json::from_slice(&body).unwrap();
    (status, payload)
}

pub(super) fn configured_discovery_network_profile_for_test(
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

pub(super) struct TestCollaborationMessageScope<'a> {
    pub(super) network_id: &'a str,
    pub(super) conversation_id: &'a str,
}

pub(super) fn signed_discovery_message_for_test(
    signing_key: &SigningKey,
    sender_profile_did: &str,
    scope: TestCollaborationMessageScope<'_>,
    recipient: elastos_common::collaboration_protocol::CollaborationRecipient,
    payload_type: &str,
    payload: serde_json::Value,
    validity: std::ops::Range<u64>,
) -> Vec<u8> {
    let message = elastos_common::collaboration_protocol::CollaborationMessage {
        schema: elastos_common::collaboration_protocol::COLLABORATION_MESSAGE_SCHEMA_V1.to_string(),
        network_id: scope.network_id.to_string(),
        conversation_id: scope.conversation_id.to_string(),
        message_id: crate::collaboration_core::random_hex_128().unwrap(),
        nonce: crate::collaboration_core::random_hex_128().unwrap(),
        created_at: validity.start,
        expires_at: validity.end,
        sender_profile_did: sender_profile_did.to_string(),
        sender_service: crate::collaboration_discovery::COLLABORATION_DISCOVERY_SERVICE.to_string(),
        recipient,
        payload_type: payload_type.to_string(),
        payload,
    };
    let payload_bytes =
        elastos_common::collaboration_protocol::canonical_collaboration_message_bytes(&message)
            .unwrap();
    let (signature, signer_did) = crate::crypto::domain_separated_sign(
        signing_key,
        elastos_common::collaboration_protocol::COLLABORATION_MESSAGE_SIGNATURE_DOMAIN_V1,
        &payload_bytes,
    );
    elastos_common::collaboration_protocol::canonical_signed_collaboration_message_bytes(
        &elastos_common::collaboration_protocol::SignedCollaborationMessage {
            payload: message,
            signature,
            signer_did,
        },
    )
    .unwrap()
}

fn signed_contact_decision_for_test(
    recipient_key: &SigningKey,
    network_id: &str,
    request_bytes: &[u8],
    recipient_profile_did: &str,
    decided_at: u64,
) -> Vec<u8> {
    let request: elastos_common::collaboration_protocol::SignedCollaborationMessage =
        serde_json::from_slice(request_bytes).unwrap();
    let request_payload: crate::collaboration_discovery::CollaborationContactRequestPayload =
        serde_json::from_value(request.payload.payload.clone()).unwrap();
    let requester_profile = crate::collaboration_profile_authority::verify_signed_profile_document(
        &request_payload.signed_profile,
    )
    .unwrap();
    let payload = crate::collaboration_discovery::CollaborationContactDecisionReceipt {
        schema: crate::collaboration_discovery::COLLABORATION_CONTACT_DECISION_RECEIPT_SCHEMA_V1
            .to_string(),
        network_id: network_id.to_string(),
        request_envelope_sha256:
            elastos_common::collaboration_protocol::collaboration_message_envelope_sha256(
                request_bytes,
            ),
        conversation_id: crate::collaboration_discovery::COLLABORATION_DISCOVERY_CONTACT_ID
            .to_string(),
        requester_profile_did: requester_profile.document().profile_did.clone(),
        requester_endpoint_did: request.signer_did,
        request_message_id: request.payload.message_id,
        request_message_nonce: request.payload.nonce,
        recipient_profile_did: recipient_profile_did.to_string(),
        recipient_endpoint_did: crate::crypto::encode_signing_key_did(recipient_key),
        decision: crate::collaboration_discovery::CollaborationContactDecision::Accepted,
        decided_at,
    };
    let payload_bytes = serde_json::to_vec(&serde_json::to_value(&payload).unwrap()).unwrap();
    let (signature, signer_did) = crate::crypto::domain_separated_sign(
        recipient_key,
        crate::collaboration_discovery::COLLABORATION_CONTACT_DECISION_RECEIPT_SIGNATURE_DOMAIN_V1,
        &payload_bytes,
    );
    crate::collaboration_discovery::canonical_signed_collaboration_contact_decision_receipt_bytes(
        &crate::collaboration_discovery::SignedCollaborationContactDecisionReceipt {
            payload,
            signature,
            signer_did,
        },
    )
    .unwrap()
}

fn assert_isolated_launch_route(route: &str, app: &str) -> url::Url {
    let route = url::Url::parse("http://localhost")
        .unwrap()
        .join(route)
        .expect("canonical capsule launch route");
    assert_eq!(route.host_str(), Some("localhost"));
    assert_eq!(route.path(), format!("/apps/{app}/"));
    assert!(
        launch_token_from_route(route.as_str()).is_some(),
        "launch authority must be in the URL fragment: {route}"
    );
    assert!(
        route.query_pairs().all(|(key, _)| key != "home_token"),
        "launch authority must not be in the query: {route}"
    );
    route
}

fn launch_token_from_route(route: &str) -> Option<String> {
    let route = url::Url::parse("http://localhost").ok()?.join(route).ok()?;
    url::form_urlencoded::parse(route.fragment()?.as_bytes())
        .find(|(key, _)| key == "home_token")
        .map(|(_, value)| value.into_owned())
}

fn home_shell_shared_facts(summary: &serde_json::Value) -> serde_json::Value {
    json!({
        "identity": summary["identity"],
        "authority": {
            "principal_id": summary["authority"]["principal_id"],
            "session_id": summary["authority"]["session_id"],
            "proof_binding_id": summary["authority"]["proof_binding_id"],
        },
        "runtime": summary["runtime"],
        "services": summary["services"],
        "capsule_catalog": summary["capsule_catalog"],
        "capsule_interfaces": summary["capsule_interfaces"],
        "targets": summary["targets"],
    })
}

fn file_snapshot(root: &std::path::Path) -> BTreeMap<String, Vec<u8>> {
    fn visit(root: &std::path::Path, path: &std::path::Path, out: &mut BTreeMap<String, Vec<u8>>) {
        let mut entries = std::fs::read_dir(path)
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for entry in entries {
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                visit(root, &path, out);
            } else if entry.file_type().unwrap().is_file() {
                out.insert(
                    path.strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .to_string(),
                    std::fs::read(path).unwrap(),
                );
            }
        }
    }

    let mut snapshot = BTreeMap::new();
    visit(root, root, &mut snapshot);
    snapshot
}

pub(super) fn write_home_principal_object_json_for_authority(
    data_dir: &std::path::Path,
    authority: &TestPasskeyAuthority,
    filename: &str,
    value: serde_json::Value,
) {
    let localhost_root = crate::auth::principal_localhost_root(&authority.principal_id);
    let uri = format!("{localhost_root}/.AppData/ElastOS/Home/{filename}");
    let path = elastos_common::localhost::rooted_localhost_fs_path(data_dir, &uri).unwrap();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let relative = parent.strip_prefix(data_dir).unwrap();
            let mut current = data_dir.to_path_buf();
            for component in relative.components() {
                current.push(component.as_os_str());
                std::fs::set_permissions(&current, std::fs::Permissions::from_mode(0o700)).unwrap();
            }
        }
    }
    let bytes = serde_json::to_vec_pretty(&value).unwrap();
    crate::auth::write_principal_root_object(
        data_dir,
        &authority.principal_id,
        &localhost_root,
        &uri,
        &path,
        &bytes,
    )
    .unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn test_home_entry_serves_browser_surface() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("config.toml"), "dev_mode = true").unwrap();
    let app = gateway_router(test_state(dir.path()));
    std::fs::write(
        dir.path()
            .join("capsules")
            .join(SYSTEM_CAPSULE_ID)
            .join("browser")
            .join("esp-projections.mjs"),
        "export const ok = true;",
    )
    .unwrap();

    let resp = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/home/")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(
        resp.headers()
            .get_all(SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .all(|value| !value.starts_with(HOME_SESSION_COOKIE)),
        "Home index should not auto-mint a local Home session cookie"
    );
    assert_eq!(
        resp.headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("text/html; charset=utf-8")
    );
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(text.contains("Home · ElastOS"));
    assert!(text.contains("./home-shell-host.js"));

    let unsigned_summary = app
        .clone()
        .oneshot(
            Request::builder()
                .header(HOST, "localhost:61180")
                .uri("/api/apps/home/summary")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unsigned_summary.status(), StatusCode::FORBIDDEN);

    let sign_in = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/auth/passkey/status")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sign_in.status(), StatusCode::OK);

    let cookie_name = home_session_cookie_name(
        test_browser_request("localhost:61180", "http://localhost:61180")
            .body(Body::empty())
            .unwrap()
            .headers(),
    )
    .unwrap();
    let valid_cookie = format!("{}={}", cookie_name, home_app_token(dir.path()));
    let existing_session = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/home/")
                .header(COOKIE, valid_cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(existing_session.status(), StatusCode::OK);
    assert!(
        existing_session
            .headers()
            .get_all(SET_COOKIE)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .all(|value| !value.starts_with(HOME_SESSION_COOKIE)),
        "valid Home session cookie should not be replaced"
    );

    let asset = app
        .clone()
        .oneshot(
            Request::builder()
                .header(HOST, "localhost:61180")
                .uri("/home/home-shell-host.js")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(asset.status(), StatusCode::OK);
    assert_eq!(
        asset
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("application/javascript")
    );

    let module_asset = app
        .oneshot(
            Request::builder()
                .uri("/apps/system/esp-projections.mjs")
                .header(HOST, "localhost:61180")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(module_asset.status(), StatusCode::OK);
    assert_eq!(
        module_asset
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("application/javascript")
    );
}

#[tokio::test]
async fn test_home_entry_redirects_preserve_bookmarks_and_capsule_roots() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    for (uri, location) in [
        ("/home", "/home/"),
        ("/apps/home", "/home/"),
        ("/apps/home/", "/home/"),
        ("/apps/home/?view=accounts", "/home/?view=accounts"),
        ("/home?view=accounts", "/home/?view=accounts"),
        ("/apps/system", "/apps/system/"),
    ] {
        let response = app
            .clone()
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::PERMANENT_REDIRECT, "{uri}");
        assert_eq!(response.headers()["location"], location, "{uri}");
        assert!(response.headers().get(SET_COOKIE).is_none(), "{uri}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn test_home_entry_preserves_capsule_bytes_and_security_headers() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("config.toml"),
        r#"dev_mode = true
gateway_allowed_hosts = ["localhost:8090", "elastos.elacitylabs.com"]"#,
    )
    .unwrap();
    let app = gateway_router(test_state(dir.path()));
    std::fs::write(
        dir.path()
            .join("capsules/home/browser/manifest.webmanifest"),
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../capsules/home/browser/manifest.webmanifest"
        )),
    )
    .unwrap();
    for (host, origin) in [
        ("localhost:8090", "http://localhost:8090"),
        ("elastos.elacitylabs.com", "https://elastos.elacitylabs.com"),
    ] {
        for (home_path, capsule_path) in [
            ("/home/", "/apps/home/index.html"),
            ("/home/index.html", "/apps/home/index.html"),
            ("/home/home-shell-host.js", "/apps/home/home-shell-host.js"),
            (
                "/home/manifest.webmanifest",
                "/apps/home/manifest.webmanifest",
            ),
        ] {
            let home = app
                .clone()
                .oneshot(
                    test_browser_request(host, origin)
                        .uri(home_path)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let capsule = app
                .clone()
                .oneshot(
                    test_browser_request(host, origin)
                        .uri(capsule_path)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(home.status(), StatusCode::OK, "{home_path}");
            assert_eq!(capsule.status(), StatusCode::OK, "{capsule_path}");
            assert_eq!(home.headers(), capsule.headers(), "{home_path}");
            assert_eq!(home.headers()["cache-control"], "no-store");
            assert_eq!(home.headers()["cross-origin-opener-policy"], "same-origin");
            assert_eq!(
                home.headers()["cross-origin-embedder-policy"],
                "require-corp"
            );
            assert_eq!(home.headers()["x-content-type-options"], "nosniff");
            if home_path.ends_with('/') || home_path.ends_with(".html") {
                let csp = home.headers()["content-security-policy"].to_str().unwrap();
                assert!(csp.contains("default-src 'self'"));
                assert!(csp.contains("script-src 'self'"));
                assert!(csp.contains("style-src 'self'"));
                assert!(csp.contains("connect-src 'self'"));
                assert!(csp.contains("frame-ancestors 'none'"));
                assert!(!csp.contains("sandbox"));
                assert!(!csp.contains("'unsafe-inline'"));
            }
            let home_body = axum::body::to_bytes(home.into_body(), usize::MAX)
                .await
                .unwrap();
            let capsule_body = axum::body::to_bytes(capsule.into_body(), usize::MAX)
                .await
                .unwrap();
            assert_eq!(home_body, capsule_body, "{home_path}");
            if home_path.ends_with(".webmanifest") {
                let manifest: serde_json::Value = serde_json::from_slice(&home_body).unwrap();
                for path in [home_path, capsule_path] {
                    let manifest_url = url::Url::parse(&format!("{origin}{path}")).unwrap();
                    let start = manifest_url
                        .join(manifest["start_url"].as_str().unwrap())
                        .unwrap();
                    let scope = manifest_url
                        .join(manifest["scope"].as_str().unwrap())
                        .unwrap();
                    let id = start.join(manifest["id"].as_str().unwrap()).unwrap();
                    assert_eq!(start.as_str(), format!("{origin}/home/"));
                    assert_eq!(scope, start);
                    // Preserve the former implicit id while moving Home's navigation scope.
                    assert_eq!(id.as_str(), format!("{origin}/apps/home/"));
                }
            }
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn test_home_entry_rejects_path_traversal() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("config.toml"), "dev_mode = true").unwrap();
    let app = gateway_router(test_state(dir.path()));
    for uri in [
        "/home/%2e%2e/manifest.json",
        "/home/browser/%2e%2e/index.html",
    ] {
        let response = app
            .clone()
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{uri}");
    }
    #[cfg(unix)]
    {
        std::fs::write(dir.path().join("outside.txt"), "outside Home").unwrap();
        std::os::unix::fs::symlink(
            dir.path().join("outside.txt"),
            dir.path().join("capsules/home/browser/escape.txt"),
        )
        .unwrap();
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/home/escape.txt")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
}

/// A page once started a program on this computer through these routes. No
/// setting and no token brings them back.
#[cfg(unix)]
#[tokio::test]
async fn no_page_starts_a_program_on_this_computer() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let token = app_token_for_authority(dir.path(), HOME_CLI_CAPSULE_ID_FOR_TEST, &owner);
    let app = gateway_router(test_state(dir.path()));
    for contents in ["", "dev_mode = true\n", "developer_mode = true\n"] {
        std::fs::write(dir.path().join("config.toml"), contents).unwrap();
        for (method, route) in [
            ("GET", "contract"),
            ("POST", "sessions"),
            ("GET", "sessions/missing/events?ticket=fixture"),
            ("GET", "sessions/missing/input?ticket=fixture"),
            ("POST", "sessions/missing/resize"),
            ("POST", "sessions/missing/intent"),
            ("POST", "sessions/missing/close"),
        ] {
            let request = test_browser_request("localhost:61180", "null")
                .method(method)
                .uri(format!("/api/apps/home-cli/terminal/{route}"))
                .header("x-elastos-home-token", &token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from("{}"))
                .unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            // No route takes it; the pages below /api answer no POST either.
            let status = response.status();
            let none = [StatusCode::NOT_FOUND, StatusCode::METHOD_NOT_ALLOWED];
            assert!(
                none.contains(&status),
                "{contents:?} {method} {route}: {status}"
            );
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn home_summary_accepts_gateway_owned_home_cli_token_under_home_owned_grant() {
    let _guard = HOME_GATEWAY_TEST_ENV_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let now = now_ts();
    let _auth = set_test_home_launch_auth_data_dir(dir.path());
    store_home_cli_principal(dir.path());
    let context = HomeLaunchTokenContext::for_test(
        "person:home-cli-test",
        "auth:home-cli-test",
        Some("proof:passkey:home-cli-test".to_string()),
        "grant:home-cli-test",
        crate::auth::PrincipalKind::Human,
    );
    crate::auth::store_session_grant(
        dir.path(),
        AuthSessionGrantV1 {
            schema: AuthSessionGrantV1::SCHEMA.to_string(),
            grant_id: context.grant_id.clone(),
            session_id: context.session_id.clone(),
            principal_did: None,
            principal_id: context.principal_id().to_string(),
            proof_binding_id: context.proof_binding_id.clone().unwrap(),
            issued_at: now,
            expires_at: now + 300,
            apps: vec![HOME_CAPSULE_ID.to_string()],
        },
    )
    .unwrap();

    let _owned = EnvRestore::set(
        crate::runtime_control::GATEWAY_OWNED_HOME_TERMINAL_ENV,
        "1".to_string(),
    );
    let _principal = EnvRestore::set(
        HOME_CLI_AUTH_CONTEXT_PRINCIPAL_ID_ENV,
        context.principal_id().to_string(),
    );
    let _session = EnvRestore::set(
        HOME_CLI_AUTH_CONTEXT_SESSION_ID_ENV,
        context.session_id.clone(),
    );
    let _proof = EnvRestore::set(
        HOME_CLI_AUTH_CONTEXT_PROOF_BINDING_ID_ENV,
        context.proof_binding_id.clone().unwrap(),
    );
    let _grant = EnvRestore::set(HOME_CLI_AUTH_CONTEXT_GRANT_ID_ENV, context.grant_id.clone());

    let token = issue_gateway_owned_home_cli_launch_token(dir.path(), HOME_CLI_CAPSULE_ID_FOR_TEST)
        .unwrap()
        .unwrap();
    let (status, payload) =
        home_test_get_json_without_origin(&app, "/api/apps/home/summary", &token).await;

    assert_eq!(status, StatusCode::OK);
    assert_eq!(payload["authority"]["signed_in"], true);
    assert_eq!(payload["authority"]["principal_id"], context.principal_id());
}

#[cfg(unix)]
#[tokio::test]
async fn direct_home_cli_token_rejects_home_owned_grant_authority() {
    let _guard = HOME_GATEWAY_TEST_ENV_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let now = now_ts();
    let _auth = set_test_home_launch_auth_data_dir(dir.path());
    store_home_cli_principal(dir.path());
    let context = HomeLaunchTokenContext::for_test(
        "person:home-cli-test",
        "auth:home-cli-test",
        Some("proof:passkey:home-cli-test".to_string()),
        "grant:home-cli-test",
        crate::auth::PrincipalKind::Human,
    );
    crate::auth::store_session_grant(
        dir.path(),
        AuthSessionGrantV1 {
            schema: AuthSessionGrantV1::SCHEMA.to_string(),
            grant_id: context.grant_id.clone(),
            session_id: context.session_id.clone(),
            principal_did: None,
            principal_id: context.principal_id().to_string(),
            proof_binding_id: context.proof_binding_id.clone().unwrap(),
            issued_at: now,
            expires_at: now + 300,
            apps: vec![HOME_CAPSULE_ID.to_string()],
        },
    )
    .unwrap();

    let err =
        issue_home_launch_token_with_context(dir.path(), HOME_CLI_CAPSULE_ID_FOR_TEST, &context)
            .unwrap_err()
            .to_string();
    assert!(err.contains("not authorized for app"), "{err}");
    let direct = sign_direct_launch_for_test(dir.path(), HOME_CLI_CAPSULE_ID_FOR_TEST, &context);
    let verified =
        require_carried_home_launch_token(dir.path(), &direct, &[HOME_CLI_CAPSULE_ID_FOR_TEST])
            .unwrap_err()
            .to_string();
    assert!(
        verified.contains("authority context mismatch"),
        "{verified}"
    );
}
#[cfg(unix)]
#[tokio::test]
async fn gateway_owned_home_cli_issuer_projects_non_cli_capsules_under_home_authority() {
    let _guard = HOME_GATEWAY_TEST_ENV_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let now = now_ts();
    let _auth = set_test_home_launch_auth_data_dir(dir.path());
    store_home_cli_principal(dir.path());
    let context = HomeLaunchTokenContext::for_test(
        "person:home-cli-test",
        "auth:home-cli-test",
        Some("proof:passkey:home-cli-test".to_string()),
        "grant:home-cli-test",
        crate::auth::PrincipalKind::Human,
    );
    crate::auth::store_session_grant(
        dir.path(),
        AuthSessionGrantV1 {
            schema: AuthSessionGrantV1::SCHEMA.to_string(),
            grant_id: context.grant_id.clone(),
            session_id: context.session_id.clone(),
            principal_did: None,
            principal_id: context.principal_id().to_string(),
            proof_binding_id: context.proof_binding_id.clone().unwrap(),
            issued_at: now,
            expires_at: now + 300,
            apps: vec![HOME_CAPSULE_ID.to_string()],
        },
    )
    .unwrap();

    let _owned = EnvRestore::set(
        crate::runtime_control::GATEWAY_OWNED_HOME_TERMINAL_ENV,
        "1".to_string(),
    );
    let _principal = EnvRestore::set(
        HOME_CLI_AUTH_CONTEXT_PRINCIPAL_ID_ENV,
        context.principal_id().to_string(),
    );
    let _session = EnvRestore::set(
        HOME_CLI_AUTH_CONTEXT_SESSION_ID_ENV,
        context.session_id.clone(),
    );
    let _proof = EnvRestore::set(
        HOME_CLI_AUTH_CONTEXT_PROOF_BINDING_ID_ENV,
        context.proof_binding_id.clone().unwrap(),
    );
    let _grant = EnvRestore::set(HOME_CLI_AUTH_CONTEXT_GRANT_ID_ENV, context.grant_id.clone());

    let token = issue_gateway_owned_home_cli_launch_token(dir.path(), "people")
        .unwrap()
        .unwrap();
    let payload = decode_home_launch_token_payload_for_test(&token);

    assert_eq!(payload["launch_context"]["selected_resource"], "people");
    assert_eq!(payload["launch_context"]["executable_actor"], "people");
    assert_eq!(
        payload["launch_context"]["authority_actor"],
        HOME_CAPSULE_ID
    );
    require_carried_home_launch_token(dir.path(), &token, &["people"]).unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn gateway_owned_home_cli_issuer_refuses_a_grant_that_does_not_name_home() {
    let _guard = HOME_GATEWAY_TEST_ENV_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let now = now_ts();
    let _auth = set_test_home_launch_auth_data_dir(dir.path());
    store_home_cli_principal(dir.path());
    let context = HomeLaunchTokenContext::for_test(
        "person:home-cli-test",
        "auth:home-cli-test",
        Some("proof:passkey:home-cli-test".to_string()),
        "grant:home-cli-test",
        crate::auth::PrincipalKind::Human,
    );
    crate::auth::store_session_grant(
        dir.path(),
        AuthSessionGrantV1 {
            schema: AuthSessionGrantV1::SCHEMA.to_string(),
            grant_id: context.grant_id.clone(),
            session_id: context.session_id.clone(),
            principal_did: None,
            principal_id: context.principal_id().to_string(),
            proof_binding_id: context.proof_binding_id.clone().unwrap(),
            issued_at: now,
            expires_at: now + 300,
            apps: vec!["library".to_string()],
        },
    )
    .unwrap();

    let _owned = EnvRestore::set(
        crate::runtime_control::GATEWAY_OWNED_HOME_TERMINAL_ENV,
        "1".to_string(),
    );
    let _principal = EnvRestore::set(
        HOME_CLI_AUTH_CONTEXT_PRINCIPAL_ID_ENV,
        context.principal_id().to_string(),
    );
    let _session = EnvRestore::set(
        HOME_CLI_AUTH_CONTEXT_SESSION_ID_ENV,
        context.session_id.clone(),
    );
    let _proof = EnvRestore::set(
        HOME_CLI_AUTH_CONTEXT_PROOF_BINDING_ID_ENV,
        context.proof_binding_id.clone().unwrap(),
    );
    let _grant = EnvRestore::set(HOME_CLI_AUTH_CONTEXT_GRANT_ID_ENV, context.grant_id.clone());

    let refused = issue_gateway_owned_home_cli_launch_token(dir.path(), "people")
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("auth session grant is not authorized for app"),
        "{refused}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn gateway_owned_env_without_a_proof_binding_mints_no_device_token_for_people() {
    let _guard = HOME_GATEWAY_TEST_ENV_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let _owned = EnvRestore::set(
        crate::runtime_control::GATEWAY_OWNED_HOME_TERMINAL_ENV,
        "1".to_string(),
    );
    let _principal = EnvRestore::set(
        HOME_CLI_AUTH_CONTEXT_PRINCIPAL_ID_ENV,
        "person:home-cli-test".to_string(),
    );
    let _session = EnvRestore::set(
        HOME_CLI_AUTH_CONTEXT_SESSION_ID_ENV,
        "auth:home-cli-test".to_string(),
    );
    let _proof = EnvRestore::set(HOME_CLI_AUTH_CONTEXT_PROOF_BINDING_ID_ENV, String::new());
    let _grant = EnvRestore::set(
        HOME_CLI_AUTH_CONTEXT_GRANT_ID_ENV,
        "grant:home-cli-test".to_string(),
    );

    assert!(
        issue_gateway_owned_home_cli_launch_token(dir.path(), "people")
            .unwrap()
            .is_none()
    );
    assert_eq!(
        issue_local_runtime_home_launch_token(dir.path(), "people")
            .unwrap_err()
            .to_string(),
        "device launch authority is limited to home and home-cli"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn gateway_owned_env_refuses_a_revoked_or_expired_grant() {
    let _guard = HOME_GATEWAY_TEST_ENV_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let now = now_ts();
    let _auth = set_test_home_launch_auth_data_dir(dir.path());
    store_home_cli_principal(dir.path());
    let _owned = EnvRestore::set(
        crate::runtime_control::GATEWAY_OWNED_HOME_TERMINAL_ENV,
        "1".to_string(),
    );
    let _principal = EnvRestore::set(
        HOME_CLI_AUTH_CONTEXT_PRINCIPAL_ID_ENV,
        "person:home-cli-test".to_string(),
    );
    let _session = EnvRestore::set(
        HOME_CLI_AUTH_CONTEXT_SESSION_ID_ENV,
        "auth:home-cli-test".to_string(),
    );
    let _proof = EnvRestore::set(
        HOME_CLI_AUTH_CONTEXT_PROOF_BINDING_ID_ENV,
        "proof:passkey:home-cli-test".to_string(),
    );
    let _grant = EnvRestore::set(
        HOME_CLI_AUTH_CONTEXT_GRANT_ID_ENV,
        "grant:home-cli-test".to_string(),
    );
    let grant = |expires_at| AuthSessionGrantV1 {
        schema: AuthSessionGrantV1::SCHEMA.to_string(),
        grant_id: "grant:home-cli-test".to_string(),
        session_id: "auth:home-cli-test".to_string(),
        principal_did: None,
        principal_id: "person:home-cli-test".to_string(),
        proof_binding_id: "proof:passkey:home-cli-test".to_string(),
        issued_at: now.saturating_sub(10),
        expires_at,
        apps: vec![HOME_CAPSULE_ID.to_string()],
    };
    crate::auth::store_session_grant(dir.path(), grant(now)).unwrap();
    let expired = issue_gateway_owned_home_cli_launch_token(dir.path(), "people")
        .unwrap_err()
        .to_string();
    assert!(expired.contains("auth session is not active"), "{expired}");

    crate::auth::store_session_grant(dir.path(), grant(now + 300)).unwrap();
    crate::auth::revoke_session_grant(dir.path(), "auth:home-cli-test", now).unwrap();
    let revoked = issue_gateway_owned_home_cli_launch_token(dir.path(), "people")
        .unwrap_err()
        .to_string();
    // The next read drops a revoked session, so the mint finds nothing.
    assert!(revoked.contains("auth session not found"), "{revoked}");
}

#[cfg(unix)]
#[tokio::test]
async fn gateway_owned_env_without_a_proof_binding_still_mints_home_and_home_cli() {
    let _guard = HOME_GATEWAY_TEST_ENV_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let _owned = EnvRestore::set(
        crate::runtime_control::GATEWAY_OWNED_HOME_TERMINAL_ENV,
        "1".to_string(),
    );
    let _principal = EnvRestore::set(
        HOME_CLI_AUTH_CONTEXT_PRINCIPAL_ID_ENV,
        "person:home-cli-test".to_string(),
    );
    let _session = EnvRestore::set(
        HOME_CLI_AUTH_CONTEXT_SESSION_ID_ENV,
        "auth:home-cli-test".to_string(),
    );
    let _proof = EnvRestore::set(HOME_CLI_AUTH_CONTEXT_PROOF_BINDING_ID_ENV, String::new());
    let _grant = EnvRestore::set(
        HOME_CLI_AUTH_CONTEXT_GRANT_ID_ENV,
        "grant:home-cli-test".to_string(),
    );

    for app in [HOME_CAPSULE_ID, HOME_CLI_SHELL_ID] {
        assert!(
            issue_gateway_owned_home_cli_launch_token(dir.path(), app)
                .unwrap()
                .is_none(),
            "{app}"
        );
        let token = issue_local_runtime_home_launch_token(dir.path(), app)
            .unwrap_or_else(|err| panic!("{app}: {err}"));
        require_carried_home_launch_token(dir.path(), &token, &[app])
            .unwrap_or_else(|err| panic!("{app}: {err}"));
    }
}

#[cfg(unix)]
#[tokio::test]
async fn test_home_summary_reports_identity_and_launch_targets() {
    let dir = tempfile::tempdir().unwrap();

    let state = library_test_state(dir.path()).await;
    let app = gateway_router(state);
    let authority = passkey_authority_with_name(dir.path(), Some("owner"));
    let library_token = app_token_for_authority(dir.path(), LIBRARY_CAPSULE_ID, &authority);
    let public = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/apps/home/summary")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(public.status(), StatusCode::FORBIDDEN);
    // The signed-out read model stays private and keeps empty account facts.
    let signed_out_model = gateway_home_system::home_summary(
        State(library_test_state(dir.path()).await),
        HeaderMap::new(),
    )
    .await;
    assert_eq!(signed_out_model.status(), StatusCode::OK);
    let public_body = axum::body::to_bytes(signed_out_model.into_body(), usize::MAX)
        .await
        .unwrap();
    let public_payload: serde_json::Value = serde_json::from_slice(&public_body).unwrap();
    assert_eq!(public_payload["authority"]["signed_in"], false);
    assert_eq!(public_payload["authority"]["principal_id"], "");
    assert_eq!(public_payload["authority"]["session_id"], "");
    assert_eq!(public_payload["authority"]["wallet_connected"], false);
    assert!(public_payload["identity"]["profile"].is_null());
    assert!(public_payload["identity"]["profile_setup_display_name"].is_null());
    assert!(public_payload["identity"]["device_did"].is_null());
    assert_eq!(public_payload["browser_state"]["principal_id"], "");
    assert_eq!(public_payload["browser_state"]["localhost_root"], "");
    assert_eq!(
        public_payload["desktop_objects"]["schema"],
        "elastos.home.desktop-objects/v1"
    );
    assert_eq!(public_payload["desktop_objects"]["uri"], "");
    assert!(public_payload["desktop_objects"]["objects"]
        .as_array()
        .unwrap()
        .is_empty());
    assert!(public_payload["browser_state"]["layout"].is_null());
    assert!(public_payload["browser_state"]["session"].is_null());
    assert!(public_payload["browser_state"]["recent_targets"]
        .as_array()
        .unwrap()
        .is_empty());
    assert!(public_payload["appearance"]["background_image_url"].is_null());
    assert_eq!(
        public_payload["appearance"]["background_overlay_enabled"],
        false
    );
    assert_eq!(public_payload["runtime"]["running"], false);
    assert_eq!(public_payload["notifications"]["unread_count"], 0);
    assert!(public_payload["targets"]
        .as_array()
        .unwrap()
        .iter()
        .any(|target| target["target"] == "system"));
    assert_eq!(
        public_payload["capsule_catalog"]["schema"],
        "elastos.capsules.catalog/v1"
    );
    assert_eq!(
        public_payload["capsule_interfaces"]["schema"],
        "elastos.capsules.interfaces/v1"
    );
    let catalog_capsules = public_payload["capsule_catalog"]["capsules"]
        .as_array()
        .unwrap();
    for target in public_payload["targets"].as_array().unwrap() {
        let capsule = catalog_capsules
            .iter()
            .find(|capsule| capsule["launch_target"] == target["target"])
            .expect("Home target must come from the canonical capsule catalog");
        assert_eq!(target["title"], capsule["title"]);
        assert_eq!(target["description"], capsule["description"]);
        assert_eq!(target["route"], capsule["route"]);
        assert_eq!(target["role"], capsule["role"]);
        assert_eq!(target["viewer"], capsule["viewer"]);
        assert_eq!(target["viewer_title"], capsule["viewer_title"]);
    }

    let resp = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/provider/object/mkdir")
                .header("x-elastos-home-token", library_token.as_str())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "parent_uri": format!("{}/Desktop", crate::auth::principal_localhost_root(&authority.principal_id)),
                        "name": "Test Folder",
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let resp = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/apps/home/summary")
                .header("x-elastos-home-token", authority.home_token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["authority"]["signed_in"], true);
    assert!(payload["identity"]["profile"].is_null());
    assert_eq!(payload["identity"]["profile_setup_display_name"], "owner");
    // Decided under invariant 1: the local device DID reaches exactly one
    // browser surface, System (asserted below at /api/apps/system/summary).
    // The Home shell has no consumer for it, so the Home summary strips it.
    assert!(payload["identity"]["device_did"].is_null());
    assert_eq!(payload["home"]["route"], "/home/");
    assert_eq!(payload["home"]["attach_kind"], "iframe");
    assert_eq!(payload["app"]["id"], "home");
    assert_eq!(payload["app"]["route"], "/home/");
    assert!(payload["appearance"]["background_image_url"].is_null());
    assert_eq!(payload["runtime"]["running"], false);
    assert_eq!(payload["site"]["root_uri"], MY_WEBSITE_URI);
    assert_eq!(payload["room"]["pending_count"], 0);
    assert_eq!(payload["notifications"]["unread_count"], 0);
    assert_eq!(
        payload["desktop_objects"]["schema"],
        "elastos.home.desktop-objects/v1"
    );
    let localhost_root = crate::auth::principal_localhost_root(&authority.principal_id);
    assert_eq!(
        payload["desktop_objects"]["uri"],
        format!("{localhost_root}/Desktop")
    );
    assert!(payload["desktop_objects"]["objects"]
        .as_array()
        .unwrap()
        .iter()
        .any(|object| object["name"] == "Test Folder" && object["kind"] == "directory"));
    assert!(payload["desktop_objects"]["objects"]
        .as_array()
        .unwrap()
        .iter()
        .any(|object| {
            object["name"] == "Trash"
                && object["kind"] == "directory"
                && object["uri"] == format!("{localhost_root}/.Trash")
                && object["metadata"]["system_kind"] == "trash"
        }));
    let targets = payload["targets"].as_array().unwrap();
    let system = targets
        .iter()
        .find(|target| target["target"] == "system")
        .expect("system target");
    assert_eq!(system["role"], "app");
    assert_eq!(system["title"], "System");
    assert_eq!(
        system["description"],
        "Manage passkeys, appearance, and Home settings."
    );
    assert_eq!(system["route"], "/apps/system/");
    assert_eq!(system["attach_kind"], "iframe");
    assert_eq!(system["target_kind"], "app");
    assert!(
        targets.iter().all(|target| target["target"] != "services"),
        "Services is hidden until sharing moves into People"
    );
    assert!(targets
        .iter()
        .any(|target| target["target"] == "chat-room" && target["role"] == "app"));
    let library = targets
        .iter()
        .find(|target| target["target"] == "library")
        .expect("library target");
    assert_eq!(library["role"], "app");
    assert_eq!(library["title"], "Library");
    assert_eq!(
        library["description"],
        "Browse documents and open them in Documents."
    );
    assert_eq!(library["route"], "/apps/library/");
    assert_eq!(library["attach_kind"], "iframe");
    assert_eq!(library["target_kind"], "app");
    let inbox = targets
        .iter()
        .find(|target| target["target"] == "inbox")
        .expect("inbox target");
    assert_eq!(inbox["role"], "app");
    assert_eq!(inbox["title"], "Inbox");
    assert_eq!(
        inbox["description"],
        "Review messages, requests, and approvals."
    );
    assert_eq!(inbox["route"], "/apps/inbox/");
    assert_eq!(inbox["attach_kind"], "iframe");
    assert_eq!(inbox["target_kind"], "app");
    let wallet = targets
        .iter()
        .find(|target| target["target"] == "wallet")
        .expect("wallet target");
    assert_eq!(wallet["role"], "app");
    assert_eq!(wallet["title"], "Wallet");
    assert_eq!(
        wallet["description"],
        "View accounts, balances, approvals, and approval methods."
    );
    assert_eq!(wallet["route"], "/apps/wallet/");
    assert_eq!(wallet["attach_kind"], "iframe");
    assert_eq!(wallet["target_kind"], "app");
    let browser = targets.iter().find(|target| target["target"] == "browser");
    if crate::setup::browser_available(&crate::setup::detect_platform()) {
        let browser = browser.expect("browser target");
        assert_eq!(browser["role"], "app");
        assert_eq!(browser["title"], "Browser");
        let platform = crate::setup::detect_platform();
        // A Linux ARM64 Home shows its setup step until `elastos setup --browser`: the KVM
        // step when this host has no /dev/kvm, otherwise the setup step. Pin the exact text.
        let expected = if platform == "linux-arm64" {
            use std::os::unix::fs::FileTypeExt;
            let kvm = std::fs::metadata("/dev/kvm")
                .is_ok_and(|metadata| metadata.file_type().is_char_device());
            if kvm {
                crate::setup::BROWSER_SETUP_MESSAGE
            } else {
                crate::setup::BROWSER_KVM_MESSAGE
            }
        } else {
            "Browse websites from this Home."
        };
        assert_eq!(browser["description"], expected);
        assert_eq!(browser["route"], "/apps/browser/");
        assert_eq!(browser["attach_kind"], "iframe");
        assert_eq!(browser["target_kind"], "app");
    } else {
        assert!(
            browser.is_none(),
            "Browser is hidden on unsupported platforms"
        );
    }
    assert!(targets
        .iter()
        .all(|target| target["target"] != "wallet-metamask"));
    assert!(targets
        .iter()
        .all(|target| target["target"] != "wallet-unisat"));
    assert!(targets
        .iter()
        .all(|target| target["target"] != "wallet-walletconnect"));
    assert!(targets
        .iter()
        .all(|target| target["target"] != "marketplace"));
    let active_capsules = crate::api::capsule_inventory::list_active_capsule_manifests(dir.path())
        .into_iter()
        .map(|manifest| manifest.name)
        .collect::<BTreeSet<_>>();
    assert!(targets.iter().all(|target| {
        target["target"]
            .as_str()
            .is_some_and(|name| active_capsules.contains(name))
    }));
    assert!(targets
        .iter()
        .any(|target| target["target"] == "gba-ucity" && target["target_kind"] == "object"));
    assert_eq!(
        targets
            .iter()
            .filter(|target| target["target"] == "system")
            .count(),
        1
    );
    assert_eq!(
        targets
            .iter()
            .filter(|target| target["target"] == "library")
            .count(),
        1
    );
    assert_eq!(
        targets
            .iter()
            .filter(|target| target["target"] == "chat-room")
            .count(),
        1
    );
    assert_eq!(
        targets
            .iter()
            .filter(|target| target["target"] == "inbox")
            .count(),
        1
    );
}

#[cfg(unix)]
#[tokio::test]
async fn browser_exit_off_signals_all_copies_before_cleanup() {
    use crate::carrier::BrowserExitPermit;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    use tokio::net::UnixStream;
    use tokio::time::{timeout_at, Duration, Instant};

    let root = tempfile::tempdir().unwrap();
    let admin = passkey_authority_with_name(root.path(), Some("owner"));
    let mut state = test_state(root.path());
    state.browser_internet = granted_browser_internet(root.path());
    let app = gateway_router(state);
    let inbox = app_token_for_authority(root.path(), INBOX_CAPSULE_ID, &admin);
    std::fs::create_dir_all(root.path().join("config")).unwrap();
    std::fs::write(root.path().join("config/exit-provider.json"), "{}").unwrap();
    let token = app_token_for_authority(root.path(), SERVICES_CAPSULE_ID, &admin);
    select_local_browser_exit(&app, &token, true).await;
    let guest = passkey_authority_with_name_role(
        root.path(),
        Some("guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let guest_token = app_token_for_authority(root.path(), SERVICES_CAPSULE_ID, &guest);
    select_local_browser_exit(&app, &guest_token, false).await;
    let other = tempfile::tempdir().unwrap();
    std::fs::write(other.path().join("browser-exit-enabled.json"), b"true").unwrap();
    let independent = BrowserExitPermit::admit(other.path()).unwrap();
    let mut pages = Vec::new();
    let release = Arc::new(tokio::sync::Semaphore::new(0));
    for request in [b"local", b"guest"] {
        let (mut client, mut input) = UnixStream::pair().unwrap();
        let (mut output, mut site) = UnixStream::pair().unwrap();
        let permit = BrowserExitPermit::admit(root.path()).unwrap();
        let cleanup = release.clone();
        let worker = tokio::spawn(async move {
            let result = permit
                .until_off(async move {
                    tokio::io::copy_bidirectional(&mut input, &mut output).await?;
                    Ok(())
                })
                .await;
            assert_eq!(result.unwrap_err().to_string(), "Browser Exit is off");
            cleanup.acquire().await.unwrap().forget();
            assert!(permit.check().is_err());
        });
        client.write_all(request).await.unwrap();
        let mut body = [0; 5];
        site.read_exact(&mut body).await.unwrap();
        assert_eq!(&body, request);
        site.write_all(b"hello").await.unwrap();
        client.read_exact(&mut body).await.unwrap();
        assert_eq!(&body, b"hello");
        pages.push((client, site, worker));
    }
    // Unsharing changes the contact offer, leaving the local copy and new
    // local admissions usable. Only the Inbox action stops the Home.
    select_local_browser_exit(&app, &token, false).await;
    let (client, site, _) = &mut pages[0];
    client.write_all(b"still open").await.unwrap();
    let mut reply = [0; 10];
    site.read_exact(&mut reply).await.unwrap();
    assert_eq!(&reply, b"still open");
    BrowserExitPermit::admit(root.path()).unwrap();
    select_local_browser_exit(&app, &token, true).await;
    let start = Instant::now();
    let observe = async {
        timeout_at(start + Duration::from_millis(1500), async {
            for (client, site, _) in &mut pages {
                assert_eq!(client.read(&mut [0]).await.unwrap(), 0);
                assert_eq!(site.read(&mut [0]).await.unwrap(), 0);
            }
        })
        .await
        .expect("Off must close every socket before accounting");
        eprintln!("Both socket pairs closed in {:?}", start.elapsed());
        assert!(BrowserExitPermit::admit(root.path()).is_err());
        independent.check().unwrap();
        release.add_permits(2);
    };
    tokio::join!(
        gateway_browser_route_tests::internet_stop(&app, root.path(), &inbox),
        observe
    );
    for (_, _, worker) in pages {
        worker.await.unwrap();
    }
    eprintln!("Off cleanup complete in {:?}", start.elapsed());
    assert!(BrowserExitPermit::admit(root.path()).is_err());
    select_local_browser_exit(&app, &guest_token, true).await;
    assert!(BrowserExitPermit::admit(root.path()).is_err());
    select_local_browser_exit(&app, &token, false).await;
    select_local_browser_exit(&app, &token, true).await;
    assert!(BrowserExitPermit::admit(root.path()).is_err());
    let browser = app_token_for_authority(root.path(), BROWSER_CAPSULE_ID, &admin);
    let allow = app_token_for_authority(root.path(), INBOX_CAPSULE_ID, &admin);
    gateway_browser_route_tests::internet_allow(&app, root.path(), &browser, &allow).await;
    BrowserExitPermit::admit(root.path()).unwrap();
}

#[cfg(unix)]
pub(super) async fn select_local_browser_exit(app: &Router, token: &str, selected: bool) {
    let (status, body) = services_contact_post(
        app,
        token,
        "/api/apps/services/offers",
        json!({"offer_id":"local:provider:browser-exit","section":"mine","selected":selected}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[cfg(unix)]
#[tokio::test]
async fn browser_exit_inbox_uses_latest_sharing_account() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let admin = passkey_authority_with_name(data, Some("owner"));
    let guest = passkey_authority_with_name_role(
        data,
        Some("guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let app = gateway_router(test_state(data));
    let inbox = app_token_for_authority(data, INBOX_CAPSULE_ID, &admin);
    std::fs::create_dir_all(data.join("config")).unwrap();
    std::fs::write(data.join("config/exit-provider.json"), "{}").unwrap();
    for (account, at, latest) in [(&guest, 20, 20), (&admin, 10, 20), (&admin, 30, 30)] {
        let token = app_token_for_authority(data, SERVICES_CAPSULE_ID, account);
        select_local_browser_exit(&app, &token, true).await;
        let mut saved = services_contact_saved_state(data, account, "services-state.json");
        saved["updated_at"] = json!(at);
        write_home_principal_object_json_for_authority(data, account, "services-state.json", saved);
        let (_, summary) =
            home_test_get_json(&app, "/api/apps/inbox/summary", &inbox, "null").await;
        let card = summary["notifications"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["action_ref"]["action_id"] == "browser-internet-turn-off:shared")
            .expect("the owner sees sharing by any active account");
        assert_eq!(card["created_at"], latest);
    }
}

#[cfg(unix)]
fn services_state_path(
    data_dir: &std::path::Path,
    authority: &TestPasskeyAuthority,
) -> std::path::PathBuf {
    let root = crate::auth::principal_localhost_root(&authority.principal_id);
    let uri = format!("{root}/.AppData/ElastOS/Home/services-state.json");
    elastos_common::localhost::rooted_localhost_fs_path(data_dir, &uri).unwrap()
}

#[cfg(unix)]
fn deny_services_state_read(data_dir: &std::path::Path, authority: &TestPasskeyAuthority) {
    use std::os::unix::fs::PermissionsExt;
    let path = services_state_path(data_dir, authority);
    assert!(path.is_file(), "missing {}", path.display());
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
}

#[cfg(unix)]
fn browser_exit_off_card(summary: &serde_json::Value) -> serde_json::Value {
    summary["notifications"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["action_ref"]["action_id"] == "browser-internet-turn-off:shared")
        .cloned()
        .expect("the owner still has Turn off Browser Exit")
}

/// One unreadable account must not hide sharing that another account recorded.
#[cfg(unix)]
#[tokio::test]
async fn browser_exit_inbox_keeps_off_when_another_services_state_is_unreadable() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let admin = passkey_authority_with_name(data, Some("owner"));
    let guest = passkey_authority_with_name_role(
        data,
        Some("guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let app = gateway_router(test_state(data));
    let inbox = app_token_for_authority(data, INBOX_CAPSULE_ID, &admin);
    std::fs::create_dir_all(data.join("config")).unwrap();
    std::fs::write(data.join("config/exit-provider.json"), "{}").unwrap();
    for (account, at) in [(&guest, 40u64), (&admin, 15u64)] {
        let token = app_token_for_authority(data, SERVICES_CAPSULE_ID, account);
        select_local_browser_exit(&app, &token, true).await;
        let mut saved = services_contact_saved_state(data, account, "services-state.json");
        saved["updated_at"] = json!(at);
        write_home_principal_object_json_for_authority(data, account, "services-state.json", saved);
    }
    deny_services_state_read(data, &guest);
    let (status, summary) =
        home_test_get_json(&app, "/api/apps/inbox/summary", &inbox, "null").await;
    assert_eq!(status, StatusCode::OK);
    let card = browser_exit_off_card(&summary);
    assert_eq!(
        card["created_at"], 15,
        "the readable account still sets the card"
    );
    assert_eq!(card["title"], "Shared Browser Exit");
}

/// A scan that cannot prove sharing is off keeps the Off control on screen.
#[cfg(unix)]
#[tokio::test]
async fn browser_exit_inbox_keeps_off_when_shared_settings_cannot_be_read() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let admin = passkey_authority_with_name(data, Some("owner"));
    let app = gateway_router(test_state(data));
    let inbox = app_token_for_authority(data, INBOX_CAPSULE_ID, &admin);
    std::fs::create_dir_all(data.join("config")).unwrap();
    std::fs::write(data.join("config/exit-provider.json"), "{}").unwrap();
    let token = app_token_for_authority(data, SERVICES_CAPSULE_ID, &admin);
    select_local_browser_exit(&app, &token, true).await;
    deny_services_state_read(data, &admin);
    let (status, summary) =
        home_test_get_json(&app, "/api/apps/inbox/summary", &inbox, "null").await;
    assert_eq!(status, StatusCode::OK);
    let card = browser_exit_off_card(&summary);
    assert_eq!(card["title"], "Shared Browser Exit");
}

#[cfg(unix)]
#[tokio::test]
async fn browser_exit_action_change_refreshes_inbox() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path();
    let owner = passkey_authority(data);
    let app = gateway_router(test_state(data));
    std::fs::create_dir_all(data.join("config")).unwrap();
    std::fs::write(data.join("config/exit-provider.json"), "{}").unwrap();
    std::fs::write(
        data.join("browser-internet.json"),
        json!({
            "status": "requested",
            "request_id": "req",
            "expires_at": now_ts() + 1800,
            "at": 1
        })
        .to_string(),
    )
    .unwrap();
    let mut cursor = String::new();
    assert!(home_inbox_changed(&app, &owner.home_token, &mut cursor).await);
    let services = app_token_for_authority(data, SERVICES_CAPSULE_ID, &owner);
    select_local_browser_exit(&app, &services, true).await;
    let inbox = app_token_for_authority(data, INBOX_CAPSULE_ID, &owner);
    let (_, summary) = home_test_get_json(&app, "/api/apps/inbox/summary", &inbox, "null").await;
    let entry = summary["notifications"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == "browser-internet:permission")
        .unwrap();
    assert_eq!(entry["kind"], "browser_internet_request");
    assert_eq!(
        entry["action_ref"]["action_id"],
        "browser-internet-allow:req"
    );
    assert_eq!(
        entry["secondary_action_ref"]["action_id"],
        "browser-internet-turn-off:shared"
    );
    assert!(
        home_inbox_changed(&app, &owner.home_token, &mut cursor).await,
        "Inbox refreshes when only the action id changes"
    );
    assert!(!home_inbox_changed(&app, &owner.home_token, &mut cursor).await);
}

#[cfg(unix)]
#[tokio::test]
async fn browser_exit_unsharing_keeps_local_browser_working() {
    let dir = tempfile::tempdir().unwrap();
    let admin = passkey_authority_with_name(dir.path(), Some("alice"));
    let app = gateway_router(browser_engine_attached_test_state(dir.path()).await);
    std::fs::create_dir_all(dir.path().join("config")).unwrap();
    std::fs::write(dir.path().join("config/exit-provider.json"), "{}").unwrap();
    let token = app_token_for_authority(dir.path(), SERVICES_CAPSULE_ID, &admin);
    select_local_browser_exit(&app, &token, true).await;
    let existing = crate::carrier::BrowserExitPermit::admit(dir.path()).unwrap();
    select_local_browser_exit(&app, &token, false).await;
    existing.check().unwrap();
    drop(existing);
    let browser = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &admin);
    let (status, body) = services_contact_post(
        &app,
        &browser,
        "/api/apps/browser/open",
        json!({"url":"https://example.com", "display_mode":"webrtc_remote_display",
            "guarantee_level":"mechanism_microvm"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let opened: Value = serde_json::from_str(&body).unwrap();
    let page = opened["engine_page"]["page_id"].as_str().unwrap();
    let (status, body) = services_contact_post(
        &app,
        &browser,
        &format!("/api/apps/browser/pages/{page}/close"),
        json!({
            "schema":"elastos.browser.close-request/v2",
            "cleanup_id":opened["runtime_cleanup"]["id"]
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[cfg(unix)]
#[tokio::test]
async fn browser_exit_off_refuses_local_open_before_provider_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let admin = passkey_authority_with_name(dir.path(), Some("alice"));
    let inbox = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &admin);
    // The mock returns exit_policy_blocked if a new open reaches the provider.
    let browser = gateway_router(browser_engine_policy_blocked_test_state(dir.path()).await);
    gateway_browser_route_tests::internet_stop(&browser, dir.path(), &inbox).await;
    let browser_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &admin);
    let (status, body) = services_contact_post(
        &browser,
        &browser_token,
        "/api/apps/browser/open",
        json!({"url":"https://example.com", "display_mode":"webrtc_remote_display",
            "guarantee_level":"mechanism_microvm"}),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let response: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(response["code"], "browser_exit_off", "{body}");
    let ui = gateway_browser_route_tests::browser_open_response_consumers(status, body.as_bytes());
    assert_eq!(ui["message"], response["message"]);
    assert_eq!(
        response["message"],
        "Browser Exit is off. Open Inbox and turn it back on, or finish turning it off."
    );
}

#[cfg(unix)]
#[tokio::test]
async fn test_services_summary_requires_services_token_and_reports_browser_exit() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    std::fs::create_dir_all(dir.path().join("config")).unwrap();
    std::fs::write(dir.path().join("config/exit-provider.json"), "{}").unwrap();

    let denied = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/apps/services/summary")
                .header("x-elastos-home-token", home_app_token(dir.path()))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);

    let ok = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/services/summary")
                .header(
                    "x-elastos-home-token",
                    issue_home_launch_token(dir.path(), SERVICES_CAPSULE_ID).unwrap(),
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok.status(), StatusCode::OK);
    let body = axum::body::to_bytes(ok.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["schema"], "elastos.runtime.services/v1");
    assert_eq!(payload["local_offer_count"], 0);
    assert_eq!(payload["local_offers"].as_array().unwrap().len(), 0);
    assert!(payload["available_local_offers"]
        .as_array()
        .unwrap()
        .iter()
        .any(|offer| {
            offer["offer_id"] == "local:provider:browser-exit"
                && offer["display_name"] == "Browser Exit node"
                && offer["service_kind"] == "remote_exit"
                && offer["enabled"] == false
                && offer["status"] == "available"
        }));

    let enabled = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/services/offers")
                .header(
                    "x-elastos-home-token",
                    issue_home_launch_token(dir.path(), SERVICES_CAPSULE_ID).unwrap(),
                )
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"offer_id":"local:provider:browser-exit","section":"mine","selected":true}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(enabled.status(), StatusCode::OK);
    let body = axum::body::to_bytes(enabled.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["local_offer_count"], 1);
    assert!(payload["local_offers"]
        .as_array()
        .unwrap()
        .iter()
        .any(|offer| {
            offer["offer_id"] == "local:provider:browser-exit" && offer["enabled"] == true
        }));
}

#[cfg(unix)]
#[tokio::test]
async fn test_services_summary_projects_configured_remote_exit_without_ticket() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    std::fs::create_dir_all(dir.path().join("config")).unwrap();
    std::fs::write(
        dir.path().join("config/exit-provider.json"),
        serde_json::to_vec_pretty(&json!({
            "backends": [],
            "remote_carrier_exits": [{
                "id": "mac-browser-exit",
                "grant_id": "operator-grant:mac-browser-exit:test",
                "peer_did": "did:key:z6Mkmac",
                "carrier_service": "elastos://exit/open_stream",
                "connect_ticket": "ticket:must-not-leak",
                "allowed_principals": ["person:local:test"],
                "allowed_hosts": ["*"],
                "allowed_schemes": ["tcp", "tls"],
                "allowed_ports": [80, 443],
                "max_active_streams": 4,
                "max_active_streams_per_principal": 2
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    let token = issue_home_launch_token(dir.path(), SERVICES_CAPSULE_ID).unwrap();

    let ok = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/services/summary")
                .header("x-elastos-home-token", token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok.status(), StatusCode::OK);
    let body = axum::body::to_bytes(ok.into_body(), usize::MAX)
        .await
        .unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(!text.contains("connect_ticket"));
    assert!(!text.contains("ticket:must-not-leak"));
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["remote_offer_count"], 1);
    assert_eq!(payload["available_remote_offer_count"], 0);
    let offer = payload["remote_offers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|offer| offer["source"] == "configured_remote_exit")
        .expect("configured remote Exit should be projected as active");
    assert_eq!(offer["offer_id"], "configured:remote-exit:mac-browser-exit");
    assert_eq!(offer["service_kind"], "remote_exit");
    assert_eq!(offer["status"], "active");
    assert_eq!(offer["enabled"], true);
    assert_eq!(offer["grant_required"], false);

    let snapshot = home_services_snapshot(dir.path());
    let snapshot_text = snapshot.to_string();
    assert!(!snapshot_text.contains("connect_ticket"));
    assert!(!snapshot_text.contains("ticket:must-not-leak"));
    assert_eq!(snapshot["remote_offer_count"], 1);
    assert!(snapshot["remote_offers"]
        .as_array()
        .unwrap()
        .iter()
        .any(|offer| offer["offer_id"] == "configured:remote-exit:mac-browser-exit"));

    let browser_token = issue_home_launch_token(dir.path(), BROWSER_CAPSULE_ID).unwrap();
    let browser = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/browser/summary")
                .header("x-elastos-home-token", browser_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(browser.status(), StatusCode::OK);
    let body = axum::body::to_bytes(browser.into_body(), usize::MAX)
        .await
        .unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(!text.contains("peer_did"));
    assert!(!text.contains("connect_ticket"));

    let remove = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/services/offers")
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"offer_id":"configured:remote-exit:mac-browser-exit","section":"others","selected":false}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = remove.status();
    let body = axum::body::to_bytes(remove.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(String::from_utf8_lossy(&body).contains("managed by Exit Provider config"));
}
/// One person approves an update, and Home stops for everybody. The page of a
/// second person hears of it when the download starts, before the restart.
#[cfg(unix)]
#[tokio::test]
async fn everybody_on_home_hears_that_a_restart_is_coming() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let _owner = passkey_authority_with_name(dir.path(), Some("alice"));
    let other = passkey_authority_with_name_role(
        dir.path(),
        Some("bob"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let read = |path: String| {
        let (app, token) = (app.clone(), other.home_token.clone());
        async move {
            let (status, body) =
                home_test_get_json(&app, &path, &token, "http://localhost:61180").await;
            assert_eq!(status, StatusCode::OK, "{path}: {body}");
            body
        }
    };
    let summary = || read("/api/apps/home/summary".to_string());
    let events = |cursor: &serde_json::Value| {
        let cursor: String =
            url::form_urlencoded::byte_serialize(cursor.as_str().unwrap().as_bytes()).collect();
        read(format!("/api/apps/home/events?wait_ms=0&cursor={cursor}"))
    };
    assert!(summary().await["runtime"]["restart_is_coming"].is_null());
    let quiet = events(&json!("")).await["cursor"].clone();

    let phase = |phase, version| {
        crate::update_controller::publish_phase_for_test(dir.path(), phase, version)
    };
    for step in ["staging", "downloading", "verifying", "restarting"] {
        phase(step, "99.0.0");
        assert_eq!(
            summary().await["runtime"]["restart_is_coming"],
            true,
            "{step}"
        );
    }
    let told = events(&quiet).await;
    assert!(
        told["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event["scope"] == "home"),
        "the open page reads its summary again: {told}"
    );

    // An update that ended, and the Home that it started, announce nothing.
    phase("failed", "99.0.0");
    assert!(summary().await["runtime"]["restart_is_coming"].is_null());
    phase("restarting", super::super::GATEWAY_VERSION);
    assert!(summary().await["runtime"]["restart_is_coming"].is_null());
}

#[cfg(unix)]
#[tokio::test]
async fn test_services_selection_state_is_principal_scoped() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    std::fs::create_dir_all(dir.path().join("config")).unwrap();
    std::fs::write(dir.path().join("config/exit-provider.json"), "{}").unwrap();
    let admin = passkey_authority_with_name(dir.path(), Some("alice"));
    let guest = passkey_authority_with_name_role(
        dir.path(),
        Some("bob"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let admin_token = app_token_for_authority(dir.path(), SERVICES_CAPSULE_ID, &admin);
    let guest_token = app_token_for_authority(dir.path(), SERVICES_CAPSULE_ID, &guest);

    let admin_enabled = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/services/offers")
                .header("x-elastos-home-token", admin_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"offer_id":"local:provider:browser-exit","section":"mine","selected":true}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(admin_enabled.status(), StatusCode::OK);

    let guest_default = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/services/summary")
                .header("x-elastos-home-token", guest_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(guest_default.status(), StatusCode::OK);
    let body = axum::body::to_bytes(guest_default.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["local_offer_count"], 0);

    let guest_saved_empty = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/services/offers")
                .header("x-elastos-home-token", guest_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"offer_id":"local:provider:browser-exit","section":"mine","selected":false}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(guest_saved_empty.status(), StatusCode::OK);

    let admin_still_enabled = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/services/summary")
                .header("x-elastos-home-token", admin_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(admin_still_enabled.status(), StatusCode::OK);
    let body = axum::body::to_bytes(admin_still_enabled.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["local_offer_count"], 1);
    assert!(!dir.path().join("config/services-state.json").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn test_home_summary_ignores_services_state_left_unencrypted_before_root_protection() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("config")).unwrap();
    std::fs::write(dir.path().join("config/exit-provider.json"), "{}").unwrap();
    let authority = passkey_authority_with_name(dir.path(), Some("alice"));
    let app = gateway_router(test_state(dir.path()));
    let services_token = app_token_for_authority(dir.path(), SERVICES_CAPSULE_ID, &authority);

    let selected = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/services/offers")
                .header("x-elastos-home-token", services_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"offer_id":"local:provider:browser-exit","section":"mine","selected":true}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(selected.status(), StatusCode::OK);

    crate::auth::store_test_principal_root_protection(dir.path(), &authority.principal_id);

    let summary = app
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/apps/home/summary")
                .header("x-elastos-home-token", authority.home_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(summary.status(), StatusCode::OK);
    let body = axum::body::to_bytes(summary.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["services"]["local_offer_count"], 0);
}

#[cfg(unix)]
#[tokio::test]
async fn test_home_summary_ignores_invalid_protected_services_state() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("config")).unwrap();
    std::fs::write(dir.path().join("config/exit-provider.json"), "{}").unwrap();
    let authority = passkey_authority_with_name(dir.path(), Some("alice"));
    crate::auth::store_test_principal_root_protection(dir.path(), &authority.principal_id);

    let localhost_root = crate::auth::principal_localhost_root(&authority.principal_id);
    let object_uri = format!("{localhost_root}/.AppData/ElastOS/Home/services-state.json");
    let path = rooted_localhost_fs_path(dir.path(), &object_uri).unwrap();
    crate::auth::write_principal_root_object(
        dir.path(),
        &authority.principal_id,
        &localhost_root,
        &object_uri,
        &path,
        b"{not-json",
    )
    .unwrap();

    let app = gateway_router(test_state(dir.path()));
    let summary = app
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/apps/home/summary")
                .header("x-elastos-home-token", authority.home_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(summary.status(), StatusCode::OK);
    let body = axum::body::to_bytes(summary.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["services"]["local_offer_count"], 0);
}

// Services must consume the same signed acceptance as People, without a legacy
// services-peer-contacts.json file or a caller-supplied delivery endpoint.
#[derive(Clone, Default)]
struct ServicesExitProvider {
    mode: Arc<TokioMutex<String>>,
    requests: Arc<TokioMutex<Vec<Value>>>,
    applied: Arc<TokioMutex<Value>>,
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
}

#[async_trait::async_trait]
impl Provider for ServicesExitProvider {
    async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("raw config requests only".into()))
    }
    fn schemes(&self) -> Vec<&'static str> {
        vec!["exit"]
    }
    fn name(&self) -> &'static str {
        "services-exit-test"
    }
    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        assert_eq!(request["op"], "refresh_config");
        self.requests.lock().await.push(request.clone());
        let mode = {
            let mut mode = self.mode.lock().await;
            let captured = mode.clone();
            if matches!(captured.as_str(), "lost_ack_once" | "hold_once") {
                mode.clear();
            }
            captured
        };
        if mode == "hold_once" {
            self.entered.notify_one();
            self.release.notified().await;
        }
        if mode == "reject" {
            return Ok(json!({"status":"error","code":"invalid_config","message":"rejected"}));
        }
        if mode == "unavailable" {
            return Err(ProviderError::Unavailable("test transport".into()));
        }
        *self.applied.lock().await = request["config"].clone();
        match mode.as_str() {
            "lost_ack_once" => Err(ProviderError::Unavailable(
                "lost acknowledgement after application".into(),
            )),
            "malformed" => Ok(json!({"status":"ok"})),
            "wrong_id" => Ok(
                json!({"status":"ok","data":{"schema":"elastos.exit.config-ack/v1","state":"applied","request_id":"other"}}),
            ),
            _ => Ok(
                json!({"status":"ok","data":{"schema":"elastos.exit.config-ack/v1","state":"applied","request_id":request["request_id"]}}),
            ),
        }
    }
}

// Use the same peer operations and bus as the attached Runtime fixture, through
// the configured Gateway's existing registry. App launch tests still use HTTP.
#[derive(Clone)]
struct ServicesPeerProvider {
    state: FakeRuntimeState,
    send_failure: Arc<TokioMutex<String>>,
}

#[async_trait::async_trait]
impl Provider for ServicesPeerProvider {
    async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("raw peer requests only".into()))
    }
    fn schemes(&self) -> Vec<&'static str> {
        vec!["peer"]
    }
    fn name(&self) -> &'static str {
        "services-configured-peer-test"
    }
    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        let op = request["op"].as_str().unwrap();
        if op == "gossip_send" {
            let failure = self.send_failure.lock().await.clone();
            match failure.as_str() {
                "unavailable" => {
                    return Err(ProviderError::Unavailable(
                        "configured peer unavailable".into(),
                    ));
                }
                "error" => {
                    return Ok(json!({"status":"error","message":"configured peer rejected send"}));
                }
                "deadline" => return std::future::pending().await,
                _ => {}
            }
        }
        let response = fake_runtime_provider(
            AxumPath(("peer".into(), op.into())),
            AxumState(self.state.clone()),
            AxumJson(request.clone()),
        )
        .await;
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        Ok(serde_json::from_slice(&bytes).unwrap())
    }
}

struct ServicesContactFixture {
    discovery_service: crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    peer_provider: ServicesPeerProvider,
    registry: Arc<ProviderRegistry>,
    exit_provider: ServicesExitProvider,
    app: Router,
    authority: TestPasskeyAuthority,
    runtime: FakeRuntimeHandle,
    store: crate::collaboration_contact_store::CollaborationContactStore,
    profile: crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument,
    device_key: SigningKey,
    peer_id: String,
}

struct ServicesCatalogModelProvider {
    offer: serde_json::Value,
    revision: Arc<std::sync::Mutex<String>>,
}

#[async_trait::async_trait]
impl elastos_runtime::provider::Provider for ServicesCatalogModelProvider {
    fn name(&self) -> &'static str {
        "services-catalog-model-fixture"
    }

    fn schemes(&self) -> Vec<&'static str> {
        vec![]
    }

    async fn handle(
        &self,
        _: elastos_runtime::provider::ResourceRequest,
    ) -> Result<elastos_runtime::provider::ResourceResponse, elastos_runtime::provider::ProviderError>
    {
        panic!("catalog fixture uses only the private model operation")
    }

    async fn send_raw(
        &self,
        request: &serde_json::Value,
    ) -> Result<serde_json::Value, elastos_runtime::provider::ProviderError> {
        assert_eq!(request["op"], "offers_list");
        let id = self.offer["id"].as_str().unwrap();
        let revision = self.revision.lock().unwrap().clone();
        Ok(json!({"status":"ok","data":{
            "offers":[self.offer],
            "offer_revisions":{(id):revision},
        }}))
    }
}

async fn services_contact_fixture(
    data_dir: &std::path::Path,
    name: &str,
    bus: Arc<TokioMutex<FakePeerBus>>,
    network: crate::collaboration_network::VerifiedCollaborationNetworkProfile,
) -> ServicesContactFixture {
    let authority = passkey_authority_with_profile(data_dir, name);
    let (device_key, did) = elastos_identity::load_or_create_did(data_dir).unwrap();
    let device_key = SigningKey::from_bytes(&device_key.to_bytes());
    let peer_id = crate::carrier::did_to_public_key(&did).unwrap().to_string();
    let runtime = start_fake_runtime(data_dir, bus.clone(), &peer_id).await;
    let peer_provider = ServicesPeerProvider {
        state: FakeRuntimeState {
            did: did.clone(),
            signing_key: device_key.clone(),
            attach_secret: String::new(),
            peer_id: peer_id.clone(),
            bus,
            audit_events: Arc::new(TokioMutex::new(Vec::new())),
            launch_requests: runtime.launch_requests.clone(),
            provider_requests: Arc::new(TokioMutex::new(Vec::new())),
            pending_capabilities: Arc::new(TokioMutex::new(HashMap::new())),
            capabilities_start_pending: false,
            kept_launch_reads: runtime.kept_launch_reads.clone(),
            readable_launch_id: runtime.readable_launch_id.clone(),
        },
        send_failure: Arc::new(TokioMutex::new(String::new())),
    };
    let registry = Arc::new(ProviderRegistry::new());
    registry
        .register_sub_provider("peer", Arc::new(peer_provider.clone()))
        .await
        .unwrap();
    let localhost_root = crate::auth::principal_localhost_root(&authority.principal_id);
    let profile = crate::collaboration_profile_authority::load_profile_authority(
        data_dir,
        &authority.principal_id,
        &localhost_root,
    )
    .unwrap()
    .unwrap();
    let store = crate::collaboration_contact_store::CollaborationContactStore::new(
        data_dir,
        &authority.principal_id,
        &localhost_root,
        network.clone(),
        &profile,
        &did,
    )
    .unwrap();
    let service = crate::collaboration_discovery_runtime::CollaborationDiscoveryService::new(
        SigningKey::from_bytes(&device_key.to_bytes()),
        network,
        registry.clone(),
    )
    .await
    .unwrap();
    let mut state = test_state(data_dir);
    #[cfg(unix)]
    crate::setup::release_closure_tests::sign_installed_route_capsules(
        data_dir,
        &[INBOX_CAPSULE_ID, SERVICES_CAPSULE_ID, PEOPLE_CAPSULE_ID],
    );
    state.collaboration_discovery_service = Some(service.clone());
    let exit_provider = ServicesExitProvider::default();
    registry
        .register_sub_provider("exit", Arc::new(exit_provider.clone()))
        .await
        .unwrap();
    state.provider_registry = Some(registry.clone());

    ServicesContactFixture {
        discovery_service: service,
        peer_provider,
        registry,
        exit_provider,
        app: gateway_router(state),
        authority,
        runtime,
        store,
        profile,
        device_key,
        peer_id,
    }
}

fn accept_services_contact_pair(left: &ServicesContactFixture, right: &ServicesContactFixture) {
    add_services_contact_pair(left, right);
    assert_eq!(left.store.snapshot().unwrap().contacts().len(), 1);
    assert_eq!(right.store.snapshot().unwrap().contacts().len(), 1);
}

fn add_services_contact_pair(left: &ServicesContactFixture, right: &ServicesContactFixture) {
    use crate::collaboration_discovery::*;
    use elastos_common::collaboration_protocol::{
        CollaborationRecipient, CollaborationRecipientKind,
    };
    let now = crate::auth::now_ts().saturating_sub(3);
    let advertisement = signed_discovery_message_for_test(
        &right.device_key,
        &right.profile.document().profile_did,
        TestCollaborationMessageScope {
            network_id: "services-contacts",
            conversation_id: COLLABORATION_DISCOVERY_DIRECTORY_ID,
        },
        CollaborationRecipient {
            kind: CollaborationRecipientKind::Conversation,
            id: COLLABORATION_DISCOVERY_DIRECTORY_ID.to_string(),
        },
        COLLABORATION_DISCOVERY_ADVERTISEMENT_PAYLOAD_TYPE,
        serde_json::to_value(CollaborationDiscoveryAdvertisementPayload {
            signed_profile: right.profile.signed_envelope().clone(),
        })
        .unwrap(),
        now..now + COLLABORATION_DISCOVERY_ADVERTISEMENT_TTL_SECS,
    );
    right
        .store
        .store_local_advertisement(&advertisement, now)
        .unwrap();
    let request = signed_discovery_message_for_test(
        &left.device_key,
        &left.profile.document().profile_did,
        TestCollaborationMessageScope {
            network_id: "services-contacts",
            conversation_id: COLLABORATION_DISCOVERY_CONTACT_ID,
        },
        CollaborationRecipient {
            kind: CollaborationRecipientKind::Profile,
            id: right.profile.document().profile_did.clone(),
        },
        COLLABORATION_DISCOVERY_CONTACT_REQUEST_PAYLOAD_TYPE,
        serde_json::to_value(CollaborationContactRequestPayload {
            advertisement_envelope_sha256:
                elastos_common::collaboration_protocol::collaboration_message_envelope_sha256(
                    &advertisement,
                ),
            signed_profile: left.profile.signed_envelope().clone(),
        })
        .unwrap(),
        now + 1..now + 1 + COLLABORATION_DISCOVERY_CONTACT_REQUEST_TTL_SECS,
    );
    left.store
        .record_outgoing_contact_request(&request, &advertisement, now + 1)
        .unwrap();
    right
        .store
        .record_incoming_contact_request(&request, now + 1)
        .unwrap();
    let receipt = signed_contact_decision_for_test(
        &right.device_key,
        "services-contacts",
        &request,
        &right.profile.document().profile_did,
        now + 2,
    );
    left.store
        .record_contact_decision_receipt(&receipt, now + 2)
        .unwrap();
    right
        .store
        .record_contact_decision_receipt(&receipt, now + 2)
        .unwrap();
}

async fn services_contact_post(
    app: &Router,
    token: &str,
    uri: &str,
    payload: serde_json::Value,
) -> (StatusCode, String) {
    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(uri)
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(payload.to_string()))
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

fn services_contact_offer(fixture: &ServicesContactFixture) -> String {
    format!(
        "offer:{}:browser-exit",
        home_people_contact_id(&fixture.profile.document().profile_did,)
    )
}

/// The file is written here as release 2.0.2 wrote it, word for word. Sharing
/// shows what it says, and ends it.
#[cfg(unix)]
#[tokio::test]
async fn sharing_shows_and_ends_what_a_person_chose_with_release_2_0_2() {
    let left = tempfile::tempdir().unwrap();
    let right = tempfile::tempdir().unwrap();
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let (trusted_key, _) = generate_keypair();
    let network = configured_discovery_network_profile_for_test(&trusted_key, "services-contacts");
    let alice = services_contact_fixture(left.path(), "Alice", bus.clone(), network.clone()).await;
    let bob = services_contact_fixture(right.path(), "Bob", bus.clone(), network).await;
    accept_services_contact_pair(&alice, &bob);
    std::fs::create_dir_all(left.path().join("bin")).unwrap();
    std::fs::write(left.path().join("bin/model-provider"), "").unwrap();
    let person = &alice.authority.principal_id;
    let root = crate::auth::principal_localhost_root(person);
    let uri = format!("{root}/.AppData/ElastOS/Home/services-state.json");
    let path = elastos_common::localhost::rooted_localhost_fs_path(left.path(), &uri).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let asked = services_contact_offer(&bob);
    let saved = format!(
        r#"{{
  "schema": "elastos.services.state/v1",
  "principal_id": "{person}",
  "localhost_root": "{root}",
  "updated_at": 1764400000,
  "local_offer_ids": ["local:provider:model"],
  "remote_offer_ids": ["{asked}"],
  "remote_offer_requests": {{
    "{asked}": {{
      "grant_scope": "principal_scoped_remote_exit_grant",
      "request_id": "service-access:1764400000",
      "offer_id": "{asked}",
      "service_uri": "elastos://peer/browser-exit",
      "service_kind": "remote_exit",
      "service_display_name": "Bob's Browser Exit",
      "target_peer_id": "{}",
      "created_at": 1764400000,
      "updated_at": 1764400000,
      "status": "requested"
    }}
  }},
  "model_catalog_requests": {{}}
}}"#,
        bob.peer_id
    );
    crate::auth::write_principal_root_object(
        left.path(),
        person,
        &root,
        &uri,
        &path,
        saved.as_bytes(),
    )
    .unwrap();

    let mut headers = HeaderMap::new();
    let token = app_token_for_authority(left.path(), SERVICES_CAPSULE_ID, &alice.authority);
    headers.insert("x-elastos-home-token", token.parse().unwrap());
    let context = super::gateway_home_token::require_carried_home_launch_token(
        left.path(),
        &token,
        &[SERVICES_CAPSULE_ID],
    )
    .unwrap()
    .context;
    let ask = async |operation: &str, request: serde_json::Value| {
        let call = SharingCall::read(operation, &request).unwrap();
        let contacts = Some(alice.discovery_service.clone());
        let registry = alice.registry.clone();
        let answer = answer_sharing(left.path(), &context, contacts, registry, &call).await;
        assert_eq!(answer["status"], "ok", "{answer}");
        answer["data"].clone()
    };
    let list = ask("list", json!({})).await;
    let model =
        json!([{"offer_id": "local:provider:model", "kind": "remote_model", "shared": true}]);
    assert_eq!(list["mine"], model);
    assert_eq!(list["people"][0]["name"], "Bob");
    let offers = list["people"][0]["offers"].as_array().unwrap();
    let states: Vec<_> = offers
        .iter()
        .map(|offer| {
            (
                offer["kind"].as_str().unwrap(),
                offer["state"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        states,
        [
            ("remote_model", "available"),
            ("remote_exit", "requested"),
            ("browser_engine", "available")
        ]
    );

    let stop = json!({"offer_id": "local:provider:model", "section": "mine", "selected": false});
    ask("change", stop).await;
    assert_eq!(ask("list", json!({})).await["mine"][0]["shared"], false);
    let state = services_contact_saved_state(left.path(), &alice.authority, "services-state.json");
    assert_eq!(state["local_offer_ids"], json!([]));
    assert_eq!(
        state["remote_offer_requests"][&asked]["status"],
        "requested"
    );
    let remove = json!({"offer_id": asked, "section": "others", "selected": false});
    ask("change", remove).await;
    let state = services_contact_saved_state(left.path(), &alice.authority, "services-state.json");
    assert_eq!(state["remote_offer_ids"], json!([]));
    assert_eq!(state["remote_offer_requests"], json!({}));
}

async fn services_messages(bus: &Arc<TokioMutex<FakePeerBus>>) -> Vec<serde_json::Value> {
    bus.lock()
        .await
        .topic_messages
        .values()
        .flatten()
        .filter_map(|message| serde_json::from_str(message.get("content")?.as_str()?).ok())
        .collect()
}

#[cfg(unix)]
#[tokio::test]
async fn test_services_contact_authority_rejects_other_principal_and_removed_contact() {
    let left = tempfile::tempdir().unwrap();
    let right = tempfile::tempdir().unwrap();
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let (trusted_key, _) = generate_keypair();
    let network = configured_discovery_network_profile_for_test(&trusted_key, "services-contacts");
    let alice = services_contact_fixture(left.path(), "Alice", bus.clone(), network.clone()).await;
    let bob = services_contact_fixture(right.path(), "Bob", bus.clone(), network).await;
    accept_services_contact_pair(&alice, &bob);
    let offer_id = services_contact_offer(&bob);
    let other = passkey_authority_with_profile_role_credential(
        left.path(),
        "Other",
        crate::auth::RuntimePrincipalRole::Admin,
        "other-services-principal",
    );
    let other_token = app_token_for_authority(left.path(), SERVICES_CAPSULE_ID, &other);
    let (_, summary) = home_test_get_json(
        &alice.app,
        "/api/apps/services/summary",
        &other_token,
        "null",
    )
    .await;
    assert!(summary["available_remote_offers"]
        .as_array()
        .unwrap()
        .is_empty());
    let before = services_messages(&bus).await;
    let (status, _) = services_contact_post(
        &alice.app,
        &other_token,
        "/api/apps/services/offers",
        json!({"offer_id":offer_id,"section":"others","selected":true}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(services_messages(&bus).await, before);

    let contact_id = alice.store.snapshot().unwrap().contacts()[0]
        .remote_profile_did()
        .to_string();
    let (status, _) = services_contact_post(
        &alice.app,
        &alice.authority.people_token,
        "/api/apps/people/contacts/remove",
        json!({"contact_id":home_people_contact_id(&contact_id)}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let token = app_token_for_authority(left.path(), SERVICES_CAPSULE_ID, &alice.authority);
    let before = services_messages(&bus).await;
    let (status, _) = services_contact_post(
        &alice.app,
        &token,
        "/api/apps/services/offers",
        json!({"offer_id":offer_id,"section":"others","selected":true}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(services_messages(&bus).await, before);
    let (_, summary) =
        home_test_get_json(&alice.app, "/api/apps/services/summary", &token, "null").await;
    assert!(summary["available_remote_offers"]
        .as_array()
        .unwrap()
        .is_empty());
    assert!(!left.path().join("config/exit-provider.json").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn test_services_contact_authority_ignores_substituted_legacy_endpoint() {
    let left = tempfile::tempdir().unwrap();
    let right = tempfile::tempdir().unwrap();
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let (trusted_key, _) = generate_keypair();
    let network = configured_discovery_network_profile_for_test(&trusted_key, "services-contacts");
    let alice = services_contact_fixture(left.path(), "Alice", bus.clone(), network.clone()).await;
    let bob = services_contact_fixture(right.path(), "Bob", bus.clone(), network).await;
    accept_services_contact_pair(&alice, &bob);
    let contact_id = home_people_contact_id(&bob.profile.document().profile_did);
    write_home_principal_object_json_for_authority(
        left.path(),
        &alice.authority,
        "services-peer-contacts.json",
        json!({
            "schema":"elastos.services.peer-contacts-state/v1", "principal_id":alice.authority.principal_id,
            "localhost_root":crate::auth::principal_localhost_root(&alice.authority.principal_id), "updated_at":10,
            "contacts":{contact_id.clone():{"contact_id":contact_id,"peer_id":"substituted-endpoint","did":"did:key:substituted",
                "display_name":"Substituted","added_at":10,"updated_at":10,"source":"people_discovery"}}
        }),
    );
    let token = app_token_for_authority(left.path(), SERVICES_CAPSULE_ID, &alice.authority);
    let legacy_only_app = gateway_router(test_state(left.path()));
    let (_, summary) = home_test_get_json(
        &legacy_only_app,
        "/api/apps/services/summary",
        &token,
        "null",
    )
    .await;
    assert!(summary["available_remote_offers"]
        .as_array()
        .unwrap()
        .is_empty());
    let before = services_messages(&bus).await;
    let (status, _) = services_contact_post(
        &legacy_only_app,
        &token,
        "/api/apps/services/offers",
        json!({"offer_id":services_contact_offer(&bob),"section":"others","selected":true}),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(services_messages(&bus).await, before);
    let (status, body) = services_contact_post(
        &alice.app,
        &token,
        "/api/apps/services/offers",
        json!({"offer_id":services_contact_offer(&bob),"section":"others","selected":true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let messages = services_messages(&bus).await;
    let requests = messages
        .iter()
        .filter(|message| message["kind"] == "service_access_request")
        .collect::<Vec<_>>();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["target_peer_id"], bob.peer_id);
    assert!(!messages
        .iter()
        .any(|message| message["target_peer_id"] == "substituted-endpoint"));
    // Acceptance/request delivery does not install a grant or enable the offer.
    assert!(!left.path().join("config/exit-provider.json").exists());
    let (_, summary) =
        home_test_get_json(&alice.app, "/api/apps/services/summary", &token, "null").await;
    let offer = summary["remote_offers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|offer| offer["offer_id"] == services_contact_offer(&bob))
        .unwrap();
    assert_eq!(offer["status"], "requested");
    assert_eq!(offer["enabled"], false);
    assert_eq!(offer["grant_required"], true);
}

async fn services_contact_pending_request(
    left: &std::path::Path,
    right: &std::path::Path,
    alice: &ServicesContactFixture,
    bob: &ServicesContactFixture,
) -> String {
    std::fs::create_dir_all(right.join("config")).unwrap();
    std::fs::write(right.join("config/exit-provider.json"), "{}").unwrap();
    let token = app_token_for_authority(right, SERVICES_CAPSULE_ID, &bob.authority);
    let (status, body) = services_contact_post(
        &bob.app,
        &token,
        "/api/apps/services/offers",
        json!({"offer_id":"local:provider:browser-exit","section":"mine","selected":true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let token = app_token_for_authority(left, SERVICES_CAPSULE_ID, &alice.authority);
    let (status, body) = services_contact_post(
        &alice.app,
        &token,
        "/api/apps/services/offers",
        json!({"offer_id":services_contact_offer(bob),"section":"others","selected":true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, _) = home_test_post_json(
        &bob.app,
        "/api/apps/home/launch",
        &bob.authority.home_token,
        "http://localhost:61180",
        json!({"target":INBOX_CAPSULE_ID}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let token = app_token_for_authority(right, INBOX_CAPSULE_ID, &bob.authority);
    let (_, inbox) = home_test_get_json(&bob.app, "/api/apps/inbox/summary", &token, "null").await;
    inbox["notifications"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["kind"] == "service_access_request")
        .unwrap()["action_ref"]["action_id"]
        .as_str()
        .unwrap()
        .to_string()
}

fn services_contact_saved_state(
    data_dir: &std::path::Path,
    authority: &TestPasskeyAuthority,
    name: &str,
) -> serde_json::Value {
    let root = crate::auth::principal_localhost_root(&authority.principal_id);
    let uri = format!("{root}/.AppData/ElastOS/Home/{name}");
    let path = elastos_common::localhost::rooted_localhost_fs_path(data_dir, &uri).unwrap();
    serde_json::from_slice(
        &crate::auth::read_principal_root_object(
            data_dir,
            &authority.principal_id,
            &root,
            &uri,
            &path,
        )
        .unwrap(),
    )
    .unwrap()
}

#[cfg(unix)]
#[tokio::test]
async fn test_services_contact_authority_rechecks_pending_approval_before_delivery() {
    for substituted in [false, true] {
        let left = tempfile::tempdir().unwrap();
        let right = tempfile::tempdir().unwrap();
        let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
        let (trusted_key, _) = generate_keypair();
        let network =
            configured_discovery_network_profile_for_test(&trusted_key, "services-contacts");
        let alice =
            services_contact_fixture(left.path(), "Alice", bus.clone(), network.clone()).await;
        let bob = services_contact_fixture(right.path(), "Bob", bus.clone(), network).await;
        accept_services_contact_pair(&alice, &bob);
        let action =
            services_contact_pending_request(left.path(), right.path(), &alice, &bob).await;
        if substituted {
            let mut saved = services_contact_saved_state(
                right.path(),
                &bob.authority,
                "services-requests.json",
            );
            for request in saved["requests"].as_object_mut().unwrap().values_mut() {
                request["requester_peer_id"] = json!("substituted-endpoint");
            }
            write_home_principal_object_json_for_authority(
                right.path(),
                &bob.authority,
                "services-requests.json",
                saved,
            );
        } else {
            let (status, body) = services_contact_post(
                &bob.app,
                &bob.authority.people_token,
                "/api/apps/people/contacts/remove",
                json!({"contact_id":home_people_contact_id(&alice.profile.document().profile_did)}),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
        }
        let before = services_messages(&bus).await;
        let token = app_token_for_authority(right.path(), INBOX_CAPSULE_ID, &bob.authority);
        let (status, body) = services_contact_post(
            &bob.app,
            &token,
            "/api/apps/inbox/actions",
            json!({"action_id":action}),
        )
        .await;
        assert!(!status.is_success(), "{body}");
        assert_eq!(services_messages(&bus).await, before);
        assert!(!left.path().join("config/exit-provider.json").exists());
    }
}

/// Two windows remove the same person. Both are told what is true.
#[cfg(unix)]
#[tokio::test]
async fn a_contact_that_another_window_removed_is_removed() {
    let left = tempfile::tempdir().unwrap();
    let right = tempfile::tempdir().unwrap();
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let (trusted_key, _) = generate_keypair();
    let network = configured_discovery_network_profile_for_test(&trusted_key, "services-contacts");
    let alice = services_contact_fixture(left.path(), "Alice", bus.clone(), network.clone()).await;
    let bob = services_contact_fixture(right.path(), "Bob", bus, network).await;
    accept_services_contact_pair(&alice, &bob);
    let bobs = home_people_contact_id(&bob.profile.document().profile_did);
    let remove = async |contact: &str| {
        let (app, token) = (&alice.app, &alice.authority.people_token);
        let contact = json!({ "contact_id": contact });
        services_contact_post(app, token, "/api/apps/people/contacts/remove", contact).await
    };
    for window in ["first", "second"] {
        let (status, body) = remove(&bobs).await;
        assert_eq!(status, StatusCode::OK, "{window}: {body}");
    }
    assert!(alice.store.snapshot().unwrap().contacts().is_empty());
    let stranger = home_people_contact_id(&alice.profile.document().profile_did);
    assert!(!remove(&stranger).await.0.is_success());
}

#[cfg(unix)]
#[tokio::test]
async fn test_services_contact_authority_rechecks_pending_decision_before_install() {
    for case in ["removed", "saved_endpoint", "grant_endpoint"] {
        let left = tempfile::tempdir().unwrap();
        let right = tempfile::tempdir().unwrap();
        let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
        let (trusted_key, _) = generate_keypair();
        let network =
            configured_discovery_network_profile_for_test(&trusted_key, "services-contacts");
        let alice =
            services_contact_fixture(left.path(), "Alice", bus.clone(), network.clone()).await;
        let bob = services_contact_fixture(right.path(), "Bob", bus.clone(), network).await;
        accept_services_contact_pair(&alice, &bob);
        let action =
            services_contact_pending_request(left.path(), right.path(), &alice, &bob).await;
        let token = app_token_for_authority(right.path(), INBOX_CAPSULE_ID, &bob.authority);
        let (status, body) = services_contact_post(
            &bob.app,
            &token,
            "/api/apps/inbox/actions",
            json!({"action_id":action}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        if case == "saved_endpoint" {
            let mut saved =
                services_contact_saved_state(left.path(), &alice.authority, "services-state.json");
            for request in saved["remote_offer_requests"]
                .as_object_mut()
                .unwrap()
                .values_mut()
            {
                request["target_peer_id"] = json!("substituted-endpoint");
            }
            write_home_principal_object_json_for_authority(
                left.path(),
                &alice.authority,
                "services-state.json",
                saved,
            );
            // A matching forged decision cannot turn the saved route into authority.
            for message in bus.lock().await.topic_messages.values_mut().flatten() {
                let Some(content) = message["content"].as_str() else {
                    continue;
                };
                let mut payload: serde_json::Value = serde_json::from_str(content).unwrap();
                if payload["kind"] == "service_access_decision" {
                    payload["provider_peer_id"] = json!("substituted-endpoint");
                    payload["remote_exit_grant"]["peer_did"] = json!("substituted-endpoint");
                    message["content"] = json!(payload.to_string());
                }
            }
        } else if case == "grant_endpoint" {
            for message in bus.lock().await.topic_messages.values_mut().flatten() {
                let Some(content) = message["content"].as_str() else {
                    continue;
                };
                let mut payload: serde_json::Value = serde_json::from_str(content).unwrap();
                if payload["kind"] == "service_access_decision" {
                    payload["remote_exit_grant"]["peer_did"] = json!("substituted-endpoint");
                    message["content"] = json!(payload.to_string());
                }
            }
        } else {
            let (status, body) = services_contact_post(
                &alice.app,
                &alice.authority.people_token,
                "/api/apps/people/contacts/remove",
                json!({"contact_id":home_people_contact_id(&bob.profile.document().profile_did)}),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
        }
        let token = app_token_for_authority(left.path(), SERVICES_CAPSULE_ID, &alice.authority);
        let (status, _) =
            home_test_get_json(&alice.app, "/api/apps/services/summary", &token, "null").await;
        assert_eq!(status, StatusCode::OK);
        assert!(!left.path().join("config/exit-provider.json").exists());
        let saved =
            services_contact_saved_state(left.path(), &alice.authority, "services-state.json");
        assert!(saved["remote_offer_requests"]
            .as_object()
            .unwrap()
            .values()
            .all(|request| request["status"] == "requested"));
    }
}

#[test]
fn test_services_exit_refresh_is_runtime_owned() {
    assert!(
        crate::provider_resource::build_capability_resource("exit", "refresh_config", &json!({}),)
            .is_err(),
        "capsule capability routing must reject the Runtime config operation"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn test_services_exit_activation_waits_for_provider_ack() {
    let left = tempfile::tempdir().unwrap();
    let right = tempfile::tempdir().unwrap();
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let (trusted_key, _) = generate_keypair();
    let network = configured_discovery_network_profile_for_test(&trusted_key, "services-contacts");
    let alice = services_contact_fixture(left.path(), "Alice", bus.clone(), network.clone()).await;
    let bob = services_contact_fixture(right.path(), "Bob", bus, network).await;
    accept_services_contact_pair(&alice, &bob);
    let action = services_contact_pending_request(left.path(), right.path(), &alice, &bob).await;
    let token = app_token_for_authority(right.path(), INBOX_CAPSULE_ID, &bob.authority);
    let (status, body) = services_contact_post(
        &bob.app,
        &token,
        "/api/apps/inbox/actions",
        json!({"action_id":action}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    std::fs::create_dir_all(left.path().join("config")).unwrap();
    let path = left.path().join("config/exit-provider.json");
    let prior = br#"{ "backends": [{"id":"existing","kind":"stream_relay","allowed_hosts":["example.com"]}], "remote_carrier_exits": [] }"#;
    let prior_config: Value = serde_json::from_slice(prior).unwrap();
    std::fs::write(&path, prior).unwrap();
    *alice.exit_provider.applied.lock().await = prior_config.clone();
    let token = app_token_for_authority(left.path(), SERVICES_CAPSULE_ID, &alice.authority);
    for mode in [
        "reject",
        "malformed",
        "wrong_id",
        "unavailable",
        "lost_ack_once",
    ] {
        *alice.exit_provider.mode.lock().await = mode.into();
        let (status, summary) =
            home_test_get_json(&alice.app, "/api/apps/services/summary", &token, "null").await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            std::fs::read(&path).unwrap() == prior,
            "{mode}: failed activation preserves exact prior config bytes"
        );
        assert_eq!(*alice.exit_provider.applied.lock().await, prior_config);
        let offer = summary["remote_offers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|offer| offer["offer_id"] == services_contact_offer(&bob))
            .unwrap();
        assert_eq!(offer["enabled"], false);
        assert_ne!(offer["status"], "active");
        assert!(!summary.to_string().contains("connect_ticket"));
        let saved =
            services_contact_saved_state(left.path(), &alice.authority, "services-state.json");
        let record = &saved["remote_offer_requests"][services_contact_offer(&bob)];
        assert_eq!(record["status"], "requested");
        assert_eq!(record["pending_access_decision"]["decision"], "approved");
    }
    // Corrupt prior configuration is retained and never sent to the provider.
    let calls = alice.exit_provider.requests.lock().await.len();
    std::fs::write(&path, b"{invalid config").unwrap();
    home_test_get_json(&alice.app, "/api/apps/services/summary", &token, "null").await;
    assert_eq!(std::fs::read(&path).unwrap(), b"{invalid config");
    assert_eq!(alice.exit_provider.requests.lock().await.len(), calls);
    std::fs::write(&path, prior).unwrap();
    alice.exit_provider.mode.lock().await.clear();
    // The mailbox has already advanced. The protected pending receipt retries.
    let (_, summary) =
        home_test_get_json(&alice.app, "/api/apps/services/summary", &token, "null").await;
    let offer = summary["remote_offers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|offer| offer["offer_id"] == services_contact_offer(&bob))
        .unwrap();
    assert_eq!(offer["status"], "active");
    assert_eq!(offer["enabled"], true);
    let installed: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert!(installed.get("schema").is_none());
    assert_eq!(installed["backends"], prior_config["backends"]);
    assert_eq!(*alice.exit_provider.applied.lock().await, installed);
    let saved = services_contact_saved_state(left.path(), &alice.authority, "services-state.json");
    assert!(saved["remote_offer_requests"][services_contact_offer(&bob)]
        .get("pending_access_decision")
        .is_none());
    // A failed revocation refresh leaves the prior active grant/config usable;
    // the same retained decision removes it only after the provider ACK.
    let installed_bytes = std::fs::read(&path).unwrap();
    let token_bob = app_token_for_authority(right.path(), INBOX_CAPSULE_ID, &bob.authority);
    let deny = action.replacen("service-approve-request:", "service-deny-request:", 1);
    let (status, body) = services_contact_post(
        &bob.app,
        &token_bob,
        "/api/apps/inbox/actions",
        json!({"action_id":deny}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    *alice.exit_provider.mode.lock().await = "reject".into();
    let (_, summary) =
        home_test_get_json(&alice.app, "/api/apps/services/summary", &token, "null").await;
    assert_eq!(std::fs::read(&path).unwrap(), installed_bytes);
    assert!(summary["remote_offers"]
        .as_array()
        .unwrap()
        .iter()
        .any(|offer| offer["offer_id"] == services_contact_offer(&bob)
            && offer["status"] == "active"));
    alice.exit_provider.mode.lock().await.clear();
    let (_, summary) =
        home_test_get_json(&alice.app, "/api/apps/services/summary", &token, "null").await;
    assert!(summary["remote_offers"]
        .as_array()
        .unwrap()
        .iter()
        .any(|offer| offer["offer_id"] == services_contact_offer(&bob)
            && offer["status"] == "denied"
            && offer["enabled"] == false));
    let removed: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(removed, prior_config);
    assert_eq!(*alice.exit_provider.applied.lock().await, prior_config);
}

#[cfg(unix)]
#[path = "../../../../../tools/browser-local-exit/src/forward.rs"]
mod exit_helper;

#[cfg(unix)]
#[derive(Default)]
struct HeldExitClose {
    opening: tokio::sync::Notify,
    started: tokio::sync::Notify,
    release: tokio::sync::Notify,
    completed: tokio::sync::Notify,
}

#[cfg(unix)]
struct ServicesCarrierRelayProvider {
    hold: Option<Arc<HeldExitClose>>,
    path: std::path::PathBuf,
    calls: Arc<std::sync::Mutex<Vec<Value>>>,
}

#[cfg(unix)]
#[async_trait::async_trait]
impl elastos_runtime::provider::Provider for ServicesCarrierRelayProvider {
    async fn handle(
        &self,
        _: elastos_runtime::provider::ResourceRequest,
    ) -> Result<elastos_runtime::provider::ResourceResponse, elastos_runtime::provider::ProviderError>
    {
        Err(elastos_runtime::provider::ProviderError::Provider(
            "raw test Exit only".into(),
        ))
    }
    fn schemes(&self) -> Vec<&'static str> {
        vec![]
    }
    fn name(&self) -> &'static str {
        "services-carrier-relay-test"
    }
    async fn send_raw(
        &self,
        request: &Value,
    ) -> Result<Value, elastos_runtime::provider::ProviderError> {
        if request["stream_nonce"] == "consumer:stream:pending" {
            self.hold.as_ref().unwrap().opening.notify_one();
            return std::future::pending().await;
        }
        self.calls.lock().unwrap().push(request.clone());
        if request["op"] == "close_stream" {
            if let Some(hold) = &self.hold {
                hold.started.notify_one();
                hold.release.notified().await;
                hold.completed.notify_one();
            }
            return Ok(json!({"status":"ok"}));
        }
        assert_eq!(request["op"], "open_stream");
        Ok(
            json!({"status":"ok", "data":{"schema":"elastos.exit.stream-session/v1",
            "stream_id":"provider:stream:1", "target":"tls://example.com:443",
            "relay_ipc":{"schema":"elastos.exit.relay-ipc/v1", "kind":"unix_socket",
                "path":self.path, "stream_id":"provider:stream:1"}}}),
        )
    }
}

#[cfg(unix)]
#[tokio::test]
async fn an_admin_with_two_passkeys_serves_a_shared_exit_grant() {
    let left = tempfile::tempdir().unwrap();
    let right = tempfile::tempdir().unwrap();
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let (trusted_key, _) = generate_keypair();
    let network = configured_discovery_network_profile_for_test(&trusted_key, "services-contacts");
    let alice = services_contact_fixture(left.path(), "Alice", bus.clone(), network.clone()).await;
    let bob = services_contact_fixture(right.path(), "Bob", bus.clone(), network.clone()).await;
    let _consent = granted_browser_internet(right.path());
    accept_services_contact_pair(&alice, &bob);
    let action = services_contact_pending_request(left.path(), right.path(), &alice, &bob).await;
    let request_id = action.strip_prefix("service-approve-request:").unwrap();
    let grant_id = format!(
        "services-remote-exit-grant-{}",
        hex::encode(&Sha256::digest(request_id.as_bytes())[..8])
    );
    let source = alice.peer_id.parse::<iroh::PublicKey>().unwrap();
    let request = json!({"grant_id":grant_id,"principal_id":alice.authority.principal_id,
        "stream_id":"consumer:stream:1","target":"tls://example.com:443"});
    let token = app_token_for_authority(right.path(), INBOX_CAPSULE_ID, &bob.authority);
    let (status, body) = services_contact_post(
        &bob.app,
        &token,
        "/api/apps/inbox/actions",
        json!({"action_id":action}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    add_second_active_passkey(
        right.path(),
        &bob.authority.principal_id,
        crate::auth::RuntimePrincipalRole::Admin,
    );
    let grant = crate::api::gateway::authorize_home_service_exit(
        right.path(),
        &network,
        &source,
        &request,
        now_ts(),
    )
    .unwrap();
    assert_eq!(grant.provider_principal_id, bob.authority.principal_id);
    assert_eq!(grant.grant_id, grant_id);
}

#[cfg(unix)]
fn bind_test_exit(left: &std::path::Path, right: &std::path::Path) {
    for home in [left, right] {
        crate::config_file::update(home, |table| {
            table.insert("browser_exit_number".into(), "01-02".into());
            Ok(())
        })
        .unwrap();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn an_approved_contact_grant_serves_a_home_without_a_switch_record_until_off() {
    shared_exit_without_local_grant(false).await;
}

#[cfg(unix)]
#[tokio::test]
async fn browser_exit_off_after_refusing_local_access_stops_an_approved_contact() {
    shared_exit_without_local_grant(true).await;
}

#[cfg(unix)]
async fn shared_exit_without_local_grant(refused: bool) {
    let left = tempfile::tempdir().unwrap();
    let right = tempfile::tempdir().unwrap();
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let (trusted_key, _) = generate_keypair();
    let network = configured_discovery_network_profile_for_test(&trusted_key, "services-contacts");
    let alice = services_contact_fixture(left.path(), "Alice", bus.clone(), network.clone()).await;
    let bob = services_contact_fixture(right.path(), "Bob", bus.clone(), network.clone()).await;
    // Refusing a local permission request does not turn off contact sharing.
    assert!(!right.path().join("browser-internet.json").exists());
    if refused {
        let token = app_token_for_authority(right.path(), INBOX_CAPSULE_ID, &bob.authority);
        let (status, pending) = home_test_post_json(
            &bob.app,
            "/api/apps/browser/internet",
            &token,
            "null",
            json!({"action":"request"}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{pending}");
        let id = pending["request"]["request_id"].as_str().unwrap();
        let (status, body) = services_contact_post(
            &bob.app,
            &token,
            "/api/apps/inbox/actions",
            json!({"action_id":format!("browser-internet-deny:{id}")}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    assert!(!right.path().join("browser-exit-enabled.json").exists());
    accept_services_contact_pair(&alice, &bob);
    let action = services_contact_pending_request(left.path(), right.path(), &alice, &bob).await;
    let request_id = action.strip_prefix("service-approve-request:").unwrap();
    let grant_id = format!(
        "services-remote-exit-grant-{}",
        hex::encode(&Sha256::digest(request_id.as_bytes())[..8])
    );
    let source = alice.peer_id.parse::<iroh::PublicKey>().unwrap();
    let request = json!({"grant_id":grant_id,"principal_id":alice.authority.principal_id,
        "stream_id":"consumer:stream:1","target":"tls://example.com:443"});
    let token = app_token_for_authority(right.path(), INBOX_CAPSULE_ID, &bob.authority);
    let (status, body) = services_contact_post(
        &bob.app,
        &token,
        "/api/apps/inbox/actions",
        json!({"action_id":action}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let grant = crate::api::gateway::authorize_home_service_exit(
        right.path(),
        &network,
        &source,
        &request,
        now_ts(),
    )
    .unwrap();
    assert_eq!(grant.grant_id, grant_id);
    let (status, body) = services_contact_post(
        &bob.app,
        &token,
        "/api/apps/browser/internet",
        json!({"action":"revoke"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        std::fs::read(right.path().join("browser-exit-enabled.json")).unwrap(),
        b"false"
    );
    assert!(crate::api::gateway::authorize_home_service_exit(
        right.path(),
        &network,
        &source,
        &request,
        now_ts(),
    )
    .is_err());
}

#[cfg(unix)]
#[tokio::test]
async fn test_services_carrier_exit_admission_requires_current_issued_contact_grant() {
    shared_exit_journey(false).await;
}

#[cfg(unix)]
#[tokio::test]
async fn browser_exit_off_closes_both_helper_pages_before_accounting() {
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        shared_exit_journey(true),
    )
    .await
    .expect("shared Exit journey timed out");
}

#[cfg(unix)]
async fn shared_exit_journey(turn_off: bool) {
    use crate::api::gateway::gateway_browser::{
        browser_attach_runtime_stream_path, close_browser_runtime_stream_listener,
    };
    use iroh::Watcher as _;
    use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _};
    let left = tempfile::tempdir().unwrap();
    let right = tempfile::tempdir().unwrap();
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let (trusted_key, _) = generate_keypair();
    let network = configured_discovery_network_profile_for_test(&trusted_key, "services-contacts");
    let alice = services_contact_fixture(left.path(), "Alice", bus.clone(), network.clone()).await;
    // Seed components.json before Bob's contact fixture signs it for Inbox launch.
    let mut state = test_state(right.path());
    let bob = services_contact_fixture(right.path(), "Bob", bus.clone(), network.clone()).await;
    state.browser_internet = granted_browser_internet(right.path());
    accept_services_contact_pair(&alice, &bob);
    let action = services_contact_pending_request(left.path(), right.path(), &alice, &bob).await;
    let request_id = action.strip_prefix("service-approve-request:").unwrap();
    let grant_id = format!(
        "services-remote-exit-grant-{}",
        hex::encode(&Sha256::digest(request_id.as_bytes())[..8])
    );
    let source = alice.peer_id.parse::<iroh::PublicKey>().unwrap();
    let request = json!({"grant_id":grant_id,"principal_id":alice.authority.principal_id,
        "stream_id":"consumer:stream:1","target":"tls://example.com:443"});
    let authorize = |request: &Value, source: &iroh::PublicKey| {
        crate::api::gateway::authorize_home_service_exit(
            right.path(),
            &network,
            source,
            request,
            now_ts(),
        )
    };
    assert!(
        authorize(&request, &source).is_err(),
        "contact acceptance and pending request do not grant use"
    );
    let token = app_token_for_authority(right.path(), INBOX_CAPSULE_ID, &bob.authority);
    let (status, body) = services_contact_post(
        &bob.app,
        &token,
        "/api/apps/inbox/actions",
        json!({"action_id":action}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // Keep the peer/browser-exit grant issued before either Home chose a number.
    bind_test_exit(left.path(), right.path());
    let grant = authorize(&request, &source).unwrap();
    assert_eq!(grant.provider_principal_id, bob.authority.principal_id);
    assert_eq!(grant.requester_principal_id, alice.authority.principal_id);
    assert_eq!(grant.max_active_streams, 64);
    assert_eq!(grant.max_active_streams_per_principal, 64);
    assert_eq!(
        grant.expires_at - grant.revision,
        crate::carrier::EXIT_GRANT_TTL_SECS
    );
    for field in ["principal_id", "grant_id"] {
        let mut forged = request.clone();
        forged[field] = json!("forged");
        assert!(authorize(&forged, &source).is_err());
    }
    assert!(authorize(&request, &iroh::SecretKey::from_bytes(&[231; 32]).public()).is_err());
    assert!(crate::api::gateway::authorize_home_service_exit(
        right.path(),
        &network,
        &source,
        &request,
        grant.expires_at
    )
    .is_err());
    // Actual Carrier TLS identity + saved provider grant + local relay byte path.
    let relay_path = right.path().join("exit-test.sock");
    let hold = Arc::new(HeldExitClose::default());
    let listener = tokio::net::UnixListener::bind(&relay_path).unwrap();
    let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let registry = Arc::new(elastos_runtime::provider::ProviderRegistry::new());
    registry
        .register_sub_provider(
            "exit",
            Arc::new(ServicesCarrierRelayProvider {
                hold: turn_off.then(|| hold.clone()),
                path: relay_path.clone(),
                calls: calls.clone(),
            }),
        )
        .await
        .unwrap();
    let (_, alice_did) = elastos_identity::load_or_create_did(left.path()).unwrap();
    let (_, bob_did) = elastos_identity::load_or_create_did(right.path()).unwrap();
    let local = crate::carrier::start_isolated_carrier_node_with_registry(
        &alice.device_key,
        &alice_did,
        left.path().to_path_buf(),
        None,
    )
    .await
    .unwrap();
    let remote = crate::carrier::start_isolated_carrier_node_with_registry(
        &bob.device_key,
        &bob_did,
        right.path().to_path_buf(),
        Some(Arc::downgrade(&registry)),
    )
    .await
    .unwrap();
    let addr = remote.endpoint.watch_addr().get();
    let ticket = data_encoding::BASE32_NOPAD
        .encode(&serde_json::to_vec(&json!({"topic":null, "endpoints":[addr]})).unwrap())
        .to_lowercase();
    let mut local = crate::carrier::CarrierRuntimeService::new(local);
    let mut remote = crate::carrier::CarrierRuntimeService::new(remote);
    remote.configure_browser_exit_network(network.clone()).await;
    let endpoint = local.endpoint().unwrap();
    let wire = crate::carrier::BrowserCarrierStreamRequest {
        connect_ticket: ticket,
        peer_did: Some(bob.peer_id.clone()),
        carrier_service: "elastos://exit/open_stream".into(),
        grant_id: grant_id.clone(),
        stream_id: "consumer:stream:1".into(),
        target: "tls://example.com:443".into(),
        principal_id: Some(alice.authority.principal_id.clone()),
        reason: Some("caller text ignored".into()),
        timeout_ms: Some(5000),
    };
    let receipt = json!({"schema":"elastos.exit.remote-carrier-session/v1", "byte_transport":"carrier_stream",
        "stream_id":wire.stream_id, "target":wire.target, "principal_id":wire.principal_id,
        "carrier":{"schema":"elastos.exit.remote-carrier/v1", "transport":"carrier_stream",
            "connect_ticket":wire.connect_ticket, "peer_did":wire.peer_did,
            "carrier_service":wire.carrier_service, "grant_id":wire.grant_id}});
    let mut header = serde_json::to_vec(&json!({"schema":"elastos.exit.relay-open/v1", "stream_id":wire.stream_id,"target":wire.target})).unwrap();
    header.extend_from_slice(b"\nping");
    // A newly created anonymous endpoint cannot use the calling Runtime's grant.
    let anonymous_dir = tempfile::tempdir().unwrap();
    let (anonymous_key, anonymous_did) = elastos_identity::derive_did(&[232; 32]);
    let anonymous_node = crate::carrier::start_isolated_carrier_node_with_registry(
        &anonymous_key,
        &anonymous_did,
        anonymous_dir.path().to_path_buf(),
        None,
    )
    .await
    .unwrap();
    let mut anonymous = crate::carrier::CarrierRuntimeService::new(anonymous_node);
    let wrong = browser_attach_runtime_stream_path(
        anonymous_dir.path(),
        receipt.clone(),
        anonymous.endpoint().as_ref(),
        gateway_browser_internet::transport_fixture(),
    )
    .await
    .unwrap();
    let wrong_path = std::path::PathBuf::from(
        wrong["adapter_ipc"]["runtime_stream_path"]
            .as_str()
            .unwrap(),
    );
    let mut wrong_stream = tokio::net::UnixStream::connect(&wrong_path).await.unwrap();
    wrong_stream.write_all(&header).await.unwrap();
    let mut byte = [0];
    let ended = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        wrong_stream.read(&mut byte),
    )
    .await
    .unwrap();
    assert!(matches!(ended, Ok(0) | Err(_)));
    assert!(
        calls.lock().unwrap().is_empty(),
        "a substituted endpoint must not reach Exit"
    );
    close_browser_runtime_stream_listener(anonymous_dir.path(), &wire.stream_id)
        .await
        .unwrap();
    assert!(!wrong_path.exists());
    anonymous.shutdown().await.unwrap();
    if turn_off {
        use tokio::net::{TcpListener, UnixStream};
        use tokio::time::{timeout, timeout_at, Duration, Instant};

        // Keep the helper accepting through the post-Off attempts. Substitute
        // a loopback site for the validated public target only in this fixture.
        let public = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = public.local_addr().unwrap();
        let (opened, mut opens) = tokio::sync::mpsc::unbounded_channel();
        let (stop, mut stopping) = tokio::sync::oneshot::channel();
        let helper = tokio::spawn(async move {
            let mut workers = tokio::task::JoinSet::new();
            loop {
                let (mut ipc, _) = tokio::select! {
                    biased;
                    socket = listener.accept() => socket.unwrap(),
                    _ = &mut stopping => break,
                };
                let mut line = String::new();
                tokio::io::BufReader::new(&mut ipc)
                    .read_line(&mut line)
                    .await
                    .unwrap();
                opened
                    .send(serde_json::from_str::<Value>(&line).unwrap())
                    .unwrap();
                workers.spawn_blocking(move || {
                    let ipc = ipc.into_std().unwrap();
                    ipc.set_nonblocking(false).unwrap();
                    let dial = exit_helper::dial(&address, Duration::from_secs(1)).unwrap();
                    exit_helper::forward_pair(ipc, dial, 4096).unwrap();
                });
            }
            while let Some(result) = workers.join_next().await {
                result.unwrap();
            }
        });
        let local_receipt = json!({"schema":"elastos.exit.stream-session/v1",
            "byte_transport":"adapter_ipc","stream_id":"local:page",
            "relay_ipc":{"schema":"elastos.exit.relay-ipc/v1","kind":"unix_socket",
                "path":relay_path,"stream_id":"local:page"}});
        let mut pages = Vec::new();
        for (root, session, incoming) in [
            (right.path(), local_receipt.clone(), false),
            (left.path(), receipt, true),
        ] {
            let session = browser_attach_runtime_stream_path(
                root,
                session,
                Some(&endpoint),
                gateway_browser_internet::transport_fixture(),
            )
            .await
            .unwrap();
            let path = session["adapter_ipc"]["runtime_stream_path"]
                .as_str()
                .unwrap();
            let mut client = UnixStream::connect(path).await.unwrap();
            let mut line = serde_json::to_vec(&json!({"schema":"elastos.exit.relay-open/v1",
                "stream_id":session["stream_id"],"target":wire.target}))
            .unwrap();
            line.push(b'\n');
            client.write_all(&line).await.unwrap();
            let open = opens.recv().await.unwrap();
            assert_eq!(open["target"], wire.target);
            assert_eq!(open["public_only"] == true, incoming);
            assert_eq!(
                open["stream_id"],
                if incoming {
                    "provider:stream:1"
                } else {
                    "local:page"
                }
            );
            let (mut site, _) = public.accept().await.unwrap();
            let get = b"GET / HTTP/1.1\r\nHost: example.com\r\n\r\n";
            client.write_all(get).await.unwrap();
            let mut request = vec![0; get.len()];
            site.read_exact(&mut request).await.unwrap();
            assert_eq!(&request, get);
            let page = b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\npage";
            site.write_all(page).await.unwrap();
            let mut reply = vec![0; page.len()];
            client.read_exact(&mut reply).await.unwrap();
            assert_eq!(&reply, page);
            pages.push((client, site));
        }
        let home = gateway_router(state);
        let inbox = app_token_for_authority(right.path(), INBOX_CAPSULE_ID, &bob.authority);
        // A third page is still waiting for the provider to accept its open.
        let mut pending = wire.clone();
        pending.stream_id = "consumer:stream:pending".into();
        let opening = crate::carrier::open_browser_carrier_stream_on_endpoint(&endpoint, &pending);
        tokio::pin!(opening);
        tokio::select! {
            _ = &mut opening => panic!("the open should still be pending"),
            () = hold.opening.notified() => {}
        }
        let start = Instant::now();
        let deadline = start + Duration::from_millis(1500);
        let off = gateway_browser_route_tests::internet_stop(&home, right.path(), &inbox);
        let observe = async {
            timeout_at(deadline, async {
                for (client, site) in &mut pages {
                    assert_eq!(client.read(&mut [0]).await.unwrap(), 0);
                    assert_eq!(site.read(&mut [0]).await.unwrap(), 0);
                }
            })
            .await
            .expect("both pages and both destinations must close while accounting waits");
            eprintln!("Exit sockets closed in {:?}", start.elapsed());
            assert!(timeout_at(deadline, opening)
                .await
                .expect("Off must cancel admission")
                .is_err());
            timeout_at(deadline, hold.started.notified()).await.unwrap();
            hold.release.notify_one();
            timeout(Duration::from_secs(2), hold.completed.notified())
                .await
                .unwrap();
        };
        tokio::join!(off, observe);
        assert!(authorize(&request, &source).is_err());
        let mut fresh = wire.clone();
        fresh.stream_id = "consumer:stream:after".into();
        let Err(error) =
            crate::carrier::open_browser_carrier_stream_on_endpoint(&endpoint, &fresh).await
        else {
            panic!("Off admitted a new contact page");
        };
        assert_eq!(error.to_string(), "Runtime Exit did not admit the stream");
        assert!(browser_attach_runtime_stream_path(
            right.path(),
            local_receipt,
            None,
            gateway_browser_internet::transport_fixture()
        )
        .await
        .is_err());
        assert!(timeout(Duration::from_millis(100), public.accept())
            .await
            .is_err());
        stop.send(()).unwrap();
        helper.await.unwrap();
        assert!(
            opens.recv().await.is_none(),
            "unexpected helper open after Off"
        );
        assert!(timeout(Duration::from_millis(100), public.accept())
            .await
            .is_err());
        {
            let calls = calls.lock().unwrap();
            assert_eq!(calls.len(), 2);
            assert_eq!(calls[0]["op"], "open_stream");
            assert_eq!(calls[1]["op"], "close_stream");
            assert_eq!(calls[1]["stream_id"], "provider:stream:1");
            assert_eq!(calls[1]["principal_id"], bob.authority.principal_id);
        }
        drop(pages);
        let local_path = crate::api::gateway::gateway_browser::browser_runtime_stream_socket_path(
            right.path(),
            "local:page",
        )
        .unwrap();
        assert!(!local_path.exists(), "Off left the local listener active");
        close_browser_runtime_stream_listener(left.path(), &wire.stream_id)
            .await
            .unwrap();
        close_browser_runtime_stream_listener(right.path(), "local:page")
            .await
            .unwrap();
        remote.shutdown().await.unwrap();
        local.shutdown().await.unwrap();
        eprintln!("Exit cleanup complete in {:?}", start.elapsed());
        let browser = app_token_for_authority(right.path(), BROWSER_CAPSULE_ID, &bob.authority);
        let allow = app_token_for_authority(right.path(), INBOX_CAPSULE_ID, &bob.authority);
        gateway_browser_route_tests::internet_allow(&home, right.path(), &browser, &allow).await;
        assert_eq!(authorize(&request, &source).unwrap(), grant);
        return;
    }
    let relay_task = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let mut socket = tokio::io::BufReader::new(socket);
        let mut line = String::new();
        socket.read_line(&mut line).await.unwrap();
        let header: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(header["stream_id"], "provider:stream:1");
        assert_eq!(header["target"], "tls://example.com:443");
        let mut ping = [0; 4];
        socket.read_exact(&mut ping).await.unwrap();
        assert_eq!(&ping, b"ping");
        socket.get_mut().write_all(b"pong").await.unwrap();
        let mut rest = Vec::new();
        socket.read_to_end(&mut rest).await.unwrap();
        assert!(rest.is_empty());
    });
    let mut receipt = receipt;
    receipt["carrier"]["carrier_service"] = json!("elastos://exit:01-02/open_stream");
    let attached = browser_attach_runtime_stream_path(
        left.path(),
        receipt,
        Some(&endpoint),
        gateway_browser_internet::transport_fixture(),
    )
    .await
    .unwrap();
    let runtime_path = std::path::PathBuf::from(
        attached["adapter_ipc"]["runtime_stream_path"]
            .as_str()
            .unwrap(),
    );
    let mut stream = tokio::net::UnixStream::connect(&runtime_path)
        .await
        .unwrap();
    stream.write_all(&header).await.unwrap();
    let mut pong = [0; 4];
    stream.read_exact(&mut pong).await.unwrap();
    assert_eq!(&pong, b"pong");
    assert!(
        crate::carrier::open_browser_carrier_stream_on_endpoint(&endpoint, &wire)
            .await
            .is_err(),
        "duplicate stream has no new provider effect"
    );
    assert_eq!(calls.lock().unwrap().len(), 1);
    assert_eq!(
        calls.lock().unwrap()[0]["principal_id"],
        bob.authority.principal_id
    );
    bus.lock()
        .await
        .local_only_message_substrings
        .push("service_access_decision".into());
    let deny = action.replacen("service-approve-request:", "service-deny-request:", 1);
    let (status, body) = services_contact_post(
        &bob.app,
        &token,
        "/api/apps/inbox/actions",
        json!({"action_id":deny}),
    )
    .await;
    assert!(
        !status.is_success(),
        "delivery failure must be reported: {body}"
    );
    assert!(
        authorize(&request, &source).is_err(),
        "provider denial takes effect before consumer config refresh"
    );
    tokio::time::timeout(std::time::Duration::from_secs(2), relay_task)
        .await
        .unwrap()
        .unwrap();
    let mut byte = [0];
    let ended = tokio::time::timeout(std::time::Duration::from_secs(2), stream.read(&mut byte))
        .await
        .unwrap();
    assert!(
        matches!(ended, Ok(0) | Err(_)),
        "revoked Carrier stream must terminate"
    );
    assert!(
        crate::carrier::open_browser_carrier_stream_on_endpoint(&endpoint, &wire)
            .await
            .is_err(),
        "denial rejects new opens before consumer refresh"
    );
    assert_eq!(
        calls
            .lock()
            .unwrap()
            .iter()
            .filter(|call| call["op"] == "open_stream")
            .count(),
        1
    );
    close_browser_runtime_stream_listener(left.path(), &wire.stream_id)
        .await
        .unwrap();
    assert!(
        !runtime_path.exists(),
        "exact Browser stream close removes its listener"
    );
    remote.shutdown().await.unwrap();
    local.shutdown().await.unwrap();
    bus.lock().await.local_only_message_substrings.clear();
    let (status, body) = services_contact_post(
        &bob.app,
        &token,
        "/api/apps/inbox/actions",
        json!({"action_id":action}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(authorize(&request, &source).is_ok());
    let (status, body) = services_contact_post(
        &bob.app,
        &bob.authority.people_token,
        "/api/apps/people/contacts/remove",
        json!({"contact_id":home_people_contact_id(&alice.profile.document().profile_did)}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        authorize(&request, &source).is_err(),
        "removing the accepted contact revokes the issued grant"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn ticketless_exit_stream_dials_the_peer_and_refuses_a_wrong_key() {
    let left = tempfile::tempdir().unwrap();
    let right = tempfile::tempdir().unwrap();
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let (trusted_key, _) = generate_keypair();
    let network = configured_discovery_network_profile_for_test(&trusted_key, "services-contacts");
    let alice = services_contact_fixture(left.path(), "Alice", bus.clone(), network.clone()).await;
    let bob = services_contact_fixture(right.path(), "Bob", bus.clone(), network.clone()).await;
    let _consent = granted_browser_internet(right.path());
    accept_services_contact_pair(&alice, &bob);
    let action = services_contact_pending_request(left.path(), right.path(), &alice, &bob).await;
    let request_id = action.strip_prefix("service-approve-request:").unwrap();
    let grant_id = format!(
        "services-remote-exit-grant-{}",
        hex::encode(&Sha256::digest(request_id.as_bytes())[..8])
    );
    let token = app_token_for_authority(right.path(), INBOX_CAPSULE_ID, &bob.authority);
    let (status, body) = services_contact_post(
        &bob.app,
        &token,
        "/api/apps/inbox/actions",
        json!({"action_id": action}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let relay_path = right.path().join("exit-ticketless.sock");
    let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let registry = Arc::new(elastos_runtime::provider::ProviderRegistry::new());
    registry
        .register_sub_provider(
            "exit",
            Arc::new(ServicesCarrierRelayProvider {
                hold: None,
                path: relay_path,
                calls: calls.clone(),
            }),
        )
        .await
        .unwrap();
    let (_, alice_did) = elastos_identity::load_or_create_did(left.path()).unwrap();
    let (_, bob_did) = elastos_identity::load_or_create_did(right.path()).unwrap();
    let local_node = crate::carrier::start_isolated_carrier_node_with_registry(
        &alice.device_key,
        &alice_did,
        left.path().to_path_buf(),
        None,
    )
    .await
    .unwrap();
    let remote_node = crate::carrier::start_isolated_carrier_node_with_registry(
        &bob.device_key,
        &bob_did,
        right.path().to_path_buf(),
        Some(Arc::downgrade(&registry)),
    )
    .await
    .unwrap();
    let provider_addr =
        crate::carrier::tests::wait_for_direct_endpoint_addr(&remote_node.endpoint).await;
    // Address book only. The request below carries no ticket. A dial that
    // ignored the peer key would still reach Bob, because the wrong key is
    // stored on Bob's socket.
    local_node
        .memory_lookup
        .add_endpoint_info(provider_addr.clone());
    let wrong = iroh::SecretKey::from_bytes(&[0xE2; 32]).public();
    local_node
        .memory_lookup
        .add_endpoint_info(iroh::EndpointAddr::from(wrong).with_addrs(provider_addr.addrs.clone()));
    let mut local = crate::carrier::CarrierRuntimeService::new(local_node);
    let mut remote = crate::carrier::CarrierRuntimeService::new(remote_node);
    remote.configure_browser_exit_network(network).await;
    let endpoint = local.endpoint().unwrap();
    let wire = crate::carrier::BrowserCarrierStreamRequest {
        connect_ticket: String::new(),
        peer_did: Some(bob.peer_id.clone()),
        carrier_service: "elastos://exit/open_stream".into(),
        grant_id,
        stream_id: "consumer:stream:ticketless".into(),
        target: "tls://example.com:443".into(),
        principal_id: Some(alice.authority.principal_id.clone()),
        reason: None,
        timeout_ms: Some(5_000),
    };
    assert!(wire.connect_ticket.is_empty());
    let opened = crate::carrier::open_browser_carrier_stream_on_endpoint(&endpoint, &wire)
        .await
        .expect("a ticketless Exit grant opens a stream to the peer key");
    drop(opened);
    assert_eq!(
        calls
            .lock()
            .unwrap()
            .iter()
            .filter(|call| call["op"] == "open_stream")
            .count(),
        1,
        "the ticketless dial did not reach Exit"
    );
    let mut wrong_wire = wire;
    wrong_wire.peer_did = Some(wrong.to_string());
    wrong_wire.stream_id = "consumer:stream:wrong-key".into();
    let err = match crate::carrier::open_browser_carrier_stream_on_endpoint(&endpoint, &wrong_wire)
        .await
    {
        Ok(_) => panic!("a wrong peer key is refused"),
        Err(err) => err,
    };
    assert!(
        err.to_string()
            .contains(crate::carrier::SERVICE_PROVIDER_UNREACHABLE)
            || err
                .to_string()
                .contains("does not match the requested peer"),
        "{err:#}"
    );
    assert_eq!(
        calls
            .lock()
            .unwrap()
            .iter()
            .filter(|call| call["op"] == "open_stream")
            .count(),
        1,
        "a wrong key must not open Bob's Exit"
    );
    remote.shutdown().await.unwrap();
    local.shutdown().await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn test_services_exit_decision_order_preserves_pending_and_committed_denial() {
    for pending in [true, false] {
        let left = tempfile::tempdir().unwrap();
        let right = tempfile::tempdir().unwrap();
        let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
        let (trusted_key, _) = generate_keypair();
        let network =
            configured_discovery_network_profile_for_test(&trusted_key, "services-contacts");
        let alice =
            services_contact_fixture(left.path(), "Alice", bus.clone(), network.clone()).await;
        let bob = services_contact_fixture(right.path(), "Bob", bus.clone(), network).await;
        accept_services_contact_pair(&alice, &bob);
        let action =
            services_contact_pending_request(left.path(), right.path(), &alice, &bob).await;
        let provider_token =
            app_token_for_authority(right.path(), INBOX_CAPSULE_ID, &bob.authority);
        let token = app_token_for_authority(left.path(), SERVICES_CAPSULE_ID, &alice.authority);
        let (status, body) = services_contact_post(
            &bob.app,
            &provider_token,
            "/api/apps/inbox/actions",
            json!({"action_id":action}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let (topic, approval) = {
            let bus = bus.lock().await;
            bus.topic_messages
                .iter()
                .find_map(|(topic, messages)| {
                    messages
                        .iter()
                        .find(|message| {
                            serde_json::from_str::<Value>(message["content"].as_str().unwrap())
                                .unwrap()["kind"]
                                == "service_access_decision"
                        })
                        .map(|message| (topic.clone(), message.clone()))
                })
                .unwrap()
        };
        let approved: Value = serde_json::from_str(approval["content"].as_str().unwrap()).unwrap();
        home_test_get_json(&alice.app, "/api/apps/services/summary", &token, "null").await;
        let path = left.path().join("config/exit-provider.json");
        assert!(path.exists());
        let committed =
            services_contact_saved_state(left.path(), &alice.authority, "services-state.json");
        let record = committed["remote_offer_requests"][services_contact_offer(&bob)].clone();
        assert_eq!(record["access_decision_sha256"].as_str().unwrap().len(), 64);
        let bytes = std::fs::read(&path).unwrap();
        let calls = alice.exit_provider.requests.lock().await.len();
        for changed_grant in [false, true] {
            let mut replay = approval.clone();
            let mut payload = approved.clone();
            if changed_grant {
                payload["remote_exit_grant"]["connect_ticket"] = json!("different-test-ticket");
            }
            crate::carrier::sign_service_message(right.path(), &mut payload).unwrap();
            replay["content"] = json!(payload.to_string());
            bus.lock()
                .await
                .topic_messages
                .get_mut(&topic)
                .unwrap()
                .push(replay);
            home_test_get_json(&alice.app, "/api/apps/services/summary", &token, "null").await;
            let saved =
                services_contact_saved_state(left.path(), &alice.authority, "services-state.json");
            assert_eq!(
                saved["remote_offer_requests"][services_contact_offer(&bob)],
                record
            );
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
            assert_eq!(
                alice.exit_provider.requests.lock().await.len(),
                calls,
                "same revision replay/conflict has no provider effect"
            );
        }
        let deny = action.replacen("service-approve-request:", "service-deny-request:", 1);
        let (status, body) = services_contact_post(
            &bob.app,
            &provider_token,
            "/api/apps/inbox/actions",
            json!({"action_id":deny}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let revision = approved["created_at"].as_u64().unwrap() + 1;
        // Give the replay an exact, deterministic order independent of wall-clock ticks.
        {
            let mut bus = bus.lock().await;
            let message = bus
                .topic_messages
                .get_mut(&topic)
                .unwrap()
                .last_mut()
                .unwrap();
            let mut denied: Value =
                serde_json::from_str(message["content"].as_str().unwrap()).unwrap();
            assert_eq!(denied["decision"], "denied");
            assert!(
                denied["created_at"].as_u64().unwrap() > approved["created_at"].as_u64().unwrap(),
                "the provider orders consecutive decisions even within one second"
            );
            denied["created_at"] = json!(revision);
            crate::carrier::sign_service_message(right.path(), &mut denied).unwrap();
            message["content"] = json!(denied.to_string());
        }
        if pending {
            *alice.exit_provider.mode.lock().await = "reject".into();
        }
        home_test_get_json(&alice.app, "/api/apps/services/summary", &token, "null").await;
        let saved =
            services_contact_saved_state(left.path(), &alice.authority, "services-state.json");
        let record = saved["remote_offer_requests"][services_contact_offer(&bob)].clone();
        if pending {
            assert_eq!(record["pending_access_decision"]["decision"], "denied");
        } else {
            assert_eq!(record["status"], "denied");
        }
        let bytes = std::fs::read(&path).unwrap();
        for (case, timestamp) in [
            ("stale approval", approved["created_at"].clone()),
            ("same revision conflict", json!(revision)),
            ("missing timestamp", Value::Null),
            ("string timestamp", json!(revision.to_string())),
            ("zero timestamp", json!(0)),
            ("overflow timestamp", json!(u64::MAX)),
            ("future timestamp", json!(now_ts() + 3600)),
        ] {
            let mut replay = approval.clone();
            let mut payload = approved.clone();
            if timestamp.is_null() {
                payload.as_object_mut().unwrap().remove("created_at");
            } else {
                payload["created_at"] = timestamp;
            }
            crate::carrier::sign_service_message(right.path(), &mut payload).unwrap();
            replay["content"] = json!(payload.to_string());
            bus.lock()
                .await
                .topic_messages
                .get_mut(&topic)
                .unwrap()
                .push(replay);
            home_test_get_json(&alice.app, "/api/apps/services/summary", &token, "null").await;
            let saved =
                services_contact_saved_state(left.path(), &alice.authority, "services-state.json");
            assert_eq!(
                saved["remote_offer_requests"][services_contact_offer(&bob)],
                record,
                "{case} must preserve the newest decision (pending={pending})"
            );
            assert_eq!(
                std::fs::read(&path).unwrap(),
                bytes,
                "{case}: preserve installed policy"
            );
        }
        alice.exit_provider.mode.lock().await.clear();
        home_test_get_json(&alice.app, "/api/apps/services/summary", &token, "null").await;
        let saved =
            services_contact_saved_state(left.path(), &alice.authority, "services-state.json");
        let record = &saved["remote_offer_requests"][services_contact_offer(&bob)];
        assert_eq!(record["status"], "denied");
        assert_eq!(record["updated_at"], revision);
        assert!(record.get("pending_access_decision").is_none());
        let config: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(config["remote_carrier_exits"], json!([]));
    }
}

#[cfg(unix)]
#[tokio::test]
async fn test_services_exit_activation_fences_held_ack_and_rolls_back_failed_state_write() {
    for fail_state_write in [false, true] {
        let left = tempfile::tempdir().unwrap();
        let right = tempfile::tempdir().unwrap();
        let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
        let (trusted_key, _) = generate_keypair();
        let network =
            configured_discovery_network_profile_for_test(&trusted_key, "services-contacts");
        let alice =
            services_contact_fixture(left.path(), "Alice", bus.clone(), network.clone()).await;
        let bob = services_contact_fixture(right.path(), "Bob", bus.clone(), network).await;
        accept_services_contact_pair(&alice, &bob);
        let action =
            services_contact_pending_request(left.path(), right.path(), &alice, &bob).await;
        let token = app_token_for_authority(right.path(), INBOX_CAPSULE_ID, &bob.authority);
        let (status, body) = services_contact_post(
            &bob.app,
            &token,
            "/api/apps/inbox/actions",
            json!({"action_id":action}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        std::fs::create_dir_all(left.path().join("config")).unwrap();
        let path = left.path().join("config/exit-provider.json");
        let prior = b"{ \"remote_carrier_exits\": [] }";
        std::fs::write(&path, prior).unwrap();
        *alice.exit_provider.mode.lock().await = "hold_once".into();
        let token = app_token_for_authority(left.path(), SERVICES_CAPSULE_ID, &alice.authority);
        let app = alice.app.clone();
        let request = tokio::spawn(async move {
            home_test_get_json(&app, "/api/apps/services/summary", &token, "null").await
        });
        tokio::time::timeout(
            Duration::from_secs(2),
            alice.exit_provider.entered.notified(),
        )
        .await
        .unwrap();
        assert_eq!(
            std::fs::read(&path).unwrap(),
            prior,
            "ACK precedes publication"
        );
        let saved =
            services_contact_saved_state(left.path(), &alice.authority, "services-state.json");
        assert_eq!(
            saved["remote_offer_requests"][services_contact_offer(&bob)]["status"],
            "requested"
        );
        // A held provider ACK in this data root does not serialize another Runtime.
        let other_token =
            app_token_for_authority(right.path(), SERVICES_CAPSULE_ID, &bob.authority);
        let other = tokio::time::timeout(
            Duration::from_secs(1),
            home_test_get_json(&bob.app, "/api/apps/services/summary", &other_token, "null"),
        )
        .await;
        if other.is_err() {
            alice.exit_provider.release.notify_one();
        }
        assert_eq!(
            other
                .expect("independent Runtime progresses during held ACK")
                .0,
            StatusCode::OK
        );
        let root = crate::auth::principal_localhost_root(&alice.authority.principal_id);
        let home = elastos_common::localhost::rooted_localhost_fs_path(
            left.path(),
            &format!("{root}/.AppData/ElastOS/Home"),
        )
        .unwrap();
        let held = home.with_file_name("Home-held-for-write-failure");
        if fail_state_write {
            std::fs::rename(&home, &held).unwrap();
            std::fs::write(&home, b"test-only write obstruction").unwrap();
        }
        alice.exit_provider.release.notify_one();
        let (status, _) = request.await.unwrap();
        assert_eq!(status, StatusCode::OK);
        if fail_state_write {
            std::fs::remove_file(&home).unwrap();
            std::fs::rename(&held, &home).unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), prior);
            assert_eq!(
                *alice.exit_provider.applied.lock().await,
                json!({"remote_carrier_exits":[]})
            );
            assert_eq!(
                services_contact_saved_state(left.path(), &alice.authority, "services-state.json"),
                saved
            );
        } else {
            assert_ne!(std::fs::read(&path).unwrap(), prior);
            let saved =
                services_contact_saved_state(left.path(), &alice.authority, "services-state.json");
            assert_eq!(
                saved["remote_offer_requests"][services_contact_offer(&bob)]["status"],
                "approved"
            );
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn test_services_remote_exit_request_delivers_provider_inbox_notification() {
    let left = tempfile::tempdir().unwrap();
    let right = tempfile::tempdir().unwrap();
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let (trusted_key, _) = generate_keypair();
    let network = configured_discovery_network_profile_for_test(&trusted_key, "services-contacts");
    let left_fixture =
        services_contact_fixture(left.path(), "Alice", bus.clone(), network.clone()).await;
    let right_fixture = services_contact_fixture(right.path(), "Bob", bus.clone(), network).await;
    accept_services_contact_pair(&left_fixture, &right_fixture);
    let ServicesContactFixture {
        app: left_app,
        authority: left_authority,
        runtime: _left_runtime,
        ..
    } = left_fixture;
    let ServicesContactFixture {
        app: right_app,
        authority: right_authority,
        runtime: _right_runtime,
        peer_id: right_peer_id,
        ..
    } = right_fixture;
    std::fs::create_dir_all(right.path().join("config")).unwrap();
    std::fs::write(right.path().join("config/exit-provider.json"), "{}").unwrap();

    let right_services_token =
        app_token_for_authority(right.path(), SERVICES_CAPSULE_ID, &right_authority);
    let right_shared = right_app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/services/offers")
                .header("x-elastos-home-token", right_services_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"offer_id":"local:provider:browser-exit","section":"mine","selected":true}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(right_shared.status(), StatusCode::OK);

    let left_services_token =
        app_token_for_authority(left.path(), SERVICES_CAPSULE_ID, &left_authority);
    let left_services = left_app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/services/summary")
                .header("x-elastos-home-token", left_services_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(left_services.status(), StatusCode::OK);
    let body = axum::body::to_bytes(left_services.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let offer_id = payload["available_remote_offers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|offer| offer["service_uri"] == "elastos://peer/browser-exit")
        .and_then(|offer| offer["offer_id"].as_str())
        .unwrap()
        .to_string();

    let requested = left_app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/services/offers")
                .header("x-elastos-home-token", left_services_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "offer_id": offer_id,
                        "section": "others",
                        "selected": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = requested.status();
    let body = axum::body::to_bytes(requested.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));

    let right_inbox_token =
        app_token_for_authority(right.path(), INBOX_CAPSULE_ID, &right_authority);
    let (launch_status, _) = home_test_post_json(
        &right_app,
        "/api/apps/home/launch",
        &right_authority.home_token,
        "http://localhost:61180",
        json!({ "target": INBOX_CAPSULE_ID }),
    )
    .await;
    assert_eq!(launch_status, StatusCode::OK);
    let inbox = right_app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/inbox/summary")
                .header("x-elastos-home-token", right_inbox_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let body = axum::body::to_bytes(inbox.into_body(), usize::MAX)
        .await
        .unwrap();
    let inbox_text = String::from_utf8_lossy(&body);
    assert!(!inbox_text.contains("connect_ticket"));
    assert!(!inbox_text.contains("ticket:"));
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let notification = payload["notifications"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["kind"] == "service_access_request")
        .expect("provider inbox should contain a service access request");
    assert!(notification["title"]
        .as_str()
        .unwrap_or_default()
        .contains("Alice"));
    let action_id = notification["action_ref"]["action_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(action_id.starts_with("service-approve-request:"));

    let approved = right_app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/inbox/actions")
                .header("x-elastos-home-token", right_inbox_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "action_id": action_id }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = approved.status();
    let body = axum::body::to_bytes(approved.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(payload["message"]
        .as_str()
        .unwrap_or_default()
        .contains("private scoped grant was sent"));

    let inbox_after = right_app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/inbox/summary")
                .header("x-elastos-home-token", right_inbox_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let body = axum::body::to_bytes(inbox_after.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(!payload["notifications"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| entry["kind"] == "service_access_request"));

    let left_summary_after = left_app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/services/summary")
                .header("x-elastos-home-token", left_services_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let body = axum::body::to_bytes(left_summary_after.into_body(), usize::MAX)
        .await
        .unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(!text.contains("connect_ticket"));
    assert!(!text.contains("ticket:"));
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let approved_offer = payload["remote_offers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|offer| offer["offer_id"] == offer_id)
        .expect("requester should keep the requested service selected");
    assert_eq!(approved_offer["status"], "active");
    assert_eq!(approved_offer["enabled"], true);
    assert_eq!(approved_offer["grant_required"], false);
    assert_eq!(
        approved_offer["grant_scope"],
        "installed_remote_carrier_exit_grant"
    );
    assert_eq!(approved_offer["route"], "/apps/browser/");
    let exit_config: serde_json::Value = serde_json::from_slice(
        &std::fs::read(left.path().join("config/exit-provider.json")).unwrap(),
    )
    .unwrap();
    let installed_exit = exit_config["remote_carrier_exits"]
        .as_array()
        .unwrap()
        .iter()
        .find(|exit| exit.get("connect_ticket").is_none() && exit["peer_did"] == right_peer_id)
        .expect("approval should install a remote Carrier Exit grant for the peer DID");
    assert_eq!(
        installed_exit["allowed_principals"][0],
        left_authority.principal_id
    );
    assert_eq!(installed_exit["allowed_ports"], json!([80, 443]));
    assert_eq!(installed_exit["max_active_streams"], 64);
    assert_eq!(installed_exit["max_active_streams_per_principal"], 64);
}

#[cfg(unix)]
fn text_has_socket_address(text: &str) -> bool {
    text.split(|ch: char| {
        ch.is_ascii_whitespace() || matches!(ch, '"' | ',' | '{' | '}' | '[' | ']' | '\\')
    })
    .any(token_is_socket_address)
}

#[cfg(unix)]
fn token_is_socket_address(token: &str) -> bool {
    if let Some(ip) = token.strip_prefix('[') {
        let Some((addr, port)) = ip.rsplit_once("]:") else {
            return false;
        };
        return !addr.is_empty()
            && addr.contains(':')
            && (1..=5).contains(&port.len())
            && port.bytes().all(|byte| byte.is_ascii_digit())
            && port
                .parse::<u32>()
                .ok()
                .is_some_and(|port| port > 0 && port <= 65535);
    }
    let Some((addr, port)) = token.rsplit_once(':') else {
        return false;
    };
    let octets = addr.split('.').collect::<Vec<_>>();
    octets.len() == 4
        && octets.iter().all(|octet| {
            !octet.is_empty()
                && octet.len() <= 3
                && octet.bytes().all(|byte| byte.is_ascii_digit())
                && octet.parse::<u16>().ok().is_some_and(|n| n <= 255)
        })
        && (1..=5).contains(&port.len())
        && port.bytes().all(|byte| byte.is_ascii_digit())
        && port
            .parse::<u32>()
            .ok()
            .is_some_and(|port| port > 0 && port <= 65535)
}

#[cfg(unix)]
fn ticket_has_socket_address(text: &str) -> bool {
    crate::carrier::decode_ticket_endpoints(text)
        .into_iter()
        .any(|endpoint| {
            endpoint
                .addrs
                .iter()
                .any(|addr| matches!(addr, iroh::TransportAddr::Ip(_)))
        })
}

#[cfg(unix)]
fn json_reveals_socket_address(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Object(map) => map
            .iter()
            .any(|(key, child)| key == "connect_ticket" || json_reveals_socket_address(child)),
        serde_json::Value::Array(items) => items.iter().any(json_reveals_socket_address),
        serde_json::Value::String(text) => {
            text_has_socket_address(text) || ticket_has_socket_address(text)
        }
        _ => false,
    }
}

/// A service-decision body reveals a socket address when it names
/// `connect_ticket`, contains an ip:port, or carries a Carrier ticket whose
/// endpoints hold one.
#[cfg(unix)]
fn service_decision_body_reveals_socket_address(body: &str) -> bool {
    if body.contains("connect_ticket") || text_has_socket_address(body) {
        return true;
    }
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .is_some_and(|value| json_reveals_socket_address(&value))
}

#[cfg(unix)]
#[cfg(test)]
#[tokio::test]
async fn service_decision_gossip_recv_does_not_reveal_a_socket_address() {
    let left = tempfile::tempdir().unwrap();
    let right = tempfile::tempdir().unwrap();
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let (trusted_key, _) = generate_keypair();
    let network = configured_discovery_network_profile_for_test(&trusted_key, "services-contacts");
    let alice = services_contact_fixture(left.path(), "Alice", bus.clone(), network.clone()).await;
    let bob = services_contact_fixture(right.path(), "Bob", bus.clone(), network).await;
    accept_services_contact_pair(&alice, &bob);
    bind_test_exit(left.path(), right.path());
    let ticket = services_direct_route_ticket(&bob.peer_id);
    assert!(
        ticket_has_socket_address(&ticket),
        "the fixture ticket must decode to a socket address"
    );
    bus.lock()
        .await
        .ticket_by_peer
        .insert(bob.peer_id.clone(), ticket.clone());

    let action = services_contact_pending_request(left.path(), right.path(), &alice, &bob).await;
    let inbox_token = app_token_for_authority(right.path(), INBOX_CAPSULE_ID, &bob.authority);
    let (status, body) = services_contact_post(
        &bob.app,
        &inbox_token,
        "/api/apps/inbox/actions",
        json!({"action_id": action}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let engine_action =
        services_contact_pending_engine_request(left.path(), right.path(), &alice, &bob).await;
    let (status, body) = services_contact_post(
        &bob.app,
        &inbox_token,
        "/api/apps/inbox/actions",
        json!({"action_id": engine_action}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let model_action =
        services_contact_pending_model_request(left.path(), right.path(), &alice, &bob).await;
    let (status, body) = services_contact_post(
        &bob.app,
        &inbox_token,
        "/api/apps/inbox/actions",
        json!({"action_id": model_action}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    let recv = alice
        .peer_provider
        .send_raw(&json!({
            "op": "gossip_recv",
            "topic": super::super::gateway_home_system::HOME_SERVICES_REQUESTS_TOPIC,
            "consumer_id": "service-decision-socket-scan",
            "limit": 64,
        }))
        .await
        .unwrap();
    let messages = recv["data"]["messages"].as_array().unwrap();
    let mut decisions = Vec::new();
    for message in messages {
        let content = message["content"].as_str().unwrap_or("");
        assert!(
            !service_decision_body_reveals_socket_address(content),
            "gossip body reveals a socket address: {content}"
        );
        let payload: serde_json::Value = serde_json::from_str(content).unwrap();
        if payload["kind"] == "service_access_decision" && payload["decision"] == "approved" {
            let verified = crate::carrier::verify_service_message(message, "provider_peer_id")
                .expect("step 2 signature check still accepts the decision");
            assert_eq!(verified["provider_peer_id"], bob.peer_id);
            assert!(verified["signer_did"].as_str().is_some());
            assert!(verified.get("connect_ticket").is_none());
            decisions.push(verified);
        }
    }
    let exit_decision = decisions
        .iter()
        .find(|payload| payload.get("remote_exit_grant").is_some())
        .expect("exit decision");
    let engine_decision = decisions
        .iter()
        .find(|payload| payload.get("remote_engine_grant").is_some())
        .expect("engine decision");
    let service = "elastos://exit:01-02/open_stream";
    assert_eq!(
        exit_decision["remote_exit_grant"]["carrier_service"],
        service
    );
    assert_eq!(exit_decision["remote_exit_grant"]["peer_did"], bob.peer_id);
    assert!(exit_decision["remote_exit_grant"]
        .get("connect_ticket")
        .is_none());
    assert_eq!(
        engine_decision["remote_engine_grant"]["peer_did"],
        bob.peer_id
    );
    assert!(engine_decision["remote_engine_grant"]
        .get("connect_ticket")
        .is_none());
    let model_decision = decisions
        .iter()
        .find(|payload| payload.get("remote_model_grant").is_some())
        .expect("model decision");
    assert_eq!(
        model_decision["remote_model_grant"]["peer_did"],
        bob.peer_id
    );
    assert!(model_decision["remote_model_grant"]
        .get("connect_ticket")
        .is_none());
    for decision in [&exit_decision, &engine_decision, &model_decision] {
        assert!(
            !service_decision_body_reveals_socket_address(&decision.to_string()),
            "decision reveals a socket address: {decision}"
        );
    }

    let services_token =
        app_token_for_authority(left.path(), SERVICES_CAPSULE_ID, &alice.authority);
    let (_, summary) = home_test_get_json(
        &alice.app,
        "/api/apps/services/summary",
        &services_token,
        "null",
    )
    .await;
    let summary_text = summary.to_string();
    assert!(!summary_text.contains(&ticket));
    assert!(!summary_text.contains("203.0.113.8"));
    assert!(!summary_text.contains("connect_ticket"));
    let exit_config: serde_json::Value = serde_json::from_slice(
        &std::fs::read(left.path().join("config/exit-provider.json")).unwrap(),
    )
    .unwrap();
    assert!(!left.path().join("operator-control.json").exists());
    assert!(exit_config["remote_carrier_exits"]
        .as_array()
        .unwrap()
        .iter()
        .any(|exit| exit.get("connect_ticket").is_none() && exit["peer_did"] == bob.peer_id));
    assert_eq!(
        exit_config["remote_carrier_exits"][0]["carrier_service"],
        service
    );
    assert!(exit_config.get("browser_exit_number").is_none());
    let applied = alice.exit_provider.applied.lock().await;
    assert_eq!(applied["browser_exit_number"], "01-02");
    assert_eq!(applied["exit_config"], exit_config);
    drop(applied);
    let saved = services_contact_saved_state(left.path(), &alice.authority, "services-state.json");
    let engine_grant =
        &saved["remote_offer_requests"][services_engine_offer(&bob)]["remote_engine_grant"];
    assert_eq!(engine_grant["peer_did"], bob.peer_id);
    assert!(engine_grant.get("connect_ticket").is_none());
    let model_grant =
        &saved["remote_offer_requests"][services_model_offer(&bob)]["remote_model_grant"];
    assert_eq!(model_grant["peer_did"], bob.peer_id);
    assert!(model_grant.get("connect_ticket").is_none());
}

#[cfg(unix)]
#[tokio::test]
async fn test_services_remote_exit_request_local_only_does_not_save_requested_state() {
    let left = tempfile::tempdir().unwrap();
    let right = tempfile::tempdir().unwrap();
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let (trusted_key, _) = generate_keypair();
    let network = configured_discovery_network_profile_for_test(&trusted_key, "services-contacts");
    let left_fixture =
        services_contact_fixture(left.path(), "Alice", bus.clone(), network.clone()).await;
    let right_fixture = services_contact_fixture(right.path(), "Bob", bus.clone(), network).await;
    accept_services_contact_pair(&left_fixture, &right_fixture);
    let ServicesContactFixture {
        app: left_app,
        authority: left_authority,
        runtime: _left_runtime,
        ..
    } = left_fixture;

    let left_services_token =
        app_token_for_authority(left.path(), SERVICES_CAPSULE_ID, &left_authority);
    let left_services = left_app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/services/summary")
                .header("x-elastos-home-token", left_services_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(left_services.status(), StatusCode::OK);
    let body = axum::body::to_bytes(left_services.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let offer_id = payload["available_remote_offers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|offer| offer["service_uri"] == "elastos://peer/browser-exit")
        .and_then(|offer| offer["offer_id"].as_str())
        .unwrap()
        .to_string();

    bus.lock()
        .await
        .local_only_message_substrings
        .push("service_access_request".to_string());
    let requested = left_app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/services/offers")
                .header("x-elastos-home-token", left_services_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "offer_id": offer_id,
                        "section": "others",
                        "selected": true
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = requested.status();
    let body = axum::body::to_bytes(requested.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(
        status,
        StatusCode::SERVICE_UNAVAILABLE,
        "{}",
        String::from_utf8_lossy(&body)
    );
    let failure = String::from_utf8_lossy(&body);
    assert!(failure.contains("not delivered"), "{failure}");
    assert!(
        failure.contains(crate::carrier::SERVICE_PROVIDER_UNREACHABLE),
        "{failure}"
    );

    let left_services_after = left_app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/services/summary")
                .header("x-elastos-home-token", left_services_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let body = axum::body::to_bytes(left_services_after.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(payload["remote_offers"].as_array().unwrap().is_empty());
    assert!(payload["available_remote_offers"]
        .as_array()
        .unwrap()
        .iter()
        .any(|offer| offer["offer_id"] == offer_id));
}

#[cfg(unix)]
#[tokio::test]
async fn test_home_summary_does_not_turn_conversation_members_into_people_contacts() {
    let dir = tempfile::tempdir().unwrap();
    let guest = tempfile::tempdir().unwrap();
    let state = library_test_state(dir.path()).await;
    let app = gateway_router(state);
    let authority = passkey_authority_with_name(dir.path(), Some("owner"));
    std::fs::create_dir_all(dir.path().join("config")).unwrap();
    std::fs::write(
        dir.path().join("config/browser-engine-adapter.json"),
        serde_json::to_vec(&serde_json::json!({
            "adapters": [{
                "id": "browser-vm-product",
                "kind": "chromium_microvm",
                "network_mode": "runtime_net_only",
                "display_modes": ["webrtc_remote_display"],
                "supervisor": {
                    "program": "/tmp/browser-vm-engine-supervisor",
                    "control_socket_path": "/tmp/elastos-browser-vm-control-test.sock"
                }
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::create_dir_all(dir.path().join("bin")).unwrap();
    std::fs::write(dir.path().join("bin/ipfs-provider"), "").unwrap();
    let (_owner_device_did, owner_profile) =
        test_signed_room_profile(dir.path(), 31, "Owner", Some("owner"));
    let (_guest_device_did, guest_profile) =
        test_signed_room_profile(guest.path(), 32, "Guest", Some("guest"));
    let guest_profile_did = guest_profile.document().profile_did.clone();

    crate::room_service::seed_room_owner(
        dir.path(),
        &owner_profile,
        crate::room_service::RoomOwnerSeedInput {
            title: "Chat".to_string(),
        },
    )
    .unwrap();
    let invite = crate::room_service::export_room_invite_envelope(
        dir.path(),
        crate::room_service::RoomInviteInput {
            invited_profile_did: guest_profile_did.clone(),
            role: crate::room_service::RoomRole::Member,
        },
        &owner_profile,
    )
    .unwrap();
    let imported = crate::room_service::import_room_invite_envelope(
        guest.path(),
        &serde_json::to_vec(&invite).unwrap(),
        &guest_profile,
    )
    .unwrap();
    crate::room_service::accept_room_invite_for_test(
        guest.path(),
        &guest_profile_did,
        &imported.invite_id,
    )
    .unwrap();
    let acceptance = crate::room_service::export_room_acceptance_envelope(
        guest.path(),
        &imported.invite_id,
        &guest_profile,
    )
    .unwrap();
    crate::room_service::import_room_acceptance_envelope(
        dir.path(),
        &serde_json::to_vec(&acceptance).unwrap(),
    )
    .unwrap();

    let resp = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/apps/home/summary")
                .header("x-elastos-home-token", authority.home_token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["people"]["schema"], "elastos.people.contacts/v1");
    assert_eq!(payload["people"]["contact_count"], 0);
    // This Home names no network, and Home's page reads that here.
    assert_eq!(payload["other_homes"], false);
    assert!(payload["people"]["contacts"].as_array().unwrap().is_empty());
    assert!(payload["people"]["service_offers"]
        .as_array()
        .unwrap()
        .is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn test_root_only_recovery_export_preserves_later_profile_consent() {
    let dir = tempfile::tempdir().unwrap();
    let _ = elastos_identity::load_or_create_did(dir.path()).unwrap();
    let app = gateway_router(wallet_test_state(dir.path()).await);
    let authority = passkey_authority_with_name(dir.path(), Some("owner"));
    #[cfg(unix)]
    crate::auth::archive_custody::unlock_fixture(dir.path());
    let principal =
        crate::auth::load_principal_for_proof_binding(dir.path(), &authority.proof_binding_id)
            .unwrap();
    assert!(
        crate::auth::load_principal_root_protection(
            dir.path(),
            &principal.principal_id,
            &principal.localhost_root,
        )
        .unwrap()
        .is_none(),
        "this journey starts with no protection"
    );
    let export_intent = json!({
        "principal_id": authority.principal_id,
        "localhost_root": principal.localhost_root,
        "label": "Recovery Kit",
        "download_password": null,
    });
    let step_up = step_up_token_for_app_context(
        dir.path(),
        SYSTEM_CAPSULE_ID,
        &authority.system_token,
        "auth.full-recovery-bundle.export",
        &export_intent,
    );
    let export = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/auth/recovery/full-export")
                .header("x-elastos-home-token", authority.system_token.as_str())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "schema": "elastos.full-recovery-bundle.export.request/v1",
                        "principal_id": export_intent["principal_id"],
                        "localhost_root": export_intent["localhost_root"],
                        "label": export_intent["label"],
                        "step_up_token": step_up,
                        "download_password": null,
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(export.status(), StatusCode::OK);
    let export: Value = serde_json::from_slice(
        &axum::body::to_bytes(export.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    let (status, answer) =
        recovery::have_recovery_kit_file(&app, &authority.system_token, &export["bundle_id"]).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let protection = crate::auth::load_principal_root_protection(
        dir.path(),
        &principal.principal_id,
        &principal.localhost_root,
    )
    .unwrap()
    .expect("System Recovery establishes root protection");
    assert!(protection
        .protectors
        .iter()
        .any(|protector| protector.verified_at.is_some()));

    assert!(
        crate::collaboration_profile_authority::load_profile_authority(
            dir.path(),
            &principal.principal_id,
            &principal.localhost_root,
        )
        .unwrap()
        .is_none(),
        "export does not turn an account label into a Profile"
    );
    assert!(protection
        .protectors
        .iter()
        .all(|p| p.profile_coverage.is_none()));

    let profile = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/people/profile")
                .header("x-elastos-home-token", authority.people_token.as_str())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"display_name":"Owner"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(profile.status(), StatusCode::OK);

    let restarted = gateway_router(test_state(dir.path()));
    let summary = restarted
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/people/summary")
                .header("x-elastos-home-token", authority.people_token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(summary.status(), StatusCode::OK);
    let body = axum::body::to_bytes(summary.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["identity"]["profile_readiness"]["status"], "ready");
    assert_eq!(payload["identity"]["profile"]["display_name"], "Owner");
}

fn assert_recovery_readiness_projection(payload: &Value, status: &str, path: &str) {
    assert_eq!(
        payload["identity"]["recovery_readiness"],
        json!({
            "schema": "elastos.recovery.readiness/v1",
            "status": status,
        }),
        "{path}"
    );
}

fn assert_recovery_setup_required_projection(payload: &Value, reason: &str, path: &str) {
    assert_eq!(
        payload["identity"]["recovery_readiness"],
        json!({
            "schema": "elastos.recovery.readiness/v1",
            "status": "setup_required",
            "reason": reason,
        }),
        "{path}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn existing_profile_setup_protects_root_without_claiming_recovery() {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let _ = elastos_identity::load_or_create_did(dir.path()).unwrap();
    let authority = passkey_authority_with_name(dir.path(), Some("Private account label"));
    #[cfg(unix)]
    crate::auth::archive_custody::unlock_fixture(dir.path());
    let principal =
        crate::auth::load_principal_for_proof_binding(dir.path(), &authority.proof_binding_id)
            .unwrap();
    write_home_principal_object_json_for_authority(
        dir.path(),
        &authority,
        "active-shell.json",
        json!({
            "schema": "elastos.home.active-shell/v1", "principal_id": principal.principal_id,
            "localhost_root": principal.localhost_root, "active": "home-gui",
        }),
    );
    let uri = format!(
        "{}/.AppData/ElastOS/Home/active-shell.json",
        principal.localhost_root
    );
    let path = elastos_common::localhost::rooted_localhost_fs_path(dir.path(), &uri).unwrap();
    let plaintext = std::fs::read(&path).unwrap();
    let app = gateway_router(wallet_test_state(dir.path()).await);
    let before = file_snapshot(dir.path());
    for invalid in ["", "   ", "bad/name"] {
        let response = app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .method("POST")
                    .uri("/api/apps/people/profile")
                    .header("x-elastos-home-token", authority.people_token.as_str())
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(json!({"display_name": invalid}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_ne!(response.status(), StatusCode::OK);
        assert_eq!(file_snapshot(dir.path()), before);
    }
    let (status, _) = home_test_post_json(
        &app,
        "/api/apps/people/profile",
        &authority.people_token,
        "null",
        json!({"display_name": "Confirmed public name"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let protection = crate::auth::load_principal_root_protection(
        dir.path(),
        &principal.principal_id,
        &principal.localhost_root,
    )
    .unwrap()
    .unwrap();
    assert!(protection
        .protectors
        .iter()
        .all(|p| p.verified_at.is_none() && p.profile_coverage.is_none()));
    let profile = crate::collaboration_profile_authority::load_profile_authority(
        dir.path(),
        &principal.principal_id,
        &principal.localhost_root,
    )
    .unwrap()
    .unwrap();
    assert_eq!(profile.document().display_name, "Confirmed public name");
    assert_ne!(std::fs::read(&path).unwrap(), plaintext);
    assert_eq!(
        crate::auth::read_principal_root_object(
            dir.path(),
            &principal.principal_id,
            &principal.localhost_root,
            &uri,
            &path
        )
        .unwrap(),
        plaintext
    );
    assert_eq!(
        crate::auth::load_auth_state(dir.path())
            .unwrap()
            .audit
            .iter()
            .filter(|event| event.event_type == "auth.principal_root.plaintext_migrated")
            .count(),
        1
    );
    assert_eq!(
        crate::auth::load_principal_for_proof_binding(dir.path(), &authority.proof_binding_id)
            .unwrap()
            .display_name,
        "Private account label"
    );
    let after_principal =
        crate::auth::load_principal_for_proof_binding(dir.path(), &authority.proof_binding_id)
            .unwrap();
    assert_eq!(
        serde_json::to_value(&after_principal).unwrap(),
        serde_json::to_value(&principal).unwrap()
    );
    let established = file_snapshot(dir.path());
    let (status, _) = home_test_post_json(
        &app,
        "/api/apps/people/profile",
        &authority.people_token,
        "null",
        json!({"display_name": "Confirmed public name"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        file_snapshot(dir.path()),
        established,
        "repeat confirmation is read-only"
    );
    let restarted = gateway_router(test_state(dir.path()));
    let (status, payload) = home_test_get_json(
        &restarted,
        "/api/apps/people/summary",
        &authority.people_token,
        "null",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(payload["identity"]["profile_readiness"]["status"], "ready");
    assert_recovery_setup_required_projection(
        &payload,
        "recovery_kit_missing",
        "profile without backup",
    );
    assert_eq!(
        payload["discovery"]["status"], "unconfigured",
        "Profile creation does not opt into discovery"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn online_activation_refuses_over_limit_before_protection() {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let _ = elastos_identity::load_or_create_did(dir.path()).unwrap();
    let authority = passkey_authority_with_name(dir.path(), Some("Private account label"));
    let principal =
        crate::auth::load_principal_for_proof_binding(dir.path(), &authority.proof_binding_id)
            .unwrap();
    let uri = format!("{}/Documents/large.bin", principal.localhost_root);
    let path = elastos_common::localhost::rooted_localhost_fs_path(dir.path(), &uri).unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let file = std::fs::File::create(&path).unwrap();
    file.set_len(17 * 1024 * 1024).unwrap();
    drop(file);
    let app = gateway_router(wallet_test_state(dir.path()).await);
    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/people/profile")
                .header("x-elastos-home-token", authority.people_token.as_str())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"display_name": "Confirmed public name"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_ne!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = String::from_utf8_lossy(&body);
    // The owner keeps the file name and recovery steps without the disk path.
    assert!(
        body.contains("Documents/large.bin") && body.contains("upload it again in"),
        "{body}"
    );
    assert!(!body.contains(&dir.path().display().to_string()), "{body}");
    assert!(crate::auth::load_principal_root_protection(
        dir.path(),
        &principal.principal_id,
        &principal.localhost_root,
    )
    .unwrap()
    .is_none());
    let large = std::fs::read(&path).unwrap();
    assert_eq!(large.len(), 17 * 1024 * 1024);
    assert!(large.iter().all(|byte| *byte == 0), "file left unchanged");
    assert!(!dir.path().join("backups").exists(), "no migration backup");
}

#[cfg(unix)]
#[tokio::test]
async fn test_recovery_readiness_does_not_claim_profile_coverage() {
    let dir = tempfile::tempdir().unwrap();
    let _ = elastos_identity::load_or_create_did(dir.path()).unwrap();
    let app = gateway_router(wallet_test_state(dir.path()).await);
    let authority = passkey_authority_with_name(dir.path(), Some("owner"));
    let before_summary = file_snapshot(dir.path());

    for (path, token, origin) in [
        (
            "/api/apps/home/summary",
            authority.home_token.as_str(),
            "http://localhost:61180",
        ),
        (
            "/api/apps/people/summary",
            authority.people_token.as_str(),
            "null",
        ),
    ] {
        let (status, payload) = home_test_get_json(&app, path, token, origin).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert_recovery_setup_required_projection(&payload, "recovery_kit_missing", path);
    }
    assert_eq!(file_snapshot(dir.path()), before_summary);

    crate::auth::store_test_principal_root_protection(dir.path(), &authority.principal_id);

    let before_ready_summary = file_snapshot(dir.path());
    for (path, token, origin) in [
        (
            "/api/apps/home/summary",
            authority.home_token.as_str(),
            "http://localhost:61180",
        ),
        (
            "/api/apps/people/summary",
            authority.people_token.as_str(),
            "null",
        ),
    ] {
        let (status, payload) = home_test_get_json(&app, path, token, origin).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert_recovery_readiness_projection(&payload, "ready", path);
    }
    assert_eq!(file_snapshot(dir.path()), before_ready_summary);

    let (status, payload) = home_test_post_json(
        &app,
        "/api/apps/people/profile",
        authority.people_token.as_str(),
        "null",
        json!({ "display_name": "Owner" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(payload["profile"]["display_name"], "Owner");
    assert_eq!(payload["profile_readiness"]["status"], "ready");

    // A verified kit that predates the Profile is outdated, not missing.
    for (path, token, origin) in [
        (
            "/api/apps/home/summary",
            authority.home_token.as_str(),
            "http://localhost:61180",
        ),
        (
            "/api/apps/people/summary",
            authority.people_token.as_str(),
            "null",
        ),
    ] {
        let (status, payload) = home_test_get_json(&app, path, token, origin).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert_recovery_setup_required_projection(&payload, "recovery_kit_outdated", path);
    }
}

/// U14: the projection the periodic Home stream polls walks no folder. It
/// reads the protection record and, with a Profile, opens only the Profile
/// authority. The summaries around it start no scan (they still read their
/// own Home state files).
#[cfg(unix)]
#[tokio::test]
async fn realtime_readiness_walks_nothing_and_opens_only_the_profile_authority() {
    let dir = tempfile::tempdir().unwrap();
    let _ = elastos_identity::load_or_create_did(dir.path()).unwrap();
    let app = gateway_router(wallet_test_state(dir.path()).await);
    let authority = passkey_authority_with_name(dir.path(), Some("owner"));
    crate::auth::store_test_principal_root_protection(dir.path(), &authority.principal_id);
    let localhost_root = crate::auth::principal_localhost_root(&authority.principal_id);
    let documents = elastos_common::localhost::rooted_localhost_fs_path(
        dir.path(),
        &format!("{localhost_root}/Documents"),
    )
    .unwrap();
    std::fs::create_dir_all(&documents).unwrap();
    for index in 0..1_100 {
        std::fs::write(documents.join(format!("file-{index:04}.txt")), b"x").unwrap();
    }
    let readiness = || {
        crate::api::auth_gateway::principal_root_recovery_readiness_for_verified_principal(
            dir.path(),
            &authority.principal_id,
            &localhost_root,
        )
        .unwrap()
    };
    let opens_during =
        |run: &dyn Fn() -> crate::api::auth_gateway::PrincipalRootRecoveryReadiness| {
            let before = crate::auth::principal_root_object_opens(dir.path()).len();
            let readiness = run();
            let opens = crate::auth::principal_root_object_opens(dir.path())[before..].to_vec();
            (readiness, opens)
        };
    let before = crate::auth::principal_root_scan_probes(dir.path());

    // No Profile: the protection record only.
    assert_eq!(
        opens_during(&readiness),
        (
            crate::api::auth_gateway::PrincipalRootRecoveryReadiness::Ready,
            Vec::new()
        )
    );
    for (path, token, origin) in [
        (
            "/api/apps/home/summary",
            authority.home_token.as_str(),
            "http://localhost:61180",
        ),
        (
            "/api/apps/people/summary",
            authority.people_token.as_str(),
            "null",
        ),
    ] {
        let (status, payload) = home_test_get_json(&app, path, token, origin).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert_recovery_readiness_projection(&payload, "ready", path);
    }
    assert_eq!(crate::auth::principal_root_scan_probes(dir.path()), before);

    // With a Profile: the protection record and the Profile authority. The
    // 1,100 unencrypted files are moved aside while the Profile is set up,
    // which would otherwise refuse them (more than 64 to encrypt).
    let aside = dir.path().join("documents-aside");
    std::fs::rename(&documents, &aside).unwrap();
    let (status, _) = home_test_post_json(
        &app,
        "/api/apps/people/profile",
        authority.people_token.as_str(),
        "null",
        json!({ "display_name": "Owner" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    std::fs::rename(&aside, &documents).unwrap();
    let before = crate::auth::principal_root_scan_probes(dir.path());
    assert_eq!(
        opens_during(&readiness),
        (
            crate::api::auth_gateway::PrincipalRootRecoveryReadiness::KitOutdated,
            vec![
                crate::collaboration_profile_authority::profile_authority_object_uri(
                    &localhost_root
                )
            ]
        )
    );
    for (path, token, origin) in [
        (
            "/api/apps/home/summary",
            authority.home_token.as_str(),
            "http://localhost:61180",
        ),
        (
            "/api/apps/people/summary",
            authority.people_token.as_str(),
            "null",
        ),
    ] {
        let (status, payload) = home_test_get_json(&app, path, token, origin).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert_recovery_setup_required_projection(&payload, "recovery_kit_outdated", path);
    }
    assert_eq!(crate::auth::principal_root_scan_probes(dir.path()), before);
}

async fn home_test_get_text(
    app: &axum::Router,
    uri: &str,
    token: &str,
    origin: &'static str,
) -> (StatusCode, String) {
    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", origin)
                .uri(uri)
                .header("x-elastos-home-token", token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8_lossy(&body).into_owned())
}

/// #444 FU2 interim: Home now starts with a Home state file whose label is
/// damaged. The shell, the Home summary and the System summary still answer
/// with the defaults, Recovery names the file, and a save over it is
/// refused with the notice that names it.
#[cfg(unix)]
#[tokio::test]
async fn damaged_home_state_file_leaves_shell_and_summaries_answering() {
    for (file, save) in [
        (
            "active-shell.json",
            Some((
                "/api/apps/home/active-shell",
                json!({ "active": HOME_GUI_SHELL_ID }),
            )),
        ),
        ("browser-state.json", None),
        ("services-state.json", None),
        ("services-requests.json", None),
        (
            "Appearance/preferences.json",
            Some((
                "/api/apps/home/appearance/preferences",
                json!({ "theme": "light" }),
            )),
        ),
        ("Appearance/background-overlay.json", None),
        // Read only where its absence is tolerated; its writers fail closed.
        ("community-presence.json", None),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let app = gateway_router(test_state(dir.path()));
        let authority = passkey_authority_with_name(dir.path(), Some("admin"));
        crate::auth::store_test_principal_root_protection(dir.path(), &authority.principal_id);
        let localhost_root = crate::auth::principal_localhost_root(&authority.principal_id);
        let uri = format!("{localhost_root}/.AppData/ElastOS/Home/{file}");
        let path = elastos_common::localhost::rooted_localhost_fs_path(dir.path(), &uri).unwrap();
        crate::auth::create_owner_only_dir_all(dir.path(), path.parent().unwrap()).unwrap();
        crate::auth::write_principal_root_object(
            dir.path(),
            &authority.principal_id,
            &localhost_root,
            &uri,
            &path,
            b"{}",
        )
        .unwrap();
        let mut damaged = std::fs::read(&path).unwrap();
        damaged[9] = 0xff;
        std::fs::write(&path, &damaged).unwrap();

        for (endpoint, token, origin) in [
            (
                "/api/apps/home/active-shell",
                authority.home_token.as_str(),
                "http://localhost:61180",
            ),
            (
                "/api/apps/home/summary",
                authority.home_token.as_str(),
                "http://localhost:61180",
            ),
            (
                "/api/apps/system/summary",
                authority.system_token.as_str(),
                "null",
            ),
        ] {
            let (status, body) = home_test_get_text(&app, endpoint, token, origin).await;
            assert_eq!(status, StatusCode::OK, "{file} {endpoint}: {body}");
        }

        // Recovery names the file.
        let status =
            crate::api::auth_gateway::principal_root_recovery_status_for_verified_principal(
                dir.path(),
                &authority.principal_id,
                &localhost_root,
            )
            .unwrap();
        assert!(
            status
                .objects_needing_attention
                .iter()
                .any(|attention| attention.path == format!(".AppData/ElastOS/Home/{file}")),
            "{file}: {status:?}"
        );
        if let Some((endpoint, body)) = save {
            let response = app
                .clone()
                .oneshot(
                    test_browser_request("localhost:61180", "http://localhost:61180")
                        .method("POST")
                        .uri(endpoint)
                        .header("x-elastos-home-token", authority.home_token.as_str())
                        .header(CONTENT_TYPE, "application/json")
                        .body(Body::from(body.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = response.status();
            let text = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            let text = String::from_utf8_lossy(&text);
            assert!(!status.is_success(), "{file} {endpoint}: {text}");
            assert!(
                text.contains(file) && text.contains("move the original"),
                "{text}"
            );
            assert!(!text.contains(&dir.path().display().to_string()), "{text}");
        }
        assert_eq!(std::fs::read(&path).unwrap(), damaged, "{file}");
    }
}

/// #447 N1: System → Appearance upload and reset never delete a damaged
/// background image; both are refused with a message that names the image.
#[cfg(unix)]
#[tokio::test]
async fn damaged_background_image_survives_upload_and_reset() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority_with_name(dir.path(), Some("admin"));
    crate::auth::store_test_principal_root_protection(dir.path(), &authority.principal_id);
    let localhost_root = crate::auth::principal_localhost_root(&authority.principal_id);
    let file = "Appearance/background-image.jpg";
    let uri = format!("{localhost_root}/.AppData/ElastOS/Home/{file}");
    let path = elastos_common::localhost::rooted_localhost_fs_path(dir.path(), &uri).unwrap();
    crate::auth::create_owner_only_dir_all(dir.path(), path.parent().unwrap()).unwrap();
    crate::auth::write_principal_root_object(
        dir.path(),
        &authority.principal_id,
        &localhost_root,
        &uri,
        &path,
        b"jpeg",
    )
    .unwrap();
    let mut damaged = std::fs::read(&path).unwrap();
    damaged[9] = 0xff;
    std::fs::write(&path, &damaged).unwrap();
    let uploaded = path.with_file_name("background-image.png");

    for (method, content_type, body) in [
        ("POST", "image/png", "new-image"),
        ("DELETE", "text/plain", ""),
    ] {
        let response = app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .method(method)
                    .uri("/api/apps/system/appearance/background-image")
                    .header("x-elastos-home-token", authority.system_token.as_str())
                    .header(CONTENT_TYPE, content_type)
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let text = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let text = String::from_utf8_lossy(&text);
        assert!(!status.is_success(), "{method}: {text}");
        assert!(
            text.contains("background image background-image.jpg could not be read"),
            "{method}: {text}"
        );
        assert!(
            !text.contains(dir.path().to_string_lossy().as_ref()),
            "{method}: the answer leaves out the data folder: {text}"
        );
        assert_eq!(std::fs::read(&path).unwrap(), damaged, "{method}");
        assert!(!uploaded.exists(), "{method}");
    }
}

const APPEARANCE_IMAGE_FOLDER: &str = ".AppData/ElastOS/Home/Appearance";

fn appearance_image_folder(dir: &std::path::Path, principal_id: &str) -> std::path::PathBuf {
    let localhost_root = crate::auth::principal_localhost_root(principal_id);
    let uri = format!("{localhost_root}/{APPEARANCE_IMAGE_FOLDER}");
    elastos_common::localhost::rooted_localhost_fs_path(dir, &uri).unwrap()
}

fn appearance_image_uri(principal_id: &str, file_name: &str) -> String {
    let localhost_root = crate::auth::principal_localhost_root(principal_id);
    format!("{localhost_root}/{APPEARANCE_IMAGE_FOLDER}/{file_name}")
}

/// Seeds one protected background image under the authority's root. `damage`
/// corrupts the stored envelope label, which is what the notice names.
fn seed_protected_background_image(
    dir: &std::path::Path,
    principal_id: &str,
    file_name: &str,
    bytes: &[u8],
    damage: bool,
) -> std::path::PathBuf {
    let folder = appearance_image_folder(dir, principal_id);
    crate::auth::create_owner_only_dir_all(dir, &folder).unwrap();
    let uri = appearance_image_uri(principal_id, file_name);
    let path = folder.join(file_name);
    let localhost_root = crate::auth::principal_localhost_root(principal_id);
    crate::auth::write_principal_root_object(
        dir,
        principal_id,
        &localhost_root,
        &uri,
        &path,
        bytes,
    )
    .unwrap();
    if damage {
        let mut damaged = std::fs::read(&path).unwrap();
        damaged[9] = 0xff;
        std::fs::write(&path, &damaged).unwrap();
    }
    path
}

fn read_protected_background_image(
    dir: &std::path::Path,
    principal_id: &str,
    file_name: &str,
) -> Vec<u8> {
    let localhost_root = crate::auth::principal_localhost_root(principal_id);
    let uri = appearance_image_uri(principal_id, file_name);
    let path = appearance_image_folder(dir, principal_id).join(file_name);
    crate::auth::read_principal_root_object(dir, principal_id, &localhost_root, &uri, &path)
        .unwrap()
}

/// The names in the image folder, sorted, so a test can prove no temporary or
/// extra image was left behind.
fn appearance_image_names(dir: &std::path::Path, principal_id: &str) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(appearance_image_folder(dir, principal_id))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

async fn upload_background_image(
    app: &axum::Router,
    token: &str,
    content_type: &str,
    body: &str,
) -> (StatusCode, String) {
    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/system/appearance/background-image")
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, content_type)
                .body(Body::from(body.to_owned()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let text = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8_lossy(&text).into_owned())
}

/// An upload that names the current image, while a sibling of another format
/// is damaged, is refused before anything is written: the current image keeps
/// its bytes and the refusal names the damaged file.
#[cfg(unix)]
#[tokio::test]
async fn same_name_image_upload_with_a_damaged_sibling_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority_with_name(dir.path(), Some("admin"));
    crate::auth::store_test_principal_root_protection(dir.path(), &authority.principal_id);
    let current = seed_protected_background_image(
        dir.path(),
        &authority.principal_id,
        "background-image.png",
        b"current image",
        false,
    );
    let sibling = seed_protected_background_image(
        dir.path(),
        &authority.principal_id,
        "background-image.jpg",
        b"damaged sibling",
        true,
    );
    let current_before = std::fs::read(&current).unwrap();
    let sibling_before = std::fs::read(&sibling).unwrap();

    let (status, text) = upload_background_image(
        &app,
        &authority.system_token,
        "image/png",
        "replacement image",
    )
    .await;
    assert!(!status.is_success(), "{text}");
    assert!(
        text.contains("background image background-image.jpg could not be read"),
        "{text}"
    );
    assert!(
        !text.contains(dir.path().to_string_lossy().as_ref()),
        "the answer leaves out the data folder: {text}"
    );
    assert_eq!(std::fs::read(&current).unwrap(), current_before);
    assert_eq!(
        read_protected_background_image(
            dir.path(),
            &authority.principal_id,
            "background-image.png"
        ),
        b"current image"
    );
    assert_eq!(std::fs::read(&sibling).unwrap(), sibling_before);
    assert_eq!(
        appearance_image_names(dir.path(), &authority.principal_id),
        ["background-image.jpg", "background-image.png"]
    );
}

/// An upload whose destination is itself damaged is refused before the write,
/// so the damaged image stays byte for byte rather than being replaced.
#[cfg(unix)]
#[tokio::test]
async fn same_name_image_upload_over_a_damaged_image_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority_with_name(dir.path(), Some("admin"));
    crate::auth::store_test_principal_root_protection(dir.path(), &authority.principal_id);
    let damaged = seed_protected_background_image(
        dir.path(),
        &authority.principal_id,
        "background-image.png",
        b"damaged image",
        true,
    );
    let damaged_before = std::fs::read(&damaged).unwrap();

    let (status, text) = upload_background_image(
        &app,
        &authority.system_token,
        "image/png",
        "replacement image",
    )
    .await;
    assert!(!status.is_success(), "{text}");
    assert!(
        text.contains("background image background-image.png could not be read"),
        "{text}"
    );
    assert!(
        !text.contains(dir.path().to_string_lossy().as_ref()),
        "the answer leaves out the data folder: {text}"
    );
    assert_eq!(std::fs::read(&damaged).unwrap(), damaged_before);
    assert_eq!(
        appearance_image_names(dir.path(), &authority.principal_id),
        ["background-image.png"]
    );
}

/// A same-name upload over a readable image succeeds: one image remains and
/// it holds the new bytes.
#[cfg(unix)]
#[tokio::test]
async fn same_name_image_upload_replaces_the_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority_with_name(dir.path(), Some("admin"));
    crate::auth::store_test_principal_root_protection(dir.path(), &authority.principal_id);
    seed_protected_background_image(
        dir.path(),
        &authority.principal_id,
        "background-image.png",
        b"first image",
        false,
    );

    let (status, text) =
        upload_background_image(&app, &authority.system_token, "image/png", "second image").await;
    assert_eq!(status, StatusCode::OK, "{text}");
    let payload: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert!(
        payload["background_image_url"]
            .as_str()
            .unwrap()
            .starts_with("/api/apps/home/appearance/background-image?scope="),
        "{text}"
    );
    assert_eq!(
        appearance_image_names(dir.path(), &authority.principal_id),
        ["background-image.png"]
    );
    assert_eq!(
        read_protected_background_image(
            dir.path(),
            &authority.principal_id,
            "background-image.png"
        ),
        b"second image"
    );
}

/// An upload of another format while a sibling is damaged is refused before
/// anything is written or removed: both images keep their bytes and the new
/// name does not appear.
#[cfg(unix)]
#[tokio::test]
async fn different_name_image_upload_with_a_damaged_sibling_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority_with_name(dir.path(), Some("admin"));
    crate::auth::store_test_principal_root_protection(dir.path(), &authority.principal_id);
    let current = seed_protected_background_image(
        dir.path(),
        &authority.principal_id,
        "background-image.png",
        b"current image",
        false,
    );
    let sibling = seed_protected_background_image(
        dir.path(),
        &authority.principal_id,
        "background-image.jpg",
        b"damaged sibling",
        true,
    );
    let current_before = std::fs::read(&current).unwrap();
    let sibling_before = std::fs::read(&sibling).unwrap();

    let (status, text) =
        upload_background_image(&app, &authority.system_token, "image/webp", "new webp").await;
    assert!(!status.is_success(), "{text}");
    assert!(
        text.contains("background image background-image.jpg could not be read"),
        "{text}"
    );
    assert!(
        !text.contains(dir.path().to_string_lossy().as_ref()),
        "the answer leaves out the data folder: {text}"
    );
    assert_eq!(std::fs::read(&current).unwrap(), current_before);
    assert_eq!(
        read_protected_background_image(
            dir.path(),
            &authority.principal_id,
            "background-image.png"
        ),
        b"current image"
    );
    assert_eq!(std::fs::read(&sibling).unwrap(), sibling_before);
    assert_eq!(
        appearance_image_names(dir.path(), &authority.principal_id),
        ["background-image.jpg", "background-image.png"]
    );
}

/// A GET of an image this process cannot open answers with the fixed sentence
/// naming the image file. The read error carries the file path, which holds the
/// data folder and the person id, so the answer must leave both out.
#[cfg(unix)]
#[tokio::test]
async fn unreadable_background_image_get_answers_only_the_file_name() {
    use std::os::unix::fs::PermissionsExt;

    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority_with_name(dir.path(), Some("admin"));
    crate::auth::store_test_principal_root_protection(dir.path(), &authority.principal_id);
    let path = seed_protected_background_image(
        dir.path(),
        &authority.principal_id,
        "background-image.png",
        b"locked image",
        false,
    );
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/apps/home/appearance/background-image")
                .header("x-elastos-home-token", authority.home_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(!status.is_success(), "{text}");
    assert!(
        !text.contains(dir.path().to_string_lossy().as_ref()),
        "the answer leaves out the data folder: {text}"
    );
    assert!(
        !text.contains(&authority.principal_id),
        "the answer leaves out the person id: {text}"
    );
    assert!(
        text.contains("background image background-image.png could not be read"),
        "{text}"
    );
}

/// An upload whose image folder cannot be created answers one fixed sentence.
/// The creation error names the folder, which holds the data folder and the
/// person's root, so the answer leaves both out.
#[cfg(unix)]
#[tokio::test]
async fn blocked_image_folder_upload_answers_one_fixed_sentence() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority_with_name(dir.path(), Some("admin"));
    crate::auth::store_test_principal_root_protection(dir.path(), &authority.principal_id);
    let folder = appearance_image_folder(dir.path(), &authority.principal_id);
    crate::auth::create_owner_only_dir_all(dir.path(), folder.parent().unwrap()).unwrap();
    std::fs::write(&folder, b"not a folder").unwrap();

    let (status, text) =
        upload_background_image(&app, &authority.system_token, "image/png", "new image").await;
    assert!(
        !text.contains(dir.path().to_string_lossy().as_ref()),
        "the answer leaves out the data folder: {text}"
    );
    assert!(
        !text.contains(&authority.principal_id),
        "the answer leaves out the person id: {text}"
    );
    assert_eq!(text, "background image could not be saved");
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(std::fs::read(&folder).unwrap(), b"not a folder");
}

#[cfg(unix)]
#[tokio::test]
async fn test_recovery_readiness_projects_unavailable_and_first_profile_fails_closed() {
    let dir = tempfile::tempdir().unwrap();
    let _ = elastos_identity::load_or_create_did(dir.path()).unwrap();
    let app = gateway_router(wallet_test_state(dir.path()).await);
    let authority = passkey_authority_with_name(dir.path(), Some("owner"));
    let mut protection =
        crate::auth::store_test_principal_root_protection(dir.path(), &authority.principal_id);
    protection.protectors.clear();
    let mut auth_state = crate::auth::load_auth_state(dir.path()).unwrap();
    auth_state.principal_root_protections.clear();
    auth_state.principal_root_protections.push(protection);
    crate::auth::save_auth_state(dir.path(), &auth_state, None).unwrap();
    let before = file_snapshot(dir.path());
    assert_eq!(
        before
            .get("ElastOS/System/Auth/principal-root-lifecycle.lock")
            .map(Vec::as_slice),
        Some(&[][..])
    );

    for (path, token, origin) in [
        (
            "/api/apps/home/summary",
            authority.home_token.as_str(),
            "http://localhost:61180",
        ),
        (
            "/api/apps/people/summary",
            authority.people_token.as_str(),
            "null",
        ),
    ] {
        let (status, payload) = home_test_get_json(&app, path, token, origin).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert_recovery_readiness_projection(&payload, "unavailable", path);
    }
    assert_eq!(file_snapshot(dir.path()), before);

    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/people/profile")
                .header("x-elastos-home-token", authority.people_token.as_str())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"display_name":"Owner"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let text = String::from_utf8(body.to_vec()).unwrap();
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{text}");
    assert_eq!(file_snapshot(dir.path()), before);
    assert!(
        crate::collaboration_profile_authority::load_profile_authority(
            dir.path(),
            &authority.principal_id,
            &crate::auth::principal_localhost_root(&authority.principal_id),
        )
        .unwrap()
        .is_none()
    );
}

#[cfg(unix)]
#[tokio::test]
async fn test_people_invite_create_route_is_absent_and_read_only() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority_with_name(dir.path(), Some("owner"));
    crate::auth::store_test_principal_root_protection(dir.path(), &authority.principal_id);
    let profile = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/people/profile")
                .header("x-elastos-home-token", authority.people_token.as_str())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"display_name":"Owner"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(profile.status(), StatusCode::OK);
    let before = file_snapshot(dir.path());

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/people/invites/create")
                .header("x-elastos-home-token", authority.people_token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(file_snapshot(dir.path()), before);
}
#[cfg(unix)]
#[tokio::test]
async fn test_people_contact_remove_requires_profile_contact_authority() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority_with_name(dir.path(), Some("owner"));

    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/people/contacts/remove")
                .header("x-elastos-home-token", authority.people_token.as_str())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({ "contact_id": "contact:missing" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let text = String::from_utf8(body.to_vec()).unwrap();
    assert_eq!(status, StatusCode::CONFLICT, "{text}");
    assert!(text.contains("Save your Profile before using People contacts"));
}

#[cfg(unix)]
#[tokio::test]
async fn test_people_contact_remove_removes_exact_profile_contact_locally() {
    const NETWORK: &str = "gateway-profile-contact-remove";
    let now = crate::auth::now_ts();
    let dir = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let _runtime = start_fake_runtime(dir.path(), bus, "profile-contact-remove").await;
    let authority = passkey_authority_with_name(dir.path(), Some("Local"));
    crate::auth::store_test_principal_root_protection(dir.path(), &authority.principal_id);

    let (trusted_key, _) = generate_keypair();
    let network_profile = configured_discovery_network_profile_for_test(&trusted_key, NETWORK);
    // Production keys the discovery service with the runtime device identity,
    // which is the device the Profile authorizes — a revocation must be
    // signed by an authorized device, so the test wires the same key.
    let (runtime_device_key, _) = elastos_identity::load_or_create_did(dir.path()).unwrap();
    let discovery_service =
        crate::collaboration_discovery_runtime::CollaborationDiscoveryService::new(
            SigningKey::from_bytes(&runtime_device_key.to_bytes()),
            network_profile.clone(),
            Arc::new(elastos_runtime::provider::ProviderRegistry::new()),
        )
        .await
        .unwrap();
    let mut state = test_state(dir.path());
    state.collaboration_discovery_service = Some(discovery_service);
    let app = gateway_router(state);

    let (status, _) = home_test_post_json(
        &app,
        "/api/apps/people/profile",
        &authority.people_token,
        "null",
        serde_json::json!({ "display_name": "Local Profile" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let localhost_root = crate::auth::principal_localhost_root(&authority.principal_id);
    let local_profile = crate::collaboration_profile_authority::load_profile_authority(
        dir.path(),
        &authority.principal_id,
        &localhost_root,
    )
    .unwrap()
    .unwrap();
    let local_device_seed: [u8; 32] = std::fs::read(dir.path().join("identity/device.key"))
        .unwrap()
        .try_into()
        .unwrap();
    let (local_device_key, _) = elastos_identity::derive_did(&local_device_seed);
    let local_device_did =
        crate::collaboration_profile_authority::load_existing_device_did(dir.path())
            .unwrap()
            .unwrap();
    let store = crate::collaboration_contact_store::CollaborationContactStore::new(
        dir.path(),
        &authority.principal_id,
        &localhost_root,
        network_profile,
        &local_profile,
        &local_device_did,
    )
    .unwrap();

    let (remote_device_key, _) = generate_keypair();
    let remote_device_key = SigningKey::from_bytes(&remote_device_key.to_bytes());
    let remote_device_did = crate::crypto::encode_signing_key_did(&remote_device_key);
    let (remote_profile_key, _) = generate_keypair();
    let remote_profile = crate::collaboration_profile_authority::signed_profile_document_for_test(
        &SigningKey::from_bytes(&remote_profile_key.to_bytes()),
        "Remote Profile",
        Some("remote"),
        1,
        None,
        now,
        vec![remote_device_did.clone()],
    )
    .unwrap();
    let remote_advertisement = signed_discovery_message_for_test(
        &remote_device_key,
        &remote_profile.document().profile_did,
        TestCollaborationMessageScope {
            network_id: NETWORK,
            conversation_id: crate::collaboration_discovery::COLLABORATION_DISCOVERY_DIRECTORY_ID,
        },
        elastos_common::collaboration_protocol::CollaborationRecipient {
            kind: elastos_common::collaboration_protocol::CollaborationRecipientKind::Conversation,
            id: crate::collaboration_discovery::COLLABORATION_DISCOVERY_DIRECTORY_ID.to_string(),
        },
        crate::collaboration_discovery::COLLABORATION_DISCOVERY_ADVERTISEMENT_PAYLOAD_TYPE,
        serde_json::to_value(
            crate::collaboration_discovery::CollaborationDiscoveryAdvertisementPayload {
                signed_profile: remote_profile.signed_envelope().clone(),
            },
        )
        .unwrap(),
        now..now + crate::collaboration_discovery::COLLABORATION_DISCOVERY_ADVERTISEMENT_TTL_SECS,
    );
    let request = signed_discovery_message_for_test(
        &local_device_key,
        &local_profile.document().profile_did,
        TestCollaborationMessageScope {
            network_id: NETWORK,
            conversation_id: crate::collaboration_discovery::COLLABORATION_DISCOVERY_CONTACT_ID,
        },
        elastos_common::collaboration_protocol::CollaborationRecipient {
            kind: elastos_common::collaboration_protocol::CollaborationRecipientKind::Profile,
            id: remote_profile.document().profile_did.clone(),
        },
        crate::collaboration_discovery::COLLABORATION_DISCOVERY_CONTACT_REQUEST_PAYLOAD_TYPE,
        serde_json::to_value(
            crate::collaboration_discovery::CollaborationContactRequestPayload {
                advertisement_envelope_sha256:
                    elastos_common::collaboration_protocol::collaboration_message_envelope_sha256(
                        &remote_advertisement,
                    ),
                signed_profile: local_profile.signed_envelope().clone(),
            },
        )
        .unwrap(),
        (now + 1)
            ..(now
                + 1
                + crate::collaboration_discovery::COLLABORATION_DISCOVERY_CONTACT_REQUEST_TTL_SECS),
    );
    store
        .record_outgoing_contact_request(&request, &remote_advertisement, now + 1)
        .unwrap();
    store
        .record_contact_decision_receipt(
            &signed_contact_decision_for_test(
                &remote_device_key,
                NETWORK,
                &request,
                &remote_profile.document().profile_did,
                now + 2,
            ),
            now + 2,
        )
        .unwrap();

    let (status, people) = home_test_get_json(
        &app,
        "/api/apps/people/summary",
        &authority.people_token,
        "null",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(people["people"]["contact_count"], 1);
    let conversation_id = people["people"]["contacts"][0]["conversation_id"]
        .as_str()
        .unwrap()
        .to_string();
    let contact_id = people["people"]["contacts"][0]["contact_id"]
        .as_str()
        .unwrap()
        .to_string();
    let before = file_snapshot(dir.path());

    let (status, response) = home_test_post_json(
        &app,
        "/api/apps/people/contacts/remove",
        &authority.people_token,
        "null",
        serde_json::json!({ "contact_id": contact_id }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(response["scope"], "profile_contact");
    let after = file_snapshot(dir.path());
    for (path, bytes) in before {
        if !path.ends_with("/.AppData/ElastOS/People/contact-state.json") {
            assert_eq!(
                after.get(&path),
                Some(&bytes),
                "unexpected mutation: {path}"
            );
        }
    }

    let (status, people) = home_test_get_json(
        &app,
        "/api/apps/people/summary",
        &authority.people_token,
        "null",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    // Removal is visible, not a disappearance: the pair stays as a removed
    // relationship with messaging off, named by its signed presentation.
    assert_eq!(people["people"]["contact_count"], 1);
    assert_eq!(people["people"]["contacts"][0]["relationship"], "removed");
    assert_eq!(people["people"]["contacts"][0]["can_message"], false);
    assert!(people["people"]["contacts"][0]["conversation_id"].is_string());

    let local_readd_advertisement = signed_discovery_message_for_test(
        &local_device_key,
        &local_profile.document().profile_did,
        TestCollaborationMessageScope {
            network_id: NETWORK,
            conversation_id: crate::collaboration_discovery::COLLABORATION_DISCOVERY_DIRECTORY_ID,
        },
        elastos_common::collaboration_protocol::CollaborationRecipient {
            kind: elastos_common::collaboration_protocol::CollaborationRecipientKind::Conversation,
            id: crate::collaboration_discovery::COLLABORATION_DISCOVERY_DIRECTORY_ID.to_string(),
        },
        crate::collaboration_discovery::COLLABORATION_DISCOVERY_ADVERTISEMENT_PAYLOAD_TYPE,
        serde_json::to_value(
            crate::collaboration_discovery::CollaborationDiscoveryAdvertisementPayload {
                signed_profile: local_profile.signed_envelope().clone(),
            },
        )
        .unwrap(),
        (now + 3)
            ..(now
                + 3
                + crate::collaboration_discovery::COLLABORATION_DISCOVERY_ADVERTISEMENT_TTL_SECS),
    );
    store
        .store_local_advertisement(&local_readd_advertisement, now + 3)
        .unwrap();

    let readd_request = signed_discovery_message_for_test(
        &remote_device_key,
        &remote_profile.document().profile_did,
        TestCollaborationMessageScope {
            network_id: NETWORK,
            conversation_id: crate::collaboration_discovery::COLLABORATION_DISCOVERY_CONTACT_ID,
        },
        elastos_common::collaboration_protocol::CollaborationRecipient {
            kind: elastos_common::collaboration_protocol::CollaborationRecipientKind::Profile,
            id: local_profile.document().profile_did.clone(),
        },
        crate::collaboration_discovery::COLLABORATION_DISCOVERY_CONTACT_REQUEST_PAYLOAD_TYPE,
        serde_json::to_value(
            crate::collaboration_discovery::CollaborationContactRequestPayload {
                advertisement_envelope_sha256:
                    elastos_common::collaboration_protocol::collaboration_message_envelope_sha256(
                        &local_readd_advertisement,
                    ),
                signed_profile: remote_profile.signed_envelope().clone(),
            },
        )
        .unwrap(),
        (now + 4)
            ..(now
                + 4
                + crate::collaboration_discovery::COLLABORATION_DISCOVERY_CONTACT_REQUEST_TTL_SECS),
    );
    store
        .record_incoming_contact_request(&readd_request, now + 4)
        .unwrap();
    store
        .record_contact_decision_receipt(
            &signed_contact_decision_for_test(
                &local_device_key,
                NETWORK,
                &readd_request,
                &local_profile.document().profile_did,
                now + 5,
            ),
            now + 5,
        )
        .unwrap();

    let (status, people) = home_test_get_json(
        &app,
        "/api/apps/people/summary",
        &authority.people_token,
        "null",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(people["people"]["contact_count"], 1);
    assert_eq!(people["people"]["contacts"][0]["relationship"], "connected");
    assert_eq!(people["people"]["contacts"][0]["can_message"], true);
    assert_eq!(
        people["people"]["contacts"][0]["conversation_id"],
        conversation_id
    );
    assert_eq!(
        people["people"]["contacts"][0]["display_name"],
        "Remote Profile"
    );
}
/// A signed-in person with a Profile, discovery on, and one friend who asked
/// by DID and was accepted.
#[cfg(unix)]
async fn home_with_an_accepted_friend(
    dir: &std::path::Path,
    network: &str,
    friend_key: &SigningKey,
) -> (
    axum::Router,
    TestPasskeyAuthority,
    crate::collaboration_contact_store::CollaborationContactStore,
    crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let authority = passkey_authority_with_profile(dir, "Saved Name");
    let localhost_root = crate::auth::principal_localhost_root(&authority.principal_id);
    let profile = load_profile_for_authority(dir, &authority);
    let (device_key, device_did) = elastos_identity::load_or_create_did(dir).unwrap();
    let (trusted_key, _) = generate_keypair();
    let network_profile = configured_discovery_network_profile_for_test(&trusted_key, network);
    let service = crate::collaboration_discovery_runtime::CollaborationDiscoveryService::new(
        SigningKey::from_bytes(&device_key.to_bytes()),
        network_profile.clone(),
        Arc::new(elastos_runtime::provider::ProviderRegistry::new()),
    )
    .await
    .unwrap();
    let store = crate::collaboration_contact_store::CollaborationContactStore::new(
        dir,
        &authority.principal_id,
        &localhost_root,
        network_profile,
        &profile,
        &device_did,
    )
    .unwrap();
    let mut state = test_state(dir);
    state.collaboration_discovery_service = Some(service.clone());
    accept_friend_by_did(&service, &store, &profile, network, friend_key, "Friend").await;
    (gateway_router(state), authority, store, service)
}

/// The friend's Profile at revision 2 on a computer of its own, as each
/// restored Recovery Kit writes it: it asks by DID and this person accepts.
/// Returns that computer's DID.
#[cfg(unix)]
async fn accept_friend_by_did(
    service: &crate::collaboration_discovery_runtime::CollaborationDiscoveryService,
    store: &crate::collaboration_contact_store::CollaborationContactStore,
    profile: &crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument,
    network: &str,
    friend_key: &SigningKey,
    name: &str,
) -> String {
    use crate::collaboration_discovery as discovery;
    let now = crate::auth::now_ts();
    let computer = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
    let computer_did = crate::crypto::encode_signing_key_did(&computer);
    let signed = |revision, previous: Option<&str>, name: &str, endpoint: String| {
        crate::collaboration_profile_authority::signed_profile_document_for_test(
            friend_key,
            name,
            None,
            revision,
            previous,
            1_700_000_000 + revision,
            vec![endpoint],
        )
        .unwrap()
    };
    let kit = signed(
        1,
        None,
        "Friend",
        crate::crypto::encode_signing_key_did(friend_key),
    );
    let kit_hash = format!(
        "sha256:{}",
        hex::encode(<sha2::Sha256 as sha2::Digest>::digest(
            serde_json::to_vec(kit.signed_envelope()).unwrap()
        ))
    );
    let friend = signed(2, Some(&kit_hash), name, computer_did.clone());
    let request = signed_discovery_message_for_test(
        &computer,
        &friend.document().profile_did,
        TestCollaborationMessageScope {
            network_id: network,
            conversation_id: discovery::COLLABORATION_PROFILE_CONTACT_ID,
        },
        elastos_common::collaboration_protocol::CollaborationRecipient {
            kind: elastos_common::collaboration_protocol::CollaborationRecipientKind::Profile,
            id: profile.document().profile_did.clone(),
        },
        discovery::COLLABORATION_DISCOVERY_CONTACT_REQUEST_PAYLOAD_TYPE,
        serde_json::to_value(discovery::CollaborationProfileContactRequestPayload {
            signed_profile: friend.signed_envelope().clone(),
        })
        .unwrap(),
        now..now + discovery::COLLABORATION_PROFILE_CONTACT_REQUEST_TTL_SECS,
    );
    store
        .record_incoming_profile_contact_request(&request, now)
        .unwrap();
    let waiting = store.pending_incoming_requests(now).unwrap();
    service
        .submit_contact_decision(
            store,
            profile,
            waiting[0].request_hash(),
            discovery::CollaborationContactDecision::Accepted,
            now,
        )
        .await
        .unwrap();
    computer_did
}

/// A friend is accepted, restores their Recovery Kit on another computer,
/// asks again and is accepted again. Home opens, and People shows them once.
#[cfg(unix)]
#[tokio::test]
async fn home_opens_after_a_friend_is_accepted_again_from_another_computer() {
    const NETWORK: &str = "accepted-again";
    let dir = tempfile::tempdir().unwrap();
    let friend_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
    let (app, authority, store, service) =
        home_with_an_accepted_friend(dir.path(), NETWORK, &friend_key).await;
    let page = "http://localhost:61180";
    let summary = "/api/apps/home/summary";
    let (status, home) = home_test_get_json(&app, summary, &authority.home_token, page).await;
    assert_eq!(status, StatusCode::OK, "{home}");
    assert_eq!(home["people"]["contact_count"], 1, "{home}");

    let profile = load_profile_for_authority(dir.path(), &authority);
    accept_friend_by_did(
        &service,
        &store,
        &profile,
        NETWORK,
        &friend_key,
        "Friend Restored",
    )
    .await;
    let (status, home) = home_test_get_json(&app, summary, &authority.home_token, page).await;
    assert_eq!(status, StatusCode::OK, "{home}");
    assert_eq!(home["people"]["contact_count"], 1, "{home}");
    let (status, people) = home_test_get_json(
        &app,
        "/api/apps/people/summary",
        &authority.people_token,
        "null",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{people}");
    assert_eq!(people["people"]["contacts"][0]["can_message"], true);
}

/// The contact list cannot be read. Home still opens, signed in and without
/// contacts, and leaves the file as it is.
#[cfg(unix)]
#[tokio::test]
async fn home_opens_when_the_contact_list_cannot_be_read() {
    let dir = tempfile::tempdir().unwrap();
    let friend_key = SigningKey::from_bytes(&generate_keypair().0.to_bytes());
    let (app, authority, store, _service) =
        home_with_an_accepted_friend(dir.path(), "unreadable-contacts", &friend_key).await;
    let path = elastos_common::localhost::rooted_localhost_fs_path(
        dir.path(),
        &format!(
            "{}/.AppData/ElastOS/People/profile-contact-state.json",
            store.localhost_root()
        ),
    )
    .unwrap();
    assert!(path.is_file());
    std::fs::write(&path, b"not a contact list").unwrap();
    let (status, home) = home_test_get_json(
        &app,
        "/api/apps/home/summary",
        &authority.home_token,
        "http://localhost:61180",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{home}");
    assert_eq!(home["authority"]["signed_in"], true);
    assert_eq!(home["people"]["contact_count"], 0, "{home}");
    assert_eq!(std::fs::read(&path).unwrap(), b"not a contact list");
}
#[cfg(unix)]
#[tokio::test]
async fn test_home_events_long_poll_returns_cursor_and_keepalive() {
    // A request of another test would be a change here too.
    let _mint = super::cli_mint::mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority_with_name(dir.path(), Some("events"));

    let first = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/apps/home/events?wait_ms=0")
                .header("x-elastos-home-token", authority.home_token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(first.status(), StatusCode::OK);
    let first_body = axum::body::to_bytes(first.into_body(), usize::MAX)
        .await
        .unwrap();
    let first_json: serde_json::Value = serde_json::from_slice(&first_body).unwrap();
    assert_eq!(first_json["schema"], "elastos.home.events/v1");
    assert_eq!(first_json["keepalive"], false);
    assert!(first_json["cursor"].as_str().unwrap().starts_with("v1:"));
    assert!(first_json["events"]
        .as_array()
        .unwrap()
        .iter()
        .any(|event| event["kind"] == "home.summary.changed"));

    let cursor = first_json["cursor"].as_str().unwrap();
    let second = app
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri(format!("/api/apps/home/events?wait_ms=0&cursor={cursor}"))
                .header("x-elastos-home-token", authority.home_token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(second.status(), StatusCode::OK);
    let second_body = axum::body::to_bytes(second.into_body(), usize::MAX)
        .await
        .unwrap();
    let second_json: serde_json::Value = serde_json::from_slice(&second_body).unwrap();
    assert_eq!(second_json["schema"], "elastos.home.events/v1");
    assert_eq!(second_json["cursor"], cursor);
    assert_eq!(second_json["keepalive"], true);
    assert!(second_json["events"].as_array().unwrap().is_empty());
}
#[cfg(unix)]
#[tokio::test]
async fn test_home_events_stream_requires_home_authority_and_serves_sse() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority_with_name(dir.path(), Some("events"));

    let unauthorized = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/apps/home/events/stream")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unauthorized.status(), StatusCode::FORBIDDEN);

    let authorized = app
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/apps/home/events/stream")
                .header("x-elastos-home-token", authority.home_token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(authorized.status(), StatusCode::OK);
    assert!(
        authorized
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.starts_with("text/event-stream")),
        "Home event stream should be served as SSE"
    );
    assert_eq!(
        authorized
            .headers()
            .get(axum::http::header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("no-cache, no-transform"),
        "Home SSE must not be cached or transformed by proxies"
    );
    assert_eq!(
        authorized
            .headers()
            .get("x-accel-buffering")
            .and_then(|value| value.to_str().ok()),
        Some("no"),
        "nginx must not buffer realtime Home events"
    );
}

#[cfg(unix)]
async fn open_home_events_stream(app: &axum::Router, token: &str) -> axum::body::BodyDataStream {
    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/apps/home/events/stream")
                .header("x-elastos-home-token", token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    response.into_body().into_data_stream()
}

#[cfg(unix)]
fn plant_inbox_change(data_dir: &std::path::Path, request_id: &str, title: &str) {
    crate::notifications::upsert_external_http_request(
        data_dir,
        request_id,
        "wallet",
        title,
        "Inbox change for the Home event stream.",
        "wallet-price-http-approve:coingecko",
        crate::auth::now_ts(),
    )
    .unwrap();
}

#[cfg(unix)]
async fn collect_home_events_until_inbox_change(
    app: &axum::Router,
    token: &str,
    data_dir: &std::path::Path,
) -> (
    std::sync::Arc<tokio::sync::Mutex<String>>,
    tokio::task::JoinHandle<()>,
) {
    use futures_util::StreamExt as _;
    let mut stream = open_home_events_stream(app, token).await;
    let collected = std::sync::Arc::new(tokio::sync::Mutex::new(String::new()));
    let reader_collected = collected.clone();
    let reader = tokio::spawn(async move {
        while let Some(Ok(bytes)) = stream.next().await {
            reader_collected
                .lock()
                .await
                .push_str(&String::from_utf8_lossy(&bytes));
        }
    });
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    plant_inbox_change(data_dir, "wallet-prices", "Wallet prices request");
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        if collected.lock().await.contains("inbox.changed") {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "Home stream did not start: {}",
            collected.lock().await
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    (collected, reader)
}

#[cfg(unix)]
async fn home_stream_closed_without_later_inbox_change(
    collected: &std::sync::Arc<tokio::sync::Mutex<String>>,
    reader: tokio::task::JoinHandle<()>,
    seen_before: usize,
) -> (String, bool) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
    let ended = loop {
        if reader.is_finished() {
            break true;
        }
        if tokio::time::Instant::now() >= deadline {
            break false;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    let after = collected.lock().await.clone();
    reader.abort();
    let _ = tokio::time::timeout(std::time::Duration::from_secs(1), reader).await;
    (after[seen_before.min(after.len())..].to_string(), ended)
}

#[cfg(unix)]
#[tokio::test]
async fn pre_setup_home_events_accept_device_token() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let context = local_home_launch_token_context(dir.path()).unwrap();
    let token =
        issue_home_launch_token_with_context(dir.path(), HOME_CAPSULE_ID, &context).unwrap();
    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/apps/home/events?wait_ms=0")
                .header("x-elastos-home-token", token)
                .body(Body::empty())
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
        "pre-setup Home events refused a device token: {}",
        String::from_utf8_lossy(&body)
    );
}

#[cfg(unix)]
#[tokio::test]
async fn wallet_sign_in_home_events_accept_live_session() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority(dir.path());
    let grant = ai_provider_wallet_grant(dir.path(), &authority);
    let token =
        issue_home_launch_token_for_auth_grant(dir.path(), HOME_CAPSULE_ID, &grant).unwrap();
    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/apps/home/events?wait_ms=0")
                .header("x-elastos-home-token", token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}

#[cfg(unix)]
#[tokio::test]
async fn home_events_stream_closes_after_sign_out() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority_with_name(dir.path(), Some("events"));
    let (collected, reader) =
        collect_home_events_until_inbox_change(&app, authority.home_token.as_str(), dir.path())
            .await;
    let seen_before = collected.lock().await.len();

    let signed_out = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .method("POST")
                .uri("/api/auth/sessions/sign-out")
                .header("x-elastos-home-token", authority.home_token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(signed_out.status(), StatusCode::OK);
    plant_inbox_change(
        dir.path(),
        "marketplace-directory",
        "Marketplace directory request",
    );

    let (after, ended) =
        home_stream_closed_without_later_inbox_change(&collected, reader, seen_before).await;
    assert!(
        !after.contains("inbox.changed"),
        "signed-out Home stream still sent Inbox changes: {after}"
    );
    assert!(ended, "signed-out Home stream stayed open: {after}");
}

#[cfg(unix)]
#[tokio::test]
async fn home_events_stream_closes_when_passkey_is_revoked() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority_with_name(dir.path(), Some("events"));
    let (collected, reader) =
        collect_home_events_until_inbox_change(&app, authority.home_token.as_str(), dir.path())
            .await;
    let seen_before = collected.lock().await.len();

    let mut auth = crate::auth::load_auth_state(dir.path()).unwrap();
    let now = crate::auth::now_ts();
    for principal in &mut auth.principals {
        if principal.proof_binding_id == authority.proof_binding_id {
            if let Some(passkey) = principal.proof_binding.passkey.as_mut() {
                passkey.revoked_at = Some(now);
            }
        }
    }
    crate::auth::save_auth_state(dir.path(), &auth, None).unwrap();
    plant_inbox_change(
        dir.path(),
        "marketplace-directory",
        "Marketplace directory request",
    );

    let (after, ended) =
        home_stream_closed_without_later_inbox_change(&collected, reader, seen_before).await;
    assert!(
        !after.contains("inbox.changed"),
        "Home stream kept sending after the passkey was revoked: {after}"
    );
    assert!(
        ended,
        "Home stream stayed open after the passkey was revoked: {after}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn idle_home_events_stream_closes_after_sign_out_without_later_write() {
    use futures_util::StreamExt as _;
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority_with_name(dir.path(), Some("events"));
    let mut stream = open_home_events_stream(&app, authority.home_token.as_str()).await;
    let collected = std::sync::Arc::new(tokio::sync::Mutex::new(String::new()));
    let reader_collected = collected.clone();
    let reader = tokio::spawn(async move {
        while let Some(Ok(bytes)) = stream.next().await {
            reader_collected
                .lock()
                .await
                .push_str(&String::from_utf8_lossy(&bytes));
        }
    });
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    let signed_out = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .method("POST")
                .uri("/api/auth/sessions/sign-out")
                .header("x-elastos-home-token", authority.home_token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(signed_out.status(), StatusCode::OK);

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
    let ended = loop {
        if reader.is_finished() {
            break true;
        }
        if tokio::time::Instant::now() >= deadline {
            break false;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    let after = collected.lock().await.clone();
    reader.abort();
    let _ = tokio::time::timeout(std::time::Duration::from_secs(1), reader).await;
    assert!(
        ended,
        "idle signed-out Home stream stayed open without a later write: {after}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn idle_home_events_stream_closes_when_passkey_is_revoked_without_later_write() {
    use futures_util::StreamExt as _;
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority_with_name(dir.path(), Some("events"));
    let mut stream = open_home_events_stream(&app, authority.home_token.as_str()).await;
    let collected = std::sync::Arc::new(tokio::sync::Mutex::new(String::new()));
    let reader_collected = collected.clone();
    let reader = tokio::spawn(async move {
        while let Some(Ok(bytes)) = stream.next().await {
            reader_collected
                .lock()
                .await
                .push_str(&String::from_utf8_lossy(&bytes));
        }
    });
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    let mut auth = crate::auth::load_auth_state(dir.path()).unwrap();
    let now = crate::auth::now_ts();
    for principal in &mut auth.principals {
        if principal.proof_binding_id == authority.proof_binding_id {
            if let Some(passkey) = principal.proof_binding.passkey.as_mut() {
                passkey.revoked_at = Some(now);
            }
        }
    }
    crate::auth::save_auth_state(dir.path(), &auth, None).unwrap();

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
    let ended = loop {
        if reader.is_finished() {
            break true;
        }
        if tokio::time::Instant::now() >= deadline {
            break false;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    let after = collected.lock().await.clone();
    reader.abort();
    let _ = tokio::time::timeout(std::time::Duration::from_secs(1), reader).await;
    assert!(
        ended,
        "idle Home stream stayed open after passkey revoke without a later write: {after}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn home_events_long_poll_refuses_after_sign_out() {
    // A request of another test would end this poll before the sign-out.
    let _mint = super::cli_mint::mint_test_guard().await;
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority_with_name(dir.path(), Some("events"));

    let first = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/apps/home/events?wait_ms=0")
                .header("x-elastos-home-token", authority.home_token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(first.status(), StatusCode::OK);
    let first_body = axum::body::to_bytes(first.into_body(), usize::MAX)
        .await
        .unwrap();
    let first_json: serde_json::Value = serde_json::from_slice(&first_body).unwrap();
    let cursor = first_json["cursor"].as_str().unwrap().to_string();

    let poll_app = app.clone();
    let poll_token = authority.home_token.clone();
    let mut poll = Box::pin(async move {
        poll_app
            .oneshot(
                test_browser_request("localhost:61180", "http://localhost:61180")
                    .uri(format!(
                        "/api/apps/home/events?wait_ms=4000&cursor={cursor}"
                    ))
                    .header("x-elastos-home-token", poll_token.as_str())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap()
    });
    // It waits, and stands still while the person signs out: its own limit
    // cannot end it first.
    let soon = tokio::time::timeout(std::time::Duration::from_millis(200), &mut poll);
    assert!(soon.await.is_err(), "the poll waits");

    let signed_out = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .method("POST")
                .uri("/api/auth/sessions/sign-out")
                .header("x-elastos-home-token", authority.home_token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(signed_out.status(), StatusCode::OK);
    plant_inbox_change(
        dir.path(),
        "marketplace-directory",
        "Marketplace directory request",
    );

    let response = tokio::time::timeout(std::time::Duration::from_secs(3), poll)
        .await
        .expect("long poll finished");
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(
        text.contains("auth session is not active") || text.contains("auth session not found"),
        "signed-out long poll returned {text}"
    );
    assert!(
        !text.contains("inbox.changed"),
        "signed-out long poll delivered Inbox changes: {text}"
    );
}

/// The person's passkey is removed while Home waits for changes. The waiting
/// call answers as signed out, for a passkey and for a wallet session, so Home
/// locks and does not ask again.
#[cfg(unix)]
#[tokio::test]
async fn home_events_long_poll_answers_signed_out_when_the_passkey_is_removed() {
    // A request of another test would end this poll before the passkey is removed.
    let _mint = super::cli_mint::mint_test_guard().await;
    for wallet in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let app = gateway_router(test_state(dir.path()));
        let authority = passkey_authority_with_name(dir.path(), Some("events"));
        let token = if wallet {
            let grant = ai_provider_wallet_grant(dir.path(), &authority);
            issue_home_launch_token_for_auth_grant(dir.path(), HOME_CAPSULE_ID, &grant).unwrap()
        } else {
            authority.home_token.clone()
        };
        let events = |query: String| {
            app.clone().oneshot(
                test_browser_request("localhost:61180", "http://localhost:61180")
                    .uri(format!("/api/apps/home/events?{query}"))
                    .header("x-elastos-home-token", token.as_str())
                    .body(Body::empty())
                    .unwrap(),
            )
        };
        let first = events("wait_ms=0".into()).await.unwrap();
        assert_eq!(first.status(), StatusCode::OK);
        let first = axum::body::to_bytes(first.into_body(), usize::MAX)
            .await
            .unwrap();
        let first: serde_json::Value = serde_json::from_slice(&first).unwrap();
        let cursor = first["cursor"].as_str().unwrap();
        // It waits, and stands still while the passkey is removed: its own
        // limit cannot end it first.
        let mut poll = Box::pin(events(format!("wait_ms=4000&cursor={cursor}")));
        let soon = tokio::time::timeout(std::time::Duration::from_millis(200), &mut poll);
        assert!(soon.await.is_err(), "wallet={wallet}");

        let mut auth = crate::auth::load_auth_state(dir.path()).unwrap();
        for principal in &mut auth.principals {
            if let Some(passkey) = principal.proof_binding.passkey.as_mut() {
                passkey.revoked_at = Some(crate::auth::now_ts());
            }
        }
        crate::auth::save_auth_state(dir.path(), &auth, None).unwrap();

        let response = tokio::time::timeout(std::time::Duration::from_secs(3), poll)
            .await
            .expect("long poll finished")
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "wallet={wallet}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn test_home_summary_and_events_include_browser_wallet_approvals() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let browser_token =
        projection_launch_token_for_authority_context(dir.path(), BROWSER_CAPSULE_ID, &authority);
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
    let app =
        gateway_router(wallet_chain_test_state_with_wallet_provider(dir.path(), provider).await);

    let before = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/apps/home/events?wait_ms=0")
                .header("x-elastos-home-token", authority.home_token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(before.status(), StatusCode::OK);
    let before_body = axum::body::to_bytes(before.into_body(), usize::MAX)
        .await
        .unwrap();
    let before_json: serde_json::Value = serde_json::from_slice(&before_body).unwrap();
    let cursor = before_json["cursor"].as_str().unwrap().to_string();

    let request = app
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
                        "page_url":"https://ela.city/",
                        "origin":"https://ela.city"
                    }}"#
                )))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(request.status(), StatusCode::OK);

    let summary = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/apps/home/summary")
                .header("x-elastos-home-token", authority.home_token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(summary.status(), StatusCode::OK);
    let summary_body = axum::body::to_bytes(summary.into_body(), usize::MAX)
        .await
        .unwrap();
    let summary_json: serde_json::Value = serde_json::from_slice(&summary_body).unwrap();
    assert_eq!(summary_json["notifications"]["attention_count"], 1);
    assert_eq!(
        home_entries_of_kind(&summary_json["notifications"], "wallet_approval_request")[0]["title"],
        "Send transaction"
    );
    assert!(
        home_entries_of_kind(&summary_json["notifications"], "wallet_approval_request")[0]
            .get("requesting_origin")
            .is_none()
    );

    let events = app
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri(format!("/api/apps/home/events?wait_ms=0&cursor={cursor}"))
                .header("x-elastos-home-token", authority.home_token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(events.status(), StatusCode::OK);
    let events_body = axum::body::to_bytes(events.into_body(), usize::MAX)
        .await
        .unwrap();
    let events_json: serde_json::Value = serde_json::from_slice(&events_body).unwrap();
    assert!(events_json["events"]
        .as_array()
        .unwrap()
        .iter()
        .any(|event| { event["kind"] == "wallet.requests.changed" && event["scope"] == "wallet" }));
}

#[cfg(unix)]
#[tokio::test]
async fn test_system_updates_home_background_image() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let admin = passkey_authority_with_name(dir.path(), Some("admin"));
    let guest = passkey_authority_with_name_role(
        dir.path(),
        Some("guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let admin_protection =
        crate::auth::store_test_principal_root_protection(dir.path(), &admin.principal_id);
    let guest_protection =
        crate::auth::store_test_principal_root_protection(dir.path(), &guest.principal_id);

    // The host owns the read; neither opaque-frame provenance nor a System
    // launch token grants it, even though System owns the upload.
    for (origin, token) in [
        ("null", admin.home_token.as_str()),
        ("null", admin.system_token.as_str()),
        ("http://localhost:61180", admin.system_token.as_str()),
    ] {
        let denied = app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", origin)
                    .uri("/api/apps/home/appearance/background-image")
                    .header("x-elastos-home-token", token)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(denied.status(), StatusCode::FORBIDDEN);
    }

    let updated = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/system/appearance/background-image")
                .header("x-elastos-home-token", admin.system_token.clone())
                .header(CONTENT_TYPE, "image/png")
                .body(Body::from("admin-image"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(updated.status(), StatusCode::OK);
    let updated_body = axum::body::to_bytes(updated.into_body(), usize::MAX)
        .await
        .unwrap();
    let updated_payload: serde_json::Value = serde_json::from_slice(&updated_body).unwrap();
    let background_url = updated_payload["background_image_url"]
        .as_str()
        .expect("background url");
    assert!(
        background_url.starts_with("/api/apps/home/appearance/background-image?scope="),
        "{background_url}"
    );
    assert!(background_url.contains("&v="), "{background_url}");

    let summary = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/apps/home/summary")
                .header("x-elastos-home-token", admin.home_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(summary.status(), StatusCode::OK);
    let summary_body = axum::body::to_bytes(summary.into_body(), usize::MAX)
        .await
        .unwrap();
    let summary_payload: serde_json::Value = serde_json::from_slice(&summary_body).unwrap();
    assert_eq!(
        summary_payload["appearance"]["background_image_url"],
        updated_payload["background_image_url"]
    );
    assert_eq!(
        summary_payload["appearance"]["background_overlay_enabled"],
        serde_json::Value::Bool(false)
    );
    assert_eq!(
        summary_payload["appearance"]["background_overlay_opacity"],
        serde_json::json!(HOME_BACKGROUND_OVERLAY_OPACITY_DEFAULT)
    );

    let overlay = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/system/appearance/background-overlay")
                .header("x-elastos-home-token", admin.system_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"enabled":true,"opacity":0.42}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(overlay.status(), StatusCode::OK);
    let overlay_body = axum::body::to_bytes(overlay.into_body(), usize::MAX)
        .await
        .unwrap();
    let overlay_payload: serde_json::Value = serde_json::from_slice(&overlay_body).unwrap();
    assert_eq!(
        overlay_payload["background_overlay_enabled"],
        serde_json::Value::Bool(true)
    );
    assert_eq!(
        overlay_payload["background_overlay_opacity"],
        serde_json::json!(0.42)
    );

    let guest_summary = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/apps/home/summary")
                .header("x-elastos-home-token", guest.home_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(guest_summary.status(), StatusCode::OK);
    let guest_summary_body = axum::body::to_bytes(guest_summary.into_body(), usize::MAX)
        .await
        .unwrap();
    let guest_summary_payload: serde_json::Value =
        serde_json::from_slice(&guest_summary_body).unwrap();
    assert!(guest_summary_payload["appearance"]["background_image_url"].is_null());
    assert_eq!(
        guest_summary_payload["appearance"]["background_overlay_enabled"],
        serde_json::Value::Bool(false)
    );

    let guest_updated = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/system/appearance/background-image")
                .header("x-elastos-home-token", guest.system_token.clone())
                .header(CONTENT_TYPE, "image/jpeg")
                .body(Body::from("guest-image"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(guest_updated.status(), StatusCode::OK);

    let image = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/apps/home/appearance/background-image")
                .header("x-elastos-home-token", admin.home_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(image.status(), StatusCode::OK);
    assert_eq!(
        image
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("image/png")
    );
    // These response headers are separate from the authenticated host handoff.
    assert_eq!(
        image.headers()["cross-origin-resource-policy"],
        "cross-origin"
    );
    assert_eq!(image.headers()["x-content-type-options"], "nosniff");
    let image_body = axum::body::to_bytes(image.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(&image_body[..], b"admin-image");

    let guest_image = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/apps/home/appearance/background-image")
                .header("x-elastos-home-token", guest.home_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(guest_image.status(), StatusCode::OK);
    assert_eq!(
        guest_image
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("image/jpeg")
    );
    assert_eq!(
        guest_image.headers()["cross-origin-resource-policy"],
        "cross-origin"
    );
    assert_eq!(guest_image.headers()["x-content-type-options"], "nosniff");
    let guest_image_body = axum::body::to_bytes(guest_image.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(&guest_image_body[..], b"guest-image");

    let admin_path = elastos_common::localhost::rooted_localhost_fs_path(
        dir.path(),
        &format!(
            "{}/.AppData/ElastOS/Home/Appearance/background-image.png",
            admin_protection.localhost_root
        ),
    )
    .unwrap();
    let admin_stored = std::fs::read_to_string(&admin_path).unwrap();
    assert!(!admin_stored.contains("admin-image"));
    assert!(admin_stored.contains("elastos.principal-root.object/v1"));
    assert!(admin_stored.contains(&admin_protection.localhost_root));

    let guest_path = elastos_common::localhost::rooted_localhost_fs_path(
        dir.path(),
        &format!(
            "{}/.AppData/ElastOS/Home/Appearance/background-image.jpg",
            guest_protection.localhost_root
        ),
    )
    .unwrap();
    let guest_stored = std::fs::read_to_string(&guest_path).unwrap();
    assert!(!guest_stored.contains("guest-image"));
    assert!(guest_stored.contains("elastos.principal-root.object/v1"));
    assert!(guest_stored.contains(&guest_protection.localhost_root));

    let oversized = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/system/appearance/background-image")
                .header("x-elastos-home-token", admin.system_token.clone())
                .header(CONTENT_TYPE, "image/png")
                .body(Body::from(vec![0_u8; HOME_BACKGROUND_IMAGE_MAX_BYTES + 1]))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(oversized.status(), StatusCode::BAD_REQUEST);
    let oversized_body = axum::body::to_bytes(oversized.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(
        std::str::from_utf8(&oversized_body).unwrap(),
        "background image is larger than 5 MB"
    );

    let reset = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("DELETE")
                .uri("/api/apps/system/appearance/background-image")
                .header("x-elastos-home-token", admin.system_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reset.status(), StatusCode::OK);
    let reset_body = axum::body::to_bytes(reset.into_body(), usize::MAX)
        .await
        .unwrap();
    let reset_payload: serde_json::Value = serde_json::from_slice(&reset_body).unwrap();
    assert!(reset_payload["background_image_url"].is_null());

    let missing_image = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/apps/home/appearance/background-image")
                .header("x-elastos-home-token", admin.home_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(missing_image.status(), StatusCode::NOT_FOUND);

    let guest_image_after_admin_reset = app
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/apps/home/appearance/background-image")
                .header("x-elastos-home-token", guest.home_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(guest_image_after_admin_reset.status(), StatusCode::OK);
}

#[cfg(unix)]
#[tokio::test]
async fn test_home_runtime_ensure_reuses_running_runtime() {
    let dir = tempfile::tempdir().unwrap();
    // A source Home starts again only through the named dev_mode opt-in.
    std::fs::write(dir.path().join("config.toml"), "dev_mode = true\n").unwrap();
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let _runtime = start_fake_runtime(dir.path(), bus, "home-peer").await;

    let app = gateway_router(test_state(dir.path()));
    let resp = app
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .method("POST")
                .uri("/api/apps/home/runtime/ensure")
                .header("x-elastos-home-token", home_app_token(dir.path()))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["running"], true);
    assert_eq!(payload["version"], env!("ELASTOS_VERSION"));
    assert!(payload["note"].is_null());
    assert_eq!(payload["running_capsules"], json!([]));
}
#[cfg(unix)]
#[tokio::test]
async fn test_system_summary_reports_identity_and_app_id() {
    let dir = tempfile::tempdir().unwrap();

    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority_with_name(dir.path(), Some("owner"));
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/apps/system/summary")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    let resp = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/system/summary")
                .header("x-elastos-home-token", authority.system_token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(payload["identity"]["profile"].is_null());
    assert_eq!(payload["identity"]["profile_setup_display_name"], "owner");
    assert!(payload["identity"]["device_did"].is_string());
    assert_eq!(payload["home"]["id"], "home");
    assert_eq!(payload["home"]["route"], "/home/");
    assert_eq!(payload["app"]["id"], "system");
    assert_eq!(payload["app"]["route"], "/apps/system/");
    assert_eq!(payload["runtime"]["running"], false);
    assert_eq!(payload["runtime"]["version"], env!("ELASTOS_VERSION"));
    assert_eq!(payload["source"]["configured"], false);
    assert_eq!(payload["source"]["channel"], "not configured");
    assert_eq!(payload["source"]["installed_version"], "unknown");
    assert_eq!(
        payload["source"]["runtime_version"],
        env!("ELASTOS_VERSION")
    );
    assert_eq!(payload["source"]["update_checks_allowed"], false);
    assert!(payload["source"]["update_policy"]
        .as_str()
        .unwrap()
        .contains("No trusted source configured"));
    assert!(payload.get("storage").is_none());
    assert!(payload.get("webspace").is_none());
    assert!(payload.get("instance").is_none());
    assert_eq!(payload["runtime_log"]["available"], false);
}

/// The published System reloads its window when this answer names the new
/// version. Until no second start can follow, it gets a temporary answer.
#[cfg(unix)]
#[tokio::test]
async fn system_summary_waits_for_the_end_of_an_update() {
    use crate::update_controller::set_home_update_unsettled_for_test;

    // Isolate the process-wide restart slot from the test runner.
    const CHILD: &str = "ELASTOS_TEST_SUMMARY_UNSETTLED";
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                std::thread::current().name().unwrap(),
                "--nocapture",
            ])
            .env(CHILD, "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority_with_name(dir.path(), Some("owner"));
    let ask = async |uri: &'static str| {
        let request = test_browser_request("localhost:61180", "null")
            .uri(uri)
            .header("x-elastos-home-token", authority.system_token.as_str())
            .body(Body::empty())
            .unwrap();
        app.clone().oneshot(request).await.unwrap()
    };
    let summary = "/api/apps/system/summary";
    assert_eq!(ask(summary).await.status(), StatusCode::OK);

    set_home_update_unsettled_for_test(Some(dir.path()));
    let held = ask(summary).await;
    assert_eq!(held.status(), StatusCode::SERVICE_UNAVAILABLE);
    // The page's own retry reads this status from its opaque frame.
    assert_eq!(held.headers()["access-control-allow-origin"], "null");
    let sentence = axum::body::to_bytes(held.into_body(), usize::MAX)
        .await
        .unwrap();
    let sentence = std::str::from_utf8(&sentence).unwrap();
    assert!(!sentence.is_empty());
    assert!(
        include_str!("../../../../../../capsules/system/browser/system.js")
            .contains(&format!("error.detail === \"{sentence}\"")),
        "System does not know the sentence {sentence:?}"
    );
    // Another app is refused as ever; the hold is System's.
    let other = test_browser_request("localhost:61180", "null")
        .uri(summary)
        .header("x-elastos-home-token", authority.people_token.as_str())
        .body(Body::empty())
        .unwrap();
    let other = app.clone().oneshot(other).await.unwrap().status();
    assert!(other.is_client_error(), "{other}");
    // An open Home page shows its Reload bar only for a version named here.
    let version = async || {
        let request = test_browser_request("localhost:61180", "http://localhost:61180")
            .uri("/api/apps/home/summary")
            .header("x-elastos-home-token", authority.home_token.as_str())
            .body(Body::empty())
            .unwrap();
        let answer = app.clone().oneshot(request).await.unwrap();
        assert_eq!(answer.status(), StatusCode::OK);
        let body = axum::body::to_bytes(answer.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["authority"]["signed_in"], true);
        body["runtime"]["version"].clone()
    };
    assert!(version().await.is_null());
    // The update controller proves this Home ready through its control address.
    let control = crate::api::gateway_local_control::start_gateway_local_control(
        dir.path(),
        std::sync::Arc::new(elastos_runtime::provider::ProviderRegistry::new()),
    )
    .await
    .unwrap();
    let coords: serde_json::Value = serde_json::from_slice(
        &std::fs::read(crate::runtime_control::gateway_runtime_coord_path(
            dir.path(),
        ))
        .unwrap(),
    )
    .unwrap();
    let health = format!("{}/api/health", coords["api_url"].as_str().unwrap());
    assert!(reqwest::get(health).await.unwrap().status().is_success());
    control.shutdown().await.unwrap();

    set_home_update_unsettled_for_test(None);
    assert_eq!(ask(summary).await.status(), StatusCode::OK);
    assert_eq!(version().await, env!("ELASTOS_VERSION"));
}

#[cfg(unix)]
#[tokio::test]
async fn test_system_summary_reports_trusted_source_update_policy() {
    let dir = tempfile::tempdir().unwrap();
    save_trusted_sources(
        dir.path(),
        &TrustedSourcesConfig {
            schema: "elastos.trusted-sources/v1".to_string(),
            default_source: "seed-node-linux".to_string(),
            sources: vec![TrustedSource {
                name: "seed-node-linux".to_string(),
                publisher_dids: vec!["did:key:seedpublisher".to_string()],
                channel: "canary".to_string(),
                discovery_uri: "elastos://source/did:key:seedpublisher/canary".to_string(),
                connect_ticket: "secret-ticket-must-not-render".to_string(),
                gateways: vec!["https://seed.example".to_string()],
                install_path: "/opt/elastos/bin/elastos".to_string(),
                installed_version: "0.5.0-dev".to_string(),
                head_cid: "bafyseedhead".to_string(),
                publisher_node_id: "seed-node-peer-id".to_string(),
                ipns_name: "k51seed".to_string(),
            }],
        },
    )
    .unwrap();

    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority_with_name(dir.path(), Some("owner"));
    let resp = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/system/summary")
                .header("x-elastos-home-token", authority.system_token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["source"]["configured"], true);
    assert_eq!(payload["source"]["name"], "seed-node-linux");
    assert_eq!(payload["source"]["channel"], "canary");
    assert_eq!(payload["source"]["installed_version"], "0.5.0-dev");
    assert_eq!(
        payload["source"]["runtime_version"],
        env!("ELASTOS_VERSION")
    );
    assert_eq!(payload["source"]["source_peer"], "seed-node-peer-id");
    assert!(payload["source"]["transport"]
        .as_str()
        .unwrap()
        .contains("Carrier-first trusted source"));
    assert!(!serde_json::to_string(&payload["source"])
        .unwrap()
        .contains("secret-ticket-must-not-render"));
    if env!("ELASTOS_VERSION").contains("dev") {
        assert_eq!(payload["source"]["mode"], "development");
        assert_eq!(payload["source"]["update_checks_allowed"], false);
    } else {
        assert_eq!(payload["source"]["mode"], "review");
        assert_eq!(payload["source"]["update_checks_allowed"], true);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn test_system_guest_registration_requires_admin_passkey() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let local_context = local_home_launch_token_context(dir.path()).unwrap();
    let local_system_token =
        sign_direct_launch_for_test(dir.path(), SYSTEM_CAPSULE_ID, &local_context);
    let authority = passkey_authority(dir.path());
    let guest = passkey_authority_with_name_role(
        dir.path(),
        Some("guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );

    let denied = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/system/access/guest-registration")
                .header("x-elastos-home-token", local_system_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"enabled":true}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);

    let guest_denied = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/system/access/guest-registration")
                .header("x-elastos-home-token", guest.system_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"enabled":true}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(guest_denied.status(), StatusCode::FORBIDDEN);

    let approval = step_up_token_for_app_context(
        dir.path(),
        SYSTEM_CAPSULE_ID,
        &authority.system_token,
        "auth.account.guest-registration",
        &json!({"enabled": true}),
    );
    let enabled = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/system/access/guest-registration")
                .header("x-elastos-home-token", authority.system_token.clone())
                .header("x-elastos-step-up-token", approval)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"enabled":true}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(enabled.status(), StatusCode::OK);
    let body = axum::body::to_bytes(enabled.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["role"], "admin");
    assert_eq!(payload["guest_registration_enabled"], true);

    let summary = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/system/summary")
                .header("x-elastos-home-token", authority.system_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(summary.status(), StatusCode::OK);
    let body = axum::body::to_bytes(summary.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["access"]["role"], "admin");
    assert_eq!(payload["access"]["guest_registration_enabled"], true);
    assert!(payload["access"]["localhost_root"]
        .as_str()
        .unwrap()
        .starts_with("localhost://Users/"));
}

#[cfg(unix)]
#[tokio::test]
async fn system_community_membership_is_home_wide_and_requires_current_owner_authority() {
    let dir = tempfile::tempdir().unwrap();
    let local_context = local_home_launch_token_context(dir.path()).unwrap();
    let local_token = sign_direct_launch_for_test(dir.path(), SYSTEM_CAPSULE_ID, &local_context);
    let authority = passkey_authority_with_profile(dir.path(), "owner");
    let port = crate::collaboration_product::test_chat_product_port(
        dir.path(),
        "membership-network",
        "community",
    );
    let mut state = test_state(dir.path());
    state.collaboration_chat_product_port = Some(port.clone());
    let app = gateway_router(state);
    port.set_community_recovery(crate::collaboration_carrier::CommunityRecoveryView {
        reason: Some("bootstrap join timed out"),
        ..Default::default()
    });
    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/system/community")
                .header("x-elastos-home-token", &authority.system_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let summary: serde_json::Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(summary["detail"], port.community_status()["detail"]);
    assert!(summary["detail"].as_str().unwrap().contains("Reconnecting"));
    let marker = dir
        .path()
        .join("collaboration-community-membership-v1.json");
    // An active System grant with wallet sign-in reaches the admin passkey check.
    // The device grant is refused as well. Index 0 stays the wallet token.
    let wallet = ai_provider_wallet_grant(dir.path(), &authority);
    let mut denied_tokens = vec![
        issue_home_launch_token_for_auth_grant(dir.path(), SYSTEM_CAPSULE_ID, &wallet).unwrap(),
        local_token,
        projection_launch_token_for_authority_context(dir.path(), PEOPLE_CAPSULE_ID, &authority),
    ];
    for index in 0..3 {
        let guest = passkey_authority_with_profile_role_credential(
            dir.path(),
            &format!("Guest {index}"),
            crate::auth::RuntimePrincipalRole::Guest,
            &format!("membership-guest-{index}"),
        );
        denied_tokens.push(guest.system_token);
    }
    for (index, token) in denied_tokens.into_iter().enumerate() {
        let response = app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .method("POST")
                    .uri("/api/apps/system/community")
                    .header("x-elastos-home-token", token)
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"joined":false}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        if index == 0 {
            let body = axum::body::to_bytes(response.into_body(), 256)
                .await
                .unwrap();
            assert_eq!(body, "Sign in with your passkey to do this.");
        }
        assert!(port.community_membership().joined());
        assert!(!marker.exists());
    }
    for joined in [false, true] {
        let response = app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .method("POST")
                    .uri("/api/apps/system/community")
                    .header("x-elastos-home-token", &authority.system_token)
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        serde_json::json!({"joined": joined}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let result: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(result["joined"], joined);
        assert_eq!(port.community_membership().joined(), joined);
    }
    let before = std::fs::read(&marker).unwrap();
    let mut principal =
        crate::auth::load_principal_for_proof_binding(dir.path(), &authority.proof_binding_id)
            .unwrap();
    principal.role = crate::auth::RuntimePrincipalRole::Guest;
    let mut auth = crate::auth::load_auth_state(dir.path()).unwrap();
    let current = auth
        .principals
        .iter_mut()
        .find(|entry| entry.principal_id == principal.principal_id)
        .unwrap();
    *current = principal;
    crate::auth::save_auth_state(dir.path(), &auth, None).unwrap();
    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/system/community")
                .header("x-elastos-home-token", authority.system_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"joined":false}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        response.status(),
        StatusCode::FORBIDDEN,
        "an earlier owner token cannot retain a removed admin role"
    );
    assert_eq!(std::fs::read(marker).unwrap(), before);
}

#[test]
fn system_runtime_activity_filters_attach_noise() {
    use elastos_runtime::primitives::audit::AuditEvent;

    let events = vec![
        AuditEvent::RuntimeStart {
            timestamp: elastos_common::SecureTimestamp::at(10),
            version: "0.1.2-dev".to_string(),
        },
        AuditEvent::SessionCreated {
            timestamp: elastos_common::SecureTimestamp::at(11),
            session_id: "s1".to_string(),
            session_type: "shell".to_string(),
            vm_id: None,
        },
        AuditEvent::PolicyProposal {
            timestamp: elastos_common::SecureTimestamp::at(12),
            request_id: "req-1".to_string(),
            recommended_outcome: "grant".to_string(),
            confidence: 0.9,
            rationale: "noise".to_string(),
        },
        AuditEvent::SecurityWarning {
            timestamp: elastos_common::SecureTimestamp::at(13),
            warning_type: "provider_offline".to_string(),
            details: "localhost-provider missing".to_string(),
        },
        AuditEvent::CapabilityDenied {
            timestamp: elastos_common::SecureTimestamp::at(14),
            request_id: "req-2".to_string(),
            session_id: "s2".to_string(),
            reason: "denied by shell".to_string(),
        },
    ];

    let summaries = system_runtime_activity_summaries(events);
    let rendered = summaries
        .iter()
        .map(|event| event.summary.as_str())
        .collect::<Vec<_>>();

    assert_eq!(
        rendered,
        vec![
            "Capability denied — denied by shell",
            "Security warning — provider_offline: localhost-provider missing",
            "Runtime started (0.1.2-dev)",
        ]
    );
}
#[cfg(unix)]
#[tokio::test]
async fn test_removed_system_identity_mutations_cannot_succeed_or_mutate_state() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority(dir.path());
    let before = file_snapshot(dir.path());

    for uri in [
        "/api/apps/system/identity/handle",
        "/api/apps/system/identity/profile-card",
    ] {
        let unsigned = app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .method("POST")
                    .uri(uri)
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"display_name":"owner"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unsigned.status(), StatusCode::FORBIDDEN, "{uri}");
        let response = app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .method("POST")
                    .uri(uri)
                    .header("x-elastos-home-token", &authority.system_token)
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"display_name":"owner"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_ne!(response.status(), StatusCode::OK, "{uri}");
        assert!(
            matches!(
                response.status(),
                StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED
            ),
            "{uri}: {}",
            response.status()
        );
    }
    assert_eq!(file_snapshot(dir.path()), before);
    assert!(
        crate::collaboration_profile_authority::load_profile_authority(
            dir.path(),
            &authority.principal_id,
            &crate::auth::principal_localhost_root(&authority.principal_id),
        )
        .unwrap()
        .is_none()
    );
}

#[cfg(unix)]
#[tokio::test]
async fn test_people_profile_update_rejects_proofless_launch_token() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));

    let update = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/apps/people/profile")
                .header(HOST, "localhost:61180")
                .header("origin", "null")
                .header("x-elastos-home-token", people_app_token(dir.path()))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"display_name":"owner"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(update.status(), StatusCode::FORBIDDEN);
    let body = axum::body::to_bytes(update.into_body(), usize::MAX)
        .await
        .unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(text.contains("proof-bound passkey session required"));
    assert!(elastos_identity::load_nickname(dir.path())
        .unwrap()
        .is_none());
}

#[cfg(unix)]
#[tokio::test]
async fn test_people_profile_update_creates_signed_profile_under_passkey_principal_authority() {
    let dir = tempfile::tempdir().unwrap();
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let _runtime = start_fake_runtime(dir.path(), bus, "principal-handle-peer").await;
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority_with_name(dir.path(), Some("Owner"));
    crate::auth::store_test_principal_root_protection(dir.path(), &authority.principal_id);

    let summary = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/apps/system/summary")
                .header(HOST, "localhost:61180")
                .header("origin", "null")
                .header("x-elastos-home-token", authority.system_token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(summary.status(), StatusCode::OK);
    let body = axum::body::to_bytes(summary.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["identity"]["profile_setup_display_name"], "Owner");
    assert!(payload["identity"]["profile"].is_null());
    assert_eq!(
        payload["identity"]["profile_readiness"],
        serde_json::json!({
            "schema": "elastos.profile.readiness/v1",
            "status": "setup_required",
        })
    );

    let update = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/apps/people/profile")
                .header(HOST, "localhost:61180")
                .header("origin", "null")
                .header("x-elastos-home-token", authority.people_token.as_str())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"display_name":"Owner Admin"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(update.status(), StatusCode::OK);
    let body = axum::body::to_bytes(update.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["profile"]["schema"], "elastos.profile-summary/v1");
    assert_eq!(payload["profile"]["display_name"], "Owner Admin");
    assert_eq!(payload["profile_readiness"]["status"], "ready");
    assert!(payload["profile"]["handle"].is_null());
    assert!(payload["profile"].get("profile_did").is_none());
    assert!(payload["profile"].get("previous_profile_sha256").is_none());
    assert!(payload["profile"].get("revision").is_none());
    assert!(payload["profile"].get("updated_at").is_none());
    assert!(payload["profile"].get("signature").is_none());
    assert!(payload["profile"].get("signer_did").is_none());
    assert!(payload["profile"].get("collaboration_endpoint").is_none());
    assert!(payload["profile"].get("collaboration_signers").is_none());
    assert!(elastos_identity::load_nickname(dir.path())
        .unwrap()
        .is_none());
    let principal =
        crate::auth::load_principal_for_proof_binding(dir.path(), &authority.proof_binding_id)
            .unwrap();
    assert_eq!(principal.display_name, "Owner");

    let summary = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/apps/system/summary")
                .header(HOST, "localhost:61180")
                .header("origin", "null")
                .header("x-elastos-home-token", authority.system_token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(summary.status(), StatusCode::OK);
    let body = axum::body::to_bytes(summary.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        payload["identity"]["profile"]["display_name"],
        "Owner Admin"
    );
    assert_eq!(payload["identity"]["profile_readiness"]["status"], "ready");
    assert!(payload["identity"]["profile_setup_display_name"].is_null());
    assert!(payload["identity"]["profile"].get("signature").is_none());
    assert!(payload["identity"]["profile"].get("signer_did").is_none());
    assert!(payload["identity"]["profile"]
        .get("collaboration_endpoint")
        .is_none());
    assert!(payload["identity"]["profile"]
        .get("collaboration_signers")
        .is_none());

    let chat_launch = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/apps/home/launch")
                .header(HOST, "localhost:61180")
                .header("origin", "http://localhost:61180")
                .header("sec-fetch-site", "same-origin")
                .header("referer", "http://localhost:61180/home/")
                .header("x-elastos-home-token", authority.home_token.as_str())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"target":"chat-room"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(chat_launch.status(), StatusCode::OK);
    let body = axum::body::to_bytes(chat_launch.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let chat_token = launch_token_from_route(payload["route"].as_str().unwrap()).unwrap();

    let chat_session = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/apps/chat-room/session/start")
                .header(HOST, "localhost:61180")
                .header("origin", "null")
                .header("x-elastos-home-token", chat_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(chat_session.status(), StatusCode::OK);
    let body = axum::body::to_bytes(chat_session.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["display_name"], "Owner Admin");

    let restarted_app = gateway_router(test_state(dir.path()));
    let (status, payload) = home_test_get_json(
        &restarted_app,
        "/api/apps/home/summary",
        &authority.home_token,
        "http://localhost:61180",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(payload["identity"]["profile_readiness"]["status"], "ready");
    assert_eq!(
        payload["identity"]["profile"]["display_name"],
        "Owner Admin"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn test_people_profile_update_uses_people_launch_token() {
    let dir = tempfile::tempdir().unwrap();
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let _runtime = start_fake_runtime(dir.path(), bus, "people-profile-peer").await;
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority_with_name(dir.path(), Some("Owner"));
    crate::auth::store_test_principal_root_protection(dir.path(), &authority.principal_id);

    let update = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/apps/people/profile")
                .header(HOST, "localhost:61180")
                .header("origin", "null")
                .header("x-elastos-home-token", authority.people_token.as_str())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"display_name":"People Name"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(update.status(), StatusCode::OK);
    let body = axum::body::to_bytes(update.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["profile"]["display_name"], "People Name");

    let summary = app
        .oneshot(
            Request::builder()
                .uri("/api/apps/home/summary")
                .header(HOST, "localhost:61180")
                .header("origin", "http://localhost:61180")
                .header("sec-fetch-site", "same-origin")
                .header("referer", "http://localhost:61180/home/")
                .header("x-elastos-home-token", authority.home_token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(summary.status(), StatusCode::OK);
    let body = axum::body::to_bytes(summary.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        payload["identity"]["profile"]["display_name"],
        "People Name"
    );
}
#[cfg(unix)]
#[tokio::test]
async fn test_home_and_people_summary_without_profile_are_side_effect_free() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority_with_name(dir.path(), Some("Alex"));
    let localhost_root = crate::auth::principal_localhost_root(&authority.principal_id);
    let profile_path =
        crate::collaboration_profile_authority::profile_authority_path(dir.path(), &localhost_root)
            .unwrap();
    let before = file_snapshot(dir.path());
    let before_identity: BTreeMap<_, _> = before
        .iter()
        .filter(|(path, _)| path.starts_with("identity/"))
        .map(|(path, bytes)| (path.clone(), bytes.clone()))
        .collect();

    let (home_status, home_payload) = home_test_get_json(
        &app,
        "/api/apps/home/summary",
        &authority.home_token,
        "http://localhost:61180",
    )
    .await;
    assert_eq!(home_status, StatusCode::OK);
    assert!(home_payload["identity"]["profile"].is_null());
    assert_eq!(
        home_payload["identity"]["profile_readiness"]["status"],
        "setup_required"
    );
    assert_eq!(
        home_payload["identity"]["profile_setup_display_name"],
        "Alex"
    );

    let (people_status, people_payload) = home_test_get_json(
        &app,
        "/api/apps/people/summary",
        &authority.people_token,
        "null",
    )
    .await;
    assert_eq!(people_status, StatusCode::OK);
    assert!(people_payload["identity"]["profile"].is_null());
    assert_eq!(
        people_payload["identity"]["profile_readiness"]["status"],
        "setup_required"
    );
    assert_eq!(
        people_payload["identity"]["profile_setup_display_name"],
        "Alex"
    );

    let after = file_snapshot(dir.path());
    let after_identity: BTreeMap<_, _> = after
        .iter()
        .filter(|(path, _)| path.starts_with("identity/"))
        .map(|(path, bytes)| (path.clone(), bytes.clone()))
        .collect();

    assert_eq!(after, before);
    assert_eq!(after_identity, before_identity);
    assert!(!profile_path.exists());
    assert!(!profile_path.parent().unwrap().exists());
}

#[cfg(unix)]
#[tokio::test]
async fn invalid_profile_projects_unavailable_without_mutating_or_claiming_setup() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority_with_name(dir.path(), Some("Alex"));
    let principal =
        crate::auth::load_principal_for_proof_binding(dir.path(), &authority.proof_binding_id)
            .unwrap();
    crate::auth::store_test_principal_root_protection(dir.path(), &principal.principal_id);
    let object_uri = crate::collaboration_profile_authority::profile_authority_object_uri(
        &principal.localhost_root,
    );
    let profile_path = crate::collaboration_profile_authority::profile_authority_path(
        dir.path(),
        &principal.localhost_root,
    )
    .unwrap();
    crate::auth::write_protected_principal_root_object(
        dir.path(),
        &principal.principal_id,
        &principal.localhost_root,
        &object_uri,
        &profile_path,
        b"invalid profile authority",
    )
    .unwrap();
    let before = file_snapshot(dir.path());

    for (path, token, origin) in [
        (
            "/api/apps/home/summary",
            authority.home_token.as_str(),
            "http://localhost:61180",
        ),
        (
            "/api/apps/people/summary",
            authority.people_token.as_str(),
            "null",
        ),
    ] {
        let (status, payload) = home_test_get_json(&app, path, token, origin).await;
        assert_eq!(status, StatusCode::OK, "{path}");
        assert_eq!(
            payload["identity"]["profile_readiness"],
            serde_json::json!({
                "schema": "elastos.profile.readiness/v1",
                "status": "unavailable",
            }),
            "{path}"
        );
        assert!(payload["identity"]["profile"].is_null(), "{path}");
        assert!(
            payload["identity"]["profile_setup_display_name"].is_null(),
            "{path}"
        );
    }

    assert_eq!(file_snapshot(dir.path()), before);
}

#[cfg(unix)]
#[tokio::test]
async fn authenticated_home_people_inbox_and_realtime_reads_are_observationally_pure() {
    const NETWORK: &str = "gateway-read-purity";
    let now = crate::auth::now_ts();
    let dir = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let authority = passkey_authority_with_profile(dir.path(), "Local Profile");
    let inbox_token = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &authority);
    let localhost_root = crate::auth::principal_localhost_root(&authority.principal_id);
    let local_profile = crate::collaboration_profile_authority::load_profile_authority(
        dir.path(),
        &authority.principal_id,
        &localhost_root,
    )
    .unwrap()
    .unwrap();
    let local_seed: [u8; 32] = std::fs::read(dir.path().join("identity/device.key"))
        .unwrap()
        .try_into()
        .unwrap();
    let (local_device_key, local_device_did) = elastos_identity::derive_did(&local_seed);
    let local_device_key = SigningKey::from_bytes(&local_device_key.to_bytes());

    let (trusted_key, _) = generate_keypair();
    let network_profile = configured_discovery_network_profile_for_test(&trusted_key, NETWORK);
    let discovery_service =
        crate::collaboration_discovery_runtime::CollaborationDiscoveryService::new(
            SigningKey::from_bytes(&local_device_key.to_bytes()),
            network_profile.clone(),
            Arc::new(elastos_runtime::provider::ProviderRegistry::new()),
        )
        .await
        .unwrap();
    let store = crate::collaboration_contact_store::CollaborationContactStore::new(
        dir.path(),
        &authority.principal_id,
        &localhost_root,
        network_profile,
        &local_profile,
        &local_device_did,
    )
    .unwrap();
    let local_advertisement = signed_discovery_message_for_test(
        &local_device_key,
        &local_profile.document().profile_did,
        TestCollaborationMessageScope {
            network_id: NETWORK,
            conversation_id: crate::collaboration_discovery::COLLABORATION_DISCOVERY_DIRECTORY_ID,
        },
        elastos_common::collaboration_protocol::CollaborationRecipient {
            kind: elastos_common::collaboration_protocol::CollaborationRecipientKind::Conversation,
            id: crate::collaboration_discovery::COLLABORATION_DISCOVERY_DIRECTORY_ID.to_string(),
        },
        crate::collaboration_discovery::COLLABORATION_DISCOVERY_ADVERTISEMENT_PAYLOAD_TYPE,
        serde_json::to_value(
            crate::collaboration_discovery::CollaborationDiscoveryAdvertisementPayload {
                signed_profile: local_profile.signed_envelope().clone(),
            },
        )
        .unwrap(),
        now..now + crate::collaboration_discovery::COLLABORATION_DISCOVERY_ADVERTISEMENT_TTL_SECS,
    );
    store
        .store_local_advertisement(&local_advertisement, now)
        .unwrap();

    let (remote_device_key, _) = generate_keypair();
    let remote_device_key = SigningKey::from_bytes(&remote_device_key.to_bytes());
    let remote_device_did = crate::crypto::encode_signing_key_did(&remote_device_key);
    let (remote_profile_key, _) = generate_keypair();
    let remote_profile = crate::collaboration_profile_authority::signed_profile_document_for_test(
        &SigningKey::from_bytes(&remote_profile_key.to_bytes()),
        "Remote Profile",
        Some("remote"),
        1,
        None,
        now,
        vec![remote_device_did],
    )
    .unwrap();
    let request = signed_discovery_message_for_test(
        &remote_device_key,
        &remote_profile.document().profile_did,
        TestCollaborationMessageScope {
            network_id: NETWORK,
            conversation_id: crate::collaboration_discovery::COLLABORATION_DISCOVERY_CONTACT_ID,
        },
        elastos_common::collaboration_protocol::CollaborationRecipient {
            kind: elastos_common::collaboration_protocol::CollaborationRecipientKind::Profile,
            id: local_profile.document().profile_did.clone(),
        },
        crate::collaboration_discovery::COLLABORATION_DISCOVERY_CONTACT_REQUEST_PAYLOAD_TYPE,
        serde_json::to_value(
            crate::collaboration_discovery::CollaborationContactRequestPayload {
                advertisement_envelope_sha256:
                    elastos_common::collaboration_protocol::collaboration_message_envelope_sha256(
                        &local_advertisement,
                    ),
                signed_profile: remote_profile.signed_envelope().clone(),
            },
        )
        .unwrap(),
        (now + 1)
            ..(now
                + 1
                + crate::collaboration_discovery::COLLABORATION_DISCOVERY_CONTACT_REQUEST_TTL_SECS),
    );
    store
        .record_incoming_contact_request(&request, now + 1)
        .unwrap();

    // This released Services-only object is inert evidence until an explicit
    // authenticated launch owns its one-time rename.
    write_home_principal_object_json_for_authority(
        dir.path(),
        &authority,
        "people-contacts.json",
        json!({
            "schema": "elastos.people.contacts-state/v1",
            "principal_id": authority.principal_id,
            "localhost_root": localhost_root,
            "updated_at": 10,
            "contacts": {}
        }),
    );

    let mut state = test_state(dir.path());
    state.collaboration_discovery_service = Some(discovery_service.clone());
    let app = gateway_router(state);
    let legacy_uri = format!(
        "{}/.AppData/ElastOS/Home/people-contacts.json",
        crate::auth::principal_localhost_root(&authority.principal_id)
    );
    let current_uri = format!(
        "{}/.AppData/ElastOS/Home/services-peer-contacts.json",
        crate::auth::principal_localhost_root(&authority.principal_id)
    );
    let legacy_path =
        elastos_common::localhost::rooted_localhost_fs_path(dir.path(), &legacy_uri).unwrap();
    let current_path =
        elastos_common::localhost::rooted_localhost_fs_path(dir.path(), &current_uri).unwrap();
    let before_reads = file_snapshot(dir.path());
    let before_registrations = discovery_service.registered_context_snapshot_for_test();
    assert_eq!(
        before_registrations["sync"]
            .as_array()
            .expect("sync registration snapshot must be an array")
            .len(),
        0
    );
    let before_client_state = discovery_service.client_state_snapshot_for_test();

    let read_all = || async {
        let (home_status, home) = home_test_get_json(
            &app,
            "/api/apps/home/summary",
            &authority.home_token,
            "http://localhost:61180",
        )
        .await;
        assert_eq!(home_status, StatusCode::OK);
        let (people_status, people) = home_test_get_json(
            &app,
            "/api/apps/people/summary",
            &authority.people_token,
            "null",
        )
        .await;
        assert_eq!(people_status, StatusCode::OK);
        let (inbox_status, inbox) =
            home_test_get_json(&app, "/api/apps/inbox/summary", &inbox_token, "null").await;
        assert_eq!(inbox_status, StatusCode::OK);
        let (events_status, events) = home_test_get_json(
            &app,
            "/api/apps/home/events?wait_ms=0",
            &authority.home_token,
            "http://localhost:61180",
        )
        .await;
        assert_eq!(events_status, StatusCode::OK);
        (home, people, inbox, events)
    };

    let first = read_all().await;
    let second = read_all().await;
    assert_eq!(first.0["notifications"], second.0["notifications"]);
    assert_eq!(first.1["people"], second.1["people"]);
    assert_eq!(
        first.1["discovery"]["status"],
        second.1["discovery"]["status"]
    );
    assert_eq!(
        first.1["discovery"]["request_count"],
        second.1["discovery"]["request_count"]
    );
    assert_eq!(first.2["notifications"], second.2["notifications"]);
    assert_eq!(first.3["cursor"], second.3["cursor"]);
    for payload in [&first.0, &first.2] {
        let contact_requests = payload["notifications"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|entry| entry["kind"] == "contact_request")
            .count();
        assert_eq!(contact_requests, 1);
    }
    assert_eq!(first.1["discovery"]["request_count"], 1);
    assert_eq!(file_snapshot(dir.path()), before_reads);
    assert_eq!(
        discovery_service.registered_context_snapshot_for_test(),
        before_registrations
    );
    assert_eq!(
        discovery_service.client_state_snapshot_for_test(),
        before_client_state
    );
    assert!(legacy_path.is_file());
    assert!(!current_path.exists());

    let (launch_status, _) = home_test_post_json(
        &app,
        "/api/apps/home/launch",
        &authority.home_token,
        "http://localhost:61180",
        json!({ "target": INBOX_CAPSULE_ID }),
    )
    .await;
    assert_eq!(launch_status, StatusCode::OK);
    assert!(!legacy_path.exists());
    assert!(current_path.is_file());

    let after_launch = file_snapshot(dir.path());
    let after_launch_registrations = discovery_service.registered_context_snapshot_for_test();
    assert_eq!(
        after_launch_registrations["sync"]
            .as_array()
            .expect("sync registration snapshot must be an array")
            .len(),
        1
    );
    let after_launch_client_state = discovery_service.client_state_snapshot_for_test();
    let third = read_all().await;
    let fourth = read_all().await;
    assert_eq!(third.0["notifications"], fourth.0["notifications"]);
    assert_eq!(third.1["people"], fourth.1["people"]);
    assert_eq!(third.2["notifications"], fourth.2["notifications"]);
    assert_eq!(third.3["cursor"], fourth.3["cursor"]);
    assert_eq!(file_snapshot(dir.path()), after_launch);
    assert_eq!(
        discovery_service.registered_context_snapshot_for_test(),
        after_launch_registrations
    );
    assert_eq!(
        discovery_service.client_state_snapshot_for_test(),
        after_launch_client_state
    );
}

#[cfg(unix)]
#[tokio::test]
async fn test_home_summary_ignores_old_profile_card_identity_file() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority_with_name(dir.path(), Some("Alex"));
    let localhost_root = crate::auth::principal_localhost_root(&authority.principal_id);
    crate::auth::store_test_principal_root_protection(dir.path(), &authority.principal_id);
    let old_profile_card_uri =
        format!("{localhost_root}/.AppData/ElastOS/Profile/profile-card.json");
    let old_profile_card_path =
        elastos_common::localhost::rooted_localhost_fs_path(dir.path(), &old_profile_card_uri)
            .unwrap();
    crate::auth::write_protected_principal_root_object(
        dir.path(),
        &authority.principal_id,
        &localhost_root,
        &old_profile_card_uri,
        &old_profile_card_path,
        serde_json::to_string_pretty(&json!({
            "schema": "elastos.profile-card/v1",
            "profile_id": "did:key:old-profile-card",
            "display_name": "Legacy Name",
            "handle": "legacy",
            "updated_at": 1,
        }))
        .unwrap()
        .as_bytes(),
    )
    .unwrap();

    let (status, payload) = home_test_get_json(
        &app,
        "/api/apps/home/summary",
        &authority.home_token,
        "http://localhost:61180",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(payload["identity"]["profile"].is_null());
    assert_eq!(payload["identity"]["profile_setup_display_name"], "Alex");
}
#[cfg(unix)]
#[tokio::test]
async fn test_home_summary_fails_closed_for_invalid_existing_device_key() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority_with_name(dir.path(), Some("Alex"));
    let request = test_browser_request("localhost:61180", "http://localhost:61180")
        .uri("/api/apps/home/summary")
        .header("x-elastos-home-token", authority.home_token.as_str())
        .body(Body::empty())
        .unwrap();
    let context =
        require_home_launch_token_context(dir.path(), request.headers(), HOME_CAPSULE_ID).unwrap();
    std::fs::create_dir_all(dir.path().join("identity")).unwrap();
    std::fs::write(dir.path().join("identity").join("device.key"), b"bad").unwrap();
    let err = match load_gateway_identity_summary_for_context(dir.path(), &context) {
        Ok(_) => panic!("invalid existing device.key should fail closed"),
        Err(err) => err,
    };
    assert!(err.to_string().contains("device.key has invalid length"));
}
#[cfg(unix)]
#[tokio::test]
async fn test_people_summary_requires_people_launch_token() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority_with_name(dir.path(), Some("Alex"));

    let rejected = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/apps/people/summary")
                .header(HOST, "localhost:61180")
                .header("origin", "null")
                .header("x-elastos-home-token", authority.home_token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rejected.status(), StatusCode::FORBIDDEN);

    let summary = app
        .oneshot(
            Request::builder()
                .uri("/api/apps/people/summary")
                .header(HOST, "localhost:61180")
                .header("origin", "null")
                .header("x-elastos-home-token", authority.people_token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(summary.status(), StatusCode::OK);
    let body = axum::body::to_bytes(summary.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["schema"], "elastos.people.summary/v1");
    assert!(payload["identity"]["profile"].is_null());
    assert_eq!(payload["identity"]["profile_setup_display_name"], "Alex");
    assert!(payload["people"]["contacts"].is_array());
    assert_eq!(
        payload["discovery"]["schema"],
        "elastos.people.discovery/v1"
    );
    assert_eq!(payload["discovery"]["configured"], false);
    assert_eq!(payload["discovery"]["status"], "unconfigured");
    assert!(payload["discovery"].get("peer_id").is_none());
}

#[cfg(unix)]
#[tokio::test]
async fn home_launch_gate_accepts_page_and_cli_then_checks_target() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let home = home_app_token(dir.path());
    let page = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .method("POST")
                .uri("/api/apps/home/launch")
                .header("x-elastos-home-token", home.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"target":""}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(page.status(), StatusCode::BAD_REQUEST);

    let headless = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/apps/home/launch")
                .header(HOST, "localhost:61180")
                .header("x-elastos-home-token", home.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"target":""}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(headless.status(), StatusCode::FORBIDDEN);
    let headless_body = axum::body::to_bytes(headless.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(
        String::from_utf8_lossy(&headless_body).contains("home_page_only"),
        "{}",
        String::from_utf8_lossy(&headless_body)
    );

    let other_origin = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/apps/home/launch")
                .header(HOST, "localhost:61180")
                .header("origin", "http://other.invalid")
                .header("referer", "http://other.invalid/home/")
                .header("sec-fetch-site", "cross-site")
                .header("x-elastos-home-token", home)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"target":""}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(other_origin.status(), StatusCode::FORBIDDEN);
    assert!(String::from_utf8_lossy(
        &axum::body::to_bytes(other_origin.into_body(), usize::MAX)
            .await
            .unwrap()
    )
    .contains("home_page_only"));

    let owner = passkey_authority(dir.path());
    let cli = owner_cli_home_launch_grant(dir.path(), &owner);
    let cli_launch = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/apps/home/launch")
                .header(HOST, "localhost:61180")
                .header("x-elastos-home-token", cli)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"target":""}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cli_launch.status(), StatusCode::BAD_REQUEST);
}

#[cfg(unix)]
#[tokio::test]
async fn home_launch_refuses_agent_home_page_before_minting() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .method("POST")
                .uri("/api/apps/home/launch")
                .header("x-elastos-home-token", agent_home_token(dir.path()))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"target":"library"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(
        body.as_ref(),
        gateway_home_token::GATEWAY_AGENT_REFUSAL.as_bytes(),
        "the response contains only the refusal, with no minted launch token"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn home_launch_routes_keep_cli_scope_refusal_on_wire() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let context = local_home_launch_token_context(dir.path()).unwrap();
    let wrong_cli = issue_home_projection_launch_token_with_context(
        dir.path(),
        "other-resource",
        "home-cli",
        &context,
    )
    .unwrap();
    for (path, body) in [
        ("/api/apps/home/launch", r#"{"target":"library"}"#),
        ("/api/home/launch/content", r#"{"cid":"bafy-good"}"#),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(path)
                    .header(HOST, "localhost:61180")
                    .header("x-elastos-home-token", wrong_cli.as_str())
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{path}");
        let wire = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(wire.as_ref(), b"home_cli_launch_grant_mismatch", "{path}");
    }
}

#[test]
fn test_home_launch_seeded_viewers_keep_their_attach_routes() {
    let dir = tempfile::tempdir().unwrap();
    seed_test_browser_capsules(dir.path());
    for viewer in ["archive-manager", GBA_EMULATOR_CAPSULE_ID] {
        let target = home_launch_target(dir.path(), viewer).expect("installed web viewer");
        assert_eq!(target.role, elastos_common::CapsuleRole::Viewer);
        assert_eq!(target.attach_kind, "iframe");
        assert_eq!(target.route, format!("/apps/{viewer}/"));
    }
    let object = home_launch_target(dir.path(), "gba-ucity").unwrap();
    assert_eq!(object.route, "/apps/gba-emulator/?capsule=gba-ucity");
    let documents = home_launch_target(dir.path(), DOCUMENTS_CAPSULE_ID).unwrap();
    assert_eq!(documents.attach_kind, "component");
    assert!(documents.route.is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn test_home_launch_validates_shell_targets() {
    let dir = tempfile::tempdir().unwrap();
    // A source Home starts again only through the named dev_mode opt-in.
    std::fs::write(dir.path().join("config.toml"), "dev_mode = true\n").unwrap();
    write_test_browser_capsule(
        dir.path(),
        "projection-app",
        "app",
        "Runtime-backed browser projection",
        None,
    );
    let projection_manifest_path = dir.path().join("capsules/projection-app/capsule.json");
    let mut projection_manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&projection_manifest_path).unwrap()).unwrap();
    projection_manifest["type"] = serde_json::json!("web-projection");
    projection_manifest["runtime_abi"] = serde_json::json!("elastos.runtime-projection/v1");
    projection_manifest["bus_contract"] = serde_json::json!("elastos.runtime-projection/v1");
    projection_manifest["execution"] = serde_json::json!("web-projection");
    projection_manifest["projections"] = serde_json::json!(["web"]);
    std::fs::write(
        projection_manifest_path,
        serde_json::to_vec_pretty(&projection_manifest).unwrap(),
    )
    .unwrap();
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let _runtime = start_fake_runtime(dir.path(), bus, "launch-peer").await;
    let app = gateway_router(test_state(dir.path()));

    let denied = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/apps/home/launch")
                .header(HOST, "localhost:61180")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"target":"chat-room"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);

    let home_token = granted_home_app_token(dir.path());
    let cookie_only = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/apps/home/launch")
                .header(HOST, "localhost:61180")
                .header(
                    COOKIE,
                    format!(
                        "{}={home_token}",
                        home_session_cookie_name(
                            test_browser_request("localhost:61180", "http://localhost:61180")
                                .body(Body::empty())
                                .unwrap()
                                .headers()
                        )
                        .unwrap()
                    ),
                )
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"target":"chat-room"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cookie_only.status(), StatusCode::FORBIDDEN);

    let ok = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/apps/home/launch")
                .header(HOST, "localhost:61180")
                .header("origin", "http://localhost:61180")
                .header("sec-fetch-site", "same-origin")
                .header("referer", "http://localhost:61180/home/")
                .header("x-elastos-home-token", home_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"target":"chat-room"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok.status(), StatusCode::OK);
    let body = axum::body::to_bytes(ok.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["target"], "chat-room");
    assert_eq!(payload["target_kind"], "app");
    assert_eq!(payload["launch_status"], "launched");
    assert_eq!(payload["capsule_id"], "wasm-chat-room-instance");
    assert_isolated_launch_route(payload["route"].as_str().unwrap(), "chat-room");

    let shell_home = granted_home_app_token(dir.path());
    let other_page = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/apps/home/launch")
                .header(HOST, "localhost:61180")
                .header("origin", "http://localhost:61180")
                .header("sec-fetch-site", "same-origin")
                .header("referer", "http://localhost:61180/apps/system/")
                .header("x-elastos-home-token", shell_home.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"target":"chat-room"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(other_page.status(), StatusCode::FORBIDDEN);
    let other_body = axum::body::to_bytes(other_page.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(other_body.as_ref(), b"home_page_only");

    let owner = passkey_authority(dir.path());
    let cli = owner_cli_home_launch_grant(dir.path(), &owner);
    let cli_launch = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/apps/home/launch")
                .header(HOST, "localhost:61180")
                .header("x-elastos-home-token", cli)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"target":"chat-room"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cli_launch.status(), StatusCode::OK);

    let library = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/apps/home/launch")
                .header(HOST, "localhost:61180")
                .header("origin", "http://localhost:61180")
                .header("sec-fetch-site", "same-origin")
                .header("referer", "http://localhost:61180/home/")
                .header("x-elastos-home-token", shell_home.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"target":"library"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(library.status(), StatusCode::OK);
    let body = axum::body::to_bytes(library.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["target"], "library");
    assert_eq!(payload["title"], "Library");
    assert_eq!(payload["target_kind"], "app");
    assert!(payload["launch_status"].is_null());
    assert!(payload["capsule_id"].is_null());
    assert_isolated_launch_route(payload["route"].as_str().unwrap(), "library");

    let projection = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/apps/home/launch")
                .header(HOST, "localhost:61180")
                .header("origin", "http://localhost:61180")
                .header("sec-fetch-site", "same-origin")
                .header("referer", "http://localhost:61180/home/")
                .header("x-elastos-home-token", shell_home.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"target":"projection-app"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(projection.status(), StatusCode::OK);
    let body = axum::body::to_bytes(projection.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["target"], "projection-app");
    assert!(payload["launch_status"].is_null());
    assert!(payload["capsule_id"].is_null());
    assert_isolated_launch_route(payload["route"].as_str().unwrap(), "projection-app");

    let documents = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/apps/home/launch")
                .header(HOST, "localhost:61180")
                .header("origin", "http://localhost:61180")
                .header("sec-fetch-site", "same-origin")
                .header("referer", "http://localhost:61180/home/")
                .header("x-elastos-home-token", shell_home.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"target":"documents"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(documents.status(), StatusCode::OK);
    let body = axum::body::to_bytes(documents.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["target"], "documents");
    assert_eq!(payload["title"], "Documents");
    assert_eq!(payload["target_kind"], "app");
    assert_eq!(payload["attach_kind"], "component");
    assert_eq!(payload["launch_status"], "launched");
    assert_eq!(payload["capsule_id"], "documents");
    // The page knows the app by its name and this opening by its own id.
    assert_eq!(payload["opening"], "wasm-documents-instance");
    assert_eq!(payload["route"], "");

    for path in ["/apps/documents/", "/apps/documents/documents.js"] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(path)
                    .header(HOST, "localhost:61180")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path}");
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(
            body.as_ref(),
            b"web_projection_removed: documents",
            "{path}"
        );
    }

    let hidden_connector = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/apps/home/launch")
                .header(HOST, "localhost:61180")
                .header("origin", "http://localhost:61180")
                .header("sec-fetch-site", "same-origin")
                .header("referer", "http://localhost:61180/home/")
                .header("x-elastos-home-token", shell_home.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"target":"wallet-metamask"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(hidden_connector.status(), StatusCode::OK);
    let body = axum::body::to_bytes(hidden_connector.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["target"], "wallet-metamask");
    assert_eq!(payload["title"], "MetaMask");
    assert_isolated_launch_route(payload["route"].as_str().unwrap(), "wallet-metamask");

    let with_query = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/apps/home/launch")
               .header(HOST, "localhost:61180")
                .header("origin", "http://localhost:61180")
                .header("sec-fetch-site", "same-origin")
                .header("referer", "http://localhost:61180/home/")
                .header("x-elastos-home-token", shell_home.clone())
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"target":"archive-manager","query":{"doc":"did:key:z6ExampleDoc","view":"read"}}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
    assert_eq!(with_query.status(), StatusCode::OK);
    let body = axum::body::to_bytes(with_query.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let route = payload["route"].as_str().unwrap_or_default();
    assert_isolated_launch_route(route, "archive-manager");
    assert!(route.contains("doc=did%3Akey%3Az6ExampleDoc"), "{route}");
    assert!(route.contains("view=read"), "{route}");

    let with_elastos_uri = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/apps/home/launch")
               .header(HOST, "localhost:61180")
                .header("origin", "http://localhost:61180")
                .header("sec-fetch-site", "same-origin")
                .header("referer", "http://localhost:61180/home/")
                .header("x-elastos-home-token", shell_home.clone())
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"target":"archive-manager","query":{"cid":"bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi","uri":"elastos://bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi","view":"read"}}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
    assert_eq!(with_elastos_uri.status(), StatusCode::OK);
    let body = axum::body::to_bytes(with_elastos_uri.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let route = payload["route"].as_str().unwrap_or_default();
    assert_isolated_launch_route(route, "archive-manager");
    assert!(
        route.contains("cid=bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi"),
        "{route}"
    );
    assert!(
        route.contains(
            "uri=elastos%3A%2F%2Fbafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi"
        ),
        "{route}"
    );
    assert!(route.contains("view=read"), "{route}");

    let with_peer_invite = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/apps/home/launch")
               .header(HOST, "localhost:61180")
                .header("origin", "http://localhost:61180")
                .header("sec-fetch-site", "same-origin")
                .header("referer", "http://localhost:61180/home/")
                .header("x-elastos-home-token", shell_home.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"target":"chat-room","query":{"invite":"elastos://peer/invite?token=abc-123"}}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(with_peer_invite.status(), StatusCode::OK);
    let body = axum::body::to_bytes(with_peer_invite.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let route = payload["route"].as_str().unwrap_or_default();
    assert_isolated_launch_route(route, "chat-room");
    assert!(
        route.contains("invite=elastos%3A%2F%2Fpeer%2Finvite%3Ftoken%3Dabc-123"),
        "{route}"
    );

    let viewer = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/apps/home/launch")
                .header(HOST, "localhost:61180")
                .header("origin", "http://localhost:61180")
                .header("sec-fetch-site", "same-origin")
                .header("referer", "http://localhost:61180/home/")
                .header("x-elastos-home-token", shell_home.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"target":"gba-ucity"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(viewer.status(), StatusCode::OK);
    let body = axum::body::to_bytes(viewer.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["target"], "gba-ucity");
    assert_eq!(payload["target_kind"], "object");
    let route = assert_isolated_launch_route(payload["route"].as_str().unwrap(), "gba-emulator");
    assert_eq!(
        route
            .query_pairs()
            .find(|(key, _)| key == "capsule")
            .unwrap()
            .1,
        "gba-ucity"
    );

    let missing = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/apps/home/launch")
                .header(HOST, "localhost:61180")
                .header("origin", "http://localhost:61180")
                .header("sec-fetch-site", "same-origin")
                .header("referer", "http://localhost:61180/home/")
                .header("x-elastos-home-token", shell_home)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"target":"missing-shell-target"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
}

#[cfg(unix)]
#[tokio::test]
async fn test_window_policy_survives_discovery_catalog_and_home_launch() {
    for policy in ["single", "multiple", "hybrid"] {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("config.toml"), "dev_mode = true").unwrap();
        for (name, role) in [("window-app", "app"), ("window-viewer", "viewer")] {
            write_test_browser_capsule(dir.path(), name, role, "Window policy fixture", None);
            let path = dir.path().join("capsules").join(name).join("capsule.json");
            let mut manifest: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            manifest["type"] = json!("web-projection");
            manifest["runtime_abi"] = json!("elastos.runtime-projection/v1");
            manifest["bus_contract"] = json!("elastos.runtime-projection/v1");
            manifest["execution"] = json!("web-projection");
            manifest["projections"] = json!(["web"]);
            manifest["window_policy"] = json!(policy);
            std::fs::write(path, serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
        }
        write_test_browser_capsule(dir.path(), "window-absent", "app", "No policy", None);
        write_test_viewer_capsule(
            dir.path(),
            "window-content",
            "window-viewer",
            "data.bin",
            "Content",
        );
        let discovered = crate::api::browser_capsules::list_launchable_browser_capsules(dir.path());
        for name in ["window-app", "window-viewer"] {
            let capsule = discovered
                .iter()
                .find(|capsule| capsule.name == name)
                .unwrap();
            assert_eq!(serde_json::to_value(capsule.window_policy).unwrap(), policy);
        }
        let content = crate::api::browser_capsules::resolve_viewer_bound_capsule(
            dir.path(),
            "window-content",
            "window-viewer",
        )
        .unwrap();
        assert_eq!(serde_json::to_value(content.window_policy).unwrap(), policy);
        let catalog = capsule_catalog_summary(dir.path());
        let targets = home_targets_from_catalog(&catalog);
        let catalog = serde_json::to_value(catalog).unwrap();
        for target in ["window-app", "window-viewer", "window-content"] {
            let summary = catalog["capsules"]
                .as_array()
                .unwrap()
                .iter()
                .find(|capsule| capsule["name"] == target)
                .unwrap();
            assert_eq!(summary["window_policy"], policy, "catalog {target}");
            let summary = targets.iter().find(|entry| entry.target == target).unwrap();
            assert_eq!(
                serde_json::to_value(summary).unwrap()["window_policy"],
                policy
            );
            let direct = home_launch_target(dir.path(), target).unwrap();
            assert_eq!(
                serde_json::to_value(direct).unwrap()["window_policy"],
                policy
            );
        }
        let absent = catalog["capsules"]
            .as_array()
            .unwrap()
            .iter()
            .find(|capsule| capsule["name"] == "window-absent")
            .unwrap();
        assert!(absent.get("window_policy").is_none());
        let app = gateway_router(test_state(dir.path()));
        let home_token = granted_home_app_token(dir.path());
        for target in [
            "window-app",
            "window-viewer",
            "window-content",
            "window-absent",
        ] {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/api/apps/home/launch")
                        .header(HOST, "localhost:61180")
                        .header("origin", "http://localhost:61180")
                        .header("sec-fetch-site", "same-origin")
                        .header("referer", "http://localhost:61180/home/")
                        .header("x-elastos-home-token", home_token.clone())
                        .header(CONTENT_TYPE, "application/json")
                        .body(Body::from(json!({"target": target}).to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "launch {target}");
            let bytes = axum::body::to_bytes(response.into_body(), 65536)
                .await
                .unwrap();
            let payload: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            if target == "window-absent" {
                assert!(payload.get("window_policy").is_none());
            } else {
                assert_eq!(payload["window_policy"], policy, "launch {target}");
            }
            if target == "window-content" {
                assert_eq!(payload["viewer"], "window-viewer");
                assert_isolated_launch_route(payload["route"].as_str().unwrap(), "window-viewer");
            }
        }
    }
}
#[cfg(unix)]
#[tokio::test]
async fn test_home_active_shell_resets_a_terminal_that_cannot_start_to_desktop() {
    let dir = tempfile::tempdir().unwrap();
    let state = test_state(dir.path());
    // An old page of Terminal is no view any more.
    write_test_old_view_page(dir.path());
    let app = gateway_router(state);
    let authority = passkey_authority_with_name(dir.path(), Some("admin"));
    let localhost_root = crate::auth::principal_localhost_root(&authority.principal_id);
    let state_uri = format!("{localhost_root}/.AppData/ElastOS/Home/active-shell.json");
    let state_path =
        elastos_common::localhost::rooted_localhost_fs_path(dir.path(), &state_uri).unwrap();
    write_home_principal_object_json_for_authority(
        dir.path(),
        &authority,
        "active-shell.json",
        json!({
            "schema": "elastos.home.active-shell/v1",
            "principal_id": authority.principal_id.clone(),
            "localhost_root": localhost_root.clone(),
            "active": "home-cli"
        }),
    );

    let (status, payload) = home_test_get_json(
        &app,
        "/api/apps/home/summary",
        &authority.home_token,
        "http://localhost:61180",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(payload["active_shell"]["active"], HOME_GUI_SHELL_ID);
    assert!(!payload["active_shell"]["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .any(|candidate| candidate["name"] == "home-cli"));
    let saved = std::fs::read_to_string(&state_path).unwrap();
    assert!(saved.contains(r#""active": "home-gui""#), "{saved}");

    let selected = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .method("POST")
                .uri("/api/apps/home/active-shell")
                .header("x-elastos-home-token", authority.home_token.as_str())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"active":"home-cli"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(selected.status(), StatusCode::BAD_REQUEST);
}

/// Somebody who chose Terminal in an earlier version finds it again, also on a
/// Home with a passphrase.
#[cfg(unix)]
#[tokio::test]
async fn test_home_active_shell_keeps_a_terminal_chosen_before_the_update() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority_with_name(dir.path(), Some("admin"));
    write_home_principal_object_json_for_authority(
        dir.path(),
        &authority,
        "active-shell.json",
        json!({
            "schema": "elastos.home.active-shell/v1",
            "principal_id": authority.principal_id.clone(),
            "localhost_root": crate::auth::principal_localhost_root(&authority.principal_id),
            "active": "home-cli"
        }),
    );
    let (status, payload) = home_test_get_json(
        &app,
        "/api/apps/home/summary",
        &authority.home_token,
        "http://localhost:61180",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(payload["active_shell"]["active"], "home-cli");

    crate::auth::archive_custody::unlock_fixture(dir.path());
    let (status, payload) = home_test_get_json(
        &app,
        "/api/apps/home/summary",
        &authority.home_token,
        "http://localhost:61180",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(payload["active_shell"]["active"], "home-cli");
}

#[cfg(unix)]
#[tokio::test]
async fn test_home_active_shell_uses_catalog_shell_candidates() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("config.toml"),
        "developer_mode = true\ndev_mode = true\n",
    )
    .unwrap();
    write_test_browser_capsule(
        dir.path(),
        "home-cli",
        "shell",
        "Home CLI",
        Some("<!doctype html><title>Home CLI</title>"),
    );
    write_test_browser_capsule(
        dir.path(),
        "regular-app",
        "app",
        "Regular app",
        Some("<!doctype html><title>Regular App</title>"),
    );
    write_test_browser_capsule(
        dir.path(),
        "manifest-shell",
        "shell",
        "Manifest shell",
        Some("<!doctype html><title>Manifest Shell</title>"),
    );
    let broken_shell_dir = dir.path().join("capsules").join("broken-shell");
    std::fs::create_dir_all(&broken_shell_dir).unwrap();
    std::fs::write(
        broken_shell_dir.join("capsule.json"),
        serde_json::to_vec_pretty(&json!({
            "schema": "elastos.capsule/v1",
            "name": "broken-shell",
            "version": "0.1.0",
            "description": "No browser entrypoint",
            "author": "elastos",
            "role": "shell",
            "type": "wasm",
            "entrypoint": "broken-shell.wasm"
        }))
        .unwrap(),
    )
    .unwrap();

    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority_with_name(dir.path(), Some("admin"));
    let localhost_root = crate::auth::principal_localhost_root(&authority.principal_id);
    let stale_state_uri = format!("{localhost_root}/.AppData/ElastOS/Home/active-shell.json");
    let stale_state_path =
        elastos_common::localhost::rooted_localhost_fs_path(dir.path(), &stale_state_uri).unwrap();
    write_home_principal_object_json_for_authority(
        dir.path(),
        &authority,
        "active-shell.json",
        json!({
            "schema": "elastos.home.active-shell/v1",
            "principal_id": authority.principal_id.clone(),
            "localhost_root": localhost_root.clone(),
            "active": "obsolete-shell"
        }),
    );

    let summary = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/apps/home/summary")
                .header("x-elastos-home-token", authority.home_token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(summary.status(), StatusCode::OK);
    let body = axum::body::to_bytes(summary.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        payload["active_shell"]["schema"],
        "elastos.home.active-shell/v1"
    );
    assert_eq!(payload["active_shell"]["active"], HOME_GUI_SHELL_ID);
    let repaired_state = std::fs::read_to_string(&stale_state_path).unwrap();
    assert!(!repaired_state.contains("obsolete-shell"));
    assert!(repaired_state.contains(r#""active": "home-gui""#));
    let candidates = payload["active_shell"]["candidates"].as_array().unwrap();
    let candidate_names = candidates
        .iter()
        .map(|candidate| candidate["name"].as_str().unwrap())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        candidate_names,
        std::collections::BTreeSet::from([HOME_GUI_SHELL_ID, "home-cli"])
    );
    assert!(candidates
        .iter()
        .any(|candidate| candidate["name"] == HOME_GUI_SHELL_ID
            && candidate["role"] == "shell"
            && candidate["launchable"] == true
            && candidate["route"] == HOME_ROUTE));
    assert!(!candidates
        .iter()
        .any(|candidate| candidate["name"] == HOME_CAPSULE_ID));
    assert!(candidates
        .iter()
        .any(|candidate| candidate["name"] == "home-cli"
            && candidate["role"] == "shell"
            && candidate["launchable"] == true));
    assert!(!candidates
        .iter()
        .any(|candidate| candidate["name"] == "regular-app"));
    assert!(!candidates
        .iter()
        .any(|candidate| candidate["name"] == "broken-shell"));
    assert!(!candidates
        .iter()
        .any(|candidate| candidate["name"] == "manifest-shell"));
    let manifest_shell_token = issue_home_launch_token(dir.path(), "manifest-shell").unwrap();
    let manifest_shell_update = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/home/active-shell")
                .header("x-elastos-home-token", manifest_shell_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"active":"home-gui"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(manifest_shell_update.status(), StatusCode::FORBIDDEN);
    let visible_targets = payload["targets"].as_array().unwrap();
    assert!(!visible_targets
        .iter()
        .any(|target| target["target"] == "home-cli"));
    assert!(visible_targets
        .iter()
        .any(|target| target["target"] == "regular-app"
            && target["role"] == "app"
            && target["target_kind"] == "app"));

    let app_rejected = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .method("POST")
                .uri("/api/apps/home/active-shell")
                .header("x-elastos-home-token", authority.home_token.as_str())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"active":"regular-app"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(app_rejected.status(), StatusCode::BAD_REQUEST);

    let cli_launch = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/apps/home/launch")
                .header(HOST, "localhost:61180")
                .header("origin", "http://localhost:61180")
                .header("sec-fetch-site", "same-origin")
                .header("referer", "http://localhost:61180/home/")
                .header("x-elastos-home-token", authority.home_token.as_str())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"target":"home-cli"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cli_launch.status(), StatusCode::OK);
    let body = axum::body::to_bytes(cli_launch.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    // A sealed view has no address, so no page gets a token for it.
    assert_eq!(payload["route"], "");
    let home_cli_token = app_token_for_authority(dir.path(), "home-cli", &authority);

    let (status, payload) =
        home_test_get_json(&app, "/api/apps/home/summary", &home_cli_token, "null").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(payload["authority"]["signed_in"], true);
    assert!(payload["targets"]
        .as_array()
        .unwrap()
        .iter()
        .any(|target| target["target"] == "regular-app"));

    let (status, native_shell_summary) =
        home_test_get_json_without_origin(&app, "/api/apps/home/summary", &home_cli_token).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(native_shell_summary["authority"]["signed_in"], true);
    assert_eq!(
        native_shell_summary["authority"]["principal_id"],
        authority.principal_id
    );

    let wrong_origin_shell_summary = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/apps/home/summary")
                .header("x-elastos-home-token", &home_cli_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(wrong_origin_shell_summary.status(), StatusCode::FORBIDDEN);

    let catalog = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/capsules/catalog")
                .header("x-elastos-home-token", home_cli_token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(catalog.status(), StatusCode::OK);

    let interfaces = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/capsules/interfaces")
                .header("x-elastos-home-token", home_cli_token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(interfaces.status(), StatusCode::OK);

    let esp_initialize = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/esp/initialize")
                .header("x-elastos-home-token", &home_cli_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"esp_version":"0","accepts":["elastos.capsules.catalog/v1"]}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(esp_initialize.status(), StatusCode::OK);
    let body = axum::body::to_bytes(esp_initialize.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["protocol"], "elastos-shell-protocol");
    assert_eq!(payload["accepted"][0], "elastos.capsules.catalog/v1");

    let regular_launch = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/apps/home/launch")
                .header(HOST, "localhost:61180")
                .header("origin", "http://localhost:61180")
                .header("sec-fetch-site", "same-origin")
                .header("referer", "http://localhost:61180/home/")
                .header("x-elastos-home-token", authority.home_token.as_str())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"target":"regular-app"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(regular_launch.status(), StatusCode::OK);
    let body = axum::body::to_bytes(regular_launch.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let regular_token = launch_token_from_route(payload["route"].as_str().unwrap()).unwrap();
    let native_regular_summary = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/apps/home/summary")
                .header(HOST, "localhost:61180")
                .header("x-elastos-home-token", &regular_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(native_regular_summary.status(), StatusCode::FORBIDDEN);

    let catalog_rejected = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/capsules/catalog")
                .header("x-elastos-home-token", regular_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(catalog_rejected.status(), StatusCode::FORBIDDEN);

    let selected = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/home/active-shell")
                .header("x-elastos-home-token", home_cli_token.as_str())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"active":"home-cli"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(selected.status(), StatusCode::OK);
    let body = axum::body::to_bytes(selected.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["active"], "home-cli");

    let selected_from_shell = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/home/active-shell")
                .header("x-elastos-home-token", home_cli_token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(selected_from_shell.status(), StatusCode::OK);
    let body = axum::body::to_bytes(selected_from_shell.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["active"], "home-cli");

    let selected_gui_from_shell = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/home/active-shell")
                .header("x-elastos-home-token", home_cli_token.as_str())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"active":"home-gui"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(selected_gui_from_shell.status(), StatusCode::OK);
    let body = axum::body::to_bytes(selected_gui_from_shell.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["active"], HOME_GUI_SHELL_ID);
    let saved_state = std::fs::read_to_string(&stale_state_path).unwrap();
    let saved_state: serde_json::Value = serde_json::from_str(&saved_state).unwrap();
    assert_eq!(saved_state["active"], HOME_GUI_SHELL_ID);

    let selected_from_system = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/home/active-shell")
                .header("x-elastos-home-token", authority.system_token.as_str())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"active":"home-gui"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(selected_from_system.status(), StatusCode::OK);
    let body = axum::body::to_bytes(selected_from_system.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["active"], HOME_GUI_SHELL_ID);

    let selected_cli_from_system = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri("/api/apps/home/active-shell")
                .header("x-elastos-home-token", authority.system_token.as_str())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"active":"home-cli"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(selected_cli_from_system.status(), StatusCode::OK);
    let body = axum::body::to_bytes(selected_cli_from_system.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["active"], "home-cli");

    let summary = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/apps/home/summary")
                .header("x-elastos-home-token", authority.home_token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(summary.status(), StatusCode::OK);
    let body = axum::body::to_bytes(summary.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["active_shell"]["active"], "home-cli");

    let cookie_summary = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/apps/home/summary")
                .header(
                    COOKIE,
                    format!(
                        "{}={}",
                        home_session_cookie_name(
                            test_browser_request("localhost:61180", "http://localhost:61180")
                                .body(Body::empty())
                                .unwrap()
                                .headers()
                        )
                        .unwrap(),
                        authority.home_token
                    ),
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cookie_summary.status(), StatusCode::OK);
    let body = axum::body::to_bytes(cookie_summary.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["authority"]["signed_in"], true);
    assert_eq!(payload["active_shell"]["active"], "home-cli");

    let cookie_active_shell_write_rejected = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .method("POST")
                .uri("/api/apps/home/active-shell")
                .header(
                    COOKIE,
                    format!(
                        "{}={}",
                        home_session_cookie_name(
                            test_browser_request("localhost:61180", "http://localhost:61180")
                                .body(Body::empty())
                                .unwrap()
                                .headers()
                        )
                        .unwrap(),
                        authority.home_token
                    ),
                )
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"active":"home-gui"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        cookie_active_shell_write_rejected.status(),
        StatusCode::FORBIDDEN
    );

    let cookie_active_shell = app
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/apps/home/active-shell")
                .header(
                    COOKIE,
                    format!(
                        "{}={}",
                        home_session_cookie_name(
                            test_browser_request("localhost:61180", "http://localhost:61180")
                                .body(Body::empty())
                                .unwrap()
                                .headers()
                        )
                        .unwrap(),
                        authority.home_token
                    ),
                )
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cookie_active_shell.status(), StatusCode::OK);
    let body = axum::body::to_bytes(cookie_active_shell.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["active"], "home-cli");
}
#[cfg(unix)]
#[tokio::test]
async fn test_home_shell_switch_preserves_runtime_facts_and_recovers_after_launch_failure() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("config.toml"),
        "developer_mode = true\ndev_mode = true\n",
    )
    .unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority_with_name(dir.path(), Some("shell-parity"));
    let _runtime = start_refusing_runtime(dir.path()).await;

    let (status, gui_before) = home_test_get_json(
        &app,
        "/api/apps/home/summary",
        &authority.home_token,
        "http://localhost:61180",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(gui_before["active_shell"]["active"], HOME_GUI_SHELL_ID);
    let shared_before = home_shell_shared_facts(&gui_before);
    let installed_before = gui_before["capsule_catalog"]["capsules"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|capsule| capsule["installed"] == true)
        .map(|capsule| capsule["name"].as_str().unwrap())
        .collect::<BTreeSet<_>>();
    assert!(installed_before.contains(HOME_GUI_SHELL_ID));
    assert!(installed_before.contains(HOME_CLI_CAPSULE_ID_FOR_TEST));

    let (status, failed_launch) = home_test_post_json(
        &app,
        "/api/apps/home/launch",
        &authority.home_token,
        "http://localhost:61180",
        json!({ "target": HOME_CLI_CAPSULE_ID_FOR_TEST }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(failed_launch["launch_status"], "failed");
    assert!(failed_launch["launch_detail"]
        .as_str()
        .unwrap()
        .contains("this app does not start"));
    assert_eq!(failed_launch["route"], "");
    // A launch gives a sealed view no token. This one names the same session.
    let context = home_launch_token_context_from_parts(
        dir.path(),
        &authority.principal_id,
        &authority.session_id,
        Some(&authority.proof_binding_id),
        &authority.grant_id,
    )
    .unwrap();
    let cli_token = issue_home_projection_launch_token_with_context(
        dir.path(),
        HOME_CLI_CAPSULE_ID_FOR_TEST,
        HOME_CLI_CAPSULE_ID_FOR_TEST,
        &context,
    )
    .unwrap();

    let (status, cli_after_failure) =
        home_test_get_json(&app, "/api/apps/home/summary", &cli_token, "null").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        home_shell_shared_facts(&cli_after_failure),
        shared_before,
        "a failed shell launch changed shared Runtime facts"
    );
    assert_eq!(
        cli_after_failure["active_shell"]["active"], HOME_GUI_SHELL_ID,
        "a failed shell launch changed the active shell"
    );

    let (status, gui_catalog) = home_test_get_json(
        &app,
        "/api/capsules/catalog",
        &authority.home_token,
        "http://localhost:61180",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, cli_catalog) =
        home_test_get_json(&app, "/api/capsules/catalog", &cli_token, "null").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(gui_catalog, cli_catalog);
    assert_eq!(gui_catalog, gui_before["capsule_catalog"]);

    let (status, gui_interfaces) = home_test_get_json(
        &app,
        "/api/capsules/interfaces",
        &authority.home_token,
        "http://localhost:61180",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, cli_interfaces) =
        home_test_get_json(&app, "/api/capsules/interfaces", &cli_token, "null").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(gui_interfaces, cli_interfaces);
    assert_eq!(gui_interfaces, gui_before["capsule_interfaces"]);

    let (status, selected_cli) = home_test_post_json(
        &app,
        "/api/apps/home/active-shell",
        &cli_token,
        "null",
        json!({ "active": HOME_CLI_CAPSULE_ID_FOR_TEST }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(selected_cli["active"], HOME_CLI_CAPSULE_ID_FOR_TEST);

    let (status, gui_after_switch) = home_test_get_json(
        &app,
        "/api/apps/home/summary",
        &authority.home_token,
        "http://localhost:61180",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, cli_after_switch) =
        home_test_get_json(&app, "/api/apps/home/summary", &cli_token, "null").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(gui_after_switch["active_shell"]["active"], "home-cli");
    assert_eq!(cli_after_switch["active_shell"]["active"], "home-cli");
    assert_eq!(home_shell_shared_facts(&gui_after_switch), shared_before);
    assert_eq!(home_shell_shared_facts(&cli_after_switch), shared_before);
    let candidates = cli_after_switch["active_shell"]["candidates"]
        .as_array()
        .unwrap();
    let candidate_names = candidates
        .iter()
        .map(|candidate| candidate["name"].as_str().unwrap())
        .collect::<BTreeSet<_>>();
    assert_eq!(candidate_names.len(), candidates.len());
    assert_eq!(
        candidate_names,
        BTreeSet::from([HOME_GUI_SHELL_ID, HOME_CLI_CAPSULE_ID_FOR_TEST])
    );
    assert!(cli_after_switch["runtime"]["running_capsules"]
        .as_array()
        .unwrap()
        .is_empty());

    let (status, selected_gui) = home_test_post_json(
        &app,
        "/api/apps/home/active-shell",
        &cli_token,
        "null",
        json!({ "active": HOME_GUI_SHELL_ID }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(selected_gui["active"], HOME_GUI_SHELL_ID);
    let (status, gui_after_switchback) = home_test_get_json(
        &app,
        "/api/apps/home/summary",
        &authority.home_token,
        "http://localhost:61180",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        gui_after_switchback["active_shell"]["active"],
        HOME_GUI_SHELL_ID
    );
    assert_eq!(
        home_shell_shared_facts(&gui_after_switchback),
        shared_before
    );
}
#[cfg(unix)]
#[tokio::test]
async fn test_home_active_shell_repairs_saved_home_state_but_rejects_home_updates() {
    let dir = tempfile::tempdir().unwrap();
    write_test_browser_capsule(
        dir.path(),
        HOME_GUI_SHELL_ID,
        "shell",
        "Home GUI",
        Some("<!doctype html><title>Home GUI</title>"),
    );
    write_test_browser_capsule(
        dir.path(),
        "home-cli",
        "shell",
        "Home CLI",
        Some("<!doctype html><title>Home CLI</title>"),
    );

    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority_with_name(dir.path(), Some("admin"));
    let localhost_root = crate::auth::principal_localhost_root(&authority.principal_id);
    let state_uri = format!("{localhost_root}/.AppData/ElastOS/Home/active-shell.json");
    let state_path =
        elastos_common::localhost::rooted_localhost_fs_path(dir.path(), &state_uri).unwrap();
    write_home_principal_object_json_for_authority(
        dir.path(),
        &authority,
        "active-shell.json",
        json!({
            "schema": "elastos.home.active-shell/v1",
            "principal_id": authority.principal_id.clone(),
            "localhost_root": localhost_root.clone(),
            "active": HOME_CAPSULE_ID
        }),
    );

    let migrated = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/apps/home/active-shell")
                .header("x-elastos-home-token", authority.home_token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(migrated.status(), StatusCode::OK);
    let body = axum::body::to_bytes(migrated.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["active"], HOME_GUI_SHELL_ID);
    assert!(payload["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .any(
            |candidate| candidate["name"] == HOME_GUI_SHELL_ID && candidate["route"] == HOME_ROUTE
        ));
    assert!(!payload["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .any(|candidate| candidate["name"] == HOME_CAPSULE_ID));
    let repaired_state: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&state_path).unwrap()).unwrap();
    assert_eq!(repaired_state["active"], HOME_GUI_SHELL_ID);

    let home_write_rejected = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .method("POST")
                .uri("/api/apps/home/active-shell")
                .header("x-elastos-home-token", authority.home_token.as_str())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"active":"home"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(home_write_rejected.status(), StatusCode::BAD_REQUEST);
    let saved_state: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&state_path).unwrap()).unwrap();
    assert_eq!(saved_state["active"], HOME_GUI_SHELL_ID);

    let invalid_update = app
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .method("POST")
                .uri("/api/apps/home/active-shell")
                .header("x-elastos-home-token", authority.home_token.as_str())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"active":"home-old"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(invalid_update.status(), StatusCode::BAD_REQUEST);
    let saved_state: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&state_path).unwrap()).unwrap();
    assert_eq!(saved_state["active"], HOME_GUI_SHELL_ID);
}

#[cfg(unix)]
#[tokio::test]
async fn test_home_browser_state_is_encrypted_for_protected_principal_root() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority_with_name(dir.path(), Some("admin"));
    let protection =
        crate::auth::store_test_principal_root_protection(dir.path(), &authority.principal_id);
    let app = gateway_router(test_state(dir.path()));

    let updated = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .method("POST")
                .uri("/api/apps/home/state")
                .header("x-elastos-home-token", authority.home_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "layout": { "desktopIconsVisible": false },
                        "session": { "openWindows": [] },
                        "recent_targets": ["system"]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(updated.status(), StatusCode::OK);

    let path = elastos_common::localhost::rooted_localhost_fs_path(
        dir.path(),
        &format!(
            "{}/.AppData/ElastOS/Home/browser-state.json",
            protection.localhost_root
        ),
    )
    .unwrap();
    let stored = std::fs::read_to_string(&path).unwrap();
    assert!(!stored.contains("desktopIconsVisible"));
    assert!(stored.contains("elastos.principal-root.object/v1"));
    assert!(stored.contains(&protection.localhost_root));

    let loaded = app
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/apps/home/state")
                .header("x-elastos-home-token", authority.home_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(loaded.status(), StatusCode::OK);
    let loaded_body = axum::body::to_bytes(loaded.into_body(), usize::MAX)
        .await
        .unwrap();
    let loaded_json: serde_json::Value = serde_json::from_slice(&loaded_body).unwrap();
    assert_eq!(
        loaded_json["layout"]["desktopIconsVisible"],
        serde_json::Value::Bool(false)
    );
}

#[cfg(unix)]
#[tokio::test]
async fn test_home_browser_state_isolated_by_verified_principal() {
    let dir = tempfile::tempdir().unwrap();
    let admin = passkey_authority_with_name_role(
        dir.path(),
        Some("admin"),
        crate::auth::RuntimePrincipalRole::Admin,
    );
    let guest = passkey_authority_with_name_role(
        dir.path(),
        Some("guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let admin_protection =
        crate::auth::store_test_principal_root_protection(dir.path(), &admin.principal_id);
    let guest_protection =
        crate::auth::store_test_principal_root_protection(dir.path(), &guest.principal_id);
    let app = gateway_router(test_state(dir.path()));
    let context_id = "browser:000102030405060708090a0b0c0d0e0f";

    let (status, updated) = home_test_post_json(
        &app,
        "/api/apps/home/state",
        &admin.home_token,
        "http://localhost:61180",
        json!({
            "session": {
                "browser_context_id": context_id,
                "root_shell": "home-gui",
                "windows": [{ "target": "system", "active": true }]
            }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(updated["principal_id"], admin.principal_id);
    assert_eq!(updated["session"]["browser_context_id"], context_id);

    let guest_state_path = elastos_common::localhost::rooted_localhost_fs_path(
        dir.path(),
        &format!(
            "{}/.AppData/ElastOS/Home/browser-state.json",
            guest_protection.localhost_root
        ),
    )
    .unwrap();
    assert!(!guest_state_path.exists());
    let (status, guest_state) = home_test_get_json(
        &app,
        "/api/apps/home/state",
        &guest.home_token,
        "http://localhost:61180",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(guest_state["principal_id"], guest.principal_id);
    assert!(guest_state["session"].is_null());
    assert!(!guest_state_path.exists());

    let (status, admin_state) = home_test_get_json(
        &app,
        "/api/apps/home/state",
        &admin.home_token,
        "http://localhost:61180",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(admin_state["principal_id"], admin.principal_id);
    assert_eq!(admin_state["session"]["browser_context_id"], context_id);
    let admin_state_path = elastos_common::localhost::rooted_localhost_fs_path(
        dir.path(),
        &format!(
            "{}/.AppData/ElastOS/Home/browser-state.json",
            admin_protection.localhost_root
        ),
    )
    .unwrap();
    assert!(admin_state_path.is_file());
}

/// A look at Home on a phone leaves the computer's open windows alone: every
/// browser finds its own list again, also when the phone has nothing open.
#[tokio::test]
async fn test_home_browser_state_keeps_one_window_list_per_browser() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority_with_name(dir.path(), Some("admin"));
    let app = gateway_router(test_state(dir.path()));
    let browser = |n: usize| format!("browser:{n:032x}");
    let list = |n: usize, windows: serde_json::Value| json!({ "browser_context_id": browser(n), "root_shell": "home-gui", "windows": windows });
    let save = |body: serde_json::Value| {
        let (app, token) = (app.clone(), authority.home_token.clone());
        async move {
            let (status, state) = home_test_post_json(
                &app,
                "/api/apps/home/state",
                &token,
                "http://localhost:61180",
                body,
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            state
        }
    };
    let (computer, phone) = (1, 2);
    let desk = list(
        computer,
        json!([{ "target": "system" }, { "target": "people" }]),
    );

    let state = save(json!({ "session": desk })).await;
    assert_eq!(state["session"], desk);
    assert!(state.get("other_sessions").is_none());

    // The phone opens with no windows, and then with one.
    let state = save(json!({ "session": list(phone, json!([])) })).await;
    assert!(state["session"].is_null());
    assert_eq!(state["other_sessions"], json!([desk]));
    let pocket = list(phone, json!([{ "target": "system" }]));
    save(json!({ "session": pocket })).await;
    save(json!({ "recent_targets": ["system"] })).await;
    let (status, state) = home_test_get_json(
        &app,
        "/api/apps/home/state",
        &authority.home_token,
        "http://localhost:61180",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(state["session"], pocket);
    assert_eq!(state["other_sessions"], json!([desk]));

    // The computer saves again: its list moves, it is not kept twice.
    let desk = list(computer, json!([{ "target": "people" }]));
    let state = save(json!({ "session": desk })).await;
    assert_eq!(state["session"], desk);
    assert_eq!(state["other_sessions"], json!([pocket]));

    // Old browsers give way, and never refuse the one that saves.
    for n in 3..20 {
        save(json!({ "session": list(n, json!([{ "target": "system" }])) })).await;
    }
    let long = |n| {
        list(
            n,
            json!([{ "target": "system", "query": { "uri": "x".repeat(20_000) } }]),
        )
    };
    for n in 20..26 {
        let state = save(json!({ "session": long(n) })).await;
        assert_eq!(state["session"], long(n));
        assert!(state["other_sessions"].as_array().unwrap().len() <= 8);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn test_home_browser_state_keeps_the_later_change_of_a_browser() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority_with_name(dir.path(), Some("admin"));
    crate::auth::store_test_principal_root_protection(dir.path(), &authority.principal_id);
    let app = gateway_router(test_state(dir.path()));
    let part = |name: &str, saved: serde_json::Value| json!({ "name": name, "windows": [{ "target": "system" }], "saved": saved });
    let of = |by: &str, at: u64| json!({ "by": by, "at": at });
    // An earlier Home takes only text in this list.
    let marked = |target: &str, saved: &serde_json::Value| {
        json!([target, json!({ "saved": saved }).to_string()])
    };
    for (name, saved, kept, recent, kept_recent) in [
        ("later", of("browser:a", 2), "later", "library", "library"),
        (
            "earlier, arrived last",
            of("browser:a", 1),
            "later",
            "system",
            "library",
        ),
        (
            "another browser",
            of("browser:b", 1),
            "another browser",
            "system",
            "system",
        ),
        (
            "its next",
            of("browser:b", 2),
            "its next",
            "library",
            "library",
        ),
        (
            "without a time",
            json!(null),
            "without a time",
            "system",
            "system",
        ),
    ] {
        let (status, answer) = home_test_post_json(
            &app,
            "/api/apps/home/state",
            &authority.home_token,
            "http://localhost:61180",
            json!({
                "layout": part(name, saved.clone()),
                "session": part(name, saved.clone()),
                "recent_targets": marked(recent, &saved),
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{name}");
        let (_, stored) = home_test_get_json(
            &app,
            "/api/apps/home/state",
            &authority.home_token,
            "http://localhost:61180",
        )
        .await;
        for state in [&answer, &stored] {
            assert_eq!(state["layout"]["name"], kept, "{name}");
            assert_eq!(state["session"]["name"], kept, "{name}");
            assert_eq!(state["recent_targets"], json!([kept_recent]), "{name}");
        }
    }
    // The later change closed the last window; the earlier one arrives after it.
    for (windows, at) in [(json!([]), 2), (json!([{ "target": "system" }]), 1)] {
        let (_, answer) = home_test_post_json(
            &app,
            "/api/apps/home/state",
            &authority.home_token,
            "http://localhost:61180",
            json!({ "session": { "windows": windows, "saved": of("browser:c", at) } }),
        )
        .await;
        assert_eq!(answer["session"]["windows"], json!([]), "{at}");
    }
    // Another browser saved in between. Each one's earlier list still does not
    // count, also when its later one closed the last window.
    let (desk, phone) = ("browser:d", "browser:e");
    let window = json!([{ "target": "system" }]);
    for (browser, windows, at, last, other) in [
        (desk, &window, 2, (desk, 2), None),
        (phone, &json!([]), 2, (phone, 2), Some((desk, 2))),
        (desk, &window, 1, (phone, 2), Some((desk, 2))),
        (desk, &window, 3, (desk, 3), Some((phone, 2))),
        (phone, &window, 1, (desk, 3), Some((phone, 2))),
        (phone, &window, 3, (phone, 3), Some((desk, 3))),
    ] {
        let list =
            json!({ "browser_context_id": browser, "windows": windows, "saved": of(browser, at) });
        let (status, answer) = home_test_post_json(
            &app,
            "/api/apps/home/state",
            &authority.home_token,
            "http://localhost:61180",
            json!({ "session": list }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{browser} {at}");
        assert_eq!(
            answer["session"]["saved"],
            of(last.0, last.1),
            "{browser} {at}"
        );
        let others: Vec<_> = answer["other_sessions"]
            .as_array()
            .into_iter()
            .flatten()
            .collect();
        let kept: Vec<_> = others.iter().map(|list| list["saved"].clone()).collect();
        let expected: Vec<_> = other.iter().map(|(by, at)| of(by, *at)).collect();
        assert_eq!(kept, expected, "{browser} {at}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn test_home_browser_state_read_fallbacks_do_not_overwrite_protected_state() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority_with_name(dir.path(), Some("admin"));
    let protection =
        crate::auth::store_test_principal_root_protection(dir.path(), &authority.principal_id);
    let localhost_root = protection.localhost_root;
    let object_uri = format!("{localhost_root}/.AppData/ElastOS/Home/browser-state.json");
    let state_path =
        elastos_common::localhost::rooted_localhost_fs_path(dir.path(), &object_uri).unwrap();
    let app = gateway_router(test_state(dir.path()));

    assert!(!state_path.exists());
    let (status, missing) = home_test_get_json(
        &app,
        "/api/apps/home/state",
        &authority.home_token,
        "http://localhost:61180",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(missing["layout"].is_null());
    assert!(missing["session"].is_null());
    assert!(!state_path.exists());
    std::fs::create_dir_all(state_path.parent().unwrap()).unwrap();

    let cases = [
        ("malformed", b"{not-json".to_vec()),
        (
            "stale-shape",
            serde_json::to_vec(&json!({
                "schema": "elastos.home.browser-state/v1",
                "localhost_root": localhost_root,
                "session": { "windows": [{ "target": "system" }] }
            }))
            .unwrap(),
        ),
        (
            "unsupported-schema",
            serde_json::to_vec(&json!({
                "schema": "elastos.home.browser-state/v0",
                "principal_id": authority.principal_id,
                "localhost_root": localhost_root,
                "session": { "windows": [{ "target": "system" }] }
            }))
            .unwrap(),
        ),
        (
            "principal-mismatch",
            serde_json::to_vec(&json!({
                "schema": "elastos.home.browser-state/v1",
                "principal_id": "principal:foreign",
                "localhost_root": localhost_root,
                "session": { "windows": [{ "target": "system" }] }
            }))
            .unwrap(),
        ),
        (
            "root-mismatch",
            serde_json::to_vec(&json!({
                "schema": "elastos.home.browser-state/v1",
                "principal_id": authority.principal_id,
                "localhost_root": "localhost://Users/foreign",
                "session": { "windows": [{ "target": "system" }] }
            }))
            .unwrap(),
        ),
    ];
    for (name, bytes) in cases {
        crate::auth::write_principal_root_object(
            dir.path(),
            &authority.principal_id,
            &localhost_root,
            &object_uri,
            &state_path,
            &bytes,
        )
        .unwrap();
        let protected_before = std::fs::read(&state_path).unwrap();
        let (status, fallback) = home_test_get_json(
            &app,
            "/api/apps/home/state",
            &authority.home_token,
            "http://localhost:61180",
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{name}");
        assert!(fallback["layout"].is_null(), "{name}");
        assert!(fallback["session"].is_null(), "{name}");
        assert!(
            fallback["recent_targets"].as_array().unwrap().is_empty(),
            "{name}"
        );
        assert_eq!(
            std::fs::read(&state_path).unwrap(),
            protected_before,
            "{name} read must not rewrite protected state"
        );
    }
}
#[cfg(unix)]
#[tokio::test]
async fn test_home_browser_state_accepts_trusted_shells_only() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority_with_name(dir.path(), Some("shell-state"));
    let home_gui_token = authority.home_token.clone();
    let home_cli_token =
        app_token_for_authority(dir.path(), HOME_CLI_CAPSULE_ID_FOR_TEST, &authority);
    let system_token = authority.system_token.clone();
    let regular_token = launch_token_for_authority_context(dir.path(), "regular-app", &authority);
    let app = gateway_router(test_state(dir.path()));

    for (token, origin) in [
        (&home_gui_token, "http://localhost:61180"),
        (&home_cli_token, "null"),
    ] {
        let (status, updated) = home_test_post_json(
            &app,
            "/api/apps/home/state",
            token,
            origin,
            json!({
                "layout": { "desktopIconsVisible": false },
                "session": { "windows": [] },
                "recent_targets": ["system"]
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(updated["layout"]["desktopIconsVisible"], false);

        let (status, loaded) =
            home_test_get_json(&app, "/api/apps/home/state", token, origin).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(loaded["principal_id"], authority.principal_id);
    }

    for token in [&system_token, &regular_token] {
        let response = app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .uri("/api/apps/home/state")
                    .header("x-elastos-home-token", token)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
}
#[cfg(unix)]
#[tokio::test]
async fn test_home_browser_state_drops_unknown_targets() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority_with_name(dir.path(), Some("admin"));
    let localhost_root = crate::auth::principal_localhost_root(&authority.principal_id);
    let desktop_object_entry = format!("object:{localhost_root}/Desktop/Test Folder");
    let trash_entry = format!("object:{localhost_root}/.Trash");
    let foreign_object_entry = "object:localhost://Users/foreign/Desktop/Bad".to_string();
    let mut layout = json!({
        "desktop": {
            "system": { "x": 12, "y": 12 },
            "people": { "x": 18, "y": 18 },
            "obsolete-wallet": { "x": 24, "y": 24 }
        },
        "desktopHidden": ["system", "people", "obsolete-wallet"],
        "desktopLabels": {
            "system": "System",
            "people": "People",
            "obsolete-wallet": "Old Wallet"
        },
        "taskbar": ["system", "people", "obsolete-wallet"],
        "homeDock": ["obsolete-wallet", "people", "people"],
        "homePages": [["system", "obsolete-wallet"], ["obsolete-wallet"], ["people", "system"], "system"],
        "desktopIconsVisible": true
    });
    {
        let desktop = layout["desktop"].as_object_mut().unwrap();
        desktop.insert(desktop_object_entry.clone(), json!({ "x": 36, "y": 36 }));
        desktop.insert(trash_entry.clone(), json!({ "x": 48, "y": 48 }));
        desktop.insert(foreign_object_entry.clone(), json!({ "x": 60, "y": 60 }));
    }
    let app = gateway_router(test_state(dir.path()));

    let updated = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .method("POST")
                .uri("/api/apps/home/state")
                .header("x-elastos-home-token", authority.home_token.clone())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "layout": layout,
                        "session": {
                            "browser_context_id": "browser:test",
                            "windows": [
                                { "target": "obsolete-wallet", "active": true },
                                { "target": "people", "active": false },
                                { "target": "system", "active": false }
                            ]
                        },
                        "recent_targets": ["obsolete-wallet", "people", "system"]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(updated.status(), StatusCode::OK);
    let body = axum::body::to_bytes(updated.into_body(), usize::MAX)
        .await
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert!(json["layout"]["desktop"].get("obsolete-wallet").is_none());
    assert!(json["layout"]["desktop"].get("people").is_some());
    assert!(json["layout"]["desktop"]
        .get(desktop_object_entry.as_str())
        .is_some());
    assert!(json["layout"]["desktop"]
        .get(trash_entry.as_str())
        .is_some());
    assert!(json["layout"]["desktop"]
        .get(foreign_object_entry.as_str())
        .is_none());
    assert!(json["layout"]["desktopLabels"]
        .get("obsolete-wallet")
        .is_none());
    assert!(json["layout"]["desktopLabels"].get("people").is_some());
    assert_eq!(json["layout"]["desktopHidden"], json!(["system", "people"]));
    assert_eq!(json["layout"]["taskbar"], json!(["system", "people"]));
    assert_eq!(json["layout"]["homeDock"], json!(["people"]));
    assert_eq!(json["layout"]["homePages"], json!([["system"], ["people"]]));
    assert_eq!(json["session"]["windows"].as_array().unwrap().len(), 2);
    assert_eq!(json["session"]["windows"][0]["target"], "people");
    assert_eq!(json["session"]["windows"][1]["target"], "system");
    assert_eq!(json["recent_targets"], json!(["people", "system"]));
}
#[cfg(unix)]
/// Archive opens only from Library. A window, shortcut or recent entry an
/// earlier release saved for it is dropped when Home loads its state, and
/// Library can still open it.
#[tokio::test]
async fn test_home_drops_a_saved_archive_window_and_library_still_opens_archive() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority_with_name(dir.path(), Some("admin"));
    write_test_browser_capsule(dir.path(), "archive-manager", "viewer", "Archive", None);
    let localhost_root = crate::auth::principal_localhost_root(&authority.principal_id);
    let state_uri = format!("{localhost_root}/.AppData/ElastOS/Home/browser-state.json");
    let state_path =
        elastos_common::localhost::rooted_localhost_fs_path(dir.path(), &state_uri).unwrap();
    std::fs::create_dir_all(state_path.parent().unwrap()).unwrap();
    crate::auth::write_principal_root_object(
        dir.path(),
        &authority.principal_id,
        &localhost_root,
        &state_uri,
        &state_path,
        &serde_json::to_vec(&json!({
            "schema": "elastos.home.browser-state/v1",
            "principal_id": authority.principal_id.clone(),
            "localhost_root": localhost_root.clone(),
            "layout": {
                "desktop": {
                    "archive-manager": { "x": 12, "y": 12 },
                    "system": { "x": 18, "y": 18 }
                },
                "taskbar": ["archive-manager", "system"]
            },
            "session": {
                "browser_context_id": "browser:test",
                "windows": [
                    { "target": "archive-manager", "active": true },
                    { "target": "system", "active": false }
                ]
            },
            "recent_targets": ["archive-manager", "system"]
        }))
        .unwrap(),
    )
    .unwrap();
    let app = gateway_router(test_state(dir.path()));
    let get = |uri: &'static str| {
        app.clone().oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri(uri)
                .header("x-elastos-home-token", authority.home_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
    };

    let loaded = get("/api/apps/home/state").await.unwrap();
    assert_eq!(loaded.status(), StatusCode::OK);
    let body = axum::body::to_bytes(loaded.into_body(), usize::MAX)
        .await
        .unwrap();
    let state: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        state["session"]["windows"],
        json!([{ "target": "system", "active": false }])
    );
    assert_eq!(state["recent_targets"], json!(["system"]));
    assert!(state["layout"]["desktop"].get("archive-manager").is_none());
    assert_eq!(state["layout"]["taskbar"], json!(["system"]));

    let summary = get("/api/apps/home/summary").await.unwrap();
    assert_eq!(summary.status(), StatusCode::OK);
    let body = axum::body::to_bytes(summary.into_body(), usize::MAX)
        .await
        .unwrap();
    let summary: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let targets = summary["targets"].as_array().unwrap();
    assert!(targets.iter().any(|target| target["target"] == "system"));
    assert!(!targets
        .iter()
        .any(|target| target["target"] == "archive-manager"));
    let catalog = capsule_catalog_summary(dir.path());
    let archive = catalog
        .capsules
        .iter()
        .find(|capsule| capsule.name == "archive-manager")
        .unwrap();
    assert!(
        !archive.launchable,
        "Marketplace must not offer Open for Archive"
    );
    assert!(home_launch_target(dir.path(), "archive-manager").is_some());
}
#[cfg(unix)]
/// Sharing opens from System only: it is not in the launcher, on the desktop
/// or in Marketplace, and a window, shortcut or recent entry an earlier release
/// saved for it is dropped when Home loads its state.
#[tokio::test]
async fn test_home_drops_a_saved_services_window_and_marketplace_does_not_list_services() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority_with_name(dir.path(), Some("admin"));
    let localhost_root = crate::auth::principal_localhost_root(&authority.principal_id);
    let state_uri = format!("{localhost_root}/.AppData/ElastOS/Home/browser-state.json");
    let state_path =
        elastos_common::localhost::rooted_localhost_fs_path(dir.path(), &state_uri).unwrap();
    std::fs::create_dir_all(state_path.parent().unwrap()).unwrap();
    crate::auth::write_principal_root_object(
        dir.path(),
        &authority.principal_id,
        &localhost_root,
        &state_uri,
        &state_path,
        &serde_json::to_vec(&json!({
            "schema": "elastos.home.browser-state/v1",
            "principal_id": authority.principal_id.clone(),
            "localhost_root": localhost_root.clone(),
            "layout": {
                "desktop": {
                    "services": { "x": 12, "y": 12 },
                    "system": { "x": 18, "y": 18 }
                },
                "taskbar": ["services", "system"]
            },
            "session": {
                "browser_context_id": "browser:test",
                "windows": [
                    { "target": "services", "active": true },
                    { "target": "system", "active": false }
                ]
            },
            "recent_targets": ["services", "system"]
        }))
        .unwrap(),
    )
    .unwrap();
    let app = gateway_router(test_state(dir.path()));
    let get = |uri: &'static str| {
        app.clone().oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri(uri)
                .header("x-elastos-home-token", authority.home_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
    };

    let loaded = get("/api/apps/home/state").await.unwrap();
    assert_eq!(loaded.status(), StatusCode::OK);
    let body = axum::body::to_bytes(loaded.into_body(), usize::MAX)
        .await
        .unwrap();
    let state: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        state["session"]["windows"],
        json!([{ "target": "system", "active": false }])
    );
    assert_eq!(state["recent_targets"], json!(["system"]));
    assert!(state["layout"]["desktop"].get("services").is_none());
    assert_eq!(state["layout"]["taskbar"], json!(["system"]));

    let summary = get("/api/apps/home/summary").await.unwrap();
    assert_eq!(summary.status(), StatusCode::OK);
    let body = axum::body::to_bytes(summary.into_body(), usize::MAX)
        .await
        .unwrap();
    let summary: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let targets = summary["targets"].as_array().unwrap();
    assert!(targets.iter().any(|target| target["target"] == "system"));
    assert!(!targets.iter().any(|target| target["target"] == "services"));
    assert!(
        !capsule_catalog_summary(dir.path())
            .capsules
            .iter()
            .any(|capsule| capsule.name == SERVICES_CAPSULE_ID),
        "Marketplace must not list Services"
    );

    // System opens it as a sealed app, which has no page and gets no address.
    let target = home_launch_target(dir.path(), SERVICES_CAPSULE_ID).unwrap();
    assert_eq!(target.attach_kind, "component");
    assert_eq!(
        (target.route.as_str(), target.title.as_str()),
        ("", "Sharing")
    );
    // It names one of its two pages and nothing else.
    for query in [
        json!({ "view": "everything" }),
        json!({ "view": "mine", "x": "1" }),
        json!({ "did": "did:key:z6Mkx" }),
    ] {
        let (status, _) = home_test_post_json(
            &app,
            "/api/apps/home/launch",
            &authority.home_token,
            "http://localhost:61180",
            json!({ "target": SERVICES_CAPSULE_ID, "query": query }),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}");
    }
    // A bookmarked Services page is not served.
    for path in [
        "/apps/services",
        "/apps/services/",
        "/apps/services/index.html",
    ] {
        let page = app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", "http://localhost:61180")
                    .uri(path)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(page.status(), StatusCode::NOT_FOUND, "{path}");
        let body = axum::body::to_bytes(page.into_body(), 1024).await.unwrap();
        assert_eq!(body, "web_projection_removed: services", "{path}");
    }
}
#[cfg(unix)]
#[tokio::test]
async fn test_home_browser_state_defaults_preserve_malformed_state_and_refuse_overwrite() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority_with_name(dir.path(), Some("admin"));
    let localhost_root = crate::auth::principal_localhost_root(&authority.principal_id);
    let state_path = elastos_common::localhost::rooted_localhost_fs_path(
        dir.path(),
        &format!("{localhost_root}/.AppData/ElastOS/Home/browser-state.json"),
    )
    .unwrap();
    std::fs::create_dir_all(state_path.parent().unwrap()).unwrap();
    std::fs::write(
        &state_path,
        format!(
            "{}{}",
            serde_json::to_string_pretty(&json!({
                "schema": "elastos.home.browser-state/v1",
                "principal_id": authority.principal_id.clone(),
                "localhost_root": localhost_root.clone(),
                "layout": { "desktopIconsVisible": false },
                "session": { "windows": [] },
                "recent_targets": ["system"]
            }))
            .unwrap(),
            "}"
        ),
    )
    .unwrap();
    let malformed_before = std::fs::read(&state_path).unwrap();

    let app = gateway_router(test_state(dir.path()));
    let loaded = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/apps/home/state")
                .header("x-elastos-home-token", authority.home_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(loaded.status(), StatusCode::OK);
    let loaded_body = axum::body::to_bytes(loaded.into_body(), usize::MAX)
        .await
        .unwrap();
    let loaded_json: serde_json::Value = serde_json::from_slice(&loaded_body).unwrap();
    assert_eq!(
        loaded_json["principal_id"].as_str().unwrap(),
        authority.principal_id
    );
    assert!(loaded_json["layout"].is_null());
    assert!(loaded_json["recent_targets"].as_array().unwrap().is_empty());
    assert_eq!(std::fs::read(&state_path).unwrap(), malformed_before);

    let summary = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/apps/home/summary")
                .header("x-elastos-home-token", authority.home_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(summary.status(), StatusCode::OK);
    assert_eq!(std::fs::read(&state_path).unwrap(), malformed_before);

    let updated = app
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .method("POST")
                .uri("/api/apps/home/state")
                .header("x-elastos-home-token", authority.home_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "layout": { "desktopIconsVisible": true },
                        "session": { "windows": [] },
                        "recent_targets": ["system"]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(updated.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(std::fs::read(&state_path).unwrap(), malformed_before);
}

#[cfg(unix)]
#[tokio::test]
async fn test_home_browser_state_defaults_preserve_protected_plaintext_and_refuse_overwrite() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority_with_name(dir.path(), Some("admin"));
    let protection =
        crate::auth::store_test_principal_root_protection(dir.path(), &authority.principal_id);
    let app = gateway_router(test_state(dir.path()));
    let state_path = elastos_common::localhost::rooted_localhost_fs_path(
        dir.path(),
        &format!(
            "{}/.AppData/ElastOS/Home/browser-state.json",
            protection.localhost_root
        ),
    )
    .unwrap();
    std::fs::create_dir_all(state_path.parent().unwrap()).unwrap();
    std::fs::write(
        &state_path,
        serde_json::to_vec_pretty(&json!({
            "schema": "elastos.home.browser-state/v1",
            "principal_id": authority.principal_id.clone(),
            "localhost_root": protection.localhost_root.clone(),
            "layout": { "desktopIconsVisible": false },
            "session": { "openWindows": [] },
            "recent_targets": ["system"]
        }))
        .unwrap(),
    )
    .unwrap();
    let plaintext_before = std::fs::read(&state_path).unwrap();

    let loaded = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/apps/home/state")
                .header("x-elastos-home-token", authority.home_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(loaded.status(), StatusCode::OK);
    let loaded_body = axum::body::to_bytes(loaded.into_body(), usize::MAX)
        .await
        .unwrap();
    let loaded_json: serde_json::Value = serde_json::from_slice(&loaded_body).unwrap();
    assert_eq!(
        loaded_json["principal_id"].as_str().unwrap(),
        authority.principal_id
    );
    assert!(loaded_json["layout"].is_null());
    assert!(loaded_json["recent_targets"].as_array().unwrap().is_empty());
    assert_eq!(std::fs::read(&state_path).unwrap(), plaintext_before);

    let summary = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/apps/home/summary")
                .header("x-elastos-home-token", authority.home_token.clone())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(summary.status(), StatusCode::OK);
    assert_eq!(std::fs::read(&state_path).unwrap(), plaintext_before);

    let updated = app
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .method("POST")
                .uri("/api/apps/home/state")
                .header("x-elastos-home-token", authority.home_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "layout": { "desktopIconsVisible": true },
                        "session": { "openWindows": [] },
                        "recent_targets": ["system"]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(updated.status(), StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(std::fs::read(&state_path).unwrap(), plaintext_before);
}

#[cfg(unix)]
pub(in crate::api) async fn launch_documents_with_runtime(
    url: &str,
) -> (StatusCode, serde_json::Value) {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    write_frame_coords(dir.path(), url, "fixture");
    home_test_post_json(
        &app,
        "/api/apps/home/launch",
        &granted_home_app_token(dir.path()),
        "http://localhost:61180",
        json!({"target":"documents"}),
    )
    .await
}

#[cfg(unix)]
#[tokio::test]
async fn test_home_launch_starts_system_capsule_and_reports_runtime() {
    let dir = tempfile::tempdir().unwrap();
    // A source Home starts again only through the named dev_mode opt-in.
    std::fs::write(dir.path().join("config.toml"), "dev_mode = true\n").unwrap();
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let _runtime = start_fake_runtime(dir.path(), bus, "system-peer").await;
    let app = gateway_router(test_state(dir.path()));
    let owner = passkey_authority(dir.path());

    let launch = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/apps/home/launch")
                .header(HOST, "localhost:61180")
                .header("origin", "http://localhost:61180")
                .header("sec-fetch-site", "same-origin")
                .header("referer", "http://localhost:61180/home/")
                .header("x-elastos-home-token", owner.home_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"target":"system"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(launch.status(), StatusCode::OK);
    let body = axum::body::to_bytes(launch.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_isolated_launch_route(payload["route"].as_str().unwrap(), "system");
    assert_eq!(payload["target"], "system");
    assert_eq!(payload["target_kind"], "app");
    assert_eq!(payload["launch_status"], "launched");
    assert_eq!(payload["capsule_id"], "wasm-system-instance");
    let system_token = launch_token_from_route(payload["route"].as_str().unwrap()).unwrap();

    let summary = app
        .oneshot(
            Request::builder()
                .uri("/api/apps/system/summary")
                .header(HOST, "localhost:61180")
                .header("origin", "null")
                .header("x-elastos-home-token", system_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(summary.status(), StatusCode::OK);
    let body = axum::body::to_bytes(summary.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["runtime"]["running"], true);
    assert!(payload["runtime"]["note"].is_null());
    assert_eq!(payload["runtime_log"]["available"], true);
    assert!(payload["runtime_log"]["events"]
        .as_array()
        .unwrap()
        .iter()
        .any(|event| event["kind"] == "capsule_launch"));
}

#[cfg(unix)]
#[tokio::test]
async fn test_home_launch_starts_chat_room_capsule_and_reports_runtime_activity() {
    let dir = tempfile::tempdir().unwrap();
    // A source Home starts again only through the named dev_mode opt-in.
    std::fs::write(dir.path().join("config.toml"), "dev_mode = true\n").unwrap();
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let runtime = start_fake_runtime(dir.path(), bus, "chat-room-peer").await;
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority(dir.path());

    let launch = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/apps/home/launch")
                .header(HOST, "localhost:61180")
                .header("origin", "http://localhost:61180")
                .header("sec-fetch-site", "same-origin")
                .header("referer", "http://localhost:61180/home/")
                .header("x-elastos-home-token", authority.home_token.as_str())
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"target":"chat-room"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(launch.status(), StatusCode::OK);
    let body = axum::body::to_bytes(launch.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_isolated_launch_route(payload["route"].as_str().unwrap(), "chat-room");
    assert_eq!(payload["target"], "chat-room");
    assert_eq!(payload["target_kind"], "app");
    assert_eq!(payload["launch_status"], "launched");
    assert_eq!(payload["capsule_id"], "wasm-chat-room-instance");
    let launch_requests = runtime.launch_requests.lock().await;
    let launch_request = launch_requests.last().expect("runtime launch request");
    assert!(
        launch_request.get("principal_id").is_none(),
        "Home must not send raw principal_id authority to runtime launches"
    );
    let launch_grant = launch_request["launch_grant"]
        .as_str()
        .expect("runtime launch request includes signed launch_grant");
    let mut headers = HeaderMap::new();
    headers.insert("x-elastos-home-token", launch_grant.parse().unwrap());
    let grant_context = require_internal_shell_launch_grant_principal(
        dir.path(),
        &headers,
        &[CHAT_ROOM_CAPSULE_ID],
    )
    .expect("runtime launch grant validates for chat-room");
    assert_eq!(grant_context.0.principal_str(), authority.principal_id);

    let summary = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/apps/system/summary")
                .header(HOST, "localhost:61180")
                .header("origin", "null")
                .header("x-elastos-home-token", authority.system_token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(summary.status(), StatusCode::OK);
    let body = axum::body::to_bytes(summary.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        payload["runtime"]["running"],
        serde_json::Value::Bool(true),
        "{}",
        String::from_utf8_lossy(&body)
    );
    assert!(payload["runtime_log"]["events"]
        .as_array()
        .unwrap()
        .iter()
        .any(|event| event["kind"] == "capsule_launch"
            && event["summary"]
                .as_str()
                .unwrap_or_default()
                .contains("chat-room")));

    // The Runtime audit log covers the whole host; a guest gets none of it (#404).
    let guest = passkey_authority_with_name_role(
        dir.path(),
        Some("guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let summary = app
        .oneshot(
            Request::builder()
                .uri("/api/apps/system/summary")
                .header(HOST, "localhost:61180")
                .header("origin", "null")
                .header("x-elastos-home-token", guest.system_token.as_str())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(summary.status(), StatusCode::OK);
    let body = axum::body::to_bytes(summary.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["runtime"]["running"], true);
    assert_eq!(payload["runtime_log"]["available"], false);
    assert_eq!(payload["runtime_log"]["events"], json!([]));
    assert!(payload["runtime_log"]["total_in_memory"].is_null());
    assert_eq!(
        payload["runtime_log"]["note"],
        "Only an admin can see Home activity."
    );
}

#[cfg(unix)]
#[tokio::test]
async fn test_home_launch_rejects_source_wasi_materialization() {
    let dir = tempfile::tempdir().unwrap();
    write_test_browser_capsule(
        dir.path(),
        "test-wasm-viewer",
        "app",
        "WASM test capsule",
        None,
    );
    let archive_dir = dir.path().join("capsules").join("test-wasm-viewer");
    let built_wasm = archive_dir
        .join("target")
        .join("wasm32-wasip1")
        .join("release")
        .join("test-wasm-viewer.wasm");
    std::fs::create_dir_all(built_wasm.parent().unwrap()).unwrap();
    std::fs::write(&built_wasm, b"\0asm").unwrap();
    assert!(!archive_dir.join("archive-manager.wasm").exists());

    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let runtime = start_fake_runtime(dir.path(), bus, "archive-peer").await;
    let app = gateway_router(test_state(dir.path()));

    let launch = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/apps/home/launch")
                .header(HOST, "localhost:61180")
                .header("origin", "http://localhost:61180")
                .header("sec-fetch-site", "same-origin")
                .header("referer", "http://localhost:61180/home/")
                .header("x-elastos-home-token", granted_home_app_token(dir.path()))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"target":"test-wasm-viewer"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(launch.status(), StatusCode::OK);
    let body = axum::body::to_bytes(launch.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["launch_status"], "failed");
    assert!(payload["launch_detail"]
        .as_str()
        .unwrap_or_default()
        .contains("WASI Preview 1 product capsules are no longer materialized"));

    let launch_requests = runtime.launch_requests.lock().await;
    assert!(
        launch_requests.is_empty(),
        "legacy WASI materialization must fail before Runtime launch"
    );
    assert!(
        !archive_dir.join("test-wasm-viewer.wasm").exists(),
        "source tree should not be dirtied with generated WASI artifacts"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn test_home_launch_reports_system_launch_failure_when_runtime_cannot_start() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let owner = passkey_authority(dir.path());

    let launch = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/apps/home/launch")
                .header(HOST, "localhost:61180")
                .header("origin", "http://localhost:61180")
                .header("sec-fetch-site", "same-origin")
                .header("referer", "http://localhost:61180/home/")
                .header("x-elastos-home-token", owner.home_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"target":"system"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(launch.status(), StatusCode::OK);
    let body = axum::body::to_bytes(launch.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_isolated_launch_route(payload["route"].as_str().unwrap(), "system");
    assert_eq!(payload["launch_status"], "failed");
    assert!(payload["launch_detail"]
        .as_str()
        .unwrap()
        .contains("managed local runtime could not start"));
    let system_token = launch_token_from_route(payload["route"].as_str().unwrap()).unwrap();

    let summary = app
        .oneshot(
            Request::builder()
                .uri("/api/apps/system/summary")
                .header(HOST, "localhost:61180")
                .header("origin", "null")
                .header("x-elastos-home-token", system_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(summary.status(), StatusCode::OK);
    let body = axum::body::to_bytes(summary.into_body(), usize::MAX)
        .await
        .unwrap();
    let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(payload["runtime"]["running"], false);
    assert_eq!(payload["runtime_log"]["available"], false);
    assert!(payload["runtime_log"]["note"]
        .as_str()
        .unwrap()
        .contains("Local runtime is not running"));
}

#[test]
fn resolve_capsule_dir_prefers_installed_capsule_before_dev_tree_copy() {
    let dir = tempfile::tempdir().unwrap();
    write_test_capsule_manifest(dir.path(), SYSTEM_CAPSULE_ID);

    let capsule_dir =
        resolve_capsule_dir(dir.path(), SYSTEM_CAPSULE_ID).expect("installed system capsule path");
    assert_eq!(
        capsule_dir,
        dir.path().join("capsules").join(SYSTEM_CAPSULE_ID)
    );
}

fn assert_rejects_unknown_gateway_field<T: serde::de::DeserializeOwned>(value: serde_json::Value) {
    let err = match serde_json::from_value::<T>(value) {
        Ok(_) => panic!("expected request body to reject unknown fields"),
        Err(err) => err.to_string(),
    };
    assert!(err.contains("unknown field"), "{err}");
}

#[test]
fn test_system_request_bodies_reject_hidden_authority_fields() {
    assert_rejects_unknown_gateway_field::<HomeBrowserStateUpdate>(json!({
        "session": null,
        "principal_id": "person:local:other"
    }));
    assert_rejects_unknown_gateway_field::<HomeActiveShellUpdate>(json!({
        "active": "home-gui",
        "route": "/apps/home/"
    }));
    assert_rejects_unknown_gateway_field::<PeopleProfileUpdateRequest>(json!({
        "display_name": "alice",
        "did": "did:elastos:alice"
    }));
    assert_rejects_unknown_gateway_field::<SystemBackgroundOverlayRequest>(json!({
        "enabled": true,
        "opacity": 0.25,
        "storage_path": "localhost://Users/self"
    }));
    assert_rejects_unknown_gateway_field::<SystemGuestRegistrationRequest>(json!({
        "enabled": true,
        "role": "admin"
    }));
}

#[test]
fn test_wallet_request_bodies_reject_hidden_authority_fields() {
    assert_rejects_unknown_gateway_field::<WalletApprovalRejectRequest>(json!({
        "reason": "no",
        "force": true
    }));
    assert_rejects_unknown_gateway_field::<WalletApprovalApproveRequest>(json!({
        "reason": "ok",
        "raw_signature": "0x00"
    }));
    assert_rejects_unknown_gateway_field::<WalletApprovalCompleteRequest>(json!({
        "payload_hash": "hash",
        "signature": "0xsig",
        "signer": "0xsigner",
        "private_key": "must-not-be-accepted"
    }));
    assert_rejects_unknown_gateway_field::<SystemWalletManagedCreateRequest>(json!({
        "chain_namespace": "eip155:20",
        "label": "Built-in",
        "seed_phrase": "must-not-be-accepted"
    }));
    assert_rejects_unknown_gateway_field::<SystemWalletDefaultRequest>(json!({
        "account_id": "account:test",
        "chain_namespace": "eip155:20",
        "intent": "personal_sign",
        "rpc_url": "https://example.invalid"
    }));
}

#[test]
fn test_home_and_inbox_request_bodies_reject_hidden_authority_fields() {
    assert_rejects_unknown_gateway_field::<HomeLaunchRequest>(json!({
        "target": "chat-room",
        "principal_id": "person:local:other"
    }));
    assert_rejects_unknown_gateway_field::<InboxActionRequest>(json!({
        "action_id": "wallet:test",
        "approve": true
    }));
}

#[test]
fn test_chat_request_bodies_reject_hidden_identity_fields() {
    assert_rejects_unknown_gateway_field::<RoomPollBody>(json!({
        "since": 1,
        "principal_id": "person:local:other"
    }));
    assert_rejects_unknown_gateway_field::<RoomSendBody>(json!({
        "request_id": "chat-message:test",
        "body": "hello",
        "sender_id": "did:key:forged"
    }));
    assert_rejects_unknown_gateway_field::<ChatRoomAccessPolicyBody>(json!({
        "allow_guest_invites": true,
        "allow_member_invites": true,
        "allow_members_to_host_guests": false,
        "admin_override": true
    }));
    assert_rejects_unknown_gateway_field::<ChatRoomMemberInviteBody>(json!({
        "member_did": "did:key:z6Mktest",
        "capability_token": "must-not-be-accepted"
    }));
    assert_rejects_unknown_gateway_field::<ChatRoomMemberRemoveBody>(json!({
        "member_did": "did:key:z6Mktest",
        "delete_history": true
    }));
    assert_rejects_unknown_gateway_field::<ChatRoomInviteRevokeBody>(json!({
        "invite_id": "invite:test",
        "member_did": "did:key:z6Mktest"
    }));
    assert_rejects_unknown_gateway_field::<RoomUploadStartBody>(json!({
        "file_name": "note.md",
        "mime_type": "text/markdown",
        "size_bytes": 10,
        "ipfs_gateway": "https://example.invalid/ipfs"
    }));
}

#[cfg(unix)]
#[tokio::test]
async fn test_home_appearance_preferences_are_principal_scoped_and_exact_one_field() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let admin = passkey_authority_with_name(dir.path(), Some("admin"));
    let guest = passkey_authority_with_name_role(
        dir.path(),
        Some("guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    crate::auth::store_test_principal_root_protection(dir.path(), &admin.principal_id);
    crate::auth::store_test_principal_root_protection(dir.path(), &guest.principal_id);

    let (status, initial) = home_test_get_json(
        &app,
        "/api/apps/system/summary",
        &admin.system_token,
        "null",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        initial["appearance"]["schema"],
        "elastos.home.appearance/v1"
    );
    assert_eq!(initial["appearance"]["revision"], 0);
    assert_eq!(initial["appearance"]["theme"], "dark");
    assert_eq!(initial["appearance"]["accent"], "blue");
    assert_eq!(initial["appearance"]["accent_custom"], "#4f7fff");
    assert_eq!(initial["appearance"]["dock_auto_hide"], false);
    assert_eq!(initial["appearance"]["sounds"], false);
    assert_eq!(initial["appearance"]["focus_mode"], false);

    let (status, theme_updated) = home_test_post_json(
        &app,
        "/api/apps/system/appearance/preferences",
        &admin.system_token,
        "null",
        json!({ "theme": "light" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(theme_updated["revision"], 1);
    assert_eq!(theme_updated["theme"], "light");
    assert_eq!(theme_updated["accent"], "blue");

    let (status, custom_updated) = home_test_post_json(
        &app,
        "/api/apps/system/appearance/preferences",
        &admin.system_token,
        "null",
        json!({ "accent_custom": "#ABCDEF" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(custom_updated["revision"], 2);
    assert_eq!(custom_updated["accent_custom"], "#abcdef");
    assert_eq!(custom_updated["accent"], "blue");

    let (status, accent_updated) = home_test_post_json(
        &app,
        "/api/apps/system/appearance/preferences",
        &admin.system_token,
        "null",
        json!({ "accent": "custom" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(accent_updated["revision"], 3);
    assert_eq!(accent_updated["accent"], "custom");
    assert_eq!(accent_updated["accent_custom"], "#abcdef");

    let (status, dock_updated) = home_test_post_json(
        &app,
        "/api/apps/home/appearance/preferences",
        &admin.home_token,
        "http://localhost:61180",
        json!({ "dock_auto_hide": true }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(dock_updated["revision"], 4);
    assert_eq!(dock_updated["dock_auto_hide"], true);
    assert_eq!(dock_updated["theme"], "light");
    assert_eq!(dock_updated["accent"], "custom");

    let (status, sounds_updated) = home_test_post_json(
        &app,
        "/api/apps/home/appearance/preferences",
        &admin.home_token,
        "http://localhost:61180",
        json!({ "sounds": true }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(sounds_updated["revision"], 5);
    assert_eq!(sounds_updated["sounds"], true);

    let (status, focus_updated) = home_test_post_json(
        &app,
        "/api/apps/system/appearance/preferences",
        &admin.system_token,
        "null",
        json!({ "focus_mode": true }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(focus_updated["revision"], 6);
    assert_eq!(focus_updated["focus_mode"], true);
    assert_eq!(focus_updated["theme"], "light");
    assert_eq!(focus_updated["accent"], "custom");
    assert_eq!(focus_updated["accent_custom"], "#abcdef");
    assert_eq!(focus_updated["dock_auto_hide"], true);
    assert_eq!(focus_updated["sounds"], true);

    let (status, home_summary) = home_test_get_json(
        &app,
        "/api/apps/home/summary",
        &admin.home_token,
        "http://localhost:61180",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(home_summary["appearance"], focus_updated);

    let (status, guest_summary) = home_test_get_json(
        &app,
        "/api/apps/system/summary",
        &guest.system_token,
        "null",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(guest_summary["appearance"]["revision"], 0);
    assert_eq!(guest_summary["appearance"]["theme"], "dark");
    assert_eq!(guest_summary["appearance"]["accent"], "blue");
    assert_eq!(guest_summary["appearance"]["accent_custom"], "#4f7fff");
    assert_eq!(guest_summary["appearance"]["dock_auto_hide"], false);
    assert_eq!(guest_summary["appearance"]["sounds"], false);
    assert_eq!(guest_summary["appearance"]["focus_mode"], false);

    let (status, guest_updated) = home_test_post_json(
        &app,
        "/api/apps/system/appearance/preferences",
        &guest.system_token,
        "null",
        json!({ "theme": "auto" }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(guest_updated["revision"], 1);
    assert_eq!(guest_updated["theme"], "auto");
    assert_eq!(guest_updated["accent"], "blue");

    let (status, admin_after_guest) = home_test_get_json(
        &app,
        "/api/apps/system/summary",
        &admin.system_token,
        "null",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(admin_after_guest["appearance"], focus_updated);

    for payload in [
        json!({}),
        json!({ "theme": "dark", "sounds": false }),
        json!({ "accent_custom": "blue" }),
        json!({ "theme": "neon" }),
        json!({ "accent": "teal" }),
    ] {
        let response = app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .method("POST")
                    .uri("/api/apps/system/appearance/preferences")
                    .header("x-elastos-home-token", &admin.system_token)
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(payload.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    let persisted_app = gateway_router(test_state(dir.path()));
    let (status, reloaded_admin) = home_test_get_json(
        &persisted_app,
        "/api/apps/home/summary",
        &admin.home_token,
        "http://localhost:61180",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(reloaded_admin["appearance"], focus_updated);

    let (status, reloaded_guest) = home_test_get_json(
        &persisted_app,
        "/api/apps/system/summary",
        &guest.system_token,
        "null",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(reloaded_guest["appearance"]["theme"], "auto");
    assert_eq!(reloaded_guest["appearance"]["focus_mode"], false);
}

#[cfg(unix)]
#[tokio::test]
async fn test_home_appearance_preferences_fail_closed_and_signed_out_defaults_stay_fixed() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));

    let unsigned = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .uri("/api/apps/home/summary")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unsigned.status(), StatusCode::FORBIDDEN);
    // Unit-test the fixed signed-out projection independently of API admission.
    let signed_out_model =
        gateway_home_system::home_summary(State(test_state(dir.path())), HeaderMap::new()).await;
    assert_eq!(signed_out_model.status(), StatusCode::OK);
    let unsigned_body = axum::body::to_bytes(signed_out_model.into_body(), usize::MAX)
        .await
        .unwrap();
    let unsigned_payload: serde_json::Value = serde_json::from_slice(&unsigned_body).unwrap();
    assert_eq!(unsigned_payload["appearance"]["revision"], 0);
    assert_eq!(unsigned_payload["appearance"]["theme"], "dark");
    assert_eq!(unsigned_payload["appearance"]["accent"], "blue");
    assert_eq!(unsigned_payload["appearance"]["accent_custom"], "#4f7fff");
    assert_eq!(unsigned_payload["appearance"]["dock_auto_hide"], false);
    assert_eq!(unsigned_payload["appearance"]["sounds"], false);
    assert_eq!(unsigned_payload["appearance"]["focus_mode"], false);

    let authority = passkey_authority_with_name(dir.path(), Some("admin"));
    crate::auth::store_test_principal_root_protection(dir.path(), &authority.principal_id);
    let localhost_root = crate::auth::principal_localhost_root(&authority.principal_id);
    let object_uri = format!(
        "{}/.AppData/ElastOS/Home/Appearance/preferences.json",
        localhost_root
    );
    let path = rooted_localhost_fs_path(dir.path(), &object_uri).unwrap();
    if let Some(parent) = path.parent() {
        crate::auth::create_owner_only_dir_all(dir.path(), parent).unwrap();
    }
    crate::auth::write_principal_root_object(
        dir.path(),
        &authority.principal_id,
        &localhost_root,
        &object_uri,
        &path,
        b"not-json",
    )
    .unwrap();

    let corrupt_summary = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/system/summary")
                .header("x-elastos-home-token", &authority.system_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(corrupt_summary.status(), StatusCode::INTERNAL_SERVER_ERROR);

    let corrupt_write = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .method("POST")
                .uri("/api/apps/home/appearance/preferences")
                .header("x-elastos-home-token", &authority.home_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"theme":"light"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(corrupt_write.status(), StatusCode::INTERNAL_SERVER_ERROR);

    for invalid_preferences in [
        json!({
            "schema": "wrong.schema/v1",
            "revision": 0,
            "theme": "dark",
            "accent": "blue",
            "accent_custom": "#4f7fff",
            "dock_auto_hide": false,
            "sounds": false,
            "focus_mode": false
        }),
        json!({
            "schema": "elastos.home.appearance.preferences/v1",
            "revision": 0,
            "theme": "neon",
            "accent": "blue",
            "accent_custom": "#4f7fff",
            "dock_auto_hide": false,
            "sounds": false,
            "focus_mode": false
        }),
        json!({
            "schema": "elastos.home.appearance.preferences/v1",
            "revision": 0,
            "theme": "dark",
            "accent": "teal",
            "accent_custom": "#4f7fff",
            "dock_auto_hide": false,
            "sounds": false,
            "focus_mode": false
        }),
        json!({
            "schema": "elastos.home.appearance.preferences/v1",
            "revision": 9_007_199_254_740_992u64,
            "theme": "dark",
            "accent": "blue",
            "accent_custom": "#4f7fff",
            "dock_auto_hide": false,
            "sounds": false,
            "focus_mode": false
        }),
        json!({
            "schema": "elastos.home.appearance.preferences/v1",
            "revision": 0,
            "theme": "dark",
            "accent": "blue",
            "accent_custom": "#ABCDEF",
            "dock_auto_hide": false,
            "sounds": false,
            "focus_mode": false
        }),
        json!({
            "schema": "elastos.home.appearance.preferences/v1",
            "revision": 0,
            "theme": "dark",
            "accent": "blue",
            "accent_custom": " #abcdef ",
            "dock_auto_hide": false,
            "sounds": false,
            "focus_mode": false
        }),
    ] {
        crate::auth::write_principal_root_object(
            dir.path(),
            &authority.principal_id,
            &localhost_root,
            &object_uri,
            &path,
            invalid_preferences.to_string().as_bytes(),
        )
        .unwrap();

        let stored_read = app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", "null")
                    .uri("/api/apps/system/summary")
                    .header("x-elastos-home-token", &authority.system_token)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(stored_read.status(), StatusCode::INTERNAL_SERVER_ERROR);

        let stored_write = app
            .clone()
            .oneshot(
                test_browser_request("localhost:61180", "http://localhost:61180")
                    .method("POST")
                    .uri("/api/apps/home/appearance/preferences")
                    .header("x-elastos-home-token", &authority.home_token)
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"theme":"light"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(stored_write.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

    crate::auth::write_principal_root_object(
        dir.path(),
        &authority.principal_id,
        &localhost_root,
        &object_uri,
        &path,
        json!({
            "schema": "elastos.home.appearance.preferences/v1",
            "revision": 9_007_199_254_740_991u64,
            "theme": "dark",
            "accent": "blue",
            "accent_custom": "#4f7fff",
            "dock_auto_hide": false,
            "sounds": false,
            "focus_mode": false
        })
        .to_string()
        .as_bytes(),
    )
    .unwrap();

    let max_revision_write = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .method("POST")
                .uri("/api/apps/home/appearance/preferences")
                .header("x-elastos-home-token", &authority.home_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"theme":"light"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        max_revision_write.status(),
        StatusCode::INTERNAL_SERVER_ERROR
    );

    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();

    let non_regular_read = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .uri("/api/apps/system/summary")
                .header("x-elastos-home-token", &authority.system_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(non_regular_read.status(), StatusCode::INTERNAL_SERVER_ERROR);

    let non_regular_write = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .method("POST")
                .uri("/api/apps/home/appearance/preferences")
                .header("x-elastos-home-token", &authority.home_token)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"theme":"light"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        non_regular_write.status(),
        StatusCode::INTERNAL_SERVER_ERROR
    );
}

fn services_model_offer(fixture: &ServicesContactFixture) -> String {
    format!(
        "offer:{}:model",
        home_people_contact_id(&fixture.profile.document().profile_did)
    )
}

fn services_engine_offer(fixture: &ServicesContactFixture) -> String {
    format!(
        "offer:{}:browser-engine",
        home_people_contact_id(&fixture.profile.document().profile_did)
    )
}

#[cfg(unix)]
#[tokio::test]
async fn test_private_engine_request_requires_share_before_inbox_approval() {
    for model_shared in [false, true] {
        let left = tempfile::tempdir().unwrap();
        let right = tempfile::tempdir().unwrap();
        let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
        let (trusted_key, _) = generate_keypair();
        let network =
            configured_discovery_network_profile_for_test(&trusted_key, "services-contacts");
        let alice =
            services_contact_fixture(left.path(), "Alice", bus.clone(), network.clone()).await;
        let bob = services_contact_fixture(right.path(), "Bob", bus, network).await;
        accept_services_contact_pair(&alice, &bob);
        std::fs::create_dir_all(right.path().join("config")).unwrap();
        std::fs::write(
            right.path().join("config/browser-engine-adapter.json"),
            "{}",
        )
        .unwrap();
        std::fs::create_dir_all(right.path().join("bin")).unwrap();
        std::fs::write(right.path().join("bin/model-provider"), b"").unwrap();
        // Bob shares something else. A Home that shares nothing is not on the
        // line and gets no request (a_home_is_on_the_services_line_...).
        std::fs::write(right.path().join("config/exit-provider.json"), "{}").unwrap();
        let shared = if model_shared {
            MODEL_LOCAL_OFFER
        } else {
            "local:provider:browser-exit"
        };
        let services_token =
            app_token_for_authority(right.path(), SERVICES_CAPSULE_ID, &bob.authority);
        let (status, _) = services_contact_post(
            &bob.app,
            &services_token,
            "/api/apps/services/offers",
            json!({"offer_id":shared,"section":"mine","selected":true}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);

        let alice_token =
            app_token_for_authority(left.path(), SERVICES_CAPSULE_ID, &alice.authority);
        let (status, _) = services_contact_post(
            &alice.app,
            &alice_token,
            "/api/apps/services/offers",
            json!({"offer_id":services_engine_offer(&bob),"section":"others","selected":true}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = home_test_post_json(
            &bob.app,
            "/api/apps/home/launch",
            &bob.authority.home_token,
            "http://localhost:61180",
            json!({"target":INBOX_CAPSULE_ID}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let inbox_token = app_token_for_authority(right.path(), INBOX_CAPSULE_ID, &bob.authority);
        let (_, inbox) =
            home_test_get_json(&bob.app, "/api/apps/inbox/summary", &inbox_token, "null").await;
        let request = inbox["notifications"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["kind"] == "service_access_request")
            .unwrap();
        assert!(request["body"]
            .as_str()
            .unwrap()
            .contains("Your Browser Engine is not shared, so this request cannot be approved."));
        let action = request["action_ref"]["action_id"]
            .as_str()
            .unwrap()
            .to_string();
        let (status, message) = services_contact_post(
            &bob.app,
            &inbox_token,
            "/api/apps/inbox/actions",
            json!({"action_id":action}),
        )
        .await;
        assert!(!status.is_success());
        assert!(
            message.contains("Your Browser Engine is not shared"),
            "{message}"
        );
        let (_, still_pending) =
            home_test_get_json(&bob.app, "/api/apps/inbox/summary", &inbox_token, "null").await;
        assert!(still_pending["notifications"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["action_ref"]["action_id"] == action));

        let (status, _) = services_contact_post(
            &bob.app,
            &services_token,
            "/api/apps/services/offers",
            json!({"offer_id":"local:provider:browser-engine","section":"mine","selected":true}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let (_, services) = home_test_get_json(
            &bob.app,
            "/api/apps/services/summary",
            &services_token,
            "null",
        )
        .await;
        assert!(services["local_offers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|offer| offer["offer_id"] == "local:provider:browser-engine"));
        assert_eq!(
            services["local_offers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|offer| offer["offer_id"] == MODEL_LOCAL_OFFER),
            model_shared
        );
        let (_, ready_inbox) =
            home_test_get_json(&bob.app, "/api/apps/inbox/summary", &inbox_token, "null").await;
        assert!(!ready_inbox["notifications"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["action_ref"]["action_id"] == action)
            .unwrap()["body"]
            .as_str()
            .unwrap()
            .contains("is private"));
        let (status, message) = services_contact_post(
            &bob.app,
            &inbox_token,
            "/api/apps/inbox/actions",
            json!({"action_id":action}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{message}");
        let (_, services) = home_test_get_json(
            &bob.app,
            "/api/apps/services/summary",
            &services_token,
            "null",
        )
        .await;
        assert_eq!(
            services["local_offers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|offer| offer["offer_id"] == MODEL_LOCAL_OFFER),
            model_shared
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn test_services_inbox_request_copy_matches_engine_or_exit_and_exact_approval() {
    for (engine, service_name, offer_name, approval_text) in [
        (
            true,
            "Browser Engine",
            "Bob's Browser Engine",
            "Approval allows the requested Browser Engine operations through your Runtime.",
        ),
        (
            false,
            "Browser Exit Node",
            "Bob's Browser Exit",
            "Approval records your intent; Browser access still requires an installed remote Exit grant.",
        ),
    ] {
        let left = tempfile::tempdir().unwrap();
        let right = tempfile::tempdir().unwrap();
        let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
        let (trusted_key, _) = generate_keypair();
        let network = configured_discovery_network_profile_for_test(&trusted_key, "services-contacts");
        let alice = services_contact_fixture(left.path(), "Alice", bus.clone(), network.clone()).await;
        let bob = services_contact_fixture(right.path(), "Bob", bus, network).await;
        accept_services_contact_pair(&alice, &bob);
        let action = if engine {
            services_contact_pending_engine_request(left.path(), right.path(), &alice, &bob).await
        } else {
            services_contact_pending_request(left.path(), right.path(), &alice, &bob).await
        };
        let token = app_token_for_authority(right.path(), INBOX_CAPSULE_ID, &bob.authority);
        let (status, inbox) =
            home_test_get_json(&bob.app, "/api/apps/inbox/summary", &token, "null").await;
        assert_eq!(status, StatusCode::OK);
        let entries = inbox["notifications"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|entry| entry["kind"] == "service_access_request")
            .collect::<Vec<_>>();
        assert_eq!(entries.len(), 1, "{inbox}");
        let entry = entries[0];
        assert_eq!(entry["title"], format!("Alice requests your {service_name}"));
        assert_eq!(
            entry["body"],
            format!("Alice wants to use {offer_name}. {approval_text}")
        );
        // Inbox owns the decision; Services is hidden, so nothing points at it.
        assert_eq!(entry["source_app"], INBOX_CAPSULE_ID);
        assert_eq!(entry["action_ref"]["app"], INBOX_CAPSULE_ID);
        assert_eq!(entry["action_ref"]["action_id"], action);
        assert_eq!(
            entry["id"],
            format!(
                "service-access-request:{}",
                action.strip_prefix("service-approve-request:").unwrap()
            )
        );
        assert_eq!(entry["read"], false);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn test_inbox_projects_approved_model_grant_outside_pending_counts() {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let authority = passkey_authority_with_profile(dir.path(), "Mac");
    let now = crate::auth::now_ts();
    let localhost_root = crate::auth::principal_localhost_root(&authority.principal_id);
    write_home_principal_object_json_for_authority(
        dir.path(),
        &authority,
        "services-requests.json",
        json!({
            "schema": "elastos.services.requests/v1",
            "principal_id": authority.principal_id,
            "localhost_root": localhost_root,
            "updated_at": now,
            "requests": {
                "pending-exit-1": {
                    "request_id": "pending-exit-1",
                    "offer_id": "local:provider:browser-exit",
                    "service_uri": "elastos://peer/browser-exit",
                    "service_kind": "remote_exit",
                    "service_display_name": "Mac Browser Exit",
                    "requester_peer_id": "peer-alice",
                    "requester_did": "did:key:alice",
                    "requester_principal_id": "person:local:alice",
                    "requester_display_name": "Alice",
                    "created_at": now,
                    "updated_at": now,
                    "status": "pending",
                    "authenticated_request": true
                },
                "approved-model-1": {
                    "request_id": "approved-model-1",
                    "offer_id": "local:provider:model",
                    "service_uri": "elastos://peer/model",
                    "service_kind": "remote_model",
                    "service_display_name": "Mac model",
                    "requester_peer_id": "peer-seed",
                    "requester_did": "did:key:seed",
                    "requester_principal_id": "seed-principal-a",
                    "requester_display_name": "Seed",
                    "created_at": now,
                    "updated_at": now,
                    "status": "approved",
                    "authenticated_request": true,
                    "grant_expires_at": now + 3600
                },
                "expired-model-1": {
                    "request_id": "expired-model-1",
                    "offer_id": "local:provider:model",
                    "service_uri": "elastos://peer/model",
                    "service_kind": "remote_model",
                    "service_display_name": "Mac model",
                    "requester_peer_id": "peer-old",
                    "requester_did": "did:key:old",
                    "requester_principal_id": "seed-principal-old",
                    "requester_display_name": "Old",
                    "created_at": now - 10,
                    "updated_at": now - 10,
                    "status": "approved",
                    "authenticated_request": true,
                    "grant_expires_at": now - 1
                },
                "approved-engine-1": {
                    "request_id": "approved-engine-1",
                    "offer_id": "local:provider:browser-engine",
                    "service_uri": "elastos://peer/browser-engine",
                    "service_kind": "browser_engine",
                    "service_display_name": "Mac Browser Engine",
                    "requester_peer_id": "peer-engine",
                    "requester_did": "did:key:engine",
                    "requester_principal_id": "seed-principal-engine",
                    "requester_display_name": "Engine",
                    "created_at": now,
                    "updated_at": now,
                    "status": "approved",
                    "authenticated_request": true,
                    "grant_expires_at": now + 3600
                }
            }
        }),
    );
    let app = gateway_router(test_state(dir.path()));
    let (status, _) = home_test_post_json(
        &app,
        "/api/apps/home/launch",
        &authority.home_token,
        "http://localhost:61180",
        json!({ "target": INBOX_CAPSULE_ID }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let token = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &authority);
    let (status, inbox) = home_test_get_json(&app, "/api/apps/inbox/summary", &token, "null").await;
    assert_eq!(status, StatusCode::OK, "{inbox}");
    let notifications = &inbox["notifications"];
    assert_eq!(notifications["unread_count"], 1, "{inbox}");
    assert_eq!(notifications["attention_count"], 1, "{inbox}");
    let entries = notifications["entries"].as_array().unwrap();
    let pending = entries
        .iter()
        .filter(|entry| entry["kind"] == "service_access_request")
        .collect::<Vec<_>>();
    let grants = entries
        .iter()
        .filter(|entry| entry["kind"] == "service_access_grant")
        .collect::<Vec<_>>();
    assert_eq!(pending.len(), 1, "{inbox}");
    assert_eq!(grants.len(), 1, "{inbox}");
    let grant = grants[0];
    assert_eq!(grant["id"], "service-access-grant:approved-model-1");
    assert_eq!(grant["title"], "Seed may use your AI model");
    assert_eq!(
        grant["body"],
        "Seed may use Mac model. Revoke access to stop new runs and cancel open runs."
    );
    assert_eq!(
        grant["action_ref"]["action_id"],
        "service-deny-request:approved-model-1"
    );
    assert_eq!(grant["source_app"], INBOX_CAPSULE_ID);
    assert_eq!(grant["action_ref"]["app"], INBOX_CAPSULE_ID);
    assert_eq!(grant["read"], true);
    assert_eq!(grant["severity"], "info");
    assert!(
        !entries.iter().any(|entry| {
            entry["id"] == "service-access-grant:expired-model-1"
                || entry["id"] == "service-access-grant:approved-engine-1"
                || entry["id"] == "service-access-request:approved-model-1"
        }),
        "{inbox}"
    );

    let other = passkey_authority_with_name_role(
        dir.path(),
        Some("other"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let (status, _) = home_test_post_json(
        &app,
        "/api/apps/home/launch",
        &other.home_token,
        "http://localhost:61180",
        json!({ "target": INBOX_CAPSULE_ID }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let other_token = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &other);
    let (status, other_inbox) =
        home_test_get_json(&app, "/api/apps/inbox/summary", &other_token, "null").await;
    assert_eq!(status, StatusCode::OK, "{other_inbox}");
    assert_eq!(
        other_inbox["notifications"]["unread_count"], 0,
        "{other_inbox}"
    );
    assert_eq!(
        other_inbox["notifications"]["attention_count"], 0,
        "{other_inbox}"
    );
    let other_entries = other_inbox["notifications"]["entries"].as_array().unwrap();
    assert!(
        !other_entries.iter().any(|entry| {
            entry["kind"] == "service_access_grant" || entry["kind"] == "service_access_request"
        }),
        "{other_inbox}"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn test_only_an_admin_approves_a_hosted_model_request() {
    let dir = tempfile::tempdir().unwrap();
    let admin = passkey_authority_with_profile(dir.path(), "Mac");
    let guest = passkey_authority_with_profile_role_credential(
        dir.path(),
        "Guest",
        crate::auth::RuntimePrincipalRole::Guest,
        "gateway-test-guest-passkey",
    );
    let app = gateway_router(test_state(dir.path()));
    let hosted = "model:hosted-0123456789abcdef0123456789abcdef";
    let local = "model:local-0123456789abcdef0123456789abcdef";
    for (authority, model_id, refused) in [
        (&guest, hosted, true),
        (&guest, local, false),
        (&admin, hosted, false),
    ] {
        let now = crate::auth::now_ts();
        write_home_principal_object_json_for_authority(
            dir.path(),
            authority,
            "services-requests.json",
            json!({
                "schema": "elastos.services.requests/v1",
                "principal_id": authority.principal_id,
                "localhost_root": crate::auth::principal_localhost_root(&authority.principal_id),
                "updated_at": now,
                "requests": { "model-request-1": {
                    "request_id": "model-request-1",
                    "offer_id": "local:provider:model",
                    "service_uri": "elastos://peer/model",
                    "service_kind": "remote_model",
                    "service_display_name": "Mac model",
                    "requested_model_offer_id": model_id,
                    "requested_model_offer_revision": format!("sha256:{}", "a".repeat(64)),
                    "requester_peer_id": "peer-seed",
                    "requester_did": "did:key:seed",
                    "requester_principal_id": "seed-principal-a",
                    "requester_display_name": "Seed",
                    "created_at": now,
                    "updated_at": now,
                    "status": "pending",
                    "authenticated_request": true
                } }
            }),
        );
        let token = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, authority);
        let (status, body) = services_contact_post(
            &app,
            &token,
            "/api/apps/inbox/actions",
            json!({"action_id":"service-approve-request:model-request-1"}),
        )
        .await;
        // No contact is accepted here, so every approval stops; only a guest's
        // hosted approval stops at the admin rule.
        assert!(!status.is_success(), "{body}");
        assert_eq!(
            body == "Only an admin can approve use of this Home's hosted AI connection.",
            refused,
            "{model_id}: {body}"
        );
        let saved = services_mailbox_saved_state(dir.path(), authority, "services-requests.json");
        assert_eq!(
            saved["requests"]["model-request-1"]["status"], "pending",
            "{saved}"
        );
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_only_an_admin_approves_an_offer_its_listing_marks_hosted() {
    use crate::api::model_provider_config::{HostedAiProvider, HostedOfferSave};
    let left = tempfile::tempdir().unwrap();
    let right = tempfile::tempdir().unwrap();
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let (trusted_key, _) = generate_keypair();
    let network = configured_discovery_network_profile_for_test(&trusted_key, "services-contacts");
    let alice = services_contact_fixture(left.path(), "Alice", bus.clone(), network.clone()).await;
    let bob = services_contact_fixture(right.path(), "Bob", bus.clone(), network).await;
    accept_services_contact_pair(&alice, &bob);
    // Hosted by its listing only: the id check alone lets this through.
    let custom = "model:custom";
    assert!(!crate::api::model_provider_config::is_hosted_offer_id(
        custom
    ));
    let named = "model:hosted-0123456789abcdef0123456789abcdef";
    crate::api::model_provider_config::save_hosted_offer(
        right.path(),
        None,
        HostedOfferSave {
            provider: HostedAiProvider::Venice,
            api_key: "fixture-key",
            model: "fixture/text",
            expected_response_model: None,
            privacy: None,
            name: "Hosted test",
            instance_id: Some(named),
        },
    )
    .await
    .unwrap();
    crate::api::model_provider_config::set_hosted_offer_share(
        right.path(),
        named,
        true,
        Some(HostedAiProvider::Venice.share_terms_ack()),
    )
    .unwrap();
    // Share it under the custom id too, as an operator-written config would.
    let mut offers =
        crate::api::model_provider_config::load_model_provider_operator_offers(right.path())
            .unwrap();
    let mut operator_custom = offers
        .iter()
        .find(|offer| offer["id"] == named)
        .unwrap()
        .clone();
    operator_custom["id"] = json!(custom);
    offers.push(operator_custom);
    std::fs::write(
        right.path().join("providers/model-provider/config.json"),
        serde_json::to_vec(&json!({ "offers": offers })).unwrap(),
    )
    .unwrap();
    let revision = format!("sha256:{}", "a".repeat(64));
    bob.registry
        .register_sub_provider(
            "model",
            Arc::new(ServicesCatalogModelProvider {
                offer: json!({"id":custom,"title":"Custom","operation":"text.generate",
                    "hosted":{"placement":"hosted","backend_provider_label":"Venice"}}),
                revision: Arc::new(std::sync::Mutex::new(revision.clone())),
            }),
        )
        .await
        .unwrap();
    let offer = format!(
        "offer:{}:model",
        home_people_contact_id(&bob.profile.document().profile_did)
    );
    let token = app_token_for_authority(left.path(), SERVICES_CAPSULE_ID, &alice.authority);
    let (status, body) = services_contact_post(
        &alice.app,
        &token,
        "/api/apps/services/offers",
        json!({"offer_id":offer,"section":"catalog","selected":true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    bob.discovery_service
        .sync_services_mailboxes_once(right.path(), 0)
        .await;
    let (status, summary) =
        home_test_get_json(&alice.app, "/api/apps/services/summary", &token, "null").await;
    assert_eq!(status, StatusCode::OK, "{summary}");
    assert_eq!(
        summary["model_catalogs"][&offer][0]["id"], custom,
        "{summary}"
    );
    let (status, body) = services_contact_post(
        &alice.app,
        &token,
        "/api/apps/services/offers",
        json!({"offer_id":offer,"section":"others","selected":true,
            "model_offer_id":custom,"model_offer_revision":revision}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    bob.discovery_service
        .sync_services_mailboxes_once(right.path(), 0)
        .await;
    let saved =
        services_mailbox_saved_state(right.path(), &bob.authority, "services-requests.json");
    let (request_id, request) = saved["requests"]
        .as_object()
        .unwrap()
        .iter()
        .next()
        .unwrap();
    assert_eq!(request["requested_model_offer_id"], custom, "{saved}");
    let request_id = request_id.clone();
    let approve = json!({"action_id":format!("service-approve-request:{request_id}")});
    let inbox_token = app_token_for_authority(right.path(), INBOX_CAPSULE_ID, &bob.authority);
    let set_bob_role = |role| {
        let mut auth = crate::auth::load_auth_state(right.path()).unwrap();
        auth.principals
            .iter_mut()
            .find(|entry| entry.principal_id == bob.authority.principal_id)
            .unwrap()
            .role = role;
        crate::auth::save_auth_state(right.path(), &auth, None).unwrap();
    };

    set_bob_role(crate::auth::RuntimePrincipalRole::Guest);
    let (status, body) = services_contact_post(
        &bob.app,
        &inbox_token,
        "/api/apps/inbox/actions",
        approve.clone(),
    )
    .await;
    assert!(!status.is_success(), "{body}");
    assert_eq!(
        body,
        "Only an admin can approve use of this Home's hosted AI connection."
    );
    let saved =
        services_mailbox_saved_state(right.path(), &bob.authority, "services-requests.json");
    let request = &saved["requests"][&request_id];
    assert_eq!(request["status"], "pending", "{saved}");
    assert!(request["grant_expires_at"].is_null(), "{saved}");
    assert!(
        request["approved_offer_ids"]
            .as_array()
            .is_none_or(Vec::is_empty),
        "{saved}"
    );

    set_bob_role(crate::auth::RuntimePrincipalRole::Admin);
    let (status, body) =
        services_contact_post(&bob.app, &inbox_token, "/api/apps/inbox/actions", approve).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let saved =
        services_mailbox_saved_state(right.path(), &bob.authority, "services-requests.json");
    let request = &saved["requests"][&request_id];
    assert_eq!(request["status"], "approved", "{saved}");
    assert_eq!(request["approved_offer_ids"], json!([custom]), "{saved}");
    assert_eq!(request["approved_offer_revision"], revision, "{saved}");
    assert!(request["grant_expires_at"].is_u64(), "{saved}");
}

#[cfg(unix)]
async fn services_contact_pending_engine_request(
    left: &std::path::Path,
    right: &std::path::Path,
    alice: &ServicesContactFixture,
    bob: &ServicesContactFixture,
) -> String {
    std::fs::create_dir_all(right.join("config")).unwrap();
    std::fs::write(right.join("config/browser-engine-adapter.json"), "{}").unwrap();
    let token = app_token_for_authority(right, SERVICES_CAPSULE_ID, &bob.authority);
    let (status, body) = services_contact_post(
        &bob.app,
        &token,
        "/api/apps/services/offers",
        json!({"offer_id":"local:provider:browser-engine","section":"mine","selected":true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let token = app_token_for_authority(left, SERVICES_CAPSULE_ID, &alice.authority);
    let (status, body) = services_contact_post(
        &alice.app,
        &token,
        "/api/apps/services/offers",
        json!({"offer_id":services_engine_offer(bob),"section":"others","selected":true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, _) = home_test_post_json(
        &bob.app,
        "/api/apps/home/launch",
        &bob.authority.home_token,
        "http://localhost:61180",
        json!({"target":INBOX_CAPSULE_ID}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let token = app_token_for_authority(right, INBOX_CAPSULE_ID, &bob.authority);
    let (_, inbox) = home_test_get_json(&bob.app, "/api/apps/inbox/summary", &token, "null").await;
    inbox["notifications"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["kind"] == "service_access_request")
        .unwrap()["action_ref"]["action_id"]
        .as_str()
        .unwrap()
        .to_string()
}

async fn services_contact_pending_model_request(
    left: &std::path::Path,
    right: &std::path::Path,
    alice: &ServicesContactFixture,
    bob: &ServicesContactFixture,
) -> String {
    let model_id = "model:local-0123456789abcdef0123456789abcdef";
    std::fs::create_dir_all(right.join("bin")).unwrap();
    std::fs::write(right.join("bin/model-provider"), b"fixture").unwrap();
    let token = app_token_for_authority(right, SERVICES_CAPSULE_ID, &bob.authority);
    let (status, body) = services_contact_post(
        &bob.app,
        &token,
        "/api/apps/services/offers",
        json!({"offer_id": MODEL_LOCAL_OFFER, "section": "mine", "selected": true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let revision = Arc::new(std::sync::Mutex::new(format!("sha256:{}", "a".repeat(64))));
    bob.registry
        .register_sub_provider(
            "model",
            Arc::new(ServicesCatalogModelProvider {
                offer: json!({"id": model_id, "title": "SmolLM2", "operation": "text.generate"}),
                revision: revision.clone(),
            }),
        )
        .await
        .unwrap();
    let offer = services_model_offer(bob);
    let token = app_token_for_authority(left, SERVICES_CAPSULE_ID, &alice.authority);
    let (status, body) = services_contact_post(
        &alice.app,
        &token,
        "/api/apps/services/offers",
        json!({"offer_id": offer, "section": "catalog", "selected": true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    bob.discovery_service
        .sync_services_mailboxes_once(right, 0)
        .await;
    let (status, summary) =
        home_test_get_json(&alice.app, "/api/apps/services/summary", &token, "null").await;
    assert_eq!(status, StatusCode::OK, "{summary}");
    let (status, body) = services_contact_post(
        &alice.app,
        &token,
        "/api/apps/services/offers",
        json!({
            "offer_id": offer,
            "section": "others",
            "selected": true,
            "model_offer_id": model_id,
            "model_offer_revision": format!("sha256:{}", "a".repeat(64)),
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    bob.discovery_service
        .sync_services_mailboxes_once(right, 0)
        .await;
    let (status, _) = home_test_post_json(
        &bob.app,
        "/api/apps/home/launch",
        &bob.authority.home_token,
        "http://localhost:61180",
        json!({"target": INBOX_CAPSULE_ID}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let token = app_token_for_authority(right, INBOX_CAPSULE_ID, &bob.authority);
    let (_, inbox) = home_test_get_json(&bob.app, "/api/apps/inbox/summary", &token, "null").await;
    inbox["notifications"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["kind"] == "service_access_request")
        .unwrap()["action_ref"]["action_id"]
        .as_str()
        .unwrap()
        .to_string()
}

#[cfg(unix)]
#[cfg(test)]
#[tokio::test]
async fn service_grants_install_on_the_consumer_without_a_ticket() {
    let left = tempfile::tempdir().unwrap();
    let right = tempfile::tempdir().unwrap();
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let (trusted_key, _) = generate_keypair();
    let network = configured_discovery_network_profile_for_test(&trusted_key, "services-contacts");
    let alice = services_contact_fixture(left.path(), "Alice", bus.clone(), network.clone()).await;
    let bob = services_contact_fixture(right.path(), "Bob", bus.clone(), network).await;
    accept_services_contact_pair(&alice, &bob);
    approve_exit_engine_and_model(left.path(), right.path(), &alice, &bob).await;
    assert!(!left.path().join("operator-control.json").exists());
    assert!(!right.path().join("operator-control.json").exists());
    assert_installed_service_grants_have_no_ticket(left.path(), &alice, &bob);
}

#[cfg(unix)]
#[cfg(test)]
#[tokio::test]
async fn second_principal_on_the_same_home_gets_none_of_the_service_grants() {
    let left = tempfile::tempdir().unwrap();
    let right = tempfile::tempdir().unwrap();
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let (trusted_key, _) = generate_keypair();
    let network = configured_discovery_network_profile_for_test(&trusted_key, "services-contacts");
    let alice = services_contact_fixture(left.path(), "Alice", bus.clone(), network.clone()).await;
    let bob = services_contact_fixture(right.path(), "Bob", bus.clone(), network).await;
    accept_services_contact_pair(&alice, &bob);
    approve_exit_engine_and_model(left.path(), right.path(), &alice, &bob).await;
    assert_installed_service_grants_have_no_ticket(left.path(), &alice, &bob);

    let guest = passkey_authority_with_name_role(
        left.path(),
        Some("guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let guest_root = crate::auth::principal_localhost_root(&guest.principal_id);
    let guest_state_uri = format!("{guest_root}/.AppData/ElastOS/Home/services-state.json");
    let guest_state_path =
        elastos_common::localhost::rooted_localhost_fs_path(left.path(), &guest_state_uri).unwrap();
    assert!(
        !guest_state_path.exists(),
        "the second principal must not receive the first principal's services state"
    );
    let root = crate::auth::ResolvedPrincipalRoot::resolve(
        left.path(),
        &crate::api::gateway::gateway_home_token::home_launch_auth_data_dir(left.path()),
        &guest.principal_id,
    )
    .unwrap();
    let guest_context = HomeLaunchTokenContext::resolved(
        root,
        guest.session_id.clone(),
        Some(guest.proof_binding_id.clone()),
        guest.grant_id.clone(),
    );
    let model_grants = super::super::gateway_home_system::home_services_remote_model_grants(
        left.path(),
        &guest_context,
        None,
    )
    .unwrap();
    let engine_grants = super::super::gateway_home_system::home_services_remote_engine_grants(
        left.path(),
        &guest_context,
        None,
    )
    .unwrap();
    assert!(model_grants.is_empty(), "{model_grants:?}");
    assert!(engine_grants.is_empty(), "{engine_grants:?}");
    let exit_config: serde_json::Value = serde_json::from_slice(
        &std::fs::read(left.path().join("config/exit-provider.json")).unwrap(),
    )
    .unwrap();
    let allowed = &exit_config["remote_carrier_exits"][0]["allowed_principals"];
    assert_eq!(allowed, &json!([alice.authority.principal_id]));
    assert!(!allowed.to_string().contains(&guest.principal_id));

    let guest_token = app_token_for_authority(left.path(), SERVICES_CAPSULE_ID, &guest);
    let (status, summary) = home_test_get_json(
        &alice.app,
        "/api/apps/services/summary",
        &guest_token,
        "null",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{summary}");
    let offers = summary["remote_offers"].as_array().unwrap();
    assert!(
        offers.iter().all(|offer| {
            offer["offer_id"] != services_contact_offer(&bob)
                && offer["offer_id"] != services_engine_offer(&bob)
                && offer["offer_id"] != services_model_offer(&bob)
                && offer["service_kind"] != "browser_engine"
                && offer["service_kind"] != MODEL_SERVICE_KIND
        }),
        "{summary}"
    );
    let saved = services_contact_saved_state(left.path(), &alice.authority, "services-state.json");
    let grant_ids = [
        exit_config["remote_carrier_exits"][0]["grant_id"]
            .as_str()
            .unwrap(),
        saved["remote_offer_requests"][services_engine_offer(&bob)]["remote_engine_grant"]
            ["grant_id"]
            .as_str()
            .unwrap(),
        saved["remote_offer_requests"][services_model_offer(&bob)]["remote_model_grant"]
            ["grant_id"]
            .as_str()
            .unwrap(),
    ];
    let summary_text = summary.to_string();
    for grant_id in grant_ids {
        assert!(
            !summary_text.contains(grant_id),
            "second principal summary contains {grant_id}: {summary_text}"
        );
    }
}

#[cfg(unix)]
#[cfg(test)]
async fn approve_inbox_action(app: &Router, token: &str, action: &str) {
    let (status, body) = services_contact_post(
        app,
        token,
        "/api/apps/inbox/actions",
        json!({"action_id": action}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
}

#[cfg(unix)]
#[cfg(test)]
async fn approve_exit_engine_and_model(
    left: &std::path::Path,
    right: &std::path::Path,
    alice: &ServicesContactFixture,
    bob: &ServicesContactFixture,
) {
    let inbox_token = app_token_for_authority(right, INBOX_CAPSULE_ID, &bob.authority);
    // Approve each request before the next one is created. The inbox returns
    // the first open service request, so collecting every action first would
    // approve the Exit three times and leave Engine and model pending.
    let exit_action = services_contact_pending_request(left, right, alice, bob).await;
    approve_inbox_action(&bob.app, &inbox_token, &exit_action).await;
    let engine_action = services_contact_pending_engine_request(left, right, alice, bob).await;
    approve_inbox_action(&bob.app, &inbox_token, &engine_action).await;
    let model_action = services_contact_pending_model_request(left, right, alice, bob).await;
    approve_inbox_action(&bob.app, &inbox_token, &model_action).await;
    let services_token = app_token_for_authority(left, SERVICES_CAPSULE_ID, &alice.authority);
    let (status, summary) = home_test_get_json(
        &alice.app,
        "/api/apps/services/summary",
        &services_token,
        "null",
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{summary}");
}

#[cfg(unix)]
#[cfg(test)]
fn assert_installed_service_grants_have_no_ticket(
    data_dir: &std::path::Path,
    alice: &ServicesContactFixture,
    bob: &ServicesContactFixture,
) {
    let exit_config: serde_json::Value =
        serde_json::from_slice(&std::fs::read(data_dir.join("config/exit-provider.json")).unwrap())
            .unwrap();
    let exits = exit_config["remote_carrier_exits"].as_array().unwrap();
    assert!(exits.iter().any(|exit| {
        exit.get("connect_ticket").is_none()
            && exit["peer_did"] == bob.peer_id
            && exit["allowed_principals"] == json!([alice.authority.principal_id])
    }));
    let saved = services_contact_saved_state(data_dir, &alice.authority, "services-state.json");
    for (offer, field) in [
        (services_engine_offer(bob), "remote_engine_grant"),
        (services_model_offer(bob), "remote_model_grant"),
    ] {
        let grant = &saved["remote_offer_requests"][&offer][field];
        assert_eq!(grant["peer_did"], bob.peer_id, "{offer}: {grant}");
        assert!(grant.get("connect_ticket").is_none(), "{grant}");
        assert_eq!(grant["principal_id"], alice.authority.principal_id);
    }
}

#[cfg(unix)]
#[derive(Default)]
struct ServicesEngineProbeProvider {
    execution: super::remote_engine::RemoteEngineFixture,
    calls: TokioMutex<Vec<Value>>,
    hold: std::sync::atomic::AtomicBool,
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
}
#[cfg(unix)]
#[async_trait::async_trait]
impl Provider for ServicesEngineProbeProvider {
    fn schemes(&self) -> Vec<&'static str> {
        vec![]
    }
    fn name(&self) -> &'static str {
        "services-engine-probe-test"
    }
    async fn handle(&self, _: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        Err(ProviderError::Provider("raw only".into()))
    }
    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        self.calls.lock().await.push(request.clone());
        self.entered.notify_one();
        if self.hold.load(std::sync::atomic::Ordering::SeqCst) {
            self.release.notified().await;
        }
        let mut response = self.execution.send_raw(request).await?;
        if request["op"] == "status" {
            response["data"]["capacity_available"] = json!(true);
            response["data"]["max_active_sessions"] = json!(4);
        }
        response["data"]["private_control_path"] = json!("/private/never-publish");
        response["data"]["credential"] = json!("never-publish-secret");
        Ok(response)
    }
}

#[cfg(unix)]
#[tokio::test]
async fn test_services_remote_engine_signed_approval_retains_scoped_execution_grant() {
    let left = tempfile::tempdir().unwrap();
    let right = tempfile::tempdir().unwrap();
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let (trusted_key, _) = generate_keypair();
    let network = configured_discovery_network_profile_for_test(&trusted_key, "services-contacts");
    let alice = services_contact_fixture(left.path(), "Alice", bus.clone(), network.clone()).await;
    let bob = services_contact_fixture(right.path(), "Bob", bus.clone(), network.clone()).await;
    accept_services_contact_pair(&alice, &bob);
    let action =
        services_contact_pending_engine_request(left.path(), right.path(), &alice, &bob).await;
    let token = app_token_for_authority(right.path(), INBOX_CAPSULE_ID, &bob.authority);
    let (status, body) = services_contact_post(
        &bob.app,
        &token,
        "/api/apps/inbox/actions",
        json!({"action_id":action}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    use iroh::Watcher as _;
    let provider = Arc::new(ServicesEngineProbeProvider::default());
    let provider_registry = Arc::new(ProviderRegistry::new());
    provider_registry
        .register_sub_provider("browser-engine", provider.clone())
        .await
        .unwrap();
    let (_, alice_did) = elastos_identity::load_or_create_did(left.path()).unwrap();
    let (_, bob_did) = elastos_identity::load_or_create_did(right.path()).unwrap();
    let local_node = crate::carrier::start_isolated_carrier_node_with_registry(
        &alice.device_key,
        &alice_did,
        left.path().to_path_buf(),
        None,
    )
    .await
    .unwrap();
    let remote_node = crate::carrier::start_isolated_carrier_node_with_registry(
        &bob.device_key,
        &bob_did,
        right.path().to_path_buf(),
        Some(Arc::downgrade(&provider_registry)),
    )
    .await
    .unwrap();
    let provider_addr = remote_node.endpoint.watch_addr().get();
    let ticket = data_encoding::BASE32_NOPAD
        .encode(&serde_json::to_vec(&json!({"topic":null,"endpoints":[provider_addr]})).unwrap())
        .to_lowercase();
    let mut local = crate::carrier::CarrierRuntimeService::new(local_node);
    let mut remote = crate::carrier::CarrierRuntimeService::new(remote_node);
    remote.configure_browser_exit_network(network.clone()).await;
    let endpoint = local.endpoint().unwrap();
    let consumer_registry = Arc::new(ProviderRegistry::new());
    consumer_registry
        .set_carrier_invoker(Arc::new(
            crate::carrier::CarrierProviderInvoker::with_carrier_endpoint(endpoint.clone()),
        ))
        .await;
    let address_book = iroh::address_lookup::memory::MemoryLookup::new();
    address_book.add_endpoint_info(provider_addr);
    endpoint.address_lookup().unwrap().add(address_book);
    {
        let mailbox = bus.lock().await;
        assert!(mailbox.topic_messages.values().flatten().all(|message| {
            let content = message["content"].as_str().unwrap_or("");
            !content.contains(&ticket) && !content.contains("connect_ticket")
        }));
    }
    let token = app_token_for_authority(left.path(), SERVICES_CAPSULE_ID, &alice.authority);
    let (_, summary) =
        home_test_get_json(&alice.app, "/api/apps/services/summary", &token, "null").await;
    let offer = summary["remote_offers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|offer| offer["offer_id"] == services_engine_offer(&bob))
        .unwrap();
    assert_eq!(offer["status"], "approved");
    assert_eq!(
        offer["enabled"], false,
        "launch awaits serving Runtime resource binding"
    );
    let saved = services_contact_saved_state(left.path(), &alice.authority, "services-state.json");
    let grant = &saved["remote_offer_requests"][services_engine_offer(&bob)]["remote_engine_grant"];
    assert_eq!(grant["schema"], "elastos.service.remote-engine-grant/v1");
    assert_eq!(grant["peer_did"], bob.peer_id);
    assert!(grant.get("connect_ticket").is_none());
    assert_eq!(grant["principal_id"], alice.authority.principal_id);
    assert_eq!(
        grant["operations"],
        crate::carrier::browser_engine_binding::operations(Some(
            crate::carrier::browser_engine_binding::EXECUTION_SCOPE
        ))
    );
    assert!(!left.path().join("config/exit-provider.json").exists());
    assert!(alice.exit_provider.requests.lock().await.is_empty());
    let grant = grant.clone();
    super::remote_engine::config(right.path());
    // The serving Home answers for its Engine only with the release's programs.
    install_browser_host_programs(right.path());
    crate::setup::release_closure_tests::sign_installed_route_capsules(
        right.path(),
        &[INBOX_CAPSULE_ID, SERVICES_CAPSULE_ID, PEOPLE_CAPSULE_ID],
    );
    let status = crate::carrier::probe_browser_engine(&consumer_registry, &grant, "status", None)
        .await
        .unwrap();
    assert_eq!(status["data"]["launch_available"], true);
    assert!(!status.to_string().contains("never-publish"));
    let adapter = status["data"]["adapters"][0]["id"].as_str().unwrap();
    let ready = crate::carrier::probe_browser_engine(
        &consumer_registry,
        &grant,
        "readiness",
        Some(adapter),
    )
    .await
    .unwrap();
    assert_eq!(ready["data"]["readiness"]["state"], "ready");
    let calls = provider.calls.lock().await.clone();
    assert_eq!(calls.len(), 2);
    assert!(calls
        .iter()
        .all(|call| call["principal_id"] == bob.authority.principal_id
            && call.get("_runtime_invocation").is_none()
            && call.get("grant_id").is_none()));
    for field in ["principal_id", "grant_id"] {
        let mut forged = grant.clone();
        forged[field] = json!("foreign");
        assert!(
            crate::carrier::probe_browser_engine(&consumer_registry, &forged, "status", None)
                .await
                .is_err()
        );
    }
    let anonymous_endpoint = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
        .bind()
        .await
        .unwrap();
    let anonymous_registry = ProviderRegistry::new();
    anonymous_registry
        .set_carrier_invoker(Arc::new(
            crate::carrier::CarrierProviderInvoker::with_carrier_endpoint(
                anonymous_endpoint.clone(),
            ),
        ))
        .await;
    assert!(
        crate::carrier::probe_browser_engine(&anonymous_registry, &grant, "status", None)
            .await
            .is_err()
    );
    anonymous_endpoint.close().await;
    assert_eq!(
        provider.calls.lock().await.len(),
        2,
        "foreign requests never reach Engine"
    );
    // #485: a second passkey for the same admin principal keeps the grant
    // serving; the rest of this test, including cancellation, runs with both.
    add_second_active_passkey(
        right.path(),
        &bob.authority.principal_id,
        crate::auth::RuntimePrincipalRole::Admin,
    );
    let authority_request = json!({"op":"status","principal_id":alice.authority.principal_id,"grant_id":grant["grant_id"]});
    let two_passkey = crate::api::gateway::authorize_home_service_engine(
        right.path(),
        &network,
        &endpoint.id(),
        &authority_request,
        now_ts(),
    )
    .unwrap();
    assert_eq!(
        two_passkey.provider_principal_id,
        bob.authority.principal_id
    );
    assert!(crate::api::gateway::authorize_home_service_engine(
        right.path(),
        &network,
        &endpoint.id(),
        &authority_request,
        grant["expires_at"].as_u64().unwrap()
    )
    .is_err());
    // Exercise the actual Browser summary caller with a consumer that has no local Engine.
    let mut consumer_state = test_state(left.path());
    consumer_state.browser_internet = granted_browser_internet(left.path());
    consumer_state.provider_registry = Some(consumer_registry.clone());
    consumer_state.carrier_endpoint = Some(endpoint.clone());
    consumer_state.collaboration_discovery_service = Some(
        crate::collaboration_discovery_runtime::CollaborationDiscoveryService::new(
            SigningKey::from_bytes(&alice.device_key.to_bytes()),
            network.clone(),
            Arc::new(ProviderRegistry::new()),
        )
        .await
        .unwrap(),
    );
    consumer_registry
        .register_sub_provider("net", Arc::new(MockNetProvider))
        .await
        .unwrap();
    let consumer_exit = Arc::new(super::remote_engine::ConsumerExitFixture {
        stream_id: mock_attached_stream_id(left.path()),
        calls: TokioMutex::default(),
    });
    consumer_registry
        .register_sub_provider("exit", consumer_exit.clone())
        .await
        .unwrap();
    let browser_app = gateway_router(consumer_state.clone());
    let browser_token = app_token_for_authority(left.path(), BROWSER_CAPSULE_ID, &alice.authority);
    let (code, browser_summary) = home_test_get_json(
        &browser_app,
        "/api/apps/browser/summary",
        &browser_token,
        "null",
    )
    .await;
    assert_eq!(code, StatusCode::OK);
    let remote_offer = &browser_summary["engine_adapter"]["remote_services"]["offers"][0];
    assert_eq!(remote_offer["state"], "approved", "{browser_summary}");
    assert_eq!(remote_offer["readiness"]["state"], "ready");
    assert_eq!(remote_offer["launch_available"], true);
    for private in [
        ticket.as_str(),
        grant["grant_id"].as_str().unwrap(),
        "never-publish",
        "_runtime_invocation",
    ] {
        assert!(!browser_summary.to_string().contains(private));
    }
    assert_eq!(provider.calls.lock().await.len(), 4);
    // Launch without a retained page/generation fails at the actual receiver before native effects.
    use elastos_runtime::provider::{
        ProviderCarrierRoute, ProviderInvocation, ProviderInvocationTransport, ProviderTransfer,
    };
    consumer_registry
        .remember_carrier_peer_ticket(&bob_did, &ticket)
        .await
        .unwrap();
    let invocation = ProviderInvocation {
        source: "browser".into(),
        target: "browser-engine".into(),
        op: "launch".into(),
        request: json!({"op":"launch","grant_id":grant["grant_id"],"principal_id":alice.authority.principal_id}),
        transfer: ProviderTransfer::Json,
        range: None,
        progress: None,
        transport: ProviderInvocationTransport::Carrier(ProviderCarrierRoute::PeerDid {
            peer_did: bob_did.clone(),
            timeout_ms: Some(2000),
            reply_wait_ms: None,
        }),
    };
    assert!(consumer_registry.invoke_provider(invocation).await.is_err());
    assert_eq!(provider.calls.lock().await.len(), 4);
    super::remote_engine::exercise_signed_remote_engine_carrier(
        &consumer_registry,
        &grant,
        right.path(),
    )
    .await;
    super::remote_engine::exercise_consumer_http_remote_engine(
        &browser_app,
        &browser_token,
        &remote_offer["selectable_adapters"][0]["id"],
        &alice.authority.principal_id,
        &consumer_exit,
        &consumer_state,
        &provider.calls,
    )
    .await;
    super::remote_engine::exercise_revoked_remote_preparation_cleanup(
        &consumer_state,
        &grant,
        &consumer_exit,
        true,
        right.path(),
    )
    .await;
    let before_late_probe = provider.calls.lock().await.len();
    // An approval cannot publish late readiness after the provider owner denies it.
    provider
        .hold
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let pending_registry = consumer_registry.clone();
    let pending_grant = grant.clone();
    let pending = tokio::spawn(async move {
        crate::carrier::probe_browser_engine(&pending_registry, &pending_grant, "status", None)
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if provider.calls.lock().await.len() == before_late_probe + 1 {
                break;
            }
            provider.entered.notified().await;
        }
    })
    .await
    .unwrap();
    let token = app_token_for_authority(right.path(), INBOX_CAPSULE_ID, &bob.authority);
    let deny = action.replacen("service-approve-request:", "service-deny-request:", 1);
    let (code, body) = services_contact_post(
        &bob.app,
        &token,
        "/api/apps/inbox/actions",
        json!({"action_id":deny}),
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{body}");
    provider.release.notify_one();
    assert!(pending.await.unwrap().is_err());
    assert!(
        crate::carrier::probe_browser_engine(&consumer_registry, &grant, "status", None)
            .await
            .is_err()
    );
    assert_eq!(provider.calls.lock().await.len(), before_late_probe + 1);
    let cancellation =
        json!({"principal_id":alice.authority.principal_id,"grant_id":grant["grant_id"]});
    authorize_home_engine_preparation_cancellation(right.path(), &endpoint.id(), &cancellation)
        .unwrap();
    for field in ["principal_id", "grant_id"] {
        let mut foreign = cancellation.clone();
        foreign[field] = json!("foreign");
        assert!(authorize_home_engine_preparation_cancellation(
            right.path(),
            &endpoint.id(),
            &foreign
        )
        .is_err());
    }
    assert!(authorize_home_engine_preparation_cancellation(
        right.path(),
        &iroh::SecretKey::from_bytes(&[91; 32]).public(),
        &cancellation
    )
    .is_err());
    super::remote_engine::exercise_revoked_remote_preparation_cleanup(
        &consumer_state,
        &grant,
        &consumer_exit,
        false,
        right.path(),
    )
    .await;
    assert_eq!(
        provider.calls.lock().await.len(),
        before_late_probe + 1,
        "revoked prepare and cancellation have no native effects"
    );
    let token = app_token_for_authority(left.path(), SERVICES_CAPSULE_ID, &alice.authority);
    home_test_get_json(&alice.app, "/api/apps/services/summary", &token, "null").await;
    let saved = services_contact_saved_state(left.path(), &alice.authority, "services-state.json");
    let record = &saved["remote_offer_requests"][services_engine_offer(&bob)];
    assert_eq!(record["status"], "denied");
    assert!(record.get("remote_engine_grant").is_none());
    assert!(alice.exit_provider.requests.lock().await.is_empty());
    // Two different principals holding the same grant ID stay ambiguous.
    let carol = passkey_authority_with_profile_role_credential(
        right.path(),
        "Carol",
        crate::auth::RuntimePrincipalRole::Admin,
        "gateway-test-carol-passkey",
    );
    let mut copied =
        services_contact_saved_state(right.path(), &bob.authority, "services-requests.json");
    copied["principal_id"] = json!(carol.principal_id);
    copied["localhost_root"] = json!(crate::auth::principal_localhost_root(&carol.principal_id));
    write_home_principal_object_json_for_authority(
        right.path(),
        &carol,
        "services-requests.json",
        copied,
    );
    let refused =
        authorize_home_engine_preparation_cancellation(right.path(), &endpoint.id(), &cancellation)
            .unwrap_err();
    assert!(refused.to_string().contains("does not own"), "{refused}");
    local.shutdown().await.unwrap();
    remote.shutdown().await.unwrap();
}

/// wiring row: pins which store resolve reads; not a fail-closed proof
/// (Rong 1106 sec. 3).
#[cfg(unix)]
#[tokio::test]
async fn p2a_i_a_wiring_loop_resolve_reads_the_listing_store() {
    let left = tempfile::tempdir().unwrap();
    let right = tempfile::tempdir().unwrap();
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let (trusted_key, _) = generate_keypair();
    let network = configured_discovery_network_profile_for_test(&trusted_key, "services-contacts");
    let alice = services_contact_fixture(left.path(), "Alice", bus.clone(), network.clone()).await;
    let bob = services_contact_fixture(right.path(), "Bob", bus.clone(), network.clone()).await;
    accept_services_contact_pair(&alice, &bob);
    let action =
        services_contact_pending_engine_request(left.path(), right.path(), &alice, &bob).await;
    let request_id = action.strip_prefix("service-approve-request:").unwrap();
    let request = json!({"op":"status","principal_id":alice.authority.principal_id,
        "grant_id":crate::carrier::engine_grant_id(request_id)});
    let token = app_token_for_authority(right.path(), INBOX_CAPSULE_ID, &bob.authority);
    let (status, body) = services_contact_post(
        &bob.app,
        &token,
        "/api/apps/inbox/actions",
        json!({"action_id":action}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // The listing store (`right`) still authorizes while the launch-auth
    // override points at an empty directory.
    let empty = tempfile::tempdir().unwrap();
    let _override = crate::api::gateway::set_test_home_launch_auth_data_dir(empty.path());
    let source = alice.peer_id.parse::<iroh::PublicKey>().unwrap();
    let grant = crate::api::gateway::authorize_home_service_engine(
        right.path(),
        &network,
        &source,
        &request,
        now_ts(),
    )
    .unwrap();
    assert_eq!(grant.provider_principal_id, bob.authority.principal_id);
}
#[cfg(unix)]
/// The one reachable refusal (Rong 1106 sec. 3): a provider principal with no
/// stored record is refused by the root resolver even though its Services
/// selection state shares the local model offer. The control principal proves
/// the same share state answers true once a record exists.
#[test]
fn p2a_i_b_local_model_offer_unshared_for_provider_without_stored_record() {
    let dir = tempfile::tempdir().unwrap();
    let provider_id = "passkey:p2a-i-b-provider-without-record";
    let record_owner = passkey_authority_with_name(dir.path(), Some("carol"));
    for principal_id in [provider_id, record_owner.principal_id.as_str()] {
        let localhost_root = crate::auth::principal_localhost_root(principal_id);
        let object_uri = format!("{localhost_root}/.AppData/ElastOS/Home/services-state.json");
        let path = rooted_localhost_fs_path(dir.path(), &object_uri).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let state = json!({
            "schema": "elastos.services.state/v1",
            "principal_id": principal_id,
            "localhost_root": localhost_root,
            "updated_at": 0,
            "local_offer_ids": [MODEL_LOCAL_OFFER],
        });
        // Plant the legacy path; the provider id has no stored record.
        std::fs::write(&path, serde_json::to_vec_pretty(&state).unwrap()).unwrap();
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["local_offer_ids"], json!([MODEL_LOCAL_OFFER]));
    }
    assert!(!crate::api::gateway::local_model_offer_is_shared(
        dir.path(),
        provider_id
    ));
    assert!(crate::api::gateway::local_model_offer_is_shared(
        dir.path(),
        &record_owner.principal_id
    ));
}

// Regression for a configured Gateway whose Carrier is already in process.
fn configured_services_runtime_remove_attached_runtime(
    data_dir: &std::path::Path,
    fixture: &ServicesContactFixture,
) {
    fixture.runtime._task.abort();
    for path in [
        data_dir.join("runtime-coords.json"),
        crate::runtime_control::home_runtime_coord_path(data_dir),
    ] {
        std::fs::remove_file(path).unwrap();
    }
}

async fn configured_services_runtime_assert_preserved(
    data_dir: &std::path::Path,
    fixture: &ServicesContactFixture,
) {
    assert!(!data_dir.join("runtime-coords.json").exists());
    assert!(!crate::runtime_control::home_runtime_coord_path(data_dir).exists());
    assert!(fixture.runtime.launch_requests.lock().await.is_empty());
    let (key, did) =
        crate::collaboration_profile_authority::load_existing_device_signing_key(data_dir)
            .unwrap()
            .unwrap();
    assert_eq!(key.to_bytes(), fixture.device_key.to_bytes());
    assert_eq!(did, fixture.peer_provider.state.did);
}

#[cfg(unix)]
#[tokio::test]
async fn test_configured_services_runtime_request_uses_existing_peer_without_coords() {
    let left = tempfile::tempdir().unwrap();
    let right = tempfile::tempdir().unwrap();
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let (trusted_key, _) = generate_keypair();
    let network = configured_discovery_network_profile_for_test(&trusted_key, "services-contacts");
    let alice = services_contact_fixture(left.path(), "Alice", bus.clone(), network.clone()).await;
    let bob = services_contact_fixture(right.path(), "Bob", bus.clone(), network).await;
    accept_services_contact_pair(&alice, &bob);
    configured_services_runtime_remove_attached_runtime(left.path(), &alice);
    configured_services_runtime_remove_attached_runtime(right.path(), &bob);
    let token = app_token_for_authority(left.path(), SERVICES_CAPSULE_ID, &alice.authority);
    let (status, body) = services_contact_post(
        &alice.app,
        &token,
        "/api/apps/services/offers",
        json!({"offer_id":services_contact_offer(&bob),"section":"others","selected":true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let messages = bus
        .lock()
        .await
        .topic_messages
        .values()
        .flatten()
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(messages.len(), 1);
    let request =
        crate::carrier::verify_service_message(&messages[0], "requester_peer_id").unwrap();
    assert_eq!(request["kind"], "service_access_request");
    assert_eq!(request["requester_peer_id"], alice.peer_id);
    assert_eq!(request["requester_did"], alice.peer_provider.state.did);
    assert_eq!(
        request["requester_principal_id"],
        alice.authority.principal_id
    );
    assert_eq!(request["target_peer_id"], bob.peer_id);
    let calls = alice
        .peer_provider
        .state
        .provider_requests
        .lock()
        .await
        .clone();
    assert_eq!(
        calls
            .iter()
            .map(|call| call["op"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "get_ticket",
            "gossip_join",
            "gossip_join_peers",
            "gossip_send"
        ]
    );
    assert_eq!(calls[3]["body"]["sender_id"], alice.peer_id);
    let (_, summary) =
        home_test_get_json(&alice.app, "/api/apps/services/summary", &token, "null").await;
    let offer = summary["remote_offers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|offer| offer["offer_id"] == services_contact_offer(&bob))
        .unwrap();
    assert_eq!(offer["status"], "requested");
    assert_eq!(offer["enabled"], false);
    configured_services_runtime_assert_preserved(left.path(), &alice).await;
    configured_services_runtime_assert_preserved(right.path(), &bob).await;
}

fn services_direct_route_ticket(peer_id: &str) -> String {
    let id: iroh::EndpointId = peer_id.parse().expect("peer id");
    let endpoint = iroh::EndpointAddr::from(id)
        .with_addrs([iroh::TransportAddr::Ip("203.0.113.8:4000".parse().unwrap())]);
    let bytes = serde_json::to_vec(&serde_json::json!({
        "topic": null,
        "endpoints": [endpoint],
    }))
    .unwrap();
    let mut encoded = data_encoding::BASE32_NOPAD.encode(&bytes);
    encoded.make_ascii_lowercase();
    encoded
}

#[cfg(unix)]
#[tokio::test]
async fn test_configured_services_runtime_request_ignores_legacy_direct_ticket_file() {
    let left = tempfile::tempdir().unwrap();
    let right = tempfile::tempdir().unwrap();
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let (trusted_key, _) = generate_keypair();
    let network = configured_discovery_network_profile_for_test(&trusted_key, "services-contacts");
    let alice = services_contact_fixture(left.path(), "Alice", bus.clone(), network.clone()).await;
    let bob = services_contact_fixture(right.path(), "Bob", bus.clone(), network).await;
    accept_services_contact_pair(&alice, &bob);
    configured_services_runtime_remove_attached_runtime(left.path(), &alice);
    configured_services_runtime_remove_attached_runtime(right.path(), &bob);
    let ticket = services_direct_route_ticket(&bob.peer_id);
    std::fs::write(
        left.path().join("services-peer-routes.json"),
        serde_json::to_vec_pretty(&json!({
            "schema": "elastos.services.peer-routes/v1",
            "routes": [{
                "peer_id": bob.peer_id,
                "connect_ticket": ticket
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    let token = app_token_for_authority(left.path(), SERVICES_CAPSULE_ID, &alice.authority);
    let (status, body) = services_contact_post(
        &alice.app,
        &token,
        "/api/apps/services/offers",
        json!({"offer_id":services_contact_offer(&bob),"section":"others","selected":true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let calls = alice
        .peer_provider
        .state
        .provider_requests
        .lock()
        .await
        .clone();
    assert_eq!(
        calls
            .iter()
            .map(|call| call["op"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "get_ticket",
            "gossip_join",
            "gossip_join_peers",
            "gossip_send"
        ]
    );
    assert_eq!(calls[2]["body"]["peers"], json!([bob.peer_id]));
    assert!(!serde_json::to_string(&calls).unwrap().contains(&ticket));
    let messages = bus
        .lock()
        .await
        .topic_messages
        .values()
        .flatten()
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(messages.len(), 1);
    let request =
        crate::carrier::verify_service_message(&messages[0], "requester_peer_id").unwrap();
    assert_eq!(request["kind"], "service_access_request");
    assert_eq!(request["target_peer_id"], bob.peer_id);

    assert_eq!(request["requester_peer_id"], alice.peer_id);
    assert!(request.get("requester_connect_ticket").is_none());
}

#[cfg(unix)]
#[tokio::test]
async fn test_configured_services_runtime_request_rejects_legacy_contact_route_override() {
    let left = tempfile::tempdir().unwrap();
    let right = tempfile::tempdir().unwrap();
    let live = tempfile::tempdir().unwrap();
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let (trusted_key, _) = generate_keypair();
    let network = configured_discovery_network_profile_for_test(&trusted_key, "services-contacts");
    let alice = services_contact_fixture(left.path(), "Alice", bus.clone(), network.clone()).await;
    let bob = services_contact_fixture(right.path(), "Bob", bus.clone(), network.clone()).await;
    let live_dest = services_contact_fixture(live.path(), "LiveDest", bus.clone(), network).await;
    accept_services_contact_pair(&alice, &bob);
    configured_services_runtime_remove_attached_runtime(left.path(), &alice);
    configured_services_runtime_remove_attached_runtime(right.path(), &bob);
    configured_services_runtime_remove_attached_runtime(live.path(), &live_dest);
    let live_peer_id = live_dest.peer_id.clone();
    let ticket = services_direct_route_ticket(&live_peer_id);
    let bob_contact_id = home_people_contact_id(&bob.profile.document().profile_did);
    std::fs::write(
        left.path().join("services-peer-routes.json"),
        serde_json::to_vec_pretty(&json!({
            "schema": "elastos.services.peer-routes/v1",
            "routes": [{
                "contact_id": bob_contact_id,
                "peer_id": live_peer_id,
                "connect_ticket": ticket
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    let token = app_token_for_authority(left.path(), SERVICES_CAPSULE_ID, &alice.authority);
    let (status, body) = services_contact_post(
        &alice.app,
        &token,
        "/api/apps/services/offers",
        json!({"offer_id":services_contact_offer(&bob),"section":"others","selected":true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let calls = alice
        .peer_provider
        .state
        .provider_requests
        .lock()
        .await
        .clone();
    assert_eq!(
        calls
            .iter()
            .map(|call| call["op"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "get_ticket",
            "gossip_join",
            "gossip_join_peers",
            "gossip_send"
        ]
    );
    assert_eq!(calls[2]["body"]["peers"], json!([bob.peer_id]));
    assert!(!serde_json::to_string(&calls).unwrap().contains(&ticket));
    let messages = bus
        .lock()
        .await
        .topic_messages
        .values()
        .flatten()
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(messages.len(), 1);
    let request =
        crate::carrier::verify_service_message(&messages[0], "requester_peer_id").unwrap();
    assert_eq!(request["kind"], "service_access_request");
    assert_eq!(request["target_peer_id"], bob.peer_id);
    assert_ne!(request["target_peer_id"], live_peer_id);
    assert_eq!(request["requester_peer_id"], alice.peer_id);
    assert!(request.get("requester_connect_ticket").is_none());
}

#[cfg(unix)]
#[tokio::test]
async fn test_configured_services_runtime_request_ignores_mismatched_direct_ticket() {
    let left = tempfile::tempdir().unwrap();
    let right = tempfile::tempdir().unwrap();
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let (trusted_key, _) = generate_keypair();
    let network = configured_discovery_network_profile_for_test(&trusted_key, "services-contacts");
    let alice = services_contact_fixture(left.path(), "Alice", bus.clone(), network.clone()).await;
    let bob = services_contact_fixture(right.path(), "Bob", bus.clone(), network).await;
    accept_services_contact_pair(&alice, &bob);
    configured_services_runtime_remove_attached_runtime(left.path(), &alice);
    configured_services_runtime_remove_attached_runtime(right.path(), &bob);
    std::fs::write(
        left.path().join("services-peer-routes.json"),
        serde_json::to_vec_pretty(&json!({
            "schema": "elastos.services.peer-routes/v1",
            "routes": [{
                "peer_id": bob.peer_id,
                "connect_ticket": services_direct_route_ticket(&alice.peer_id)
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    let token = app_token_for_authority(left.path(), SERVICES_CAPSULE_ID, &alice.authority);
    let (status, body) = services_contact_post(
        &alice.app,
        &token,
        "/api/apps/services/offers",
        json!({"offer_id":services_contact_offer(&bob),"section":"others","selected":true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let calls = alice
        .peer_provider
        .state
        .provider_requests
        .lock()
        .await
        .clone();
    assert_eq!(
        calls
            .iter()
            .map(|call| call["op"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "get_ticket",
            "gossip_join",
            "gossip_join_peers",
            "gossip_send"
        ]
    );
}

#[cfg(unix)]
#[tokio::test]
async fn test_configured_services_runtime_errors_preserve_state_without_starting_runtime() {
    let left = tempfile::tempdir().unwrap();
    let right = tempfile::tempdir().unwrap();
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let (trusted_key, _) = generate_keypair();
    let network = configured_discovery_network_profile_for_test(&trusted_key, "services-contacts");
    let alice = services_contact_fixture(left.path(), "Alice", bus.clone(), network.clone()).await;
    let bob = services_contact_fixture(right.path(), "Bob", bus.clone(), network).await;
    accept_services_contact_pair(&alice, &bob);
    configured_services_runtime_remove_attached_runtime(left.path(), &alice);
    configured_services_runtime_remove_attached_runtime(right.path(), &bob);
    let token = app_token_for_authority(left.path(), SERVICES_CAPSULE_ID, &alice.authority);
    let offer_id = services_contact_offer(&bob);
    let (status, body) = services_contact_post(
        &alice.app,
        &token,
        "/api/apps/services/offers",
        json!({"offer_id":offer_id,"section":"others","selected":false}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let before = services_contact_saved_state(left.path(), &alice.authority, "services-state.json");
    for failure in ["missing", "unavailable", "error", "deadline"] {
        if failure == "missing" {
            alice
                .registry
                .unregister_sub_provider("peer")
                .await
                .unwrap();
        } else {
            *alice.peer_provider.send_failure.lock().await = failure.into();
        }
        let (status, body) = tokio::time::timeout(
            std::time::Duration::from_secs(6),
            services_contact_post(
                &alice.app,
                &token,
                "/api/apps/services/offers",
                json!({"offer_id":offer_id,"section":"others","selected":true}),
            ),
        )
        .await
        .expect("Services must finish at the peer operation deadline");
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{failure}: {body}");
        let expected = match failure {
            "missing" => "no provider for scheme: peer",
            "unavailable" => "configured peer unavailable",
            "error" => "configured peer rejected send",
            _ => "Services peer operation deadline",
        };
        assert!(body.contains(expected), "{failure}: {body}");
        assert_eq!(
            services_contact_saved_state(left.path(), &alice.authority, "services-state.json"),
            before
        );
        assert!(services_messages(&bus).await.is_empty());
        configured_services_runtime_assert_preserved(left.path(), &alice).await;
        if failure == "missing" {
            alice
                .registry
                .register_sub_provider("peer", Arc::new(alice.peer_provider.clone()))
                .await
                .unwrap();
        }
    }
    // A failed send leaves the same live registry usable for an explicit retry.
    alice.peer_provider.send_failure.lock().await.clear();
    let (status, body) = services_contact_post(
        &alice.app,
        &token,
        "/api/apps/services/offers",
        json!({"offer_id":offer_id,"section":"others","selected":true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(services_messages(&bus).await.len(), 1);
    configured_services_runtime_assert_preserved(left.path(), &alice).await;
    configured_services_runtime_assert_preserved(right.path(), &bob).await;
}

fn services_mailbox_saved_state(
    data_dir: &std::path::Path,
    authority: &TestPasskeyAuthority,
    name: &str,
) -> Value {
    let root = crate::auth::principal_localhost_root(&authority.principal_id);
    let uri = format!("{root}/.AppData/ElastOS/Home/{name}");
    let path = elastos_common::localhost::rooted_localhost_fs_path(data_dir, &uri).unwrap();
    if !path.exists() {
        return json!({"requests":{},"remote_offer_requests":{}});
    }
    services_contact_saved_state(data_dir, authority, name)
}

fn services_background_worker(
    data_dir: &std::path::Path,
    fixture: &ServicesContactFixture,
) -> (
    tokio::sync::watch::Sender<bool>,
    tokio::task::JoinHandle<()>,
) {
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let worker = tokio::spawn(
        crate::collaboration_startup::run_collaboration_discovery_sync_worker(
            data_dir.to_path_buf(),
            fixture.discovery_service.clone(),
            stopped,
        ),
    );
    (stop, worker)
}

async fn services_wait_for_background(mut ready: impl FnMut() -> bool) {
    tokio::time::timeout(std::time::Duration::from_secs(12), async {
        while !ready() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("Runtime Services receive progress must not require an Inbox launch");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_services_runtime_mailbox_receives_and_activates_without_inbox_or_services_refresh() {
    let left = tempfile::tempdir().unwrap();
    let right = tempfile::tempdir().unwrap();
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let (trusted_key, _) = generate_keypair();
    let network = configured_discovery_network_profile_for_test(&trusted_key, "services-contacts");
    let alice = services_contact_fixture(left.path(), "Alice", bus.clone(), network.clone()).await;
    let bob = services_contact_fixture(right.path(), "Bob", bus.clone(), network.clone()).await;
    accept_services_contact_pair(&alice, &bob);
    std::fs::create_dir_all(right.path().join("config")).unwrap();
    std::fs::write(right.path().join("config/exit-provider.json"), "{}").unwrap();
    configured_services_runtime_remove_attached_runtime(left.path(), &alice);
    configured_services_runtime_remove_attached_runtime(right.path(), &bob);
    let token = app_token_for_authority(right.path(), SERVICES_CAPSULE_ID, &bob.authority);
    let (status, body) = services_contact_post(
        &bob.app,
        &token,
        "/api/apps/services/offers",
        json!({"offer_id":"local:provider:browser-exit","section":"mine","selected":true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (stop_bob, worker_bob) = services_background_worker(right.path(), &bob);
    // Startup subscription happens before any incoming request and before Inbox.
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            if bob
                .peer_provider
                .state
                .provider_requests
                .lock()
                .await
                .iter()
                .any(|call| call["op"] == "gossip_recv")
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let token = app_token_for_authority(left.path(), SERVICES_CAPSULE_ID, &alice.authority);
    let (status, body) = services_contact_post(
        &alice.app,
        &token,
        "/api/apps/services/offers",
        json!({"offer_id":services_contact_offer(&bob),"section":"others","selected":true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    services_wait_for_background(|| {
        !services_mailbox_saved_state(right.path(), &bob.authority, "services-requests.json")
            ["requests"]
            .as_object()
            .unwrap()
            .is_empty()
    })
    .await;
    let requests =
        services_mailbox_saved_state(right.path(), &bob.authority, "services-requests.json");
    assert_eq!(requests["requests"].as_object().unwrap().len(), 1);
    let request = requests["requests"]
        .as_object()
        .unwrap()
        .values()
        .next()
        .unwrap();
    assert_eq!(request["authenticated_request"], true);
    assert_eq!(request["status"], "pending");
    assert_eq!(
        request["requester_principal_id"].as_str(),
        Some(alice.authority.principal_id.as_str())
    );
    assert!(alice.exit_provider.requests.lock().await.is_empty());
    assert!(bob.exit_provider.requests.lock().await.is_empty());
    // The first summary sees the already durable pending request, without any
    // additional peer operation or Home launch caused by the read.
    stop_bob.send(true).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), worker_bob)
        .await
        .unwrap()
        .unwrap();
    let before = bob.peer_provider.state.provider_requests.lock().await.len();
    let inbox_token = app_token_for_authority(right.path(), INBOX_CAPSULE_ID, &bob.authority);
    let (_, inbox) =
        home_test_get_json(&bob.app, "/api/apps/inbox/summary", &inbox_token, "null").await;
    let notification = inbox["notifications"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["kind"] == "service_access_request")
        .unwrap();
    assert_eq!(
        before,
        bob.peer_provider.state.provider_requests.lock().await.len()
    );
    assert!(bob.runtime.launch_requests.lock().await.is_empty());
    // Only the provider's explicit Inbox approval grants use. The consumer's
    // Runtime applies that decision with the real refresh acknowledgement path.
    let (status, body) = services_contact_post(
        &bob.app,
        &inbox_token,
        "/api/apps/inbox/actions",
        json!({"action_id":notification["action_ref"]["action_id"]}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (stop_alice, worker_alice) = services_background_worker(left.path(), &alice);
    services_wait_for_background(|| {
        services_mailbox_saved_state(left.path(), &alice.authority, "services-state.json")
            ["remote_offer_requests"]
            .as_object()
            .unwrap()
            .values()
            .any(|request| request["status"] == "approved")
    })
    .await;
    stop_alice.send(true).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), worker_alice)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(alice.exit_provider.requests.lock().await.len(), 1);
    assert!(alice.runtime.launch_requests.lock().await.is_empty());
    let state = services_mailbox_saved_state(left.path(), &alice.authority, "services-state.json");
    assert!(state["remote_offer_requests"]
        .as_object()
        .unwrap()
        .values()
        .all(|r| r["installed_remote_exit_id"].as_str().is_some()));
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_services_runtime_mailbox_receives_requests_when_only_models_are_shared() {
    use crate::api::model_provider_config::{HostedAiProvider, HostedOfferSave};
    for hosted in [false, true] {
        let left = tempfile::tempdir().unwrap();
        let right = tempfile::tempdir().unwrap();
        let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
        let (trusted_key, _) = generate_keypair();
        let network =
            configured_discovery_network_profile_for_test(&trusted_key, "services-contacts");
        let alice =
            services_contact_fixture(left.path(), "Alice", bus.clone(), network.clone()).await;
        let bob = services_contact_fixture(right.path(), "Bob", bus.clone(), network).await;
        accept_services_contact_pair(&alice, &bob);
        let offer = format!(
            "offer:{}:model",
            home_people_contact_id(&bob.profile.document().profile_did)
        );
        let token = app_token_for_authority(left.path(), SERVICES_CAPSULE_ID, &alice.authority);
        let (status, body) = services_contact_post(
            &alice.app,
            &token,
            "/api/apps/services/offers",
            json!({"offer_id":offer,"section":"others","selected":true}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        // A generic request cannot create an approvable model grant.
        bob.discovery_service
            .sync_services_mailboxes_once(right.path(), 0)
            .await;
        assert!(services_mailbox_saved_state(
            right.path(),
            &bob.authority,
            "services-requests.json"
        )["requests"]
            .as_object()
            .unwrap()
            .is_empty());
        let model_id = if hosted {
            "model:hosted-0123456789abcdef0123456789abcdef"
        } else {
            "model:local-0123456789abcdef0123456789abcdef"
        };
        if hosted {
            crate::api::model_provider_config::save_hosted_offer(
                right.path(),
                None,
                HostedOfferSave {
                    provider: HostedAiProvider::Venice,
                    api_key: "fixture-key",
                    model: "fixture/text",
                    expected_response_model: None,
                    privacy: None,
                    name: "Hosted test",
                    instance_id: Some(model_id),
                },
            )
            .await
            .unwrap();
            crate::api::model_provider_config::set_hosted_offer_share(
                right.path(),
                model_id,
                true,
                Some(HostedAiProvider::Venice.share_terms_ack()),
            )
            .unwrap();
        } else {
            // The Services card requires the installed model provider marker.
            std::fs::create_dir_all(right.path().join("bin")).unwrap();
            std::fs::write(right.path().join("bin/model-provider"), b"fixture").unwrap();
            let token = app_token_for_authority(right.path(), SERVICES_CAPSULE_ID, &bob.authority);
            let (status, body) = services_contact_post(
                &bob.app,
                &token,
                "/api/apps/services/offers",
                json!({"offer_id":MODEL_LOCAL_OFFER,"section":"mine","selected":true}),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{body}");
        }
        let revision = Arc::new(std::sync::Mutex::new(format!("sha256:{}", "a".repeat(64))));
        bob.registry
            .register_sub_provider(
                "model",
                Arc::new(ServicesCatalogModelProvider {
                    offer: if hosted {
                        json!({"id":model_id,"title":"Hosted test","operation":"text.generate",
                            "hosted":{"placement":"hosted","backend_provider_label":"Venice"}})
                    } else {
                        json!({"id":model_id,"title":"SmolLM2","operation":"text.generate"})
                    },
                    revision: revision.clone(),
                }),
            )
            .await
            .unwrap();
        let (status, body) = services_contact_post(
            &alice.app,
            &token,
            "/api/apps/services/offers",
            json!({"offer_id":offer,"section":"catalog","selected":true}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        bob.discovery_service
            .sync_services_mailboxes_once(right.path(), 0)
            .await;
        let (status, summary) =
            home_test_get_json(&alice.app, "/api/apps/services/summary", &token, "null").await;
        assert_eq!(status, StatusCode::OK, "{summary}");
        let catalog = &summary["model_catalogs"][&offer][0];
        assert_eq!(catalog["id"], model_id);
        assert_eq!(catalog["revision"], format!("sha256:{}", "a".repeat(64)));
        let (status, _) = services_contact_post(
            &alice.app,
            &token,
            "/api/apps/services/offers",
            json!({"offer_id":offer,"section":"others","selected":true,
                "model_offer_id":model_id,"model_offer_revision":format!("sha256:{}", "b".repeat(64))}),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        let (status, body) = services_contact_post(
            &alice.app,
            &token,
            "/api/apps/services/offers",
            json!({"offer_id":offer,"section":"others","selected":true,
                "model_offer_id":model_id,"model_offer_revision":format!("sha256:{}", "a".repeat(64))}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        bob.discovery_service
            .sync_services_mailboxes_once(right.path(), 0)
            .await;
        let saved =
            services_mailbox_saved_state(right.path(), &bob.authority, "services-requests.json");
        let requests = saved["requests"].as_object().unwrap();
        assert_eq!(requests.len(), 1, "hosted={hosted}: {saved}");
        let request = requests.values().next().unwrap();
        assert_eq!(request["service_kind"], MODEL_SERVICE_KIND);
        assert_eq!(request["status"], "pending");
        assert_eq!(request["requested_model_offer_id"], model_id);
        assert_eq!(
            request["requested_model_offer_revision"],
            format!("sha256:{}", "a".repeat(64))
        );
        assert!(bob.exit_provider.requests.lock().await.is_empty());
        let (status, _) = home_test_post_json(
            &bob.app,
            "/api/apps/home/launch",
            &bob.authority.home_token,
            "http://localhost:61180",
            json!({"target":INBOX_CAPSULE_ID}),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        let inbox_token = app_token_for_authority(right.path(), INBOX_CAPSULE_ID, &bob.authority);
        let (_, inbox) =
            home_test_get_json(&bob.app, "/api/apps/inbox/summary", &inbox_token, "null").await;
        let action = inbox["notifications"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["kind"] == "service_access_request")
            .unwrap()["action_ref"]["action_id"]
            .as_str()
            .unwrap();
        if hosted {
            *revision.lock().unwrap() = format!("sha256:{}", "b".repeat(64));
        }
        let (status, body) = services_contact_post(
            &bob.app,
            &inbox_token,
            "/api/apps/inbox/actions",
            json!({"action_id":action}),
        )
        .await;
        if hosted {
            assert!(!status.is_success(), "{body}");
        } else {
            assert_eq!(status, StatusCode::OK, "{body}");
        }
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_home_is_on_the_services_line_only_while_it_shares_or_asks() {
    let left = tempfile::tempdir().unwrap();
    let right = tempfile::tempdir().unwrap();
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let (trusted_key, _) = generate_keypair();
    let network = configured_discovery_network_profile_for_test(&trusted_key, "services-contacts");
    let alice = services_contact_fixture(left.path(), "Alice", bus.clone(), network.clone()).await;
    let bob = services_contact_fixture(right.path(), "Bob", bus.clone(), network.clone()).await;
    accept_services_contact_pair(&alice, &bob);
    bind_test_exit(left.path(), right.path());
    std::fs::create_dir_all(right.path().join("config")).unwrap();
    std::fs::write(right.path().join("config/exit-provider.json"), "{}").unwrap();
    // The gossip operations of one Home since the last look, after one pass.
    let pass = |home: &ServicesContactFixture, dir: &std::path::Path| {
        let service = home.discovery_service.clone();
        let requests = home.peer_provider.state.provider_requests.clone();
        let dir = dir.to_path_buf();
        async move {
            service.sync_services_mailboxes_once(&dir, 0).await;
            std::mem::take(&mut *requests.lock().await)
                .iter()
                .filter_map(|call| call["op"].as_str())
                .filter(|op| op.starts_with("gossip_"))
                .map(str::to_string)
                .collect::<Vec<_>>()
        }
    };
    let share = |selected: bool| json!({"offer_id":"local:provider:browser-exit","section":"mine","selected":selected});
    let bob_services = app_token_for_authority(right.path(), SERVICES_CAPSULE_ID, &bob.authority);
    let alice_services =
        app_token_for_authority(left.path(), SERVICES_CAPSULE_ID, &alice.authority);
    let offers = "/api/apps/services/offers";
    let polls = ["gossip_join", "gossip_join_peers", "gossip_recv"];

    // One contact, and nothing shared or asked for.
    for _ in 0..2 {
        assert!(pass(&alice, left.path()).await.is_empty());
        assert!(pass(&bob, right.path()).await.is_empty());
    }

    let (status, body) = services_contact_post(&bob.app, &bob_services, offers, share(true)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(pass(&bob, right.path()).await, polls);
    let (status, body) = services_contact_post(
        &alice.app,
        &alice_services,
        offers,
        json!({"offer_id":services_contact_offer(&bob),"section":"others","selected":true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let asked = pass(&alice, left.path()).await;
    assert_eq!(
        asked[..3],
        ["gossip_join", "gossip_join_peers", "gossip_send"]
    );
    assert_eq!(asked[3..], polls, "an open request keeps Alice on the line");

    // Bob has a request to answer, so the line stays after he stops sharing.
    assert_eq!(pass(&bob, right.path()).await, polls);
    let (status, body) = services_contact_post(&bob.app, &bob_services, offers, share(false)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(pass(&bob, right.path()).await, polls);
    let saved =
        services_mailbox_saved_state(right.path(), &bob.authority, "services-requests.json");
    let request = saved["requests"]
        .as_object()
        .unwrap()
        .keys()
        .next()
        .unwrap();
    let inbox = app_token_for_authority(right.path(), INBOX_CAPSULE_ID, &bob.authority);
    let (status, body) = services_contact_post(
        &bob.app,
        &inbox,
        "/api/apps/inbox/actions",
        json!({"action_id":format!("service-deny-request:{request}")}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        pass(&bob, right.path()).await,
        [
            "gossip_join",
            "gossip_join_peers",
            "gossip_send",
            "gossip_leave"
        ]
    );
    let mut answered = polls.to_vec();
    answered.push("gossip_leave");
    assert_eq!(pass(&alice, left.path()).await, answered);

    for _ in 0..2 {
        assert!(pass(&alice, left.path()).await.is_empty());
        assert!(pass(&bob, right.path()).await.is_empty());
    }
}

/// Somebody else on the line is not the person who was asked. A request that did
/// not reach that person can be sent again.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_services_request_counts_as_sent_only_when_the_asked_home_is_there() {
    let left = tempfile::tempdir().unwrap();
    let right = tempfile::tempdir().unwrap();
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    {
        let mut bus = bus.lock().await;
        bus.only_own_joins = true;
        // Carol shares something, so her Home is on the line already.
        let line = super::super::gateway_home_system::HOME_SERVICES_REQUESTS_TOPIC;
        let there = bus.topic_members.entry(line.to_string()).or_default();
        there.insert("carols-home".to_string());
    }
    let (trusted_key, _) = generate_keypair();
    let network = configured_discovery_network_profile_for_test(&trusted_key, "services-contacts");
    let alice = services_contact_fixture(left.path(), "Alice", bus.clone(), network.clone()).await;
    let bob = services_contact_fixture(right.path(), "Bob", bus.clone(), network.clone()).await;
    accept_services_contact_pair(&alice, &bob);
    bind_test_exit(left.path(), right.path());
    std::fs::create_dir_all(right.path().join("config")).unwrap();
    std::fs::write(right.path().join("config/exit-provider.json"), "{}").unwrap();
    let offers = "/api/apps/services/offers";
    let token = app_token_for_authority(right.path(), SERVICES_CAPSULE_ID, &bob.authority);
    let (status, body) = services_contact_post(
        &bob.app,
        &token,
        offers,
        json!({"offer_id":"local:provider:browser-exit","section":"mine","selected":true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Bob's Home joins with its next pass. Alice asks before and after that.
    let token = app_token_for_authority(left.path(), SERVICES_CAPSULE_ID, &alice.authority);
    let ask = json!({"offer_id":services_contact_offer(&bob),"section":"others","selected":true});
    let (status, body) = services_contact_post(&alice.app, &token, offers, ask.clone()).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    let (_, summary) =
        home_test_get_json(&alice.app, "/api/apps/services/summary", &token, "null").await;
    assert_eq!(summary["remote_offers"], json!([]), "{summary}");

    let bobs_pass = || {
        bob.discovery_service
            .sync_services_mailboxes_once(right.path(), 0)
    };
    bobs_pass().await;
    let (status, body) = services_contact_post(&alice.app, &token, offers, ask).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let asked = services_mailbox_saved_state(left.path(), &alice.authority, "services-state.json");
    let asked = &asked["remote_offer_requests"][services_contact_offer(&bob)];
    assert_eq!(asked["status"], "requested");
    bobs_pass().await;
    let got = services_mailbox_saved_state(right.path(), &bob.authority, "services-requests.json");
    let got = got["requests"].as_object().unwrap();
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(
        got[asked["request_id"].as_str().unwrap()]["status"],
        "pending"
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_services_runtime_mailbox_requires_current_sharing_contact_and_signed_message() {
    let left = tempfile::tempdir().unwrap();
    let right = tempfile::tempdir().unwrap();
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let (trusted_key, _) = generate_keypair();
    let network = configured_discovery_network_profile_for_test(&trusted_key, "services-contacts");
    let alice = services_contact_fixture(left.path(), "Alice", bus.clone(), network.clone()).await;
    let bob = services_contact_fixture(right.path(), "Bob", bus.clone(), network.clone()).await;
    accept_services_contact_pair(&alice, &bob);
    std::fs::create_dir_all(right.path().join("config")).unwrap();
    std::fs::write(right.path().join("config/exit-provider.json"), "{}").unwrap();
    let service = bob.discovery_service.clone();
    service.sync_services_mailboxes_once(right.path(), 0).await;
    let initial_peer_calls = bob.peer_provider.state.provider_requests.lock().await;
    assert!(
        initial_peer_calls.iter().all(|call| matches!(
            call["op"].as_str(),
            Some("get_ticket" | "gossip_join" | "gossip_join_peers" | "gossip_recv")
        )),
        "an empty mailbox may poll but must not send: {initial_peer_calls:?}"
    );
    drop(initial_peer_calls);
    assert!(
        services_mailbox_saved_state(right.path(), &bob.authority, "services-requests.json")
            ["requests"]
            .as_object()
            .unwrap()
            .is_empty()
    );
    let token = app_token_for_authority(left.path(), SERVICES_CAPSULE_ID, &alice.authority);
    let (status, body) = services_contact_post(
        &alice.app,
        &token,
        "/api/apps/services/offers",
        json!({"offer_id":services_contact_offer(&bob),"section":"others","selected":true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // Valid contact, invalid signature: background ingestion uses the same
    // authenticated validator and cannot convert it into a pending approval.
    {
        let mut bus = bus.lock().await;
        let message = &mut bus
            .topic_messages
            .get_mut("__elastos_internal/service-requests-v1")
            .unwrap()[0];
        let mut payload: Value =
            serde_json::from_str(message["content"].as_str().unwrap()).unwrap();
        payload["requester_principal_id"] = json!("tampered-principal");
        message["content"] = json!(payload.to_string());
    }
    let token = app_token_for_authority(right.path(), SERVICES_CAPSULE_ID, &bob.authority);
    let (status, body) = services_contact_post(
        &bob.app,
        &token,
        "/api/apps/services/offers",
        json!({"offer_id":"local:provider:browser-exit","section":"mine","selected":true}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    service.sync_services_mailboxes_once(right.path(), 0).await;
    assert!(
        services_mailbox_saved_state(right.path(), &bob.authority, "services-requests.json")
            ["requests"]
            .as_object()
            .unwrap()
            .is_empty()
    );
    assert!(bob.exit_provider.requests.lock().await.is_empty());
    // Signed request from an unaccepted sender also remains outside authority.
    let foreign = tempfile::tempdir().unwrap();
    let (_, foreign_did) = elastos_identity::load_or_create_did(foreign.path()).unwrap();
    let foreign_peer = crate::carrier::did_to_public_key(&foreign_did)
        .unwrap()
        .to_string();
    {
        let mut bus = bus.lock().await;
        let message = &mut bus
            .topic_messages
            .get_mut("__elastos_internal/service-requests-v1")
            .unwrap()[0];
        let mut payload: Value =
            serde_json::from_str(message["content"].as_str().unwrap()).unwrap();
        payload["request_id"] = json!("00000000000000000000000000000000ab");
        payload["requester_peer_id"] = json!(foreign_peer);
        payload["requester_did"] = json!(foreign_did);
        crate::carrier::sign_service_message(foreign.path(), &mut payload).unwrap();
        message["sender_id"] = json!(foreign_peer);
        message["content"] = json!(payload.to_string());
        let repeated = message.clone();
        bus.topic_messages
            .get_mut("__elastos_internal/service-requests-v1")
            .unwrap()
            .push(repeated);
    }
    service.sync_services_mailboxes_once(right.path(), 0).await;
    assert!(
        services_mailbox_saved_state(right.path(), &bob.authority, "services-requests.json")
            ["requests"]
            .as_object()
            .unwrap()
            .is_empty()
    );
    // Authority is loaded on each pass; a previously usable context is not a
    // retained background capability after the owner binding is revoked.
    crate::auth::revoke_passkey_binding(
        right.path(),
        &bob.authority.proof_binding_id,
        crate::auth::now_ts(),
    )
    .unwrap();
    let before = bob.peer_provider.state.provider_requests.lock().await.len();
    service.sync_services_mailboxes_once(right.path(), 0).await;
    assert_eq!(
        before,
        bob.peer_provider.state.provider_requests.lock().await.len()
    );
    let empty = tempfile::tempdir().unwrap();
    service.sync_services_mailboxes_once(empty.path(), 0).await;
    assert_eq!(
        before,
        bob.peer_provider.state.provider_requests.lock().await.len()
    );
    let (stop, stopped) = tokio::sync::watch::channel(true);
    crate::collaboration_startup::run_collaboration_discovery_sync_worker(
        right.path().to_path_buf(),
        service,
        stopped,
    )
    .await;
    assert!(*stop.borrow());
    assert_eq!(
        before,
        bob.peer_provider.state.provider_requests.lock().await.len()
    );
}

fn ai_provider_config_path(data_dir: &std::path::Path) -> std::path::PathBuf {
    data_dir
        .join("providers")
        .join("model-provider")
        .join("config.json")
}

fn private_home_paths(root: &std::path::Path) -> BTreeSet<String> {
    fn walk(root: &std::path::Path, dir: &std::path::Path, out: &mut BTreeSet<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(root, &path, out);
                continue;
            }
            if let Ok(rel) = path.strip_prefix(root) {
                out.insert(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut out = BTreeSet::new();
    walk(root, root, &mut out);
    out
}

async fn ai_provider_raw(
    app: &axum::Router,
    method: &str,
    uri: &str,
    token: &str,
    body: Option<serde_json::Value>,
) -> (StatusCode, String) {
    let mut builder = test_browser_request("localhost:61180", "null")
        .method(method)
        .uri(uri)
        .header("x-elastos-home-token", token);
    if body.is_some() {
        builder = builder.header(CONTENT_TYPE, "application/json");
    }
    let response = app
        .clone()
        .oneshot(
            builder
                .body(Body::from(
                    body.map(|value| value.to_string()).unwrap_or_default(),
                ))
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

fn install_valid_hosted_doubles() {
    install_openrouter_models_double(OpenRouterModelsDouble::Models(vec![
        "fixture/model".to_string()
    ]));
    install_venice_validate_double(
        VeniceAuthDouble::Permitted,
        Some(vec![(
            "fixture/model".to_string(),
            Some("private".to_string()),
        )]),
    );
}

fn assert_ai_provider_http_omits_secrets(body: &str) {
    assert!(!body.contains("sk-or"));
    assert!(!body.contains("sk-vnz"));
    assert!(!body.contains("openrouter.ai"));
    assert!(!body.contains("venice.ai"));
    assert!(!body.contains("api_key"));
    assert!(!body.contains("api_url"));
    assert!(!body.contains("Authorization"));
}

fn connection<'a>(payload: &'a serde_json::Value, provider: &str) -> &'a serde_json::Value {
    payload["connections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["provider"] == provider)
        .unwrap()
}

fn has_provider(payload: &serde_json::Value, provider: &str) -> bool {
    payload["connections"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| entry["provider"] == provider)
}

fn connection_id(payload: &serde_json::Value, provider: &str) -> String {
    connection(payload, provider)["id"]
        .as_str()
        .unwrap()
        .to_string()
}

fn assert_config_omits_hosted_secrets(data_dir: &std::path::Path) {
    let stored = std::fs::read_to_string(ai_provider_config_path(data_dir)).unwrap();
    assert!(!stored.contains("sk-or"));
    assert!(!stored.contains("sk-vnz"));
    assert!(!stored.contains("\"api_key\""));
}

fn hosted_secret(data_dir: &std::path::Path, offer_id: &str) -> String {
    std::fs::read_to_string(
        data_dir
            .join("providers")
            .join("model-provider")
            .join("secrets")
            .join(offer_id.replace(':', "_")),
    )
    .unwrap()
}
#[cfg(unix)]
#[tokio::test]
async fn test_system_ai_provider_guest_save_forbidden_and_absent() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let guest = passkey_authority_with_name_role(
        dir.path(),
        Some("guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let (status, body) = ai_provider_raw(
        &app,
        "POST",
        "/api/apps/system/ai-provider",
        &guest.system_token,
        Some(json!({
            "provider": "openrouter",
            "api_key": "sk-or-fixture-valid",
            "model": "fixture/model"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(!body.contains("sk-or-fixture-valid"));
    assert!(!ai_provider_config_path(dir.path()).exists());
}
#[cfg(unix)]
#[tokio::test]
async fn test_system_ai_provider_guest_get_forbidden() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let guest = passkey_authority_with_name_role(
        dir.path(),
        Some("guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let (status, body) = ai_provider_raw(
        &app,
        "GET",
        "/api/apps/system/ai-provider",
        &guest.system_token,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body, "admin passkey required");
    assert!(!body.contains("sk-or"));
    assert!(!body.contains("sk-vnz"));
}
#[cfg(unix)]
#[tokio::test]
async fn test_system_ai_provider_requires_an_admin_signin_session() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let passkey_admin = passkey_authority_with_name(dir.path(), Some("owner"));
    let now = crate::auth::now_ts();
    let binding = ProofBinding {
        kind: elastos_runtime::auth::ProofBindingKind::DidKey,
        subject: "did:key:z6MkpasskeylessAdminFixture".to_string(),
        chain_id: None,
        verified_at: now,
        passkey: None,
    };
    let principal = crate::auth::upsert_principal_for_binding_as_role_named(
        dir.path(),
        binding,
        "principal:passkeyless-admin".to_string(),
        crate::auth::RuntimePrincipalRole::Admin,
        Some("wallet admin"),
        now,
    )
    .unwrap();
    assert!(crate::auth::is_admin(&principal));
    let grant = AuthSessionGrantV1 {
        schema: AuthSessionGrantV1::SCHEMA.to_string(),
        grant_id: format!("grant:{}", uuid_like_token()),
        session_id: format!("auth:{}", uuid_like_token()),
        principal_did: None,
        principal_id: principal.principal_id.clone(),
        proof_binding_id: principal.proof_binding_id.clone(),
        issued_at: now,
        expires_at: now + 60 * 60,
        apps: vec![SYSTEM_CAPSULE_ID.to_string()],
    };
    crate::auth::store_session_grant(dir.path(), grant.clone()).unwrap();
    let token =
        issue_home_launch_token_for_auth_grant(dir.path(), SYSTEM_CAPSULE_ID, &grant).unwrap();

    let (status, _) =
        ai_provider_raw(&app, "GET", "/api/apps/system/ai-provider", &token, None).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = ai_provider_raw(
        &app,
        "GET",
        "/api/apps/system/ai-provider",
        &passkey_admin.system_token,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

fn ai_provider_wallet_grant(
    data_dir: &std::path::Path,
    authority: &TestPasskeyAuthority,
) -> AuthSessionGrantV1 {
    let actor = crate::auth::load_active_session_grant(
        data_dir,
        &authority.session_id,
        crate::auth::now_ts(),
    )
    .unwrap();
    let grant = crate::auth::wallet_signin::tests::enabled_session_for_actor(data_dir, &actor);
    assert!(grant.proof_binding_id.starts_with("proof:signin-wallet:"));
    let principal =
        crate::auth::load_principal_for_proof_binding(data_dir, &grant.proof_binding_id).unwrap();
    assert_eq!(principal.principal_id, authority.principal_id);
    assert!(principal.proof_binding.passkey.is_none());
    grant
}

#[tokio::test]
async fn test_system_ai_provider_wallet_signin_admin_status_and_management() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority(dir.path());
    let grant = ai_provider_wallet_grant(dir.path(), &authority);
    let token =
        issue_home_launch_token_for_auth_grant(dir.path(), SYSTEM_CAPSULE_ID, &grant).unwrap();
    let (status, body) =
        ai_provider_raw(&app, "GET", "/api/apps/system/ai-provider", &token, None).await;
    assert_eq!(status, StatusCode::OK, "wallet admin GET: {body}");
    assert_ai_provider_http_omits_secrets(&body);
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["can_change"],
        false,
        "status change capability"
    );
    let (status, body) = ai_provider_raw(
        &app,
        "GET",
        "/api/apps/system/ai-provider",
        &authority.system_token,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["can_change"],
        true,
        "status change capability"
    );
    for (route, request) in [
        (
            "/api/apps/system/ai-provider/validate",
            json!({"provider": "openrouter", "api_key": "sk-or-fixture-valid"}),
        ),
        (
            "/api/apps/system/ai-provider",
            json!({
                "provider": "openrouter",
                "api_key": "sk-or-fixture-valid",
                "model": "fixture/model"
            }),
        ),
    ] {
        let (status, body) = ai_provider_raw(&app, "POST", route, &token, Some(request)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(body, "admin passkey required");
    }
    assert!(!ai_provider_config_path(dir.path()).exists());

    install_valid_hosted_doubles();
    let (status, body) = ai_provider_raw(
        &app,
        "POST",
        "/api/apps/system/ai-provider/validate",
        &authority.system_token,
        Some(json!({"provider": "openrouter", "api_key": "sk-or-fixture-valid"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(serde_json::from_str::<Value>(&body).unwrap()["valid"], true);
    assert_ai_provider_http_omits_secrets(&body);
    let (status, body) = ai_provider_raw(
        &app,
        "POST",
        "/api/apps/system/ai-provider",
        &authority.system_token,
        Some(json!({
            "provider": "openrouter",
            "api_key": "sk-or-fixture-valid",
            "model": "fixture/model"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_ai_provider_http_omits_secrets(&body);
    let payload: Value = serde_json::from_str(&body).unwrap();
    let id = connection_id(&payload, "openrouter");
    assert_eq!(connection(&payload, "openrouter")["connected"], true);
    let (status, body) = ai_provider_raw(
        &app,
        "POST",
        "/api/apps/system/ai-provider/share",
        &token,
        Some(json!({"id": id, "enabled": true, "terms_ack": "openrouter-5.1-5.2+model"})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body, "admin passkey required");
    assert!(shareable_hosted_ids(dir.path()).is_empty());
    let (status, body) = ai_provider_raw(
        &app,
        "POST",
        "/api/apps/system/ai-provider/share",
        &authority.system_token,
        Some(json!({"id": id, "enabled": true, "terms_ack": "openrouter-5.1-5.2+model"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(shareable_hosted_ids(dir.path()), vec![id.clone()]);
    let (status, body) = ai_provider_raw(
        &app,
        "DELETE",
        "/api/apps/system/ai-provider",
        &token,
        Some(json!({"id": id})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body, "admin passkey required");
    assert_eq!(shareable_hosted_ids(dir.path()), vec![id.clone()]);
    let (status, body) = ai_provider_raw(
        &app,
        "DELETE",
        "/api/apps/system/ai-provider",
        &authority.system_token,
        Some(json!({"id": id})),
    )
    .await;
    clear_hosted_ai_validate_doubles();
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(shareable_hosted_ids(dir.path()).is_empty());
    let payload: Value = serde_json::from_str(&body).unwrap();
    assert!(!has_provider(&payload, "openrouter"));
}

#[tokio::test]
async fn test_system_ai_provider_refuses_non_admin_and_non_signin_authority_on_every_route() {
    for kind in [
        "local",
        "guest",
        "wallet-guest",
        "revoked",
        "revoked-wallet",
        "payment-wallet",
        "principal-mismatch",
        "wrong-app",
    ] {
        let dir = tempfile::tempdir().unwrap();
        // Only an unowned Home issues a proofless device grant. Sign that
        // same context before owner setup. issue_home_launch_token binds a
        // test proof for any app but Home, which is not this host token.
        #[cfg(unix)]
        let local_token = (kind == "local").then(|| {
            let context = local_home_launch_token_context(dir.path()).unwrap();
            sign_direct_launch_for_test(dir.path(), SYSTEM_CAPSULE_ID, &context)
        });
        let app = gateway_router(test_state(dir.path()));
        let authority = passkey_authority(dir.path());
        let token = match kind {
            #[cfg(not(unix))]
            "local" => continue,
            #[cfg(unix)]
            "local" => local_token.unwrap(),
            "guest" => {
                passkey_authority_with_name_role(
                    dir.path(),
                    Some("guest"),
                    crate::auth::RuntimePrincipalRole::Guest,
                )
                .system_token
            }
            "wallet-guest" => {
                let grant = ai_provider_wallet_grant(dir.path(), &authority);
                let mut auth = crate::auth::load_auth_state(dir.path()).unwrap();
                for principal in &mut auth.principals {
                    if principal.principal_id == authority.principal_id {
                        principal.role = crate::auth::RuntimePrincipalRole::Guest;
                    }
                }
                crate::auth::save_auth_state(dir.path(), &auth, None).unwrap();
                issue_home_launch_token_for_auth_grant(dir.path(), SYSTEM_CAPSULE_ID, &grant)
                    .unwrap()
            }
            "revoked" | "revoked-wallet" => {
                let token = if kind == "revoked-wallet" {
                    let grant = ai_provider_wallet_grant(dir.path(), &authority);
                    issue_home_launch_token_for_auth_grant(dir.path(), SYSTEM_CAPSULE_ID, &grant)
                        .unwrap()
                } else {
                    authority.system_token
                };
                crate::auth::revoke_passkey_binding(
                    dir.path(),
                    &authority.proof_binding_id,
                    crate::auth::now_ts(),
                )
                .unwrap();
                token
            }
            "payment-wallet" => {
                let now = crate::auth::now_ts();
                let principal = crate::auth::upsert_principal_for_binding_as_role_named(
                    dir.path(),
                    ProofBinding::evm_account(1, "0x0000000000000000000000000000000000000001", now),
                    authority.principal_id.clone(),
                    crate::auth::RuntimePrincipalRole::Admin,
                    Some("owner"),
                    now,
                )
                .unwrap();
                assert!(principal.proof_binding_id.starts_with("proof:wallet:"));
                let mut grant =
                    crate::auth::load_active_session_grant(dir.path(), &authority.session_id, now)
                        .unwrap();
                grant.proof_binding_id = principal.proof_binding_id;
                grant.session_id = format!("auth:{}", uuid_like_token());
                grant.grant_id = format!("grant:{}", uuid_like_token());
                crate::auth::store_session_grant(dir.path(), grant.clone()).unwrap();
                issue_home_launch_token_for_auth_grant(dir.path(), SYSTEM_CAPSULE_ID, &grant)
                    .unwrap()
            }
            "principal-mismatch" => {
                // Person B is a stored Human record, so the issuer resolves
                // B's root. B's grant carries admin A's passkey binding. The
                // grant issuer refuses it (X34, #1923); a token minted for B's
                // context with A's binding by the lower-level issuer stands in
                // for one that got past it, and only the route's principal
                // check (proof owner == launch principal) refuses that. A
                // wallet sign-in binding cannot be used here: the auth store
                // refuses to store a wallet session, and refuses to load one
                // whose binding names another account.
                let other = passkey_authority_with_name_role(
                    dir.path(),
                    Some("other"),
                    crate::auth::RuntimePrincipalRole::Guest,
                );
                assert_ne!(other.principal_id, authority.principal_id);
                let now = crate::auth::now_ts();
                let mut grant =
                    crate::auth::load_active_session_grant(dir.path(), &authority.session_id, now)
                        .unwrap();
                assert_eq!(grant.proof_binding_id, authority.proof_binding_id);
                grant.principal_id = other.principal_id.clone();
                grant.session_id = format!("auth:{}", uuid_like_token());
                grant.grant_id = format!("grant:{}", uuid_like_token());
                crate::auth::store_session_grant(dir.path(), grant.clone()).unwrap();
                let refused =
                    issue_home_launch_token_for_auth_grant(dir.path(), SYSTEM_CAPSULE_ID, &grant)
                        .unwrap_err();
                assert!(
                    refused
                        .to_string()
                        .contains("auth session grant proof binding belongs to another principal"),
                    "{refused:#}"
                );
                let root = crate::auth::ResolvedPrincipalRoot::resolve(
                    dir.path(),
                    &crate::api::gateway::gateway_home_token::home_launch_auth_data_dir(dir.path()),
                    &other.principal_id,
                )
                .unwrap();
                let context = HomeLaunchTokenContext::resolved(
                    root,
                    grant.session_id.clone(),
                    Some(grant.proof_binding_id.clone()),
                    grant.grant_id.clone(),
                );
                assert_eq!(context.principal_id(), other.principal_id);
                issue_home_launch_token_with_context(dir.path(), SYSTEM_CAPSULE_ID, &context)
                    .unwrap()
            }
            "wrong-app" => authority.home_token,
            _ => unreachable!(),
        };
        for (method, route, body) in [
            ("GET", "/api/apps/system/ai-provider", None),
            (
                "POST",
                "/api/apps/system/ai-provider/validate",
                Some(json!({"provider": "openrouter", "api_key": "sk-or-fixture-valid"})),
            ),
            (
                "POST",
                "/api/apps/system/ai-provider",
                Some(
                    json!({"provider": "openrouter", "api_key": "sk-or-fixture-valid", "model": "fixture/model"}),
                ),
            ),
            (
                "POST",
                "/api/apps/system/ai-provider/share",
                Some(
                    json!({"id": "model:fixture", "enabled": true, "terms_ack": "openrouter-5.1-5.2+model"}),
                ),
            ),
            (
                "DELETE",
                "/api/apps/system/ai-provider",
                Some(json!({"id": "model:fixture"})),
            ),
            (
                "DELETE",
                "/api/apps/system/ai-provider/staged",
                Some(json!({"id": "model:fixture"})),
            ),
            (
                "POST",
                "/api/apps/system/approval-lens/revoke",
                Some(json!({"id": "model:fixture"})),
            ),
        ] {
            let (status, body) = ai_provider_raw(&app, method, route, &token, body).await;
            assert_eq!(
                status,
                StatusCode::FORBIDDEN,
                "{kind} {method} {route}: {body}"
            );
            // The mismatch reaches the route and is refused by its principal
            // check, not by the token verifier.
            if matches!(kind, "guest" | "wallet-guest" | "principal-mismatch") {
                assert_eq!(body, "admin passkey required", "{kind} {method} {route}");
            }
            assert_ai_provider_http_omits_secrets(&body);
        }
        assert!(!ai_provider_config_path(dir.path()).exists(), "{kind}");
    }
}

#[tokio::test]
async fn test_system_ai_provider_staged_discard_and_revoke_keep_passkey_authority() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority(dir.path());
    let grant = ai_provider_wallet_grant(dir.path(), &authority);
    let token =
        issue_home_launch_token_for_auth_grant(dir.path(), SYSTEM_CAPSULE_ID, &grant).unwrap();
    let id = "model:hosted-ffffffffffffffffffffffffffffffff";
    crate::api::model_provider_config::stage_hosted_key(
        dir.path(),
        crate::api::HostedAiProvider::OpenRouter,
        id,
        "fixture-key",
    )
    .unwrap();
    for (method, route) in [
        ("DELETE", "/api/apps/system/ai-provider/staged"),
        ("POST", "/api/apps/system/approval-lens/revoke"),
    ] {
        let (status, body) =
            ai_provider_raw(&app, method, route, &token, Some(json!({"id": id}))).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
        assert_eq!(body, "admin passkey required");
    }
    assert_eq!(
        crate::api::model_provider_config::staged_hosted_connections(dir.path())
            .unwrap()
            .len(),
        1
    );
    let (status, body) = ai_provider_raw(
        &app,
        "DELETE",
        "/api/apps/system/ai-provider/staged",
        &authority.system_token,
        Some(json!({"id": id})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        crate::api::model_provider_config::staged_hosted_connections(dir.path())
            .unwrap()
            .is_empty()
    );
    use crate::api::model_provider_egress_decision::{ConnectionScope, EgressScope};
    let scope = EgressScope {
        offer_id: id.into(),
        effect: "validate_models".into(),
        method: "GET".into(),
        url: "https://example.com/models".into(),
        origin: "https://example.com".into(),
        recipient: "example.com".into(),
        payer: "this Home".into(),
        provider: "OpenRouter".into(),
        purpose: "Load hosted model choices".into(),
        configuration_id: "a".repeat(64),
    };
    let connection = ConnectionScope {
        version: 1,
        offer_id: id.into(),
        provider: "OpenRouter".into(),
        origin: "https://example.com".into(),
        revision: "b".repeat(64),
    };
    let pending = crate::api::model_provider_egress_decision::request_connection(
        dir.path(),
        &scope,
        &connection,
        Some(&authority.proof_binding_id),
    )
    .unwrap();
    crate::api::model_provider_egress_decision::approve(
        dir.path(),
        &pending,
        &authority.proof_binding_id,
    )
    .unwrap();
    let (status, body) = ai_provider_raw(
        &app,
        "POST",
        "/api/apps/system/approval-lens/revoke",
        &token,
        Some(json!({"id": id})),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body, "admin passkey required");
    let (status, body) = ai_provider_raw(
        &app,
        "POST",
        "/api/apps/system/approval-lens/revoke",
        &authority.system_token,
        Some(json!({"id": id})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap()["approval"],
        "ended"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn test_system_ai_provider_invalid_key_leaves_that_provider_absent() {
    for (provider, api_key, invalid_text, install) in [
        (
            "openrouter",
            "sk-or-fixture-invalid",
            "invalid OpenRouter key",
            "or-invalid",
        ),
        (
            "venice",
            "sk-vnz-fixture-invalid",
            "invalid Venice key",
            "vnz-invalid",
        ),
        (
            "venice",
            "sk-vnz-fixture-invalid",
            "invalid Venice key",
            "vnz-denied",
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let app = gateway_router(test_state(dir.path()));
        let authority = passkey_authority(dir.path());
        match install {
            "or-invalid" => {
                install_openrouter_models_double(OpenRouterModelsDouble::InvalidKey);
            }
            "vnz-denied" => {
                install_venice_validate_double(VeniceAuthDouble::Denied, None);
            }
            _ => {
                install_venice_validate_double(VeniceAuthDouble::InvalidKey, None);
            }
        }
        let (status, body) = ai_provider_raw(
            &app,
            "POST",
            "/api/apps/system/ai-provider/validate",
            &authority.system_token,
            Some(json!({"provider": provider, "api_key": api_key})),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{provider} {body}");
        assert_eq!(body, invalid_text);
        assert!(!body.contains(api_key));
        let (status, body) = ai_provider_raw(
            &app,
            "POST",
            "/api/apps/system/ai-provider",
            &authority.system_token,
            Some(json!({
                "provider": provider,
                "api_key": api_key,
                "model": "fixture/model"
            })),
        )
        .await;
        clear_hosted_ai_validate_doubles();
        assert_eq!(status, StatusCode::BAD_REQUEST, "{provider} {body}");
        assert!(!ai_provider_config_path(dir.path()).exists());
    }
}
#[cfg(unix)]
/// OpenRouter serves its model list to any caller, so a rejected key must be
/// caught by the key endpoint before the list is loaded.
#[tokio::test]
async fn test_system_ai_provider_openrouter_key_rejected_by_provider_is_not_saved() {
    for status in [
        reqwest::StatusCode::UNAUTHORIZED,
        reqwest::StatusCode::FORBIDDEN,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let app = gateway_router(test_state(dir.path()));
        let authority = passkey_authority(dir.path());
        install_valid_hosted_doubles();
        install_openrouter_key_response(status, br#"{"error":{"code":401}}"#);
        let (code, body) = ai_provider_raw(
            &app,
            "POST",
            "/api/apps/system/ai-provider/validate",
            &authority.system_token,
            Some(json!({"provider": "openrouter", "api_key": "sk-or-fixture-rejected"})),
        )
        .await;
        assert_eq!(code, StatusCode::BAD_REQUEST, "{status} {body}");
        assert_eq!(body, "invalid OpenRouter key");
        let (code, body) = ai_provider_raw(
            &app,
            "POST",
            "/api/apps/system/ai-provider",
            &authority.system_token,
            Some(json!({
                "provider": "openrouter",
                "api_key": "sk-or-fixture-rejected",
                "model": "fixture/model"
            })),
        )
        .await;
        clear_hosted_ai_validate_doubles();
        assert_eq!(code, StatusCode::BAD_REQUEST, "{status} {body}");
        assert_eq!(body, "invalid OpenRouter key");
        assert!(!ai_provider_config_path(dir.path()).exists());
    }
}
/// System closes while Disconnect waits for a request that is still open. The
/// key goes as soon as that request ends.
#[cfg(unix)]
#[tokio::test]
async fn test_system_ai_provider_disconnect_goes_on_after_system_closes() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority(dir.path());
    install_valid_hosted_doubles();
    let (status, body) = ai_provider_raw(
        &app,
        "POST",
        "/api/apps/system/ai-provider",
        &authority.system_token,
        Some(json!({
            "provider": "openrouter",
            "name": "Jev",
            "api_key": "sk-or-fixture-valid",
            "model": "fixture/model"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let id = connection_id(&serde_json::from_str(&body).unwrap(), "openrouter");
    let config = ai_provider_config_path(dir.path());
    let listed = || std::fs::read_to_string(&config).unwrap().contains(&id);
    let key = config.with_file_name("secrets").join(id.replace(':', "_"));
    assert!(listed() && key.exists());

    let open_request =
        crate::api::hosted_egress_admission::hold_admission_for_test(dir.path(), &id).await;
    let mut disconnect = Box::pin(ai_provider_raw(
        &app,
        "DELETE",
        "/api/apps/system/ai-provider",
        &authority.system_token,
        Some(json!({ "id": id })),
    ));
    tokio::select! {
        answer = &mut disconnect => panic!("Disconnect did not wait: {answer:?}"),
        () = async {
            while listed() {
                tokio::task::yield_now().await;
            }
        } => {}
    }
    drop(disconnect);
    assert!(key.exists());
    drop(open_request);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while key.exists() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the key stayed after System closed");
}

#[cfg(unix)]
#[tokio::test]
async fn test_system_ai_provider_admin_save_replace_disconnect_keeps_peer() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority(dir.path());
    crate::api::seed_model_provider_operator_offers_for_test(
        dir.path(),
        vec![json!({
            "id": "model:local-llama",
            "adapter": { "kind": "local_llama_cpp_text" }
        })],
    )
    .unwrap();
    let before_paths = private_home_paths(dir.path());
    install_valid_hosted_doubles();
    let (status, body) = ai_provider_raw(
        &app,
        "POST",
        "/api/apps/system/ai-provider",
        &authority.system_token,
        Some(json!({
            "provider": "openrouter",
            "name": "Jev",
            "api_key": "sk-or-fixture-valid",
            "model": "fixture/model"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_ai_provider_http_omits_secrets(&body);
    let payload: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(payload["storage_home"], "this Home");
    assert_eq!(payload["connections"].as_array().unwrap().len(), 1);
    assert_eq!(connection(&payload, "openrouter")["connected"], true);
    assert_eq!(connection(&payload, "openrouter")["name"], "Jev");
    assert_eq!(
        connection(&payload, "openrouter")["processor_label"],
        "OpenRouter"
    );
    assert_eq!(
        connection(&payload, "openrouter")["processor_kind"],
        "external"
    );
    assert_eq!(
        connection(&payload, "openrouter")["selected_model"],
        "fixture/model"
    );
    assert_eq!(connection(&payload, "openrouter")["key_present"], true);
    assert!(!has_provider(&payload, "venice"));
    let openrouter_id = connection_id(&payload, "openrouter");
    install_venice_validate_double(VeniceAuthDouble::InvalidKey, None);
    let (status, body) = ai_provider_raw(
        &app,
        "POST",
        "/api/apps/system/ai-provider",
        &authority.system_token,
        Some(json!({
            "provider": "venice",
            "api_key": "sk-vnz-fixture-invalid",
            "model": "fixture/model"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body, "invalid Venice key");
    let stored = std::fs::read_to_string(ai_provider_config_path(dir.path())).unwrap();
    assert_config_omits_hosted_secrets(dir.path());
    assert_eq!(
        hosted_secret(dir.path(), &openrouter_id),
        "sk-or-fixture-valid"
    );
    assert!(!stored.contains("model:venice"));
    install_valid_hosted_doubles();
    let (status, body) = ai_provider_raw(
        &app,
        "POST",
        "/api/apps/system/ai-provider",
        &authority.system_token,
        Some(json!({
            "provider": "venice",
            "name": "Venice",
            "api_key": "sk-vnz-fixture-valid",
            "model": "fixture/model"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_ai_provider_http_omits_secrets(&body);
    let payload: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(connection(&payload, "venice")["connected"], true);
    assert_eq!(connection(&payload, "venice")["name"], "Venice");
    assert_eq!(connection(&payload, "venice")["privacy"], "private");
    assert_eq!(connection(&payload, "openrouter")["connected"], true);
    let venice_id = connection_id(&payload, "venice");
    let config_path = ai_provider_config_path(dir.path());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            std::fs::metadata(&config_path)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(config_path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
    let stored = std::fs::read_to_string(&config_path).unwrap();
    assert_config_omits_hosted_secrets(dir.path());
    assert_eq!(
        hosted_secret(dir.path(), &openrouter_id),
        "sk-or-fixture-valid"
    );
    assert_eq!(
        hosted_secret(dir.path(), &venice_id),
        "sk-vnz-fixture-valid"
    );
    assert!(stored.contains(&openrouter_id));
    assert!(stored.contains(&venice_id));
    assert!(stored.contains("open_ai_compatible_text"));
    assert!(stored.contains("model:local-llama"));
    assert!(!stored.contains("terms_ack"));
    assert!(!stored.contains("\"payer\""));
    assert!(shareable_hosted_ids(dir.path()).is_empty());
    let after_save = private_home_paths(dir.path());
    let added = after_save
        .difference(&before_paths)
        .cloned()
        .collect::<Vec<_>>();
    assert!(
        added
            .iter()
            .all(|path| path.starts_with("providers/model-provider/")),
        "{added:?}"
    );
    assert!(added.iter().all(|path| {
        !path.contains("grant") && !path.contains("inbox") && !path.contains("services")
    }));
    let (status, get_body) = ai_provider_raw(
        &app,
        "GET",
        "/api/apps/system/ai-provider",
        &authority.system_token,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{get_body}");
    assert_ai_provider_http_omits_secrets(&get_body);
    install_valid_hosted_doubles();
    let (status, body) = ai_provider_raw(
        &app,
        "POST",
        "/api/apps/system/ai-provider",
        &authority.system_token,
        Some(json!({
            "id": venice_id,
            "provider": "venice",
            "name": "Venice",
            "api_key": "sk-vnz-fixture-replaced",
            "model": "fixture/model"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_ai_provider_http_omits_secrets(&body);
    assert_config_omits_hosted_secrets(dir.path());
    assert_eq!(
        hosted_secret(dir.path(), &venice_id),
        "sk-vnz-fixture-replaced"
    );
    assert_eq!(
        hosted_secret(dir.path(), &openrouter_id),
        "sk-or-fixture-valid"
    );
    let stored = std::fs::read_to_string(&config_path).unwrap();
    assert!(stored.contains(&venice_id));
    assert!(stored.contains(&openrouter_id));
    let before_edit = private_home_paths(dir.path());
    install_valid_hosted_doubles();
    let (status, body) = ai_provider_raw(
        &app,
        "POST",
        "/api/apps/system/ai-provider",
        &authority.system_token,
        Some(json!({"id":venice_id, "provider":"venice",
            "name":"Venice edited", "api_key":"", "model":"fixture/model"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_ai_provider_http_omits_secrets(&body);
    assert_eq!(
        hosted_secret(dir.path(), &venice_id),
        "sk-vnz-fixture-replaced"
    );
    assert_eq!(
        hosted_secret(dir.path(), &openrouter_id),
        "sk-or-fixture-valid"
    );
    assert_eq!(private_home_paths(dir.path()), before_edit);
    for (id, provider) in [
        (venice_id.as_str(), "openrouter"),
        ("model:hosted-ffffffffffffffffffffffffffffffff", "venice"),
    ] {
        let (status, _) = ai_provider_raw(
            &app,
            "POST",
            "/api/apps/system/ai-provider",
            &authority.system_token,
            Some(json!({"id":id, "provider":provider,
                "name":"Invalid edit", "api_key":"", "model":"fixture/model"})),
        )
        .await;
        assert_ne!(status, StatusCode::OK);
    }
    let (status, body) = ai_provider_raw(
        &app,
        "DELETE",
        "/api/apps/system/ai-provider",
        &authority.system_token,
        Some(json!({"id": venice_id})),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let payload: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert!(!has_provider(&payload, "venice"));
    assert_eq!(connection(&payload, "openrouter")["connected"], true);
    let stored = std::fs::read_to_string(&config_path).unwrap();
    assert!(!stored.contains(&venice_id));
    assert!(stored.contains(&openrouter_id));
    assert!(stored.contains("model:local-llama"));
    assert_eq!(
        hosted_secret(dir.path(), &openrouter_id),
        "sk-or-fixture-valid"
    );
    install_valid_hosted_doubles();
    let (status, body) = ai_provider_raw(
        &app,
        "POST",
        "/api/apps/system/ai-provider",
        &authority.system_token,
        Some(json!({
            "provider": "venice",
            "name": "Venice",
            "api_key": "sk-vnz-fixture-valid",
            "model": "fixture/model"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let payload: serde_json::Value = serde_json::from_str(&body).unwrap();
    let venice_id = connection_id(&payload, "venice");
    let (status, body) = ai_provider_raw(
        &app,
        "POST",
        "/api/apps/system/ai-provider",
        &authority.system_token,
        Some(json!({
            "id": openrouter_id,
            "provider": "openrouter",
            "name": "Jev",
            "api_key": "sk-or-fixture-replaced",
            "model": "fixture/model"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_config_omits_hosted_secrets(dir.path());
    assert_eq!(
        hosted_secret(dir.path(), &openrouter_id),
        "sk-or-fixture-replaced"
    );
    assert_eq!(
        hosted_secret(dir.path(), &venice_id),
        "sk-vnz-fixture-valid"
    );
    let (status, body) = ai_provider_raw(
        &app,
        "DELETE",
        "/api/apps/system/ai-provider",
        &authority.system_token,
        Some(json!({"id": openrouter_id})),
    )
    .await;
    clear_hosted_ai_validate_doubles();
    assert_eq!(status, StatusCode::OK, "{body}");
    let payload: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert!(!has_provider(&payload, "openrouter"));
    assert_eq!(connection(&payload, "venice")["connected"], true);
    let stored = std::fs::read_to_string(&config_path).unwrap();
    assert!(!stored.contains(&openrouter_id));
    assert!(stored.contains(&venice_id));
    assert!(stored.contains("model:local-llama"));
}

fn shareable_hosted_ids(data_dir: &std::path::Path) -> Vec<String> {
    crate::api::load_model_provider_operator_offers(data_dir)
        .unwrap()
        .into_iter()
        .filter(|offer| {
            offer
                .pointer("/adapter/hosted")
                .is_some_and(|value| !value.is_null())
                && crate::api::offer_is_shareable(offer)
        })
        .filter_map(|offer| {
            offer
                .get("id")
                .and_then(serde_json::Value::as_str)
                .map(ToOwned::to_owned)
        })
        .collect()
}

fn operator_share_enabled(data_dir: &std::path::Path, offer_id: &str) -> bool {
    crate::api::load_model_provider_operator_offers(data_dir)
        .unwrap()
        .iter()
        .find(|offer| offer.get("id").and_then(serde_json::Value::as_str) == Some(offer_id))
        .and_then(|offer| offer.get("share"))
        .and_then(|share| share.get("enabled"))
        .and_then(serde_json::Value::as_bool)
        == Some(true)
}
#[cfg(unix)]
#[tokio::test]
async fn test_system_ai_provider_share_guest_forbidden() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority(dir.path());
    let guest = passkey_authority_with_name_role(
        dir.path(),
        Some("guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    install_valid_hosted_doubles();
    let (status, body) = ai_provider_raw(
        &app,
        "POST",
        "/api/apps/system/ai-provider",
        &authority.system_token,
        Some(json!({
            "provider": "openrouter",
            "name": "Jev",
            "api_key": "sk-or-fixture-valid",
            "model": "fixture/model"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let payload: serde_json::Value = serde_json::from_str(&body).unwrap();
    let openrouter_id = connection_id(&payload, "openrouter");
    let (status, body) = ai_provider_raw(
        &app,
        "POST",
        "/api/apps/system/ai-provider/share",
        &guest.system_token,
        Some(json!({
            "id": openrouter_id,
            "enabled": true,
            "terms_ack": "openrouter-5.1-5.2+model"
        })),
    )
    .await;
    clear_hosted_ai_validate_doubles();
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(!operator_share_enabled(dir.path(), &openrouter_id));
    assert!(shareable_hosted_ids(dir.path()).is_empty());
}

#[cfg(unix)]
fn plant_pre_update_local_model_share(
    data_dir: &std::path::Path,
    authority: &TestPasskeyAuthority,
    people: usize,
) {
    let now = crate::auth::now_ts();
    let localhost_root = crate::auth::principal_localhost_root(&authority.principal_id);
    write_home_principal_object_json_for_authority(
        data_dir,
        authority,
        "services-state.json",
        json!({
            "schema": "elastos.services.state/v1",
            "principal_id": authority.principal_id,
            "localhost_root": localhost_root,
            "updated_at": now,
            "local_offer_ids": [MODEL_LOCAL_OFFER],
        }),
    );
    let mut requests = serde_json::Map::new();
    for index in 0..people {
        let request_id = format!("approved-model-{index}");
        requests.insert(
            request_id.clone(),
            json!({
                "request_id": request_id,
                "offer_id": MODEL_LOCAL_OFFER,
                "service_uri": "elastos://peer/model",
                "service_kind": "remote_model",
                "service_display_name": "AI model",
                "requester_peer_id": format!("peer-{index}"),
                "requester_did": format!("did:key:peer{index}"),
                "requester_principal_id": format!("person:local:peer{index}"),
                "requester_display_name": format!("Person {index}"),
                "created_at": now,
                "updated_at": now,
                "status": "approved",
                "authenticated_request": true,
                "grant_expires_at": now + 3600
            }),
        );
    }
    write_home_principal_object_json_for_authority(
        data_dir,
        authority,
        "services-requests.json",
        json!({
            "schema": "elastos.services.requests/v1",
            "principal_id": authority.principal_id,
            "localhost_root": localhost_root,
            "updated_at": now,
            "requests": requests,
        }),
    );
}

#[cfg(unix)]
#[tokio::test]
async fn test_system_lists_a_pre_update_share_and_stop_ends_it_for_the_other_side() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority(dir.path());
    plant_pre_update_local_model_share(dir.path(), &authority, 1);
    std::fs::create_dir_all(dir.path().join("bin")).unwrap();
    std::fs::write(dir.path().join("bin/model-provider"), b"").unwrap();
    assert!(crate::api::gateway::local_model_offer_is_shared(
        dir.path(),
        &authority.principal_id
    ));
    let (status, body) = ai_provider_raw(
        &app,
        "GET",
        "/api/apps/system/ai-provider",
        &authority.system_token,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let payload: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        payload["shared_models"],
        json!([{
            "id": MODEL_LOCAL_OFFER,
            "name": "AI model",
            "people": 1,
            "can_stop": true
        }])
    );
    let services_token = app_token_for_authority(dir.path(), SERVICES_CAPSULE_ID, &authority);
    let (_, services) =
        home_test_get_json(&app, "/api/apps/services/summary", &services_token, "null").await;
    assert!(services["local_offers"]
        .as_array()
        .unwrap()
        .iter()
        .any(|offer| offer["offer_id"] == MODEL_LOCAL_OFFER));
    let (status, body) = ai_provider_raw(
        &app,
        "POST",
        "/api/apps/system/ai-provider/share",
        &authority.system_token,
        Some(json!({
            "id": MODEL_LOCAL_OFFER,
            "enabled": false
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!crate::api::gateway::local_model_offer_is_shared(
        dir.path(),
        &authority.principal_id
    ));
    let (status, body) = ai_provider_raw(
        &app,
        "GET",
        "/api/apps/system/ai-provider",
        &authority.system_token,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let payload: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(payload["shared_models"], json!([]));
    let (_, services) =
        home_test_get_json(&app, "/api/apps/services/summary", &services_token, "null").await;
    assert!(!services["local_offers"]
        .as_array()
        .unwrap()
        .iter()
        .any(|offer| offer["offer_id"] == MODEL_LOCAL_OFFER));
}

#[cfg(unix)]
#[tokio::test]
async fn test_system_lists_and_stops_a_second_account_share() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority(dir.path());
    let other = passkey_authority_with_name_role(
        dir.path(),
        Some("other"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    plant_pre_update_local_model_share(dir.path(), &other, 2);
    std::fs::create_dir_all(dir.path().join("bin")).unwrap();
    std::fs::write(dir.path().join("bin/model-provider"), b"").unwrap();
    assert!(crate::api::gateway::local_model_offer_is_shared(
        dir.path(),
        &other.principal_id
    ));
    assert!(!crate::api::gateway::local_model_offer_is_shared(
        dir.path(),
        &authority.principal_id
    ));
    let (status, body) = ai_provider_raw(
        &app,
        "GET",
        "/api/apps/system/ai-provider",
        &authority.system_token,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!body.contains(&other.principal_id), "{body}");
    let payload: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        payload["shared_models"],
        json!([{
            "id": MODEL_LOCAL_OFFER,
            "name": "AI model",
            "people": 2,
            "can_stop": true
        }])
    );
    let (status, body) = ai_provider_raw(
        &app,
        "POST",
        "/api/apps/system/ai-provider/share",
        &authority.system_token,
        Some(json!({
            "id": MODEL_LOCAL_OFFER,
            "enabled": false
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!crate::api::gateway::local_model_offer_is_shared(
        dir.path(),
        &other.principal_id
    ));
    let (status, body) = ai_provider_raw(
        &app,
        "GET",
        "/api/apps/system/ai-provider",
        &authority.system_token,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let payload: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(payload["shared_models"], json!([]));
}

#[cfg(unix)]
#[tokio::test]
async fn test_system_says_when_shared_model_state_cannot_be_read() {
    use std::os::unix::fs::PermissionsExt;

    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority(dir.path());
    plant_pre_update_local_model_share(dir.path(), &authority, 1);
    std::fs::create_dir_all(dir.path().join("bin")).unwrap();
    std::fs::write(dir.path().join("bin/model-provider"), b"").unwrap();
    let path = services_state_path(dir.path(), &authority);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
    let (status, body) = ai_provider_raw(
        &app,
        "GET",
        "/api/apps/system/ai-provider",
        &authority.system_token,
        None,
    )
    .await;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    let payload: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        payload["shared_models_error"],
        "Home cannot read which models are shared."
    );
    assert!(payload.get("shared_models").is_none(), "{body}");
    assert!(!body.contains("0 people"), "{body}");
    assert!(!body.contains("\"people\":0"), "{body}");
}

#[cfg(unix)]
#[tokio::test]
async fn test_system_never_reads_a_damaged_share_file_as_no_share() {
    for file in ["services-state.json", "services-requests.json"] {
        for case in [
            "envelope damaged",
            "plaintext in a protected Home",
            "cut",
            "empty",
            "no fields",
            "other account",
            "other format",
            "too large",
            "folder",
            "broken link",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let app = gateway_router(test_state(dir.path()));
            let authority = passkey_authority(dir.path());
            let other = passkey_authority_with_name_role(
                dir.path(),
                Some("other"),
                crate::auth::RuntimePrincipalRole::Guest,
            );
            plant_pre_update_local_model_share(dir.path(), &authority, 1);
            let path = services_state_path(dir.path(), &authority).with_file_name(file);
            let plain = std::fs::read(&path).unwrap();
            let mut value: serde_json::Value = serde_json::from_slice(&plain).unwrap();
            if matches!(case, "envelope damaged" | "plaintext in a protected Home") {
                crate::auth::store_test_principal_root_protection(
                    dir.path(),
                    &authority.principal_id,
                );
                plant_pre_update_local_model_share(dir.path(), &authority, 1);
            }
            match case {
                "envelope damaged" => {
                    let mut bytes = std::fs::read(&path).unwrap();
                    assert_ne!(bytes, plain, "the planted file must be an envelope");
                    bytes[9] = 0xff;
                    std::fs::write(&path, bytes).unwrap();
                }
                "plaintext in a protected Home" => std::fs::write(&path, &plain).unwrap(),
                "cut" => std::fs::write(&path, &plain[..plain.len() / 2]).unwrap(),
                "empty" => std::fs::write(&path, b"").unwrap(),
                "no fields" => std::fs::write(&path, b"{}").unwrap(),
                "other account" => {
                    value["principal_id"] = json!(other.principal_id);
                    value["localhost_root"] =
                        json!(crate::auth::principal_localhost_root(&other.principal_id));
                    std::fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
                }
                "other format" => {
                    value["schema"] = json!("elastos.services.other/v9");
                    std::fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
                }
                "too large" => {
                    let mut bytes = plain.clone();
                    bytes.resize(4 * 1024 * 1024, b' ');
                    std::fs::write(&path, bytes).unwrap();
                }
                "folder" => {
                    std::fs::remove_file(&path).unwrap();
                    std::fs::create_dir(&path).unwrap();
                }
                "broken link" => {
                    std::fs::remove_file(&path).unwrap();
                    std::os::unix::fs::symlink("gone.json", &path).unwrap();
                }
                _ => unreachable!(),
            }
            let (status, body) = ai_provider_raw(
                &app,
                "GET",
                "/api/apps/system/ai-provider",
                &authority.system_token,
                None,
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{file} {case}: {body}");
            if case == "too large" {
                assert!(
                    !crate::auth::principal_object_io::reads(dir.path()).contains(&path),
                    "{file}: refused by its size, before it is read"
                );
            }
            let payload: serde_json::Value = serde_json::from_str(&body).unwrap();
            assert_eq!(
                payload["shared_models_error"], "Home cannot read which models are shared.",
                "{file} {case}: {body}"
            );
            assert!(
                payload.get("shared_models").is_none(),
                "{file} {case}: {body}"
            );
            if file == "services-requests.json" {
                continue;
            }
            // Stop still ends the share it can read, and does not claim the rest.
            plant_pre_update_local_model_share(dir.path(), &other, 1);
            let (status, body) = ai_provider_raw(
                &app,
                "POST",
                "/api/apps/system/ai-provider/share",
                &authority.system_token,
                Some(json!({ "id": MODEL_LOCAL_OFFER, "enabled": false })),
            )
            .await;
            assert_eq!(
                status,
                StatusCode::INTERNAL_SERVER_ERROR,
                "{file} {case}: {body}"
            );
            assert_eq!(body, "Home cannot read which models are shared.", "{case}");
            assert!(
                !crate::api::gateway::local_model_offer_is_shared(dir.path(), &other.principal_id),
                "{case}"
            );
        }
    }
}

#[cfg(unix)]
#[tokio::test]
async fn test_system_reads_a_protected_share_file_of_the_largest_size() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority(dir.path());
    crate::auth::store_test_principal_root_protection(dir.path(), &authority.principal_id);
    plant_pre_update_local_model_share(dir.path(), &authority, 1);
    let root = crate::auth::principal_localhost_root(&authority.principal_id);
    for (file, max_bytes) in [
        ("services-state.json", 32 * 1024),
        ("services-requests.json", 64 * 1024),
    ] {
        let path = services_state_path(dir.path(), &authority).with_file_name(file);
        let uri = format!("{root}/.AppData/ElastOS/Home/{file}");
        let id = &authority.principal_id;
        let mut plain =
            crate::auth::read_principal_root_object(dir.path(), id, &root, &uri, &path).unwrap();
        plain.resize(max_bytes, b' ');
        crate::auth::write_principal_root_object(dir.path(), id, &root, &uri, &path, &plain)
            .unwrap();
        assert!(std::fs::metadata(&path).unwrap().len() > max_bytes as u64);
    }
    let (status, body) = ai_provider_raw(
        &app,
        "GET",
        "/api/apps/system/ai-provider",
        &authority.system_token,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let payload: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(payload["shared_models"][0]["people"], 1, "{body}");
}

#[cfg(unix)]
#[tokio::test]
async fn test_system_counts_a_grant_by_what_its_offer_is_and_stops_an_operator_id() {
    for api_url in [
        "https://openrouter.ai/api/v1/chat/completions",
        "https://models.example/v1/responses",
    ] {
        counts_and_stops_an_operator_hosted_offer(api_url).await;
    }
}

#[cfg(unix)]
async fn counts_and_stops_an_operator_hosted_offer(api_url: &str) {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority(dir.path());
    // A hosted offer under an operator id, and a local one whose id looks hosted.
    let hosted = "model:custom";
    let local = "model:hosted-0123456789abcdef0123456789abcdef";
    assert!(!crate::api::model_provider_config::is_hosted_offer_id(
        hosted
    ));
    assert!(crate::api::model_provider_config::is_hosted_offer_id(local));
    crate::api::model_provider_config::seed_model_provider_operator_offers_for_test(
        dir.path(),
        vec![
            json!({
                "id": hosted, "title": "Custom", "operation": "text.generate",
                "adapter": {
                    "kind": "openai_compatible_chat",
                    "api_url": api_url,
                    "model": "fixture/model",
                    "secret_ref": "hosted:fixture",
                    "hosted": { "backend_provider_label": "OpenRouter" },
                },
                "share": { "enabled": true },
            }),
            json!({
                "id": local, "title": "On this Home", "operation": "text.generate",
                "adapter": { "kind": "local_llama_cpp_text" },
            }),
        ],
    )
    .unwrap();
    plant_pre_update_local_model_share(dir.path(), &authority, 3);
    let path = services_state_path(dir.path(), &authority).with_file_name("services-requests.json");
    let mut requests: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    requests["requests"]["approved-model-0"]["approved_offer_ids"] = json!([hosted]);
    requests["requests"]["approved-model-1"]["approved_offer_ids"] = json!([local]);
    requests["requests"]["approved-model-2"]["approved_offer_ids"] = json!([local]);
    std::fs::write(&path, serde_json::to_vec(&requests).unwrap()).unwrap();
    let read = || async {
        let (status, body) = ai_provider_raw(
            &app,
            "GET",
            "/api/apps/system/ai-provider",
            &authority.system_token,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        serde_json::from_str::<serde_json::Value>(&body).unwrap()["shared_models"].clone()
    };
    let local_line = json!({
        "id": MODEL_LOCAL_OFFER, "name": "AI model", "people": 2, "can_stop": true
    });
    assert_eq!(
        read().await,
        json!([
            local_line,
            { "id": hosted, "name": "Custom", "people": 1, "can_stop": true }
        ])
    );
    let (status, body) = ai_provider_raw(
        &app,
        "POST",
        "/api/apps/system/ai-provider/share",
        &authority.system_token,
        Some(json!({ "id": hosted, "enabled": false })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(read().await, json!([local_line]));
}

#[cfg(unix)]
#[tokio::test]
async fn test_system_cannot_start_local_share_and_guest_sees_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority(dir.path());
    let guest = passkey_authority_with_name_role(
        dir.path(),
        Some("guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    plant_pre_update_local_model_share(dir.path(), &authority, 1);
    let (status, body) = ai_provider_raw(
        &app,
        "POST",
        "/api/apps/system/ai-provider/share",
        &authority.system_token,
        Some(json!({
            "id": MODEL_LOCAL_OFFER,
            "enabled": true
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body, "sharing cannot start here");
    assert!(crate::api::gateway::local_model_offer_is_shared(
        dir.path(),
        &authority.principal_id
    ));
    let (status, body) = ai_provider_raw(
        &app,
        "GET",
        "/api/apps/system/ai-provider",
        &guest.system_token,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body, "admin passkey required");
    assert!(!body.contains("shared_models"));
    let (status, body) = ai_provider_raw(
        &app,
        "POST",
        "/api/apps/system/ai-provider/share",
        &guest.system_token,
        Some(json!({
            "id": MODEL_LOCAL_OFFER,
            "enabled": false
        })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body, "admin passkey required");
    assert!(crate::api::gateway::local_model_offer_is_shared(
        dir.path(),
        &authority.principal_id
    ));
}

#[cfg(unix)]
#[tokio::test]
async fn test_system_wallet_admin_sees_a_share_and_cannot_stop_it() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority(dir.path());
    plant_pre_update_local_model_share(dir.path(), &authority, 1);
    let grant = ai_provider_wallet_grant(dir.path(), &authority);
    let token =
        issue_home_launch_token_for_auth_grant(dir.path(), SYSTEM_CAPSULE_ID, &grant).unwrap();
    let (status, body) =
        ai_provider_raw(&app, "GET", "/api/apps/system/ai-provider", &token, None).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let payload: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(payload["can_change"], false);
    assert_eq!(payload["shared_models"][0]["id"], MODEL_LOCAL_OFFER);
    assert_eq!(payload["shared_models"][0]["can_stop"], false);
    let (status, body) = ai_provider_raw(
        &app,
        "POST",
        "/api/apps/system/ai-provider/share",
        &token,
        Some(json!({
            "id": MODEL_LOCAL_OFFER,
            "enabled": false
        })),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert!(crate::api::gateway::local_model_offer_is_shared(
        dir.path(),
        &authority.principal_id
    ));
}

#[cfg(unix)]
#[tokio::test]
async fn test_system_ai_provider_share_requires_terms_and_preserves_peer() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority(dir.path());
    install_valid_hosted_doubles();
    let mut openrouter_id = String::new();
    let mut venice_id = String::new();
    for (provider, name, api_key) in [
        ("openrouter", "Jev", "sk-or-fixture-valid"),
        ("venice", "Venice", "sk-vnz-fixture-valid"),
    ] {
        let (status, body) = ai_provider_raw(
            &app,
            "POST",
            "/api/apps/system/ai-provider",
            &authority.system_token,
            Some(json!({
                "provider": provider,
                "name": name,
                "api_key": api_key,
                "model": "fixture/model"
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let payload: serde_json::Value = serde_json::from_str(&body).unwrap();
        if provider == "openrouter" {
            openrouter_id = connection_id(&payload, "openrouter");
        } else {
            venice_id = connection_id(&payload, "venice");
        }
    }
    assert!(shareable_hosted_ids(dir.path()).is_empty());
    let before = std::fs::read_to_string(ai_provider_config_path(dir.path())).unwrap();
    let (status, body) = ai_provider_raw(
        &app,
        "POST",
        "/api/apps/system/ai-provider/share",
        &authority.system_token,
        Some(json!({
            "id": openrouter_id,
            "enabled": true
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body, "share terms acknowledgment is required");
    assert_eq!(
        std::fs::read_to_string(ai_provider_config_path(dir.path())).unwrap(),
        before
    );
    assert!(shareable_hosted_ids(dir.path()).is_empty());
    let (status, body) = ai_provider_raw(
        &app,
        "POST",
        "/api/apps/system/ai-provider/share",
        &authority.system_token,
        Some(json!({
            "id": openrouter_id,
            "enabled": true,
            "terms_ack": "venice-7.3+model"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body, "invalid share terms acknowledgment");
    assert_eq!(
        std::fs::read_to_string(ai_provider_config_path(dir.path())).unwrap(),
        before
    );
    assert!(shareable_hosted_ids(dir.path()).is_empty());
    let (status, body) = ai_provider_raw(
        &app,
        "POST",
        "/api/apps/system/ai-provider/share",
        &authority.system_token,
        Some(json!({
            "id": openrouter_id,
            "enabled": true,
            "terms_ack": "openrouter-5.1-5.2+model"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_ai_provider_http_omits_secrets(&body);
    assert_eq!(
        shareable_hosted_ids(dir.path()),
        vec![openrouter_id.clone()]
    );
    let (summary_status, summary) = home_test_get_json(
        &app,
        "/api/apps/services/summary",
        &issue_home_launch_token(dir.path(), SERVICES_CAPSULE_ID).unwrap(),
        "null",
    )
    .await;
    assert_eq!(summary_status, StatusCode::OK, "{summary}");
    let openrouter_card = summary["local_offers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|offer| offer["offer_id"] == openrouter_id)
        .expect("shared OpenRouter card");
    assert_eq!(openrouter_card["share_enabled"], true);
    assert_eq!(openrouter_card["status"], "configured");
    assert_eq!(openrouter_card["display_name"], "Jev");
    let venice_card = summary["available_local_offers"]
        .as_array()
        .unwrap()
        .iter()
        .chain(summary["local_offers"].as_array().unwrap().iter())
        .find(|offer| offer["offer_id"] == venice_id)
        .expect("Venice card");
    assert_eq!(venice_card["share_enabled"], false);
    let stored = std::fs::read_to_string(ai_provider_config_path(dir.path())).unwrap();
    assert!(stored.contains("\"enabled\": true"));
    assert!(stored.contains("openrouter-5.1-5.2+model"));
    assert!(stored.contains("\"processor\": \"OpenRouter\""));
    assert!(stored.contains("\"payer\": \"this Home\""));
    assert!(stored.contains("\"model\": \"fixture/model\""));
    assert!(stored.contains(&venice_id));
    assert!(!stored.contains("venice-7.3+model"));
    install_valid_hosted_doubles();
    let (status, body) = ai_provider_raw(
        &app,
        "POST",
        "/api/apps/system/ai-provider",
        &authority.system_token,
        Some(json!({
            "id": openrouter_id,
            "provider": "openrouter",
            "name": "Jev",
            "api_key": "sk-or-fixture-replaced",
            "model": "fixture/model"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_config_omits_hosted_secrets(dir.path());
    assert_eq!(
        hosted_secret(dir.path(), &openrouter_id),
        "sk-or-fixture-replaced"
    );
    assert!(operator_share_enabled(dir.path(), &openrouter_id));
    let stored = std::fs::read_to_string(ai_provider_config_path(dir.path())).unwrap();
    assert!(stored.contains(&openrouter_id));
    assert_eq!(
        shareable_hosted_ids(dir.path()),
        vec![openrouter_id.clone()]
    );
    let (status, body) = ai_provider_raw(
        &app,
        "POST",
        "/api/apps/system/ai-provider/share",
        &authority.system_token,
        Some(json!({
            "id": openrouter_id,
            "enabled": false
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(shareable_hosted_ids(dir.path()).is_empty());
    assert!(!operator_share_enabled(dir.path(), &openrouter_id));
    let stored = std::fs::read_to_string(ai_provider_config_path(dir.path())).unwrap();
    assert!(stored.contains(&venice_id));
    assert!(stored.contains(&openrouter_id));
    install_valid_hosted_doubles();
    let (status, body) = ai_provider_raw(
        &app,
        "POST",
        "/api/apps/system/ai-provider/share",
        &authority.system_token,
        Some(json!({
            "id": openrouter_id,
            "enabled": true,
            "terms_ack": "openrouter-5.1-5.2+model"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = ai_provider_raw(
        &app,
        "DELETE",
        "/api/apps/system/ai-provider",
        &authority.system_token,
        Some(json!({"id": openrouter_id})),
    )
    .await;
    clear_hosted_ai_validate_doubles();
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(shareable_hosted_ids(dir.path()).is_empty());
    let stored = std::fs::read_to_string(ai_provider_config_path(dir.path())).unwrap();
    assert!(!stored.contains(&openrouter_id));
    assert!(stored.contains(&venice_id));
}
#[cfg(unix)]
#[tokio::test]
async fn test_system_ai_provider_two_openrouter_instances_and_venice() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority(dir.path());
    install_valid_hosted_doubles();
    let mut ids = Vec::new();
    for (provider, name, key) in [
        ("openrouter", "Jev", "sk-or-fixture-valid"),
        ("openrouter", "DeepSeek", "sk-or-fixture-valid"),
        ("venice", "Venice", "sk-vnz-fixture-valid"),
    ] {
        let (status, body) = ai_provider_raw(
            &app,
            "POST",
            "/api/apps/system/ai-provider",
            &authority.system_token,
            Some(json!({
                "provider": provider,
                "name": name,
                "api_key": key,
                "model": "fixture/model"
            })),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let payload: serde_json::Value = serde_json::from_str(&body).unwrap();
        ids.push(
            payload["connections"]
                .as_array()
                .unwrap()
                .iter()
                .find(|entry| entry["name"] == name)
                .unwrap()["id"]
                .as_str()
                .unwrap()
                .to_string(),
        );
    }
    clear_hosted_ai_validate_doubles();
    let (status, body) = ai_provider_raw(
        &app,
        "GET",
        "/api/apps/system/ai-provider",
        &authority.system_token,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let payload: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(payload["connections"].as_array().unwrap().len(), 3);
    let names = payload["connections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["name"].as_str().unwrap().to_string())
        .collect::<Vec<_>>();
    assert!(names.contains(&"Jev".to_string()));
    assert!(names.contains(&"DeepSeek".to_string()));
    assert!(names.contains(&"Venice".to_string()));
    assert_ne!(ids[0], ids[1]);
    assert_config_omits_hosted_secrets(dir.path());
    install_valid_hosted_doubles();
    let (status, body) = ai_provider_raw(
        &app,
        "POST",
        "/api/apps/system/ai-provider/share",
        &authority.system_token,
        Some(json!({
            "id": ids[0],
            "enabled": true,
            "terms_ack": "openrouter-5.1-5.2+model"
        })),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(shareable_hosted_ids(dir.path()), vec![ids[0].clone()]);
    assert!(!operator_share_enabled(dir.path(), &ids[1]));
    let (status, body) = ai_provider_raw(
        &app,
        "DELETE",
        "/api/apps/system/ai-provider",
        &authority.system_token,
        Some(json!({"id": ids[1]})),
    )
    .await;
    clear_hosted_ai_validate_doubles();
    assert_eq!(status, StatusCode::OK, "{body}");
    let payload: serde_json::Value = serde_json::from_str(&body).unwrap();
    let names = payload["connections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["name"].as_str().unwrap().to_string())
        .collect::<Vec<_>>();
    assert!(names.contains(&"Jev".to_string()));
    assert!(!names.contains(&"DeepSeek".to_string()));
    assert!(names.contains(&"Venice".to_string()));
    assert!(operator_share_enabled(dir.path(), &ids[0]));
}
#[cfg(unix)]
#[tokio::test]
async fn test_system_ai_provider_migrates_legacy_openrouter_secret() {
    let dir = tempfile::tempdir().unwrap();
    crate::api::seed_model_provider_operator_offers_for_test(
        dir.path(),
        vec![json!({
            "id": "model:openrouter",
            "title": "OpenRouter",
            "enabled": true,
            "adapter": {
                "kind": "open_ai_compatible_text",
                "api_url": "https://openrouter.ai/api/v1/chat/completions",
                "api_key": "sk-or-fixture-valid",
                "model": "fixture/model",
                "hosted": {
                    "backend_provider_label": "OpenRouter",
                    "selection_mode": "pinned",
                    "privacy_policy_ref": "https://openrouter.ai/privacy",
                    "terms_ref": "https://openrouter.ai/terms",
                    "upstream_routing_fallback_assertion": "operator_asserted_disabled"
                }
            }
        })],
    )
    .unwrap();
    assert_config_omits_hosted_secrets(dir.path());
    assert_eq!(
        hosted_secret(dir.path(), "model:openrouter"),
        "sk-or-fixture-valid"
    );
    let stored = std::fs::read_to_string(ai_provider_config_path(dir.path())).unwrap();
    assert!(stored.contains("\"id\": \"model:openrouter\""));
    assert!(stored.contains("runtime:model-provider:model:openrouter"));
    let app = gateway_router(test_state(dir.path()));
    let authority = passkey_authority(dir.path());
    let (status, body) = ai_provider_raw(
        &app,
        "GET",
        "/api/apps/system/ai-provider",
        &authority.system_token,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let payload: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(connection(&payload, "openrouter")["id"], "model:openrouter");
    assert_eq!(connection(&payload, "openrouter")["connected"], true);
    assert_ai_provider_http_omits_secrets(&body);
}

async fn home_external_link_raw(
    app: &axum::Router,
    origin: &'static str,
    home_token: &str,
    body: serde_json::Value,
) -> (StatusCode, String) {
    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", origin)
                .method("POST")
                .uri("/api/apps/home/external-link")
                .header("x-elastos-home-token", home_token)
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
    (status, String::from_utf8(body.to_vec()).unwrap())
}

#[cfg(unix)]
#[tokio::test]
async fn home_external_link_names_the_launched_app_and_the_exact_address() {
    let dir = tempfile::tempdir().unwrap();
    let app = gateway_router(library_test_state(dir.path()).await);
    let context = bind_device_session_grant(dir.path(), &[HOME_CAPSULE_ID]).unwrap();
    let home_token =
        issue_home_launch_token_with_context(dir.path(), HOME_CAPSULE_ID, &context).unwrap();
    let launched = |target: &str| {
        issue_home_projection_launch_token_with_context(dir.path(), target, target, &context)
            .unwrap()
    };
    let request = |app_token: &str, url: &str| {
        json!({
            "schema": "elastos.home.external-link.request/v1",
            "app_token": app_token,
            "url": url,
        })
    };

    let library_token = launched(LIBRARY_CAPSULE_ID);
    for (app_token, app_id, app_title) in [
        (library_token.clone(), LIBRARY_CAPSULE_ID, "Library"),
        (
            launched(HOME_CLI_CAPSULE_ID_FOR_TEST),
            "home-cli",
            "Home CLI",
        ),
    ] {
        let (status, body) = home_external_link_raw(
            &app,
            "http://localhost:61180",
            &home_token,
            request(&app_token, "https://Example.com/a b?q=1#part"),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&body).unwrap(),
            json!({
                "schema": "elastos.home.external-link.result/v1",
                "app_id": app_id,
                "app_title": app_title,
                "url": "https://example.com/a%20b?q=1#part",
            })
        );
    }

    let other_session = local_home_launch_token_context(dir.path()).unwrap();
    let refused_authority = [
        (
            "foreign origin",
            "https://evil.example",
            home_token.clone(),
            library_token.clone(),
        ),
        (
            "an app frame calling directly",
            "null",
            home_token.clone(),
            library_token.clone(),
        ),
        (
            "app token from another Home session",
            "http://localhost:61180",
            home_token.clone(),
            issue_home_projection_launch_token_with_context(
                dir.path(),
                LIBRARY_CAPSULE_ID,
                LIBRARY_CAPSULE_ID,
                &bind_device_session_grant(dir.path(), &[HOME_CAPSULE_ID]).unwrap(),
            )
            .unwrap(),
        ),
        (
            "Home token from another session",
            "http://localhost:61180",
            issue_home_launch_token_with_context(dir.path(), HOME_CAPSULE_ID, &other_session)
                .unwrap(),
            library_token.clone(),
        ),
        (
            "app token Home did not mint",
            "http://localhost:61180",
            home_token.clone(),
            issue_home_launch_token_with_context(
                dir.path(),
                LIBRARY_CAPSULE_ID,
                &bind_device_session_grant(dir.path(), &[LIBRARY_CAPSULE_ID]).unwrap(),
            )
            .unwrap(),
        ),
        (
            "Home GUI is not a link sender",
            "http://localhost:61180",
            home_token.clone(),
            launched(HOME_GUI_SHELL_ID),
        ),
        (
            "Home's own token",
            "http://localhost:61180",
            home_token.clone(),
            home_token.clone(),
        ),
        (
            "an app that is not installed",
            "http://localhost:61180",
            home_token.clone(),
            launched("not-installed"),
        ),
        (
            "a projection onto another app",
            "http://localhost:61180",
            home_token.clone(),
            issue_home_projection_launch_token_with_context(
                dir.path(),
                "assistant",
                LIBRARY_CAPSULE_ID,
                &context,
            )
            .unwrap(),
        ),
        (
            "a forged token",
            "http://localhost:61180",
            home_token.clone(),
            "not-a-launch-token".to_string(),
        ),
    ];
    for (label, origin, home, app_token) in refused_authority {
        let (status, body) = home_external_link_raw(
            &app,
            origin,
            &home,
            request(&app_token, "https://example.com/"),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{label}: {body}");
    }

    let expired = issue_expired_home_launch_token_with_context(
        dir.path(),
        LIBRARY_CAPSULE_ID,
        &bind_device_session_grant(dir.path(), &[LIBRARY_CAPSULE_ID]).unwrap(),
    )
    .unwrap();
    let (status, body) = home_external_link_raw(
        &app,
        "http://localhost:61180",
        &home_token,
        request(&expired, "https://example.com/"),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(body.contains("expired"), "{body}");

    for url in [
        "javascript:alert(1)",
        "data:text/html,x",
        "file:///etc/passwd",
        "elastos://doc",
        "https://user:pass@example.com/",
        "https://example.com/\u{7}",
        // Home's own pages (the request's Host) open inside Home.
        "http://localhost:61180/apps/home/",
        "http://localhost:61180/api/apps/home/summary",
    ] {
        let (status, body) = home_external_link_raw(
            &app,
            "http://localhost:61180",
            &home_token,
            request(&library_token, url),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{url:?}: {body}");
    }
    let (status, _) = home_external_link_raw(
        &app,
        "http://localhost:61180",
        &home_token,
        json!({
            "schema": "elastos.home.external-link.request/v2",
            "app_token": library_token,
            "url": "https://example.com/",
        }),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let mut extra = request(&library_token, "https://example.com/");
    extra["app_id"] = json!("wallet");
    let (status, _) =
        home_external_link_raw(&app, "http://localhost:61180", &home_token, extra).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

/// The fixture's person, stored through the production principal store, so the
/// gateway resolver finds a record and never a bypass.
fn store_home_cli_principal(dir: &std::path::Path) {
    let binding = ProofBinding {
        kind: elastos_runtime::auth::ProofBindingKind::DidKey,
        subject: "did:key:z6MkhomeCliTestFixture".to_string(),
        chain_id: None,
        verified_at: now_ts(),
        passkey: None,
    };
    let id = "person:home-cli-test".to_string();
    crate::auth::upsert_principal_for_binding_as(dir, binding, id, now_ts()).unwrap();
}
#[cfg(unix)]
#[tokio::test]
async fn gateway_context_refuses_an_unstored_person() {
    let _guard = HOME_GATEWAY_TEST_ENV_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let _auth = set_test_home_launch_auth_data_dir(dir.path());
    let refused = home_launch_token_context_from_parts(dir.path(), "person:x", "auth:x", None, "g");
    assert!(refused
        .unwrap_err()
        .to_string()
        .contains("has no stored record"));
}
#[cfg(unix)]
/// Gateway wiring: a person stored only in the auth store (not the runtime
/// data dir) resolves, so the gateway reads principals from `auth_data_dir`.
#[tokio::test]
async fn gateway_context_resolves_a_person_stored_in_the_auth_store() {
    let _guard = HOME_GATEWAY_TEST_ENV_LOCK.lock().await;
    let (dir, auth) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let _auth = set_test_home_launch_auth_data_dir(auth.path());
    store_home_cli_principal(auth.path());
    let context = home_launch_token_context_from_parts(
        dir.path(),
        "person:home-cli-test",
        "auth:home-cli-test",
        None,
        "grant:home-cli-test",
    );
    assert_eq!(context.unwrap().principal_id(), "person:home-cli-test");
}
#[cfg(unix)]
/// Proof-bound row: with a proof binding, the active session grant is loaded
/// from the same trusted auth dir as the principal.
/// A grant stored only in the runtime data dir does not count.
#[tokio::test]
async fn gateway_context_checks_a_proof_bound_grant_in_the_auth_store() {
    let _guard = HOME_GATEWAY_TEST_ENV_LOCK.lock().await;
    let (dir, auth) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let _auth = set_test_home_launch_auth_data_dir(auth.path());
    store_home_cli_principal(auth.path());
    let now = now_ts();
    let grant = AuthSessionGrantV1 {
        schema: AuthSessionGrantV1::SCHEMA.to_string(),
        grant_id: "grant:home-cli-test".to_string(),
        session_id: "auth:home-cli-test".to_string(),
        principal_did: None,
        principal_id: "person:home-cli-test".to_string(),
        proof_binding_id: "proof:passkey:home-cli-test".to_string(),
        issued_at: now,
        expires_at: now + 300,
        apps: vec![HOME_CAPSULE_ID.to_string()],
    };
    let context_from = || {
        home_launch_token_context_from_parts(
            dir.path(),
            "person:home-cli-test",
            "auth:home-cli-test",
            Some("proof:passkey:home-cli-test"),
            "grant:home-cli-test",
        )
    };
    crate::auth::store_session_grant(dir.path(), grant.clone()).unwrap();
    assert!(context_from()
        .unwrap_err()
        .to_string()
        .contains("auth session not found"));
    crate::auth::store_session_grant(auth.path(), grant).unwrap();
    let context = context_from().unwrap();
    assert_eq!(context.principal_id(), "person:home-cli-test");
    assert_eq!(
        context.proof_binding_id.as_deref(),
        Some("proof:passkey:home-cli-test")
    );
}
#[cfg(unix)]
/// Converse (Codex r1 #1462): a record only in the runtime data dir, not the
/// selected auth store, refuses; the runtime dir is not a principal store.
#[tokio::test]
async fn gateway_context_refuses_a_person_stored_only_in_the_runtime_dir() {
    let _guard = HOME_GATEWAY_TEST_ENV_LOCK.lock().await;
    let (dir, auth) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let _auth = set_test_home_launch_auth_data_dir(auth.path());
    store_home_cli_principal(dir.path());
    let refused = home_launch_token_context_from_parts(
        dir.path(),
        "person:home-cli-test",
        "auth:home-cli-test",
        None,
        "grant:home-cli-test",
    );
    assert!(refused
        .unwrap_err()
        .to_string()
        .contains("has no stored record"));
}

/// Posts as the Home shell (Home's own origin) and parses a JSON answer.
async fn home_shared_content_post(
    app: &axum::Router,
    home_token: &str,
    route: &str,
    body: serde_json::Value,
) -> (StatusCode, serde_json::Value) {
    let response = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .method("POST")
                .uri(route)
                .header("x-elastos-home-token", home_token)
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
    let body = String::from_utf8(body.to_vec()).unwrap();
    (
        status,
        serde_json::from_str(&body).unwrap_or(serde_json::Value::String(body)),
    )
}

/// The conversation with the newest message stands first in Chat's list, an
/// ended one last, whatever their identifiers are.
#[cfg(unix)]
#[tokio::test]
async fn chat_lists_the_conversation_with_the_newest_message_first() {
    let dirs = [(); 4].map(|()| tempfile::tempdir().unwrap());
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let (trusted_key, _) = generate_keypair();
    let network = configured_discovery_network_profile_for_test(&trusted_key, "services-contacts");
    let person = |index: usize, name| {
        services_contact_fixture(dirs[index].path(), name, bus.clone(), network.clone())
    };
    let alice = person(0, "Alice").await;
    let mut others = Vec::new();
    for (index, name) in [(1, "bob"), (2, "Carol"), (3, "Zoe")] {
        let other = person(index, name).await;
        add_services_contact_pair(&alice, &other);
        others.push(other);
    }
    let direct = alice.discovery_service.direct_message_service();
    alice
        .discovery_service
        .register_runtime_owned_contexts(dirs[0].path())
        .unwrap();
    let local = alice.profile.document().profile_did.clone();
    let now = crate::auth::now_ts();
    let write = |index: usize, at: u64| {
        let remote = others[index].profile.document().profile_did.clone();
        let contacts = alice.store.snapshot().unwrap();
        let contact = contacts
            .contacts()
            .iter()
            .find(|contact| contact.remote_profile_did() == remote)
            .unwrap();
        direct
            .persist_outgoing_for_test(
                &local,
                &format!("order-{index}-{at}"),
                contact.conversation_id(),
                &remote,
                "hello",
                at,
            )
            .unwrap();
    };
    let chat_token = projection_launch_token_for_authority_context(
        dirs[0].path(),
        CHAT_ROOM_CAPSULE_ID,
        &alice.authority,
    );
    let listed = || async {
        let (status, list) = home_test_get_json(
            &alice.app,
            "/api/apps/chat-room/direct/conversations",
            &chat_token,
            "null",
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{list}");
        let conversations = list["conversations"].as_array().unwrap().clone();
        conversations
            .iter()
            .map(|conversation| conversation["display_name"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(listed().await, ["bob", "Carol", "Zoe"], "by name at first");
    // Each of them in turn, so no order of identifiers can pass for this one.
    for (at, person, expected) in [
        (now - 10, 0, ["bob", "Carol", "Zoe"]),
        (now - 9, 1, ["Carol", "bob", "Zoe"]),
        (now - 8, 2, ["Zoe", "Carol", "bob"]),
        (now - 7, 0, ["bob", "Zoe", "Carol"]),
    ] {
        write(person, at);
        assert_eq!(listed().await, expected);
    }
    // Bob wrote last. An ended conversation still goes below the others.
    alice
        .discovery_service
        .remove_contact(
            &alice.store,
            &alice.profile,
            &others[0].profile.document().profile_did,
            now,
        )
        .await
        .unwrap();
    assert_eq!(listed().await, ["Zoe", "Carol", "bob"]);
}

/// Alice's Home gets a file her contact Bob linked in Community, straight
/// from Bob's Home over Carrier: check, then one get per check id, under
/// Home-shell authority only, and only the exact bytes of the linked CID.
#[cfg(unix)]
#[tokio::test]
async fn home_shared_content_check_then_get_fetches_a_contacts_linked_file_once() {
    const CHECK: &str = "/api/apps/home/shared-content/check";
    const GET: &str = "/api/apps/home/shared-content/get";
    let alice_dir = tempfile::tempdir().unwrap();
    let bob_dir = tempfile::tempdir().unwrap();
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let (trusted_key, _) = generate_keypair();
    let network = configured_discovery_network_profile_for_test(&trusted_key, "services-contacts");
    let alice =
        services_contact_fixture(alice_dir.path(), "Alice", bus.clone(), network.clone()).await;
    let bob = services_contact_fixture(bob_dir.path(), "Bob", bus.clone(), network).await;
    accept_services_contact_pair(&alice, &bob);

    // Bob's Home holds the file; Alice's Home reaches it by Bob's device DID.
    let bytes = vec![7u8; 1024];
    let cid = crate::carrier::tests::raw_bytes_cid(&bytes);
    let (_, bob_device_did) = elastos_identity::load_or_create_did(bob_dir.path()).unwrap();
    let bob_home = crate::carrier::tests::start_content_holder_runtime_as(
        ed25519_dalek::SigningKey::from_bytes(&bob.device_key.to_bytes()),
        bob_device_did,
        std::collections::BTreeMap::from([(String::new(), bytes.clone())]),
        Arc::new(std::sync::Mutex::new(Vec::new())),
        crate::carrier::tests::HolderBehavior::default(),
    )
    .await;
    // Bob published the file, so his Home serves it to Alice.
    bob_home.publish(&cid);
    let alice_node_dir = tempfile::tempdir().unwrap();
    let (alice_sk, alice_did) = elastos_identity::derive_did(&[203; 32]);
    let alice_node = crate::carrier::start_isolated_carrier_node_with_registry(
        &alice_sk,
        &alice_did,
        alice_node_dir.path().to_path_buf(),
        Some(Arc::downgrade(&alice.registry)),
    )
    .await
    .unwrap();
    alice
        .registry
        .set_carrier_invoker(Arc::new(
            crate::carrier::CarrierProviderInvoker::with_carrier_endpoint_and_registry(
                alice_node.endpoint.clone(),
                Arc::downgrade(&alice.registry),
            ),
        ))
        .await;
    alice_node
        .memory_lookup
        .add_endpoint_info(bob_home.addr.clone());
    let received =
        crate::carrier::tests::register_shared_content_receiver(&alice.registry, alice_dir.path())
            .await;
    crate::library::register_test_object(&alice.registry, alice_dir.path()).await;

    // Community rows on Alice's Home: Bob links three files, Carol (not a
    // contact) links one.
    let port = crate::collaboration_product::test_chat_product_port(
        alice_dir.path(),
        "file-network",
        "file-community",
    );
    let card =
        |profile: &crate::collaboration_profile_authority::VerifiedCollaborationProfileDocument| {
            crate::room_service::RoomProfileCardView {
                schema: "elastos.profile-card/v1".to_string(),
                profile_id: profile.document().profile_did.clone(),
                display_name: profile.document().display_name.clone(),
                handle: None,
                updated_at: profile.document().updated_at,
            }
        };
    let carol = port.test_person_profile("Carol", None);
    let post = |n: u8, sender: &crate::room_service::RoomProfileCardView, body: &str| {
        crate::room_service::project_collaboration_text(
            alice_dir.path(),
            ("file-network", "file-community"),
            &format!("sha256:{}", hex::encode([n; 32])),
            sender,
            body,
            now_ts(),
            crate::room_service::CollaborationTextOrigin::Incoming,
        )
        .unwrap()
        .message_id
        .unwrap()
    };
    let other_cid = crate::carrier::tests::raw_bytes_cid(b"a file Bob never had");
    bob_home.publish(&other_cid);
    let shared = post(
        1,
        &card(&bob.profile),
        &format!("notes.bin · 1.0 KB · elastos://{cid}"),
    );
    let expiring = post(
        2,
        &card(&bob.profile),
        &format!("old.bin · 20 bytes · elastos://{other_cid}"),
    );
    let from_carol = post(3, &card(&carol), &format!("see elastos://{cid}"));

    let mut state = test_state(alice_dir.path());
    state.collaboration_discovery_service = Some(alice.discovery_service.clone());
    state.provider_registry = Some(alice.registry.clone());
    state.collaboration_chat_product_port = Some(port);
    let app = gateway_router(state);
    let home_token = alice.authority.home_token.clone();
    let chat_token = projection_launch_token_for_authority_context(
        alice_dir.path(),
        CHAT_ROOM_CAPSULE_ID,
        &alice.authority,
    );
    let check = |cid: &str, message_id: &str| {
        json!({
            "schema": "elastos.home.shared-content.check/v1",
            "app_token": chat_token,
            "uri": format!("elastos://{cid}"),
            "source": { "conversation_id": "file-community", "message_id": message_id },
        })
    };

    // A message from someone who is not a contact: nothing to get.
    let (status, body) =
        home_shared_content_post(&app, &home_token, CHECK, check(&cid, &from_carol)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["state"], "not_contact");
    assert_eq!(body["sender_display_name"], "Carol");
    assert!(body.get("check_id").is_none());

    // A CID the cited message does not carry is refused.
    let (status, body) =
        home_shared_content_post(&app, &home_token, CHECK, check(&other_cid, &shared)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    // Only Chat opens shared files; another app's source-less request is refused.
    let documents_token = projection_launch_token_for_authority_context(
        alice_dir.path(),
        DOCUMENTS_CAPSULE_ID,
        &alice.authority,
    );
    let mut own_file = check(&cid, &shared);
    own_file.as_object_mut().unwrap().remove("source");
    own_file["app_token"] = json!(documents_token);
    let (status, body) = home_shared_content_post(&app, &home_token, CHECK, own_file).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body, "this app cannot open shared files");

    // A pin that failed leaves a `repair_needed` receipt and no bytes here.
    // That is not "local": check and get still go to Bob's Home.
    let ensured = alice
        .registry
        .send_raw("content", &json!({ "op": "ensure", "cid": cid }))
        .await
        .unwrap();
    let receipt = alice
        .registry
        .send_raw("content", &json!({ "op": "status", "cid": cid }))
        .await
        .unwrap();
    assert_eq!(
        receipt["data"]["availability"]["status"], "repair_needed",
        "{ensured} {receipt}"
    );

    let (_, missing) =
        home_shared_content_post(&app, &home_token, CHECK, check(&cid, &shared)).await;
    assert_eq!(missing["state"], "sender_offline");

    // A different person publishes these bytes on Alice's Home. Preview can
    // use that directory, but receiving Bob's file must survive its removal.
    let data = alice_dir.path();
    let owner = "did:key:z6MkOtherPublisher";
    let root = crate::auth::store_test_principal_root_protection(data, owner).localhost_root;
    let uri = format!("{root}/Documents/notes.bin");
    let library = |op: &str, mut request: Value| {
        request["op"] = json!(op);
        request["principal_id"] = json!(owner);
        request["uri"] = json!(uri);
        let registry = alice.registry.clone();
        async move {
            let result = Box::pin(crate::library::handle_object_provider_runtime_request(
                data, registry, &request,
            ))
            .await;
            assert_eq!(result["status"], "ok", "{result}");
            result["data"].clone()
        }
    };
    library(
        "write",
        json!({"data":base64::engine::general_purpose::STANDARD.encode(&bytes)}),
    )
    .await;
    assert_eq!(library("publish", json!({})).await["cid"], cid);
    let mut preview = check(&cid, &shared);
    preview.as_object_mut().unwrap().remove("source");
    let (_, body) = home_shared_content_post(&app, &home_token, CHECK, preview).await;
    assert_eq!(body["state"], "local");
    assert!(!received.pinned.lock().unwrap().contains(&cid));

    // Bob is a contact. With no presence record the check says so, and get is
    // still allowed.
    let (status, body) =
        home_shared_content_post(&app, &home_token, CHECK, check(&cid, &shared)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["state"], "sender_offline");
    assert_eq!(body["sender_display_name"], "Bob");
    // The rounded post label is a decimal display estimate. The get below
    // still verifies all 1,024 original bytes against the CID.
    assert_eq!(body["size_bytes"], 1000);
    let check_id = body["check_id"].as_str().unwrap().to_string();

    // Get is Home-shell authority only: the app's own token is refused, and
    // the refusal does not spend the check.
    let get = json!({ "check_id": check_id });
    let (status, _) = home_shared_content_post(&app, &chat_token, GET, get.clone()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(received.added.lock().unwrap().is_empty());

    let (status, body) = home_shared_content_post(&app, &home_token, GET, get.clone()).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "state": "local" }));
    assert_eq!(received.added.lock().unwrap().get(&cid), Some(&bytes));
    assert!(received.pinned.lock().unwrap().contains(&cid));

    // The check id is single-use.
    let (status, _) = home_shared_content_post(&app, &home_token, GET, get).await;
    assert_eq!(status, StatusCode::GONE);
    let withdrawn = library("unpublish", json!({})).await;
    assert_eq!(
        withdrawn["availability"]["note"],
        "Home kept the stored copy because another item uses it."
    );
    assert_eq!(received.added.lock().unwrap().get(&cid), Some(&bytes));
    // Now the file is here.
    let (status, body) =
        home_shared_content_post(&app, &home_token, CHECK, check(&cid, &shared)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["state"], "local");
    assert!(body.get("check_id").is_none());

    // A check id lasts 120 s.
    let fresh_check = |app: axum::Router| {
        let (home_token, request) = (home_token.clone(), check(&other_cid, &expiring));
        async move {
            let (status, body) = home_shared_content_post(&app, &home_token, CHECK, request).await;
            assert_eq!(status, StatusCode::OK, "{body}");
            body["check_id"].as_str().unwrap().to_string()
        }
    };
    let expired = fresh_check(app.clone()).await;
    super::super::gateway_home_shared_content::age_shared_content_check_for_test(&expired, 120);
    let (status, _) =
        home_shared_content_post(&app, &home_token, GET, json!({ "check_id": expired })).await;
    assert_eq!(status, StatusCode::GONE);
    let live = fresh_check(app.clone()).await;
    super::super::gateway_home_shared_content::age_shared_content_check_for_test(&live, 118);
    // Redeemed: Bob's Home answers with bytes that are not this CID, so
    // nothing is kept.
    let (status, body) =
        home_shared_content_post(&app, &home_token, GET, json!({ "check_id": live })).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "state": "mismatch" }));
    assert!(!received.pinned.lock().unwrap().contains(&other_cid));

    crate::carrier::tests::shutdown_test_carrier_node(bob_home.node).await;
    crate::carrier::tests::shutdown_test_carrier_node(alice_node).await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_published_file_is_served_only_to_the_publishers_contacts() {
    let alice_dir = tempfile::tempdir().unwrap();
    let bob_dir = tempfile::tempdir().unwrap();
    let carol_dir = tempfile::tempdir().unwrap();
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let (trusted_key, _) = generate_keypair();
    let network = configured_discovery_network_profile_for_test(&trusted_key, "services-contacts");
    let alice =
        services_contact_fixture(alice_dir.path(), "Alice", bus.clone(), network.clone()).await;
    let bob = services_contact_fixture(bob_dir.path(), "Bob", bus.clone(), network.clone()).await;
    let carol = services_contact_fixture(carol_dir.path(), "Carol", bus, network.clone()).await;
    accept_services_contact_pair(&alice, &bob);
    let device = |fixture: &ServicesContactFixture| {
        iroh::PublicKey::from_bytes(&fixture.device_key.verifying_key().to_bytes()).unwrap()
    };
    let read = |source: iroh::PublicKey, cid: String, network: Option<_>| {
        let dir = bob_dir.path().to_path_buf();
        async move {
            crate::carrier::admit_carrier_peer_content_fetch(
                crate::carrier::CarrierPeerContentFetch {
                    registry: &elastos_runtime::provider::ProviderRegistry::new(),
                    data_dir: &dir,
                    network,
                    transport: &crate::carrier::iroh_transport_observation(&source).unwrap(),
                    request: &json!({ "cid": cid }),
                    count_read: true,
                },
            )
            .await
            .is_ok()
        }
    };

    // Bob published a file: his contact Alice gets it, Carol (no contact)
    // does not, and nobody does without the contacts network.
    let cid = crate::carrier::tests::raw_bytes_cid(b"a file Bob published");
    crate::library::publish_cid_for_contacts_for_test(
        bob_dir.path(),
        &bob.authority.principal_id,
        &cid,
    );
    assert!(read(device(&alice), cid.clone(), Some(&network)).await);
    assert!(!read(device(&carol), cid.clone(), Some(&network)).await);
    assert!(!read(device(&alice), cid.clone(), None).await);

    // A file Bob received in Chat is pinned on his Home but published by
    // nobody: never served, not even to a contact.
    let received = crate::carrier::tests::raw_bytes_cid(b"a file Bob received");
    assert!(!read(device(&alice), received, Some(&network)).await);

    // Withdrawn: Alice no longer gets it.
    crate::library::withdraw_cid_for_test(bob_dir.path(), &cid);
    assert!(!read(device(&alice), cid, Some(&network)).await);
}

/// A stored passkey principal, so `active_passkey_principals` lists one.
fn store_carrier_passkey_principal(data_dir: &std::path::Path) -> String {
    let now = crate::auth::now_ts();
    let rp_id = "elastos.elacitylabs.com";
    let credential_id = "carrier-unresolved-root";
    let binding = elastos_runtime::auth::ProofBinding::passkey_webauthn(
        elastos_runtime::auth::PasskeyWebAuthnBinding {
            credential_id: credential_id.to_string(),
            public_key: "carrier-unresolved-root-public-key".to_string(),
            sign_count: 1,
            user_verified: true,
            origin: "https://elastos.elacitylabs.com".to_string(),
            rp_id: rp_id.to_string(),
            created_at: now,
            last_used_at: now,
            revoked_at: None,
        },
    );
    let principal_id = crate::auth::passkey_credential_principal_id(rp_id, credential_id).unwrap();
    crate::auth::upsert_principal_for_binding_as_role_named(
        data_dir,
        binding,
        principal_id.clone(),
        crate::auth::RuntimePrincipalRole::Admin,
        Some("Carrier"),
        now,
    )
    .unwrap();
    principal_id
}

/// L1 from the R1 reviews: a listed principal whose stored root does not
/// resolve is not a contact. The verified state is cached for the listing read,
/// and the record read then finds a state that fails to load.
#[cfg(unix)]
#[test]
fn an_unresolvable_principal_root_is_not_a_contact() {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    elastos_identity::load_or_create_did(dir.path()).unwrap();
    let principal_id = store_carrier_passkey_principal(dir.path());
    let (trusted_key, _) = generate_keypair();
    let network =
        configured_discovery_network_profile_for_test(&trusted_key, "carrier-unresolved-root");
    let (source_key, _) = generate_keypair();
    let source = iroh::PublicKey::from_bytes(&source_key.verifying_key().to_bytes()).unwrap();
    let sender_runtime_did = crate::carrier::public_key_to_did(&source).unwrap();
    let principals = std::collections::BTreeSet::from([principal_id]);

    // The record read must be the load that reuses the verified state.
    crate::auth::invalidate_verified_auth_state_cache_for_test(dir.path());
    let (hit_observed, resume) =
        crate::auth::install_verified_auth_state_cache_hit_hook(dir.path());
    let data_dir = dir.path().to_path_buf();
    let loader = std::thread::spawn(move || {
        crate::api::gateway::gateway_home_system::carrier_sender_did_is_contact_of(
            &data_dir,
            &network,
            &principals,
            &sender_runtime_did,
        )
    });
    hit_observed
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("the record read reused the verified state");
    std::fs::write(
        crate::auth::auth_state_path(dir.path()).unwrap(),
        b"not auth state",
    )
    .unwrap();
    resume.send(()).unwrap();
    assert!(
        !loader.join().unwrap(),
        "a principal whose stored root does not resolve is not a contact"
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_exit_refresh_keeps_walletconnect_and_rechecks_browser_helper() {
    let dir = tempfile::tempdir().unwrap();
    seed_walletconnect_connector_config(dir.path());
    let relay = dir.path().join("browser.sock");
    let config = json!({"backends":[{
        "id":"source-home-browser-exit", "kind":"stream_relay", "allowed_hosts":["*"],
        "relay_ipc":{"kind":"unix_socket","path":relay},
        "adapter_ipc":{"kind":"unix_socket","path":dir.path().join("adapter.sock")}
    }]});
    let registry = Arc::new(elastos_runtime::provider::ProviderRegistry::new());
    let provider = Arc::new(ServicesExitProvider::default());
    registry
        .register_sub_provider("exit", provider.clone())
        .await
        .unwrap();
    // Each refresh uses the same durable config: stopped, running, then stopped.
    for running in [false, true, false] {
        let listener = running.then(|| std::os::unix::net::UnixListener::bind(&relay).unwrap());
        let registry = registry.clone();
        let data = dir.path().to_path_buf();
        let config = config.clone();
        tokio::task::spawn_blocking(move || {
            home_services_refresh_exit_config(&data, "darwin-arm64", &registry, &config)
        })
        .await
        .unwrap()
        .unwrap();
        let applied = provider.applied.lock().await.clone();
        assert_eq!(applied["backends"].as_array().unwrap().len(), 2);
        assert_eq!(
            applied["backends"][usize::from(running)]["id"],
            "walletconnect-local-exit"
        );
        let parsed = exit_provider::parse_config(applied).unwrap();
        let target = url::Url::parse("tls://relay.walletconnect.org:443").unwrap();
        assert_eq!(
            parsed
                .backends
                .iter()
                .find(|backend| backend.allows_target(&target))
                .unwrap()
                .id,
            if running {
                "source-home-browser-exit"
            } else {
                "walletconnect-local-exit"
            }
        );
        drop(listener);
        if running {
            std::fs::remove_file(&relay).unwrap();
        }
    }
}

/// A passkey revoke commits before its later steps run. When one of them fails,
/// the revoked person's cached frame shells must still be gone.
#[tokio::test]
async fn passkey_revoke_drops_frame_shells_even_when_a_later_step_fails() {
    let _frame_shells = FRAME_SHELL_TEST_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority(dir.path());
    let other = passkey_authority_with_name_role_credential(
        dir.path(),
        Some("Other"),
        crate::auth::RuntimePrincipalRole::Admin,
        "frame-shell-revoke-other",
    );
    let key =
        super::super::gateway_home_system::seed_frame_shell_for_test(&other.principal_id).await;
    crate::api::auth_gateway::fail_next_passkey_revoke_followup(dir.path());
    // An account's last passkey goes only by account removal, approved by a
    // passkey step-up.
    let removal = json!({
        "proof_binding_id": other.proof_binding_id,
        "account_id": other.principal_id,
        "remove_account": true,
    });
    let step_up = crate::api::gateway::issue_passkey_step_up_token_for_test(
        dir.path(),
        &owner.system_token,
        crate::api::gateway::SYSTEM_CAPSULE_ID,
        "auth.account.remove",
        &removal,
    )
    .unwrap();
    let app = gateway_router(test_state(dir.path()));
    let response = app
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!(
                    "/api/auth/passkeys/{}/revoke",
                    other.proof_binding_id
                ))
                .header("x-elastos-home-token", &owner.system_token)
                .header("x-elastos-step-up-token", step_up)
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"remove_account": true, "account_id": other.principal_id}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let body = String::from_utf8_lossy(&body);
    assert!(!status.is_success(), "{body}");
    assert!(
        body.contains("injected passkey revoke follow-up failure"),
        "the revoke committed and a later step failed: {body}"
    );
    assert!(
        crate::auth::load_principal_for_proof_binding(dir.path(), &other.proof_binding_id)
            .unwrap()
            .proof_binding
            .passkey
            .unwrap()
            .revoked_at
            .is_some()
    );
    assert!(
        !super::super::gateway_home_system::frame_shell_keys()
            .await
            .contains(&key),
        "the revoked person's frame shell stayed cached"
    );
}

/// Home launches the Documents component for an owner's Downloads selection
/// without reading the file body at the gateway.
#[cfg(unix)]
#[tokio::test]
async fn document_launch_home_component_opens_downloads_note() {
    let dir = tempfile::tempdir().unwrap();
    let state = test_state(dir.path());
    let owner = passkey_authority(dir.path());
    let root = crate::auth::store_test_principal_root_protection(dir.path(), &owner.principal_id)
        .localhost_root;
    let uri = format!("{root}/Downloads/note.md");
    let path = elastos_common::localhost::rooted_localhost_fs_path(
        dir.path(),
        uri.strip_prefix("localhost://").unwrap(),
    )
    .unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, b"legacy Downloads note").unwrap();
    std::fs::write(dir.path().join("config.toml"), "dev_mode = true\n").unwrap();
    let bus = Arc::new(TokioMutex::new(FakePeerBus::default()));
    let runtime = start_fake_runtime(dir.path(), bus, "downloads-note-peer").await;
    let app = gateway_router(state);
    let token = owner_cli_home_launch_grant(dir.path(), &owner);
    let opens = crate::auth::principal_root_object_opens(dir.path());
    for selected in [uri.as_str(), "", " \t ", "elastos://documents/private.md"] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/apps/home/launch")
                    .header("x-elastos-home-token", &token)
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({"target":"documents", "query":{"uri":selected}}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let body: Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        if selected.starts_with("elastos://") {
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
            assert_eq!(body["error"], "document_launch_uri_unauthorized");
            continue;
        }
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["attach_kind"], "component", "{body}");
        assert_eq!(body["launch_status"], "launched", "{body}");
        assert_eq!(body["capsule_id"], "documents", "{body}");
        assert_eq!(body["route"], "", "{body}");
        let requests = runtime.launch_requests.lock().await;
        let grant = requests.last().unwrap()["launch_grant"].as_str().unwrap();
        let required = super::super::gateway_home_token::require_carried_home_launch_token(
            dir.path(),
            grant,
            &["documents"],
        )
        .unwrap();
        assert_eq!(required.context.principal_id(), owner.principal_id);
        assert_eq!(
            required.launch_context.selected_resource,
            if selected == uri {
                selected
            } else {
                "documents"
            }
        );
        assert_eq!(required.launch_context.executable_actor, "documents");
    }
    assert_eq!(crate::auth::principal_root_object_opens(dir.path()), opens);
    assert_eq!(std::fs::read(path).unwrap(), b"legacy Downloads note");
}

/// A signed-in owner launches through Home, HTTP launch_capsule, Runtime and
/// ComponentProvider. The guest reports the actual events stream after a marker.
#[cfg(unix)]
#[tokio::test]
async fn document_launch_gateway_to_resident_authorizes_and_delivers_once() {
    if !crate::binaries::run_isolated(
        "api::gateway::gateway_tests::home_system::document_launch_gateway_to_resident_authorizes_and_delivers_once",
    ) {
        return;
    }
    document_launch_gateway_to_resident_case(true).await;
}

#[cfg(unix)]
#[tokio::test]
async fn document_launch_gateway_request_to_resident_without_network() {
    if !crate::binaries::run_isolated(
        "api::gateway::gateway_tests::home_system::document_launch_gateway_request_to_resident_without_network",
    ) {
        return;
    }
    document_launch_gateway_to_resident_case(false).await;
}

#[cfg(unix)]
struct DocumentOpen<'a> {
    http: bool,
    app: &'a axum::Router,
    server: &'a axum::Router,
    runtime: &'a std::sync::Arc<crate::runtime::Runtime>,
    data_dir: &'a std::path::Path,
    folder: &'a std::path::Path,
    context: &'a HomeLaunchTokenContext,
    home_token: &'a str,
    principal: &'a str,
}

#[cfg(unix)]
impl DocumentOpen<'_> {
    async fn live_ids(&self) -> Vec<String> {
        self.runtime
            .list_capsules()
            .await
            .into_iter()
            .filter(|capsule| {
                capsule.name == "documents"
                    && capsule.principal.as_deref() == Some(self.principal)
                    && capsule.ended_at.is_none()
                    && matches!(capsule.status.as_str(), "starting" | "running")
            })
            .map(|capsule| capsule.id)
            .collect()
    }

    async fn launch(&self, selected: Option<&str>) -> Result<String, String> {
        if self.http {
            let query = selected.map_or_else(|| json!({}), |uri| json!({ "uri": uri }));
            let response = self
                .app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/api/apps/home/launch")
                        .header("x-elastos-home-token", self.home_token)
                        .header(CONTENT_TYPE, "application/json")
                        .body(Body::from(
                            json!({ "target": "documents", "query": query }).to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = response.status();
            let body: Value = serde_json::from_slice(
                &axum::body::to_bytes(response.into_body(), usize::MAX)
                    .await
                    .unwrap(),
            )
            .unwrap();
            if status != StatusCode::OK || body["launch_status"] != "launched" {
                return Err(format!("{status} {body}"));
            }
        } else {
            let router = self.server.clone();
            let approved = selected.filter(|uri| !uri.trim().is_empty()).map(|uri| {
                crate::documents::authorize_launch_uri(
                    self.data_dir,
                    self.context.principal_id(),
                    uri,
                )
                .unwrap()
            });
            launch_runtime_capsule(
                self.data_dir,
                self.folder,
                "documents",
                self.context,
                approved.as_ref(),
                |request| async move {
                    let response = router
                        .oneshot(
                            Request::builder()
                                .method("POST")
                                .uri("/api/capsules")
                                .header(CONTENT_TYPE, "application/json")
                                .body(Body::from(request.to_string()))
                                .unwrap(),
                        )
                        .await
                        .unwrap();
                    let status = response.status();
                    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                        .await
                        .unwrap();
                    if status != StatusCode::OK {
                        return Err(anyhow::anyhow!(String::from_utf8_lossy(&bytes).into_owned()));
                    }
                    let body: Value = serde_json::from_slice(&bytes).unwrap();
                    Ok(GatewayRuntimeLaunchOutcome {
                        status: "launched".into(),
                        capsule_id: Some(body["id"].as_str().unwrap().into()),
                        detail: None,
                    })
                },
            )
            .await
            .map_err(|err| err.to_string())?;
        }
        let live = self.live_ids().await;
        if live.len() != 1 {
            return Err(format!("live documents: {live:?}"));
        }
        let id = live[0].clone();
        tokio::time::timeout(Duration::from_secs(10), async {
            while self.runtime.get_capsule(&id).await.unwrap().status
                != crate::runtime::CAPSULE_RUNNING
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .map_err(|_| format!("documents resident {id} did not start"))?;
        Ok(id)
    }
}

#[cfg(unix)]
async fn install_documents_resident(
    fixture: &mut crate::installed_release::tests::Fixture,
    key: &SigningKey,
) -> elastos_common::CapsuleManifest {
    use elastos_runtime::signature::{hash_content, sign_capsule};

    let source = include_str!("../../../../../tests/fixtures/components/v2-resident.wat")
        .replace(
            "    ;; A blocked async read",
            r#"    (global $out (mut i32) (i32.const 4096))
    (func $observe (result i32)
      i32.const 128 i32.load8_u i32.const 2 i32.eq
      if
        global.get $out i32.const 77 i32.store8
        global.get $out i32.const 1 i32.add global.set $out
        global.get $out i32.const 132 i32.load i32.const 136 i32.load memory.copy
        global.get $out i32.const 136 i32.load i32.add global.set $out
        global.get $out i32.const 124 i32.store8
        global.get $out i32.const 1 i32.add global.set $out
      end
      i32.const 128 i32.load8_u i32.const 3 i32.eq
      if
        i32.const 1 i32.const 0 i32.const 4096
        global.get $out i32.const 4096 i32.sub call $done
        i32.const 1 return
      end
      i32.const 0)
    ;; A blocked async read"#,
        )
        .replace(
            "        local.get $code i32.const 15 i32.and i32.eqz br_if $again)",
            r#"        local.get $code i32.const 15 i32.and i32.eqz
        if
          call $observe if i32.const 0 return end
          br $again
        end)"#,
        )
        .replace(
            "          call $next return",
            "          call $observe if i32.const 0 return end call $next return",
        );

    let bytes = wat::parse_str(source).unwrap();
    let mut manifest: elastos_common::CapsuleManifest =
        serde_json::from_str(&crate::runtime::tests::component_manifest_json("documents")).unwrap();
    manifest.bus_contract = Some(elastos_common::ELASTOS_BUS_V2_CONTRACT.into());
    manifest.wit_world_sha256 = Some(elastos_common::elastos_bus_v2_wit_sha256());
    manifest.projections.clear();
    sign_capsule(key, &mut manifest, &hash_content(&bytes)).unwrap();
    let archive = crate::setup::tests::pack_manifest(
        &serde_json::to_value(&manifest).unwrap(),
        &[(&manifest.entrypoint, &bytes)],
    );
    crate::setup::release_closure_tests::install_recorded_component(fixture, "documents", archive)
        .await;
    manifest
}

#[cfg(unix)]
async fn document_launch_gateway_to_resident_case(http: bool) {
    use elastos_compute::{providers::ComponentProvider, ComputeProvider};
    use elastos_runtime::signature::{hash_content, sign_capsule};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    assert!(
        std::env::var_os("ELASTOS_TEST_ISOLATED").is_some(),
        "ELASTOS_HOME_LAUNCH_TRUSTED_* env vars are process-global; run in an isolated child"
    );
    let _guard = HOME_GATEWAY_TEST_ENV_LOCK.lock().await;
    let mut fixture = if http {
        crate::installed_release::tests::Fixture::bound_to(&std::env::current_exe().unwrap())
    } else {
        crate::installed_release::tests::Fixture::new()
    };
    let state = test_state(&fixture.data);
    let key = SigningKey::from_bytes(&[71; 32]);
    let manifest = install_documents_resident(&mut fixture, &key).await;
    let folder = fixture.data.join("capsules/documents");
    let manifest_path = folder.join("capsule.json");
    let signed_manifest = std::fs::read(&manifest_path).unwrap();
    let dir = fixture.data.as_path();
    let child_data_dir = crate::runtime_control::managed_home_child_data_dir(dir);
    std::fs::create_dir_all(&child_data_dir).unwrap();
    std::fs::copy(
        dir.join("components.json"),
        child_data_dir.join("components.json"),
    )
    .unwrap();
    let source = crate::setup::installed_release_source(dir)
        .unwrap()
        .unwrap();
    crate::installed_release::project_verified_release(dir, &child_data_dir, &source).unwrap();
    crate::installed_release::configure_managed_home_capsule_parent(dir, &child_data_dir).unwrap();
    let _auth = EnvRestore::set(
        HOME_LAUNCH_TRUSTED_AUTH_DATA_DIR_ENV,
        dir.to_str().unwrap().to_string(),
    );
    // The managed Runtime owns child storage; Home owns auth and document data.
    assert!(!child_data_dir.join("auth-state.json").exists());
    assert!(!child_data_dir.join("localhost").exists());
    // Publish Home trust exactly as runtime_control does for a child process.
    // The child keeps its own identity; Home owns signing, auth and objects.
    let (_, home_did) = elastos_identity::load_or_create_did(dir).unwrap();
    let (_, child_did) = elastos_identity::load_or_create_did(&child_data_dir).unwrap();
    assert_ne!(home_did, child_did);
    let _signer = EnvRestore::set(HOME_LAUNCH_TRUSTED_SIGNER_DID_ENV, home_did.clone());
    // A fresh thread has no fixture thread-local overrides, like the HTTP task.
    let child = child_data_dir.clone();
    let (auth_dir, signer) = std::thread::spawn(move || {
        (
            home_launch_auth_data_dir(&child),
            load_existing_gateway_runtime_did(&child),
        )
    })
    .join()
    .unwrap();
    assert_eq!(auth_dir, dir);
    assert_eq!(signer.as_deref(), Some(home_did.as_str()));
    let owner = passkey_authority(dir);
    let foreign = passkey_authority_with_name_role_credential(
        dir,
        Some("Other"),
        crate::auth::RuntimePrincipalRole::Admin,
        "document-other",
    );
    let protection = crate::auth::store_test_principal_root_protection(dir, &owner.principal_id);
    let root = protection.localhost_root;
    let relative = format!("Documents/{}/{}/note.md", "a".repeat(110), "b".repeat(110));
    let uri = format!("{root}/{relative}");
    assert!(uri.len() > 256);
    let path = elastos_common::localhost::rooted_localhost_fs_path(
        dir,
        uri.strip_prefix("localhost://").unwrap(),
    )
    .unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    crate::auth::write_principal_root_object(
        dir,
        &owner.principal_id,
        &root,
        &uri,
        &path,
        b"owner document",
    )
    .unwrap();
    let foreign_root =
        crate::auth::store_test_principal_root_protection(dir, &foreign.principal_id)
            .localhost_root;
    let foreign_uri = format!("{foreign_root}/Documents/secret.md");
    let foreign_path = elastos_common::localhost::rooted_localhost_fs_path(
        dir,
        foreign_uri.strip_prefix("localhost://").unwrap(),
    )
    .unwrap();
    std::fs::create_dir_all(foreign_path.parent().unwrap()).unwrap();
    crate::auth::write_principal_root_object(
        dir,
        &foreign.principal_id,
        &foreign_root,
        &foreign_uri,
        &foreign_path,
        b"foreign secret",
    )
    .unwrap();
    let provider = Arc::new(ComponentProvider::new());
    let storage = elastos_storage::providers::LocalFSProvider::new(child_data_dir.join("storage"))
        .await
        .unwrap();
    let runtime = Arc::new(crate::runtime::Runtime::with_providers_and_component(
        Arc::new(storage),
        Vec::new(),
        Some(provider.clone()),
    ));
    runtime.set_plant_dir_for_test(dir);
    runtime
        .configure_home_capsule_admission(&child_data_dir, &[], false)
        .await
        .unwrap();
    let audit = Arc::new(elastos_runtime::primitives::audit::AuditLog::new());
    let sessions = Arc::new(elastos_runtime::session::SessionRegistry::new(
        audit.clone(),
    ));
    let attach = Router::new()
        .route(
            "/api/auth/attach",
            post(crate::api::handlers::attach::attach),
        )
        .with_state(crate::api::handlers::attach::AttachState {
            data_dir: Some(child_data_dir.clone()),
            session_registry: sessions,
            secret: "document-fixture".into(),
            shells: Default::default(),
        });
    // Hold only the first successful HTTP reply, after the real handler has
    // registered the resident. Health, attach and refusals stay immediate.
    let accepted = Arc::new(AtomicUsize::new(0));
    let replies = accepted.clone();
    // Home verifies the signed package before forwarding a launch. Apply
    // the second change at the Runtime boundary to test its own refusal.
    let pending_change = Arc::new(std::sync::Mutex::new(None::<(std::path::PathBuf, Vec<u8>)>));
    let on_launch = pending_change.clone();
    let server = Router::new()
        .route("/api/capsules", post(crate::api::routes::launch_capsule))
        .route_layer(axum::middleware::map_request(
            move |request: axum::extract::Request| {
                if let Some((path, bytes)) = on_launch.lock().unwrap().take() {
                    std::fs::write(path, bytes).unwrap();
                }
                std::future::ready(request)
            },
        ))
        .layer(axum::middleware::map_response(
            move |response: axum::response::Response| {
                let replies = replies.clone();
                async move {
                    if http
                        && response.status().is_success()
                        && replies.fetch_add(1, Ordering::SeqCst) == 0
                    {
                        tokio::time::sleep(Duration::from_secs(6)).await;
                    }
                    response
                }
            },
        ))
        .route("/api/health", get(crate::api::routes::health))
        .merge(attach)
        .layer(Extension(runtime.clone()))
        .layer(Extension(audit))
        .layer(Extension(Some(child_data_dir)));
    let (_url, task) = if http {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = server.clone();
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        write_frame_coords(dir, &url, "document-fixture");
        (url, Some(task))
    } else {
        (String::new(), None)
    };
    let app = gateway_router(state);
    let home = owner_cli_home_launch_grant(dir, &owner);
    for selected in [
        "https://example.com/arbitrary.md",
        &foreign_uri,
        &format!("{root}/Documents/../secret.md"),
        &format!("{root}/Documents/missing.md"),
    ] {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/apps/home/launch")
                    .header("x-elastos-home-token", &home)
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({"target":"documents","query":{"uri": selected}}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(String::from_utf8_lossy(&body).contains("document_launch_uri_unauthorized"));
        assert!(runtime.list_capsules().await.is_empty());
    }
    // Gateway establishes owner eligibility before a selection can reach its signer.
    let context = home_launch_token_context_from_parts(
        dir,
        &owner.principal_id,
        &owner.session_id,
        Some(&owner.proof_binding_id),
        &owner.grant_id,
    )
    .unwrap();
    for selected in [
        "https://example.com/arbitrary.md",
        &foreign_uri,
        &format!("{root}/Documents/../secret.md"),
    ] {
        let error = crate::documents::authorize_launch_uri(dir, context.principal_id(), selected)
            .unwrap_err();
        assert_eq!(error.to_string(), "document_launch_uri_unauthorized");
    }
    // A valid signature carries the owner's selection; admission checks its current eligibility.
    let private_uri = format!("{root}/.Trash/note.md");
    let private_path = elastos_common::localhost::rooted_localhost_fs_path(
        dir,
        private_uri.strip_prefix("localhost://").unwrap(),
    )
    .unwrap();
    std::fs::create_dir_all(private_path.parent().unwrap()).unwrap();
    std::fs::write(private_path, b"trashed").unwrap();
    for selected in [
        &foreign_uri,
        &private_uri,
        "https://example.com/arbitrary.md",
        "elastos://published",
    ] {
        let grant =
            issue_home_projection_launch_token_with_context(dir, selected, "documents", &context)
                .unwrap();
        let response = server
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/capsules")
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({"path":folder,"launch_grant":grant}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(
            String::from_utf8_lossy(&body).contains("document_launch_uri_unauthorized"),
            "{body:?}"
        );
        assert!(runtime.list_capsules().await.is_empty());
    }
    // An owner-eligible URI still requires the receiving capsule's Bus v2 contract.
    let mut legacy_manifest = manifest.clone();
    legacy_manifest.bus_contract = Some(elastos_common::ELASTOS_BUS_V1_CONTRACT.into());
    legacy_manifest.wit_world_sha256 = Some(elastos_common::elastos_bus_v1_wit_sha256());
    sign_capsule(
        &key,
        &mut legacy_manifest,
        &hash_content(&std::fs::read(folder.join(&manifest.entrypoint)).unwrap()),
    )
    .unwrap();
    std::fs::write(
        folder.join("capsule.json"),
        serde_json::to_vec(&legacy_manifest).unwrap(),
    )
    .unwrap();
    let grant =
        issue_home_projection_launch_token_with_context(dir, &uri, "documents", &context).unwrap();
    let response = server
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/capsules")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"path":folder,"launch_grant":grant}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(
        String::from_utf8_lossy(&body)
            .contains("document launch requires the Documents Bus v2 capsule"),
        "{body:?}"
    );
    assert!(runtime.list_capsules().await.is_empty());
    std::fs::write(&manifest_path, &signed_manifest).unwrap();
    let approved = crate::documents::authorize_launch_uri(dir, &owner.principal_id, &uri).unwrap();
    let other_folder = dir.join("capsules/other-app");
    std::fs::create_dir_all(&other_folder).unwrap();
    let mut other_manifest = manifest.clone();
    other_manifest.name = "other-app".into();
    let other_bytes = std::fs::read(folder.join(&manifest.entrypoint)).unwrap();
    sign_capsule(&key, &mut other_manifest, &hash_content(&other_bytes)).unwrap();
    std::fs::write(other_folder.join(&other_manifest.entrypoint), other_bytes).unwrap();
    std::fs::write(
        other_folder.join("capsule.json"),
        serde_json::to_vec(&other_manifest).unwrap(),
    )
    .unwrap();
    crate::setup::record_install_cid(dir, &other_folder, &other_folder);
    let error = launch_runtime_capsule(
        dir,
        &other_folder,
        "other-app",
        &context,
        Some(&approved),
        |_| async { panic!("an actor mismatch reached transport") },
    )
    .await
    .unwrap_err();
    assert_eq!(error.to_string(), "document_launch_actor_mismatch");
    {
        let grant =
            issue_home_projection_launch_token_with_context(dir, &uri, "other-app", &context)
                .unwrap();
        let response = server
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/capsules")
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({"path":other_folder,"launch_grant":grant}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(
            String::from_utf8_lossy(&body).contains("document_launch_actor_mismatch"),
            "{body:?}"
        );
        assert!(runtime.list_capsules().await.is_empty());
    }
    let mut tampered =
        issue_home_projection_launch_token_with_context(dir, &uri, "documents", &context).unwrap();
    tampered.push('x');
    let response = server
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/capsules")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"path":folder,"launch_grant":tampered}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert!(runtime.list_capsules().await.is_empty());
    let component = folder.join(&manifest.entrypoint);
    let original = std::fs::read(&component).unwrap();
    let ledger = dir.join("capsules/install-cids.json");
    let installed = std::fs::read(&ledger).unwrap();
    let mut unsigned: Value = serde_json::from_slice(&signed_manifest).unwrap();
    assert!(unsigned
        .as_object_mut()
        .unwrap()
        .remove("signature")
        .is_some());
    let mut tampered = original.clone();
    tampered.push(0);
    let unsigned = serde_json::to_vec(&unsigned).unwrap();
    let recorded = crate::setup::recorded_install_cid(dir, &folder).unwrap();
    assert_eq!(recorded, crate::stage_cmd::bundle_cid(&folder).unwrap());
    crate::setup::verify_installed_launch_closure(dir, "documents")
        .await
        .unwrap();
    let signature_calls = super::super::gateway_home_token::home_launch_signature_calls_for_test;
    let home_request = || {
        Request::builder()
            .method("POST")
            .uri("/api/apps/home/launch")
            .header("x-elastos-home-token", &home)
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!({"target":"documents","query":{"uri":uri}}).to_string(),
            ))
            .unwrap()
    };
    for (path, replacement) in [
        (&component, Some(tampered)),
        (&ledger, None),
        (&manifest_path, Some(unsigned)),
    ] {
        let mismatch;
        let refusal = if let Some(bytes) = replacement {
            let clean = std::fs::read(path).unwrap();
            std::fs::write(path, &bytes).unwrap();
            let changed = crate::stage_cmd::bundle_cid(&folder).unwrap();
            assert_ne!(changed, recorded);
            mismatch = format!(
                "bundle_cid_mismatch: installed folder differs from the signed capsule record bundle CID for documents: record {recorded}, folder {changed}"
            );
            let before = signature_calls(dir);
            let response = app.clone().oneshot(home_request()).await.unwrap();
            let status = response.status();
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            let reply: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(status, StatusCode::FORBIDDEN, "{reply}");
            assert_eq!(reply["code"], "capsule_admission_refused", "{reply}");
            assert_eq!(signature_calls(dir), before, "Home signed a launch token");
            assert!(
                reply["error"].as_str().unwrap().contains(&mismatch),
                "{reply}"
            );
            assert!(reply.get("capsule_id").is_none(), "{reply}");
            assert!(runtime.list_capsules().await.is_empty());

            std::fs::write(path, clean).unwrap();
            *pending_change.lock().unwrap() = Some((path.clone(), bytes));
            if path == &component {
                "signature verification failed"
            } else {
                mismatch.as_str()
            }
        } else {
            std::fs::remove_file(path).unwrap();
            "no install recorded it"
        };
        let (router, request) = if http {
            (&app, home_request())
        } else {
            let grant =
                issue_home_projection_launch_token_with_context(dir, &uri, "documents", &context)
                    .unwrap();
            (
                &server,
                Request::builder()
                    .method("POST")
                    .uri("/api/capsules")
                    .header(CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({"path":folder,"launch_grant":grant}).to_string(),
                    ))
                    .unwrap(),
            )
        };
        let response = router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        if http {
            let reply: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(status, StatusCode::OK, "{reply}");
            assert_eq!(reply["launch_status"], "failed", "{reply}");
            assert!(reply.get("capsule_id").is_none(), "{reply}");
            assert!(
                reply["launch_detail"].as_str().unwrap().contains(refusal),
                "{reply}"
            );
        } else {
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body:?}");
            let detail = String::from_utf8_lossy(&body);
            assert!(detail.contains(refusal), "{detail}");
            assert!(!detail.contains("capsule_id"), "{detail}");
        }
        assert!(runtime.list_capsules().await.is_empty());
        std::fs::write(&component, &original).unwrap();
        std::fs::write(&ledger, &installed).unwrap();
        std::fs::write(&manifest_path, &signed_manifest).unwrap();
    }
    let downloads_uri = format!("{root}/Downloads/note.md");
    let downloads_path = elastos_common::localhost::rooted_localhost_fs_path(
        dir,
        downloads_uri.strip_prefix("localhost://").unwrap(),
    )
    .unwrap();
    std::fs::create_dir_all(downloads_path.parent().unwrap()).unwrap();
    std::fs::write(&downloads_path, b"Library legacy note").unwrap();
    let imports: Vec<_> = ["config.json", "notes.markdown"]
        .into_iter()
        .map(|name| {
            crate::documents::documents_import_chat_attachment_local(
                dir,
                &owner.principal_id,
                crate::documents::DocumentsImportChatAttachmentRequest {
                    attachment_id: name.into(),
                    file_name: name.into(),
                    mime: None,
                    body: "from chat".into(),
                },
            )
            .unwrap()
        })
        .collect();
    for selected in [
        Some(uri.as_str()),
        Some(downloads_uri.as_str()),
        Some(imports[0].document_uri.as_str()),
        Some(imports[1].document_uri.as_str()),
    ] {
        let requested = selected.expect("a document URI");
        let delivered =
            crate::documents::authorize_launch_uri(dir, context.principal_id(), requested)
                .unwrap()
                .selection(dir, context.principal_id())
                .unwrap()
                .to_string();
        let (offered, _) = elastos_common::localhost::parse_localhost_uri(&delivered).unwrap();
        assert!(
            elastos_common::localhost::v2_read_offers(offered),
            "{delivered}"
        );
        if requested.contains("ElastOS/Documents/") {
            assert_ne!(delivered, requested, "{requested}");
        }
        let id = if http {
            let before = accepted.load(Ordering::SeqCst);
            let start = std::time::Instant::now();
            let query = selected.map_or_else(|| json!({}), |uri| json!({"uri":uri}));
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/api/apps/home/launch")
                        .header("x-elastos-home-token", &home)
                        .header(CONTENT_TYPE, "application/json")
                        .body(Body::from(
                            json!({"target":"documents","query":query}).to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = response.status();
            let body: Value = serde_json::from_slice(
                &axum::body::to_bytes(response.into_body(), usize::MAX)
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(status, StatusCode::OK, "{requested} {body}");
            assert_eq!(body["launch_status"], "launched", "{requested} {body}");
            assert_eq!(accepted.load(Ordering::SeqCst), before + 1);
            if before == 0 {
                assert!(start.elapsed() > Duration::from_secs(5));
            }
            assert_eq!(body["attach_kind"], "component");
            assert_eq!(body["capsule_id"], "documents");
            assert_eq!(body["route"], "");
            runtime
                .list_capsules()
                .await
                .into_iter()
                .find(|capsule| {
                    capsule.name == "documents"
                        && capsule.principal.as_deref() == Some(owner.principal_id.as_str())
                        && matches!(capsule.status.as_str(), "starting" | "running")
                })
                .unwrap()
                .id
        } else {
            let router = server.clone();
            let approved = selected.filter(|uri| !uri.trim().is_empty()).map(|uri| {
                crate::documents::authorize_launch_uri(dir, context.principal_id(), uri).unwrap()
            });
            let launched = launch_runtime_capsule(
                dir,
                &folder,
                "documents",
                &context,
                approved.as_ref(),
                |request| async move {
                    let response = router
                        .oneshot(
                            Request::builder()
                                .method("POST")
                                .uri("/api/capsules")
                                .header(CONTENT_TYPE, "application/json")
                                .body(Body::from(request.to_string()))
                                .unwrap(),
                        )
                        .await
                        .unwrap();
                    let status = response.status();
                    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                        .await
                        .unwrap();
                    if status != StatusCode::OK {
                        return Err(anyhow::anyhow!(
                            "{requested}: {}",
                            String::from_utf8_lossy(&bytes)
                        ));
                    }
                    let body: Value = serde_json::from_slice(&bytes).unwrap();
                    Ok(GatewayRuntimeLaunchOutcome {
                        status: "launched".into(),
                        capsule_id: Some(body["id"].as_str().unwrap().into()),
                        detail: None,
                    })
                },
            )
            .await
            .unwrap();
            launched.capsule_id.unwrap()
        };
        let id = id.as_str();
        let handle = runtime.get_capsule(id).await.unwrap().handle.unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            while runtime.get_capsule(id).await.unwrap().status != crate::runtime::CAPSULE_RUNNING {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        provider
            .deliver_grant_revoked(&handle.id, "end")
            .await
            .unwrap();
        let ended = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let entry = runtime.get_capsule(id).await.unwrap();
                if entry.ended_at.is_some() {
                    break entry;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let report = ended.cause.unwrap();
        let expected = format!("M{delivered}|");
        assert!(report.ends_with(&format!("denied: {expected}")), "{report}");
        if !expected.is_empty() {
            assert_eq!(report.matches(&expected).count(), 1);
        }
        provider.stop(&handle).await.unwrap();
    }
    let managed = &imports[0];
    let readable =
        crate::documents::authorize_launch_uri(dir, context.principal_id(), &managed.document_uri)
            .unwrap()
            .selection(dir, context.principal_id())
            .unwrap()
            .to_string();
    assert_ne!(readable, managed.document_uri);
    let (offered, _) = elastos_common::localhost::parse_localhost_uri(&readable).unwrap();
    assert!(
        elastos_common::localhost::v2_read_offers(offered),
        "{readable}"
    );
    let raw_grant = issue_home_projection_launch_token_with_context(
        dir,
        &managed.document_uri,
        "documents",
        &context,
    )
    .unwrap();
    let response = server
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/capsules")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"path": &folder, "launch_grant": raw_grant}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    let raw_status = response.status();
    let raw_body: Value = serde_json::from_slice(
        &axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(raw_status, StatusCode::OK, "{raw_body}");
    let raw_id = raw_body["id"].as_str().unwrap().to_string();
    tokio::time::timeout(Duration::from_secs(10), async {
        while runtime.get_capsule(&raw_id).await.unwrap().status != crate::runtime::CAPSULE_RUNNING
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let raw_handle = runtime.get_capsule(&raw_id).await.unwrap().handle.unwrap();
    provider
        .deliver_grant_revoked(&raw_handle.id, "end")
        .await
        .unwrap();
    let ended = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let entry = runtime.get_capsule(&raw_id).await.unwrap();
            if entry.ended_at.is_some() {
                break entry;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let report = ended.cause.unwrap();
    let expected = format!("M{readable}|");
    assert!(report.ends_with(&format!("denied: {expected}")), "{report}");
    assert!(!report.contains(&managed.document_uri), "{report}");
    provider.stop(&raw_handle).await.unwrap();
    let documents = DocumentOpen {
        http,
        app: &app,
        server: &server,
        runtime: &runtime,
        data_dir: dir,
        folder: &folder,
        context: &context,
        home_token: &home,
        principal: owner.principal_id.as_str(),
    };
    // Its icon opens Documents also when no file is chosen: once, however often
    // and however quickly it is pressed.
    let (empty, twice) = tokio::join!(documents.launch(None), documents.launch(None));
    let empty = empty.unwrap();
    assert_eq!(twice.unwrap(), empty);
    assert_eq!(documents.launch(Some(" \t ")).await.unwrap(), empty);
    assert_eq!(documents.live_ids().await, vec![empty.clone()]);
    // A file from Library takes its place, and a press beside it changes nothing.
    let (first, _) = tokio::join!(documents.launch(Some(uri.as_str())), documents.launch(None));
    let first = first.unwrap();
    assert_ne!(first, empty);
    assert!(runtime
        .get_capsule(&empty)
        .await
        .unwrap()
        .ended_at
        .is_some());
    assert_eq!(documents.live_ids().await, vec![first.clone()]);
    let second = documents
        .launch(Some(downloads_uri.as_str()))
        .await
        .unwrap();
    assert_ne!(first, second);
    assert!(runtime
        .get_capsule(&first)
        .await
        .unwrap()
        .ended_at
        .is_some());
    assert_eq!(documents.live_ids().await, vec![second.clone()]);
    let reused = documents.launch(None).await.unwrap();
    assert_eq!(reused, second);
    assert_eq!(documents.live_ids().await, vec![second.clone()]);
    let kept = runtime.get_capsule(&second).await.unwrap().handle.unwrap();
    provider
        .deliver_grant_revoked(&kept.id, "end")
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let entry = runtime.get_capsule(&second).await.unwrap();
            if entry.ended_at.is_some() {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    provider.stop(&kept).await.unwrap();
    // The app is told that no file was chosen, by one empty message.
    let fresh = documents.launch(None).await.unwrap();
    assert_ne!(fresh, second);
    let started = runtime.get_capsule(&fresh).await.unwrap().handle.unwrap();
    assert!(provider.launch_document(&started.id).await.is_none());
    provider
        .deliver_grant_revoked(&started.id, "end")
        .await
        .unwrap();
    let ended = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let entry = runtime.get_capsule(&fresh).await.unwrap();
            if entry.ended_at.is_some() {
                break entry;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let report = ended.cause.unwrap();
    assert!(report.ends_with("denied: M|"), "{report}");
    provider.stop(&started).await.unwrap();
    if let Some(task) = task {
        task.abort();
        task.await.unwrap_err();
    }
}

#[cfg(unix)]
async fn assert_child_frame_admits(app: &axum::Router, token: &str) {
    let (status, body) = frame_body(app, token, "app=documents").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let frame: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(frame["revision"], json!(1), "{body}");
    let (status, body) = press_body(
        app,
        token,
        Some("http://localhost:61180"),
        &json!({ "app": "documents", "revision": 1, "action": "save" }),
    )
    .await;
    assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
}

#[cfg(unix)]
async fn assert_child_frame_refuses_proof_binding(app: &axum::Router, token: &str, reason: &str) {
    let (status, body) = frame_body(app, token, "app=documents").await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body, reason);
    let (status, body) = press_body(
        app,
        token,
        Some("http://localhost:61180"),
        &json!({ "app": "documents", "revision": 1, "action": "save" }),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(body, reason);
}

#[cfg(unix)]
fn save_auth_principals(
    data_dir: &std::path::Path,
    edit: impl FnOnce(&mut crate::auth::AuthState),
) {
    let mut state = crate::auth::load_auth_state(data_dir).unwrap();
    edit(&mut state);
    crate::auth::save_auth_state(data_dir, &state, None).unwrap();
}

/// A child Runtime keeps an empty sign-in file. Home's frame and press read
/// the passkey binding from the parent store named by
/// `ELASTOS_HOME_LAUNCH_TRUSTED_AUTH_DATA_DIR`.
#[cfg(unix)]
#[tokio::test]
async fn child_runtime_home_v2_frame_admits_parent_passkey() {
    if !crate::binaries::run_isolated(
        "api::gateway::gateway_tests::home_system::child_runtime_home_v2_frame_admits_parent_passkey",
    ) {
        return;
    }
    assert!(
        std::env::var_os("ELASTOS_TEST_ISOLATED").is_some(),
        "ELASTOS_HOME_LAUNCH_TRUSTED_* env vars are process-global; run in an isolated child"
    );
    let _frame_shells = FRAME_SHELL_TEST_LOCK.lock().await;
    let root = tempfile::tempdir().unwrap();
    let parent = root.path().join("home");
    let child = root
        .path()
        .join("managed-runtimes/home/home/.local/share/elastos");
    std::fs::create_dir_all(&parent).unwrap();
    std::fs::create_dir_all(&child).unwrap();
    let owner = passkey_authority(&parent);
    let guest = passkey_authority_with_name_role(
        &parent,
        Some("Guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let other = passkey_authority_with_name_role_credential(
        &parent,
        Some("Other"),
        crate::auth::RuntimePrincipalRole::Guest,
        "child-runtime-other-passkey",
    );
    let (_, home_did) = elastos_identity::load_or_create_did(&parent).unwrap();
    let _auth = EnvRestore::set(
        HOME_LAUNCH_TRUSTED_AUTH_DATA_DIR_ENV,
        parent.to_str().unwrap().to_string(),
    );
    let _signer = EnvRestore::set(HOME_LAUNCH_TRUSTED_SIGNER_DID_ENV, home_did);
    let parent_auth = crate::auth::auth_state_path(&parent).unwrap();
    let child_auth = crate::auth::auth_state_path(&child).unwrap();
    assert!(!child_auth.exists(), "child sign-in store stays empty");
    assert!(parent_auth.is_file(), "parent holds the passkey store");
    assert_eq!(home_launch_auth_data_dir(&child), parent);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_url = format!("http://{}", listener.local_addr().unwrap());
    let runtime = Router::new()
        .route(
            "/api/auth/attach",
            post(crate::api::handlers::attach::attach),
        )
        .with_state(crate::api::handlers::attach::AttachState {
            data_dir: Some(child.clone()),
            session_registry: Arc::new(elastos_runtime::session::SessionRegistry::new(Arc::new(
                elastos_runtime::primitives::audit::AuditLog::new(),
            ))),
            secret: "child-frame-secret".into(),
            shells: Default::default(),
        })
        .route(
            "/api/residents/frame",
            get(|| async { Json(json!({ "revision": 1, "nodes": [] })) }),
        )
        .route(
            "/api/residents/press",
            post(|| async { StatusCode::NO_CONTENT }),
        );
    tokio::spawn(async move {
        axum::serve(listener, runtime).await.unwrap();
    });
    write_frame_coords(&child, &api_url, "child-frame-secret");
    let app = gateway_router(test_state(&child));

    assert_child_frame_admits(&app, &owner.home_token).await;
    assert_child_frame_admits(&app, &guest.home_token).await;
    assert_child_frame_admits(&app, &other.home_token).await;
    assert!(
        !child_auth.exists(),
        "frame and press leave the child store empty"
    );

    let other_id = other.principal_id.clone();
    save_auth_principals(&parent, |state| {
        let principal = state
            .principals
            .iter_mut()
            .find(|principal| principal.principal_id == other_id)
            .unwrap();
        principal.proof_binding_id = "proof:passkey:missing".to_string();
    });
    assert_child_frame_refuses_proof_binding(&app, &other.home_token, "unreadable proof binding")
        .await;

    let owner_id = owner.principal_id.clone();
    let guest_id = guest.principal_id.clone();
    save_auth_principals(&parent, |state| {
        let owner_index = state
            .principals
            .iter()
            .position(|principal| principal.principal_id == owner_id)
            .unwrap();
        let guest_index = state
            .principals
            .iter()
            .position(|principal| principal.principal_id == guest_id)
            .unwrap();
        let owner_binding = state.principals[owner_index].proof_binding.clone();
        let guest_binding = state.principals[guest_index].proof_binding.clone();
        state.principals[owner_index].proof_binding = guest_binding.clone();
        state.principals[owner_index].proof_binding_id = guest_binding.id();
        state.principals[guest_index].proof_binding = owner_binding.clone();
        state.principals[guest_index].proof_binding_id = owner_binding.id();
    });
    assert_child_frame_refuses_proof_binding(&app, &owner.home_token, "mismatched proof binding")
        .await;
    assert_child_frame_refuses_proof_binding(&app, &guest.home_token, "mismatched proof binding")
        .await;
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn web1_https_owner_journey() -> anyhow::Result<()> {
    use crate::carrier::{live_source_bootstrap_ticket as fetch, tests::web1_publisher};
    use crate::carrier_www::{recent_refusals, WwwRefusal::PolicyUnavailable};
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let mut source = web1_publisher(home).await;
    assert_eq!(fetch(home, &source).await, None);
    // A missing ticket alone could also mean that TLS or DNS failed.
    let (_, reason, _) = recent_refusals(home)
        .into_iter()
        .find(|(host, _, _)| host == "localhost")
        .expect("missing refusal for the publisher");
    assert_eq!(reason, PolicyUnavailable);
    assert_eq!(reason.to_string(), "carrier_www_unavailable");
    save_web1_hosts(home).await?;
    assert_eq!(
        fetch(home, &source).await.as_ref(),
        Some(&source.connect_ticket)
    );
    let publisher = std::mem::replace(
        &mut source.publisher_node_id,
        iroh::SecretKey::from_bytes(&[6; 32]).public().to_string(),
    );
    assert_eq!(fetch(home, &source).await, None);
    source.publisher_node_id = publisher;
    let path = home.join("carrier/web-gateway-policy.sig.json");
    let intact = std::fs::read(&path)?;
    let mut policy: crate::signature_envelope::EnvelopeV1 = serde_json::from_slice(&intact)?;
    let sig = &mut policy.signatures[0].sig;
    sig.replace_range(..1, if sig.starts_with('0') { "1" } else { "0" });
    std::fs::write(&path, serde_json::to_vec(&policy)?)?;
    assert_eq!(fetch(home, &source).await, None);
    assert_eq!(
        crate::carrier::web_gateway_policy::load_from_data_dir(home)
            .unwrap_err()
            .to_string(),
        "The web gateway signature is invalid."
    );
    std::fs::write(&path, intact)?;
    assert_eq!(
        fetch(home, &source).await.as_ref(),
        Some(&source.connect_ticket)
    );
    // With no list at all, the owner's save alone makes the source reachable.
    // The unsigned section that is still in config.toml changes nothing.
    std::fs::remove_file(&path)?;
    assert_eq!(fetch(home, &source).await, None);
    let mut trusted = crate::sources::TrustedSourcesConfig::empty();
    trusted.sources.push(source.clone());
    crate::sources::save_trusted_sources(home, &trusted)?;
    crate::carrier_www::set_policy(home, true, Some(vec!["localhost".into()]))?;
    assert_eq!(fetch(home, &source).await, Some(source.connect_ticket));
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
async fn web1_owner_sets_exact_hosts() -> anyhow::Result<()> {
    save_web1_hosts(tempfile::tempdir()?.path()).await
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
async fn save_web1_hosts(home: &std::path::Path) -> anyhow::Result<()> {
    use crate::carrier_www::{check_allowed, WwwRefusal::*};
    const PATH: &str = "/api/home/system/carrier-www";
    let app = gateway_router(test_state(home));
    let token = &passkey_authority(home).system_token;
    let guest = passkey_authority_with_name_role(
        home,
        Some("Guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let post = async |key: &str, body| ai_provider_raw(&app, "POST", PATH, key, Some(body)).await.0;
    let mut on = json!({"enabled":true,"allowed_hosts":["LocalHost"]});
    assert_eq!(post(token, on.clone()).await, StatusCode::FORBIDDEN);
    assert_eq!(
        post(
            token,
            json!({"enabled":true,"allowed_hosts":["a".repeat(65536)]})
        )
        .await,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    let sign = |key: &str, body: &Value| {
        json!(step_up_token_for_app_context(
            home,
            "system",
            key,
            "system.www.set",
            body
        ))
    };
    let mut other = on.clone();
    other["step_up_token"] = sign(&guest.system_token, &on);
    assert_eq!(
        post(&guest.system_token, other).await,
        StatusCode::FORBIDDEN
    );
    assert!(!home.join("carrier/www-policy.json").exists());
    let url = url::Url::parse("https://localhost/")?;
    assert_eq!(check_allowed(home, &url), Err(PolicyUnavailable));
    on["step_up_token"] = sign(token, &on);
    assert_eq!(post(token, on.clone()).await, StatusCode::OK);
    assert_eq!(post(token, on).await, StatusCode::FORBIDDEN);
    check_allowed(home, &url)?;
    assert_eq!(
        check_allowed(home, &url::Url::parse("https://sub.localhost")?),
        Err(HostNotAllowed)
    );
    Ok(())
}

/// The Allow button in Wallet and Marketplace: Home names the hosts, and only an
/// owner's passkey adds exactly those.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn web_access_an_app_asks_and_only_an_owner_allows() -> anyhow::Result<()> {
    use crate::carrier_www::{allows_host, get_policy, set_policy};
    const WALLET: &str = "/api/apps/wallet/web-access";
    const MARKET: &str = "/api/apps/marketplace/web-access";
    const PRICES: &str = "api.coingecko.com";
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let app = gateway_router(test_state(home));
    let owner = passkey_authority(home);
    let role = crate::auth::RuntimePrincipalRole::Guest;
    let guest = passkey_authority_with_name_role(home, Some("Guest"), role);
    let token = |who: &TestPasskeyAuthority, app: &str| {
        projection_launch_token_for_authority_context(home, app, who)
    };
    let owner_wallet = token(&owner, WALLET_CAPSULE_ID);
    let owner_marketplace = token(&owner, MARKETPLACE_CAPSULE_ID);
    let guest_wallet = token(&guest, WALLET_CAPSULE_ID);
    let read = async |path, token: &str| home_test_get_json(&app, path, token, "null").await;
    // A new Home: nobody answered anything, and Wallet names its price address.
    let prices = json!([{"host":PRICES,"purpose":"prices"}]);
    let (_, seen) = read(WALLET, &owner_wallet).await;
    assert_eq!(seen, json!({"needs":prices,"can_allow":true}));
    let (_, seen) = read(WALLET, &guest_wallet).await;
    assert_eq!(seen, json!({"needs":prices,"can_allow":false}));
    MARKET_DIRECTORY.store_policy(home, "owner", 1)?;
    let (_, market) = read(MARKET, &owner_marketplace).await;
    assert_eq!(market["needs"][0]["purpose"], "items");
    assert_ne!(market["needs"][0]["host"], PRICES);
    // A publisher's address is asked for only after Home refused it.
    const PUBLISHER: &str = "publisher.example";
    const INCOMPLETE: &str = "incomplete.example";
    // This publisher's incomplete entry shares its host with the items.
    let shared = market["needs"][0]["host"].as_str().unwrap();
    elastos_identity::load_or_create_did(home)?;
    let node = iroh::SecretKey::from_bytes(&[46; 32]).public().to_string();
    let mut trusted = crate::sources::TrustedSourcesConfig::empty();
    for (name, host, node) in [
        ("Whole", PUBLISHER, node.as_str()),
        ("Part", INCOMPLETE, ""),
        ("Shared", shared, ""),
    ] {
        trusted.sources.push(serde_json::from_value(json!({
            "name":name, "gateways":[format!("https://{host}/")], "publisher_node_id":node
        }))?);
    }
    crate::sources::save_trusted_sources(home, &trusted)?;
    assert_eq!(read(MARKET, &owner_marketplace).await.1, market);
    for host in [PUBLISHER, INCOMPLETE, shared] {
        let url = format!("https://{host}").parse()?;
        assert!(crate::carrier_www::check_allowed(home, &url).is_err());
    }
    // An Allow that could not help is not offered. Inbox says what is wrong.
    let (_, seen) = read(MARKET, &owner_marketplace).await;
    assert_eq!(seen["needs"].as_array().unwrap().len(), 2);
    assert_eq!(seen["needs"][1], json!({"host":PUBLISHER,"purpose":"apps"}));
    let owner_inbox = token(&owner, INBOX_CAPSULE_ID);
    let (_, inbox) = read("/api/apps/inbox/summary", &owner_inbox).await;
    let cards = inbox["notifications"]["entries"].as_array().unwrap();
    let body = |host: &str| {
        let texts = cards.iter().filter_map(|card| card["body"].as_str());
        texts.filter(|text| text.contains(host)).collect::<Vec<_>>()
    };
    for host in [INCOMPLETE, shared] {
        assert_eq!(body(host).len(), 1, "{host}");
        assert!(body(host)[0].contains("its entry for this publisher is incomplete"));
    }
    assert!(!body(PUBLISHER)[0].contains("incomplete"));

    let allow = async |path, actor: &str, token: &str, host: &str| {
        let mut body = json!({"hosts":[host]});
        body["step_up_token"] = json!(step_up_token_for_app_context(
            home,
            actor,
            token,
            "web-access.allow",
            &body
        ));
        let sent = ai_provider_raw(&app, "POST", path, token, Some(body.clone())).await;
        let again = ai_provider_raw(&app, "POST", path, token, Some(body)).await;
        (sent.0, again.0)
    };
    for (path, actor, token, host, refused) in [
        // A guest, another app's page, and an address Home did not name.
        (
            WALLET,
            "wallet",
            &guest_wallet,
            PRICES,
            StatusCode::FORBIDDEN,
        ),
        (
            WALLET,
            "marketplace",
            &owner_marketplace,
            PRICES,
            StatusCode::FORBIDDEN,
        ),
        (
            WALLET,
            "wallet",
            &owner_wallet,
            "evil.example",
            StatusCode::FORBIDDEN,
        ),
        (
            MARKET,
            "marketplace",
            &owner_marketplace,
            PRICES,
            StatusCode::FORBIDDEN,
        ),
    ] {
        assert_eq!(
            allow(path, actor, token, host).await.0,
            refused,
            "{actor} {host}"
        );
    }
    let bare = json!({"hosts":[PRICES],"step_up_token":""});
    let (status, _) = ai_provider_raw(&app, "POST", WALLET, &owner_wallet, Some(bare)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(!home.join("carrier/www-policy.json").exists());
    // Access is off with an older list. Allowing one host brings none of it back.
    set_policy(home, false, Some(vec!["older.example".into()]))?;
    let (sent, again) = allow(WALLET, "wallet", &owner_wallet, PRICES).await;
    // The second press repeats a used passkey approval.
    assert_eq!((sent, again), (StatusCode::OK, StatusCode::FORBIDDEN));
    let policy = get_policy(home)?;
    assert!(policy.enabled && allows_host(home, PRICES));
    assert_eq!(policy.allowed_hosts, Some(vec![PRICES.into()]));
    let (_, seen) = read(WALLET, &owner_wallet).await;
    assert_eq!(seen, json!({"needs":[],"can_allow":true}));
    // Somebody else allowed one of two addresses while the box was open. The
    // owner's yes to both leaves both allowed, and the answer names them.
    let items = market["needs"][0]["host"].as_str().unwrap();
    set_policy(home, true, Some(vec![items.into()]))?;
    let mut both = json!({"hosts":[items, PUBLISHER]});
    both["step_up_token"] = json!(step_up_token_for_app_context(
        home,
        "marketplace",
        &owner_marketplace,
        "web-access.allow",
        &both
    ));
    let (status, answer) =
        ai_provider_raw(&app, "POST", MARKET, &owner_marketplace, Some(both)).await;
    assert_eq!(status, StatusCode::OK);
    let answer: serde_json::Value = serde_json::from_str(&answer)?;
    assert_eq!(answer, json!({"allowed":[items, PUBLISHER]}));
    assert!(allows_host(home, items) && allows_host(home, PUBLISHER));
    // Allowed means usable: Home signed the publisher's gateway as well.
    use crate::carrier::web_gateway_policy::load_from_data_dir;
    assert_eq!(load_from_data_dir(home)?.len(), 1);
    Ok(())
}

/// A Home that was updated tells its owner once. A new Home says nothing.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn web_access_an_updated_home_says_so_once() -> anyhow::Result<()> {
    use super::gateway_web_access::{note_first_start, NOTICE_ID};
    let new = tempfile::tempdir()?;
    note_first_start(new.path());
    passkey_authority(new.path());
    note_first_start(new.path());
    assert!(super::gateway_web_access::notice(new.path()).is_none());

    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let app = gateway_router(test_state(home));
    let owner = passkey_authority(home);
    let role = crate::auth::RuntimePrincipalRole::Guest;
    let guest = passkey_authority_with_name_role(home, Some("Guest"), role);
    let token = |who: &TestPasskeyAuthority, app: &str| {
        projection_launch_token_for_authority_context(home, app, who)
    };
    let owner_inbox = token(&owner, INBOX_CAPSULE_ID);
    let guest_inbox = token(&guest, INBOX_CAPSULE_ID);
    note_first_start(home);
    let cards = async |token: &str| {
        let (_, inbox) = home_test_get_json(&app, "/api/apps/inbox/summary", token, "null").await;
        let entries = inbox["notifications"]["entries"]
            .as_array()
            .unwrap()
            .clone();
        let mine = entries.iter().filter(|e| e["id"] == NOTICE_ID).count();
        (
            mine,
            inbox["notifications"]["unread_count"].as_u64().unwrap(),
        )
    };
    let (shown, unread) = cards(&owner_inbox).await;
    assert_eq!(shown, 1);
    assert!(unread >= 1, "the notice counts in the badge");
    assert_eq!(cards(&guest_inbox).await.0, 0);
    // Wallet asks for its price address itself. Only the other refusal is here.
    for url in [WALLET_PRICE_API_URL, "https://publisher.example/"] {
        assert!(crate::carrier_www::check_allowed(home, &url.parse()?).is_err());
    }
    let (_, inbox) =
        home_test_get_json(&app, "/api/apps/inbox/summary", &owner_inbox, "null").await;
    let entries = inbox["notifications"]["entries"].as_array().unwrap();
    let refused = entries
        .iter()
        .filter(|e| e["kind"] == "carrier_www_refusal");
    let refused: Vec<_> = refused.map(|e| e["body"].as_str().unwrap()).collect();
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(refused[0].contains("publisher.example"), "{refused:?}");
    // It leaves Inbox once an owner has allowed it.
    crate::carrier_www::set_policy(home, true, Some(vec!["publisher.example".into()]))?;
    let (_, inbox) =
        home_test_get_json(&app, "/api/apps/inbox/summary", &owner_inbox, "null").await;
    assert!(
        !inbox.to_string().contains("carrier_www_refusal"),
        "{inbox}"
    );
    std::fs::remove_file(home.join("carrier/www-policy.json"))?;
    let act = async |token: &str| {
        let body = json!({"action_id": format!("notification-dismiss:{NOTICE_ID}")});
        ai_provider_raw(&app, "POST", "/api/apps/inbox/actions", token, Some(body)).await
    };
    assert_ne!(act(&guest_inbox).await.0, StatusCode::OK);
    assert_eq!(cards(&owner_inbox).await.0, 1);
    assert_eq!(act(&owner_inbox).await.0, StatusCode::OK);
    note_first_start(home);
    assert_eq!(cards(&owner_inbox).await.0, 0, "it does not come back");
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn carrier_www_owner_control() -> anyhow::Result<()> {
    const PATH: &str = "/api/apps/system/www-policy";
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let app = gateway_router(test_state(home));
    let owner = passkey_authority(home);
    let token = &owner.system_token;
    let guest = passkey_authority_with_name_role(
        home,
        Some("Guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let wallet = ai_provider_wallet_grant(home, &owner);
    let wallet = issue_home_launch_token_for_auth_grant(home, SYSTEM_CAPSULE_ID, &wallet)?;
    let off = json!({"enabled":false,"allowed_hosts":null});
    let sign = |mut intent: Value| {
        let proof = step_up_token_for_app_context(home, "system", token, "system.www.set", &intent);
        intent["step_up_token"] = json!(proof);
        intent
    };
    let file = home.join("carrier/www-policy.json");
    let post = async |body| {
        ai_provider_raw(&app, "POST", PATH, token, Some(body))
            .await
            .0
    };
    for other in [
        &guest.system_token,
        &owner.people_token,
        &agent_home_token(home),
        &wallet,
    ] {
        for (method, body) in [("GET", None), ("POST", Some(off.clone()))] {
            let (status, _) = ai_provider_raw(&app, method, PATH, other, body).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
        }
    }
    assert_eq!(post(off.clone()).await, StatusCode::FORBIDDEN);
    let mut altered = sign(off.clone());
    altered["enabled"] = json!(true);
    assert_eq!(post(altered).await, StatusCode::FORBIDDEN);
    assert_eq!(
        post(json!({"enabled":false,"allowed_hosts":null,"extra":1})).await,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        post(json!({"enabled":true,"allowed_hosts":["x".repeat(64 * 1024)]})).await,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    assert!(!file.exists());
    let (status, body) = home_test_get_json(&app, PATH, token, "null").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"enabled":false,"allowed_hosts":[],"can_change":true})
    );
    use crate::carrier_www::{check_allowed, recent_refusals, WwwRefusal::*};
    let url = url::Url::parse("https://provider.example/x?secret")?;
    let signed = sign(off);
    let (router, key, copy) = (app.clone(), token.clone(), signed.clone());
    let race = tokio::spawn(async move {
        ai_provider_raw(&router, "POST", PATH, &key, Some(copy))
            .await
            .0
    });
    let mut results = [post(signed).await, race.await?];
    results.sort();
    assert_eq!(results, [StatusCode::OK, StatusCode::FORBIDDEN]);
    let mut cursor = String::new();
    home_inbox_changed(&app, &owner.home_token, &mut cursor).await;
    assert_eq!(check_allowed(home, &url), Err(WwwOff));
    assert!(home_inbox_changed(&app, &owner.home_token, &mut cursor).await);
    let on = sign(json!({"enabled":true,"allowed_hosts":["EXAMPLE.org","example.org"]}));
    assert_eq!(post(on).await, StatusCode::OK);
    let restarted = gateway_router(test_state(home));
    let (_, body) = home_test_get_json(&restarted, PATH, token, "null").await;
    assert_eq!(
        body,
        json!({"enabled":true,"allowed_hosts":["example.org"],"can_change":true})
    );
    check_allowed(home, &url::Url::parse("https://example.org")?)?;
    assert_eq!(check_allowed(home, &url), Err(HostNotAllowed));
    for (user, admin) in [(&owner, true), (&guest, false)] {
        let inbox = app_token_for_authority(home, INBOX_CAPSULE_ID, user);
        let (_, summary) =
            home_test_get_json(&app, "/api/apps/inbox/summary", &inbox, "null").await;
        let entries = summary["notifications"]["entries"].to_string();
        for text in [
            "carrier_www_refusal",
            "www is off",
            "provider.example is not allowed",
            "System > Models > Web access",
        ] {
            assert_eq!(entries.contains(text), admin, "{text}");
        }
        assert!(!entries.contains("secret"));
    }
    use std::os::unix::fs::{symlink, PermissionsExt};
    for n in 0..40 {
        let blocked = url::Url::parse(&format!("https://host{n}.example"))?;
        assert_eq!(check_allowed(home, &blocked), Err(HostNotAllowed));
    }
    assert_eq!(recent_refusals(home).len(), 32);
    let unavailable = async || {
        assert_eq!(check_allowed(home, &url), Err(PolicyUnavailable));
        let (status, _) = ai_provider_raw(&app, "GET", PATH, token, None).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    };
    let mut oversized = std::fs::read(&file)?;
    oversized.resize(65537, b' ');
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644))?;
    unavailable().await;
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600))?;
    for bytes in [oversized, vec![b'{']] {
        std::fs::write(&file, bytes)?;
        unavailable().await;
    }
    std::fs::remove_file(&file)?;
    symlink("missing", &file)?;
    unavailable().await;
    let invalid = sign(json!({"enabled":true,"allowed_hosts":["bad..org"]}));
    assert_eq!(post(invalid).await, StatusCode::BAD_REQUEST);
    let dir = home.join("carrier");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o750))?;
    let all = json!({"enabled":true,"allowed_hosts":null});
    assert_eq!(
        post(sign(all.clone())).await,
        StatusCode::SERVICE_UNAVAILABLE
    );
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
    std::fs::remove_file(&file)?;
    std::fs::create_dir(&file)?;
    assert_eq!(post(sign(all)).await, StatusCode::SERVICE_UNAVAILABLE);
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn carrier_www_save_changes_only_the_list_the_page_showed() -> anyhow::Result<()> {
    use crate::carrier_www::{allow_hosts_if, get_policy, set_policy};
    const PATH: &str = "/api/apps/system/www-policy";
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let app = gateway_router(test_state(home));
    let token = &passkey_authority(home).system_token;
    let save = async |shown: &Value, hosts: Value| {
        let mut body = json!({"enabled":true,"allowed_hosts":hosts});
        let proof = step_up_token_for_app_context(home, "system", token, "system.www.set", &body);
        body["step_up_token"] = json!(proof);
        body["shown"] = json!({"enabled":shown["enabled"],"allowed_hosts":shown["allowed_hosts"]});
        let (status, answer) = ai_provider_raw(&app, "POST", PATH, token, Some(body)).await;
        (status, serde_json::from_str(&answer).unwrap_or(Value::Null))
    };
    let stored = || get_policy(home).map(|now| (now.enabled, now.allowed_hosts));
    let list = |hosts: &[&str]| Some(hosts.iter().map(|h| h.to_string()).collect::<Vec<_>>());

    // The first save, on a Home that never saved a list.
    let (_, first) = home_test_get_json(&app, PATH, token, "null").await;
    let (status, shown) = save(&first, json!(["a.example"])).await;
    assert_eq!(status, StatusCode::OK);

    // Wallet allows an address while the System page is open.
    allow_hosts_if(home, vec!["wallet.example".into()], || Ok(true))?;
    let (status, _) = save(&shown, json!(["a.example", "b.example"])).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(stored()?, (true, list(&["a.example", "wallet.example"])));

    // Another page turns web access off, or allows every address.
    let (_, shown) = home_test_get_json(&app, PATH, token, "null").await;
    for (enabled, hosts) in [
        (false, list(&["a.example", "wallet.example"])),
        (true, None),
    ] {
        set_policy(home, enabled, hosts.clone())?;
        let (status, _) = save(&shown, json!(["b.example"])).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(stored()?, (enabled, hosts));
    }

    // The list as it is now can be changed.
    let (_, shown) = home_test_get_json(&app, PATH, token, "null").await;
    let (status, _) = save(&shown, json!(["b.example"])).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(stored()?, (true, list(&["b.example"])));
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test]
async fn carrier_www_full_host_list_round_trip() -> anyhow::Result<()> {
    const PATH: &str = "/api/apps/system/www-policy";
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let app = gateway_router(test_state(home));
    let token = &passkey_authority(home).system_token;
    let prefix = format!("{}.", "a".repeat(63)).repeat(3);
    let hosts: Vec<_> = (0..64).map(|i| format!("{prefix}{i:061}")).collect();
    assert!(hosts.iter().all(|h| h.len() == 253));
    let mut body = json!({"enabled":true,"allowed_hosts":hosts});
    body["step_up_token"] = json!(step_up_token_for_app_context(
        home,
        "system",
        token,
        "system.www.set",
        &body
    ));
    let (status, _) = ai_provider_raw(&app, "POST", PATH, token, Some(body)).await;
    assert_eq!(status, StatusCode::OK);
    let (status, saved) = home_test_get_json(&app, PATH, token, "null").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(saved["allowed_hosts"], json!(hosts));
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn carrier_www_change_refuses_a_non_owner_with_a_valid_step_up_token() -> anyhow::Result<()> {
    const PATH: &str = "/api/apps/system/www-policy";
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let app = gateway_router(test_state(home));
    let _owner = passkey_authority(home);
    let guest = passkey_authority_with_name_role(
        home,
        Some("Guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let intent = json!({"enabled":false,"allowed_hosts":null});
    let mut body = intent.clone();
    body["step_up_token"] = json!(step_up_token_for_app_context(
        home,
        "system",
        &guest.system_token,
        "system.www.set",
        &intent
    ));
    let (status, _) = ai_provider_raw(&app, "POST", PATH, &guest.system_token, Some(body)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert!(!home.join("carrier/www-policy.json").exists());
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn carrier_www_save_reports_a_storage_failure_during_approval() -> anyhow::Result<()> {
    const PATH: &str = "/api/apps/system/www-policy";
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let app = gateway_router(test_state(home));
    let owner = passkey_authority(home);
    let token = &owner.system_token;
    let intent = json!({"enabled":false,"allowed_hosts":null});
    let mut body = intent.clone();
    body["step_up_token"] = json!(step_up_token_for_app_context(
        home,
        "system",
        token,
        "system.www.set",
        &intent
    ));
    use std::os::unix::fs::PermissionsExt;
    let auth_root = crate::auth::auth_state_path(home)?
        .parent()
        .unwrap()
        .to_path_buf();
    std::fs::set_permissions(&auth_root, std::fs::Permissions::from_mode(0o500))?;
    let status = ai_provider_raw(&app, "POST", PATH, token, Some(body))
        .await
        .0;
    std::fs::set_permissions(&auth_root, std::fs::Permissions::from_mode(0o700))?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(!home.join("carrier/www-policy.json").exists());
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn browser_summary_hides_another_persons_live_page() {
    use crate::api::gateway::gateway_browser::{
        clear_browser_lifecycle_memory_for_restart, plant_active_browser_session_for_test,
    };
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority_with_name(dir.path(), Some("owner"));
    let guest = passkey_authority_with_name_role(
        dir.path(),
        Some("guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let owner_url = "https://example.test/private?q=owner-secret";
    plant_active_browser_session_for_test(
        dir.path(),
        "session:owner-page",
        &owner.principal_id,
        owner_url,
    )
    .await;
    let app = gateway_router(test_state(dir.path()));
    let guest_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &guest);
    let owner_token = app_token_for_authority(dir.path(), BROWSER_CAPSULE_ID, &owner);

    let (guest_status, guest_summary) =
        home_test_get_json(&app, "/api/apps/browser/summary", &guest_token, "null").await;
    assert_eq!(guest_status, StatusCode::OK, "{guest_summary}");
    let guest_sessions = guest_summary["sessions"]["lifecycle"]["sessions"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        guest_sessions
            .iter()
            .all(|session| session["url"] != owner_url),
        "guest read another person's Browser URL: {guest_summary}"
    );
    assert!(
        !guest_summary.to_string().contains("owner-secret"),
        "guest read another person's Browser query: {guest_summary}"
    );
    assert_eq!(
        guest_summary["sessions"]["active_sessions"], 1,
        "Home-wide Browser counts stay visible: {guest_summary}"
    );

    let (owner_status, owner_summary) =
        home_test_get_json(&app, "/api/apps/browser/summary", &owner_token, "null").await;
    assert_eq!(owner_status, StatusCode::OK, "{owner_summary}");
    let owner_sessions = owner_summary["sessions"]["lifecycle"]["sessions"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        owner_sessions
            .iter()
            .any(|session| session["url"] == owner_url),
        "the owner lost their own Browser URL: {owner_summary}"
    );

    clear_browser_lifecycle_memory_for_restart(dir.path()).await;
}

fn inbox_has_notification(summary: &serde_json::Value, id: &str) -> bool {
    summary["notifications"]["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|entry| entry["id"] == id)
}

#[cfg(unix)]
#[tokio::test]
async fn guest_cannot_read_or_change_admin_inbox_requests() {
    let dir = tempfile::tempdir().unwrap();
    let admin = passkey_authority_with_name(dir.path(), Some("owner"));
    let guest = passkey_authority_with_name_role(
        dir.path(),
        Some("guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    crate::notifications::upsert_external_http_request(
        dir.path(),
        "wallet-prices",
        "wallet",
        "Wallet prices request",
        "Approve the Wallet market-price source.",
        "wallet-price-http-approve:coingecko",
        crate::auth::now_ts(),
    )
    .unwrap();
    crate::notifications::sync_room_notifications(
        dir.path(),
        &crate::room_service::RoomSummary {
            room_slug: "chat-room".to_string(),
            pending_requests: vec![crate::room_service::PendingRequestView {
                request_id: "req-guest-guard".to_string(),
                display_name: "Guest Chat".to_string(),
                device_label: "Phone".to_string(),
                requested_at: crate::auth::now_ts(),
                capabilities: crate::room_service::room_access_capabilities(),
            }],
            ..Default::default()
        },
    )
    .unwrap();
    let notice_id = "external-http-request:wallet-prices";
    let room_notice_id = "room-access-request:req-guest-guard";
    let app = gateway_router(test_state(dir.path()));
    let guest_inbox = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &guest);
    let admin_inbox = app_token_for_authority(dir.path(), INBOX_CAPSULE_ID, &admin);

    let (guest_inbox_status, guest_inbox_summary) =
        home_test_get_json(&app, "/api/apps/inbox/summary", &guest_inbox, "null").await;
    assert_eq!(guest_inbox_status, StatusCode::OK, "{guest_inbox_summary}");
    assert!(
        !inbox_has_notification(&guest_inbox_summary, notice_id),
        "guest read an admin Inbox request: {guest_inbox_summary}"
    );
    assert!(
        !inbox_has_notification(&guest_inbox_summary, room_notice_id),
        "guest read an admin Chat join request: {guest_inbox_summary}"
    );

    let (guest_home_status, guest_home_summary) = home_test_get_json(
        &app,
        "/api/apps/home/summary",
        guest.home_token.as_str(),
        "http://localhost:61180",
    )
    .await;
    assert_eq!(guest_home_status, StatusCode::OK, "{guest_home_summary}");
    assert!(
        !inbox_has_notification(&guest_home_summary, notice_id),
        "guest read an admin Home request: {guest_home_summary}"
    );
    assert!(
        !inbox_has_notification(&guest_home_summary, room_notice_id),
        "guest read an admin Chat join request on Home: {guest_home_summary}"
    );

    let (admin_inbox_status, admin_inbox_summary) =
        home_test_get_json(&app, "/api/apps/inbox/summary", &admin_inbox, "null").await;
    assert_eq!(admin_inbox_status, StatusCode::OK, "{admin_inbox_summary}");
    assert!(
        inbox_has_notification(&admin_inbox_summary, notice_id),
        "admin lost the Inbox request: {admin_inbox_summary}"
    );
    assert!(
        inbox_has_notification(&admin_inbox_summary, room_notice_id),
        "admin lost the Chat join request: {admin_inbox_summary}"
    );

    let (dismiss_status, dismiss_body) = services_contact_post(
        &app,
        &guest_inbox,
        "/api/apps/inbox/actions",
        json!({"action_id": format!("notification-dismiss:{notice_id}")}),
    )
    .await;
    let (read_status, read_body) = services_contact_post(
        &app,
        &guest_inbox,
        "/api/apps/inbox/actions",
        json!({"action_id": format!("notification-read:{notice_id}")}),
    )
    .await;
    let (room_dismiss_status, room_dismiss_body) = services_contact_post(
        &app,
        &guest_inbox,
        "/api/apps/inbox/actions",
        json!({"action_id": format!("notification-dismiss:{room_notice_id}")}),
    )
    .await;
    let (room_read_status, room_read_body) = services_contact_post(
        &app,
        &guest_inbox,
        "/api/apps/inbox/actions",
        json!({"action_id": format!("notification-read:{room_notice_id}")}),
    )
    .await;
    let (_, admin_after_guest) =
        home_test_get_json(&app, "/api/apps/inbox/summary", &admin_inbox, "null").await;
    assert!(
        inbox_has_notification(&admin_after_guest, notice_id),
        "guest changed an admin Inbox request: dismiss={dismiss_status} {dismiss_body}; read={read_status} {read_body}; {admin_after_guest}"
    );
    assert!(
        inbox_has_notification(&admin_after_guest, room_notice_id),
        "guest changed an admin Chat join request: dismiss={room_dismiss_status} {room_dismiss_body}; read={room_read_status} {room_read_body}; {admin_after_guest}"
    );
    // The admin's Inbox showed something older in this place: it stays unread.
    for action in ["read", "dismiss"] {
        let (status, body) = services_contact_post(
            &app,
            &admin_inbox,
            "/api/apps/inbox/actions",
            json!({"action_id": format!("notification-{action}:{room_notice_id}"), "seen": 1}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.contains("That inbox entry"), "{action}: {body}");
    }

    for action_id in [
        "wallet-price-http-deny:coingecko",
        "marketplace-directory-http-deny:onchain-graphql",
        "creator-channels-http-deny:onchain-graphql",
    ] {
        let (status, body) = services_contact_post(
            &app,
            &guest_inbox,
            "/api/apps/inbox/actions",
            json!({"action_id": action_id}),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{action_id}: {body}");
        assert!(
            body.contains("admin passkey required"),
            "{action_id}: {body}"
        );
    }
    let rejected = crate::auth::load_auth_state(dir.path())
        .unwrap()
        .audit
        .into_iter()
        .any(|event| {
            event.event_type == "wallet.price_source.policy" && event.result == "rejected"
        });
    assert!(
        !rejected,
        "guest recorded a Home-wide rejected Wallet price policy"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn guest_cannot_read_or_deny_admin_chat_join_requests() {
    let dir = tempfile::tempdir().unwrap();
    let admin = passkey_authority_with_name(dir.path(), Some("owner"));
    let guest = passkey_authority_with_name_role(
        dir.path(),
        Some("guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let app = gateway_router(test_state(dir.path()));
    let mut cookie_headers = HeaderMap::new();
    cookie_headers.insert(HOST, HeaderValue::from_static("localhost:61180"));
    let admin_cookie = gateway_home_token::home_session_cookie_header_for_token(
        &cookie_headers,
        &admin.home_token,
        false,
    )
    .unwrap()
    .to_str()
    .unwrap()
    .split(';')
    .next()
    .unwrap()
    .to_string();

    let request = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "http://localhost:61180")
                .header(COOKIE, &admin_cookie)
                .method("POST")
                .uri("/api/browser/session/request")
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(
                    r#"{"display_name":"Guest Chat","device_label":"Browser","capabilities":["room.access"]}"#,
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(request.status(), StatusCode::OK);
    let request_body = axum::body::to_bytes(request.into_body(), usize::MAX)
        .await
        .unwrap();
    let request_json: serde_json::Value = serde_json::from_slice(&request_body).unwrap();
    let request_id = request_json["request_id"].as_str().unwrap().to_string();

    let (guest_home_status, guest_home) = home_test_get_json(
        &app,
        "/api/apps/home/summary",
        guest.home_token.as_str(),
        "http://localhost:61180",
    )
    .await;
    assert_eq!(guest_home_status, StatusCode::OK, "{guest_home}");
    assert_eq!(guest_home["room"]["pending_count"], 0, "{guest_home}");
    assert_eq!(
        guest_home["room"]["pending_requests"],
        serde_json::json!([]),
        "guest read admin Chat join requests on Home: {guest_home}"
    );
    assert!(
        guest_home["room"]["latest_request_name"].is_null(),
        "guest read the latest Chat join request name: {guest_home}"
    );

    let guest_chat = app_token_for_authority(dir.path(), CHAT_ROOM_CAPSULE_ID, &guest);
    let admin_chat = app_token_for_authority(dir.path(), CHAT_ROOM_CAPSULE_ID, &admin);
    let (guest_chat_status, guest_chat_summary) =
        home_test_get_json(&app, "/api/apps/chat-room/summary", &guest_chat, "null").await;
    assert_eq!(guest_chat_status, StatusCode::OK, "{guest_chat_summary}");
    assert_eq!(
        guest_chat_summary["pending_requests"],
        serde_json::json!([]),
        "guest read admin Chat join requests: {guest_chat_summary}"
    );

    let (admin_home_status, admin_home) = home_test_get_json(
        &app,
        "/api/apps/home/summary",
        admin.home_token.as_str(),
        "http://localhost:61180",
    )
    .await;
    assert_eq!(admin_home_status, StatusCode::OK, "{admin_home}");
    assert!(
        admin_home["room"]["pending_requests"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|entry| entry["request_id"] == request_id),
        "admin lost the Chat join request: {admin_home}"
    );

    let deny = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/chat-room/requests/{request_id}/deny"))
                .header("x-elastos-home-token", &guest_chat)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(deny.status(), StatusCode::FORBIDDEN);
    let deny_body = axum::body::to_bytes(deny.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&deny_body),
        "admin passkey required"
    );

    let (_, admin_after_deny) = home_test_get_json(
        &app,
        "/api/apps/home/summary",
        admin.home_token.as_str(),
        "http://localhost:61180",
    )
    .await;
    assert!(
        admin_after_deny["room"]["pending_requests"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|entry| entry["request_id"] == request_id),
        "guest denied an admin Chat join request: {admin_after_deny}"
    );

    let approve = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/chat-room/requests/{request_id}/approve"))
                .header("x-elastos-home-token", &admin_chat)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(approve.status(), StatusCode::OK);
    let (_, admin_chat_summary) =
        home_test_get_json(&app, "/api/apps/chat-room/summary", &admin_chat, "null").await;
    let session_id = admin_chat_summary["active_sessions"][0]["session_id"]
        .as_str()
        .unwrap()
        .to_string();
    let kick = app
        .clone()
        .oneshot(
            test_browser_request("localhost:61180", "null")
                .method("POST")
                .uri(format!("/api/apps/chat-room/guests/{session_id}/kick"))
                .header("x-elastos-home-token", &guest_chat)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(kick.status(), StatusCode::FORBIDDEN);
    let kick_body = axum::body::to_bytes(kick.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&kick_body),
        "admin passkey required"
    );
    let (_, admin_after_kick) =
        home_test_get_json(&app, "/api/apps/chat-room/summary", &admin_chat, "null").await;
    assert_eq!(
        admin_after_kick["active_session_count"], 1,
        "guest kicked an admin Chat guest: {admin_after_kick}"
    );
}

/// The owner in System chooses a connection module with a passkey, and goes
/// back to the built-in connection without one.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[tokio::test]
async fn system_connection_module_needs_the_owner_and_a_passkey() -> anyhow::Result<()> {
    use crate::connection_module::{read_choice, write_choice};
    const PATH: &str = "/api/apps/system/connection";
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let app = gateway_router(test_state(home));
    let owner = passkey_authority(home);
    let role = crate::auth::RuntimePrincipalRole::Guest;
    let guest = passkey_authority_with_name_role(home, Some("Guest"), role);
    let request = crate::provider_install::InstallRequest {
        bundle_cid: "module-cid".into(),
        publisher_did: "did:key:publisher".into(),
        scheme: "carrier".into(),
        operations: vec!["read".into()],
        asks: vec![],
        rights: vec![],
    };
    crate::provider_install::with_store(home, true, |store| {
        store.grants.insert(
            "module-cid".into(),
            crate::provider_install::Grant {
                request,
                granted_by_principal_id: "owner".into(),
                proof_binding_id: "proof".into(),
                granted_at: 1,
                signed_approval: None,
            },
        );
        Ok(((), true))
    })?;
    let ask =
        async |method, key: &str, body| ai_provider_raw(&app, method, PATH, key, body).await.0;
    let chosen = || read_choice(home).unwrap().bundle_cid;
    let mut change = json!({"bundle_cid":"module-cid"});
    for (who, token) in [
        ("guest", &guest.system_token),
        ("other app", &owner.home_token),
    ] {
        assert_eq!(
            ask("GET", token, None).await,
            StatusCode::FORBIDDEN,
            "{who}"
        );
        let back = json!({"bundle_cid":null});
        assert_eq!(
            ask("POST", token, Some(back)).await,
            StatusCode::FORBIDDEN,
            "{who}"
        );
    }
    let token = &owner.system_token;
    assert_eq!(ask("GET", token, None).await, StatusCode::OK);
    assert_eq!(
        ask("POST", token, Some(json!({}))).await,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        ask("POST", token, Some(change.clone())).await,
        StatusCode::FORBIDDEN
    );
    let other = json!({"bundle_cid":"another"});
    let sign = |intent| {
        step_up_token_for_app_context(home, "system", token, "system.connection.set", intent)
    };
    change["step_up_token"] = json!(sign(&other));
    assert_eq!(
        ask("POST", token, Some(change.clone())).await,
        StatusCode::FORBIDDEN
    );
    assert_eq!(chosen(), None);
    change["step_up_token"] = json!(sign(&json!({"bundle_cid":"module-cid"})));
    assert_eq!(ask("POST", token, Some(change)).await, StatusCode::OK);
    assert_eq!(chosen().as_deref(), Some("module-cid"));
    write_choice(home, chosen(), 2)?;
    let back = json!({"bundle_cid":null});
    assert_eq!(ask("POST", token, Some(back)).await, StatusCode::OK);
    assert_eq!(chosen(), None);
    // Only the owner removes a module, and only a module.
    const CID: &str = "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi";
    crate::provider_install::with_store(home, false, |store| {
        let grant = store.grants.remove("module-cid").unwrap();
        store.grants.insert(CID.into(), grant);
        Ok(((), true))
    })?;
    let remove = async |key: &str, body| {
        let path = format!("{PATH}/remove");
        ai_provider_raw(&app, "POST", &path, key, body).await.0
    };
    let gone = json!({"bundle_cid": CID});
    for token in [&guest.system_token, &owner.home_token] {
        assert_eq!(
            remove(token, Some(gone.clone())).await,
            StatusCode::FORBIDDEN
        );
    }
    let other = json!({"bundle_cid":"another"});
    assert_eq!(remove(token, Some(other)).await, StatusCode::CONFLICT);
    assert_eq!(remove(token, Some(gone)).await, StatusCode::OK);
    assert!(crate::provider_install::carrier_library_grants(home)?.is_empty());
    Ok(())
}
