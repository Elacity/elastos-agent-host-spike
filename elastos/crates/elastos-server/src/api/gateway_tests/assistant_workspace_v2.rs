use super::*;

// Large preserved workspaces should fail with bounded diagnostics, not a dump
// of every conversation. Equality remains exact for the original values.
#[cfg(unix)]
macro_rules! assert_bounded_eq {
    ($left:expr, $right:expr $(,)?) => {{
        let (left, right) = (&$left, &$right);
        assert!(
            left == right,
            "equality failed: left={} right={}",
            format!("{left:?}").chars().take(180).collect::<String>(),
            format!("{right:?}").chars().take(180).collect::<String>()
        );
    }};
}

const V2: &str = "/api/apps/assistant/workspace-v2";
const V1: &str = "/api/apps/assistant/workspace";
const AGENT: &str = "/api/apps/home-agent/workspace";
const HOME: &str = "/api/apps/home/state";
const NEW_OBJECT: &str = ".AppData/ElastOS/Assistant/workspace-v2.json";

struct Fixture {
    dir: tempfile::TempDir,
    principal: String,
    assistant: String,
    agent: String,
    shell: String,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let authority = passkey_authority_with_name(dir.path(), Some("workspace-migration"));
        crate::auth::store_test_principal_root_protection(dir.path(), &authority.principal_id);
        Self {
            principal: authority.principal_id.clone(),
            assistant: app_token_for_authority(dir.path(), "assistant", &authority),
            agent: app_token_for_authority(dir.path(), "home-agent", &authority),
            shell: app_token_for_authority(dir.path(), "home-gui", &authority),
            dir,
        }
    }

    fn app(&self) -> axum::Router {
        gateway_router(test_state(self.dir.path()))
    }

    fn location(&self, relative: &str) -> (String, std::path::PathBuf) {
        let root = crate::auth::principal_localhost_root(&self.principal);
        let uri = format!("{root}/{relative}");
        let path =
            elastos_common::localhost::rooted_localhost_fs_path(self.dir.path(), &uri).unwrap();
        (uri, path)
    }

    fn write(&self, relative: &str, value: &Value) {
        let (uri, path) = self.location(relative);
        crate::auth::write_protected_principal_root_object(
            self.dir.path(),
            &self.principal,
            &crate::auth::principal_localhost_root(&self.principal),
            &uri,
            &path,
            &serde_json::to_vec(value).unwrap(),
        )
        .unwrap();
    }

    fn read(&self, relative: &str) -> Value {
        let (uri, path) = self.location(relative);
        let bytes = crate::auth::read_principal_root_object(
            self.dir.path(),
            &self.principal,
            &crate::auth::principal_localhost_root(&self.principal),
            &uri,
            &path,
        )
        .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    fn seed(&self) -> Value {
        let run = format!("run:sha256:{}", "a".repeat(64));
        let assistant = json!({ "schema": "elastos.assistant.workspace/v1", "revision": 7,
            "sessions": [{ "id": "same-id", "title": "A".repeat(150), "mode": "build", "pinned": true,
                "messages": (0..32).map(|_| json!({"role":"tool", "content":"x".repeat(5000), "run_id":run})).collect::<Vec<_>>() }],
            "draft": "legacy assistant draft", "selected_offer_id": "offer:legacy" });
        let agent = json!({ "schema": "elastos.home-agent.workspace/v1", "revision": 9, "document": {
            "v":1, "activeSessionId":"same-id", "liveOfferId":"offer:qwen", "selectedModelCid":TEST_CIDV1,
            "sessions":[{"id":"same-id", "title":"Qwen", "messages":[{"role":"agent", "text":"Qwen is ready.",
                "turn":{"providerRunId":run, "createRequestId":"request:exact", "state":"settlement_unknown"}}]}],
            "composerDraft":{"text":"keep draft", "parts":[{"uri":"localhost://draft", "text":"keep attachment"}]},
            "opaqueFutureField":{"preserve":true} } });
        let legacy = json!({ "v":1, "sessions":[{"id":"same-id", "messages":[{"role":"agent", "text":"legacy shell reply"}]}], "composerDraft":{"text":"third draft"} });
        self.write(".AppData/ElastOS/Assistant/workspace.json", &assistant);
        self.write(".AppData/ElastOS/HomeAgent/workspace.json", &agent);
        self.write(
            ".AppData/ElastOS/Home/browser-state.json",
            &json!({
                "schema":"elastos.home.browser-state/v1", "principal_id":self.principal,
                "localhost_root":crate::auth::principal_localhost_root(&self.principal),
                "session":{"windows":[], "agent":legacy}, "layout":null, "recent_targets":[]
            }),
        );
        json!({"assistant":assistant,"homeAgent":agent,"homeSessionAgent":legacy})
    }
}

fn request(endpoint: &str, token: &str, body: Option<Value>) -> Request<Body> {
    let method = if body.is_some() {
        if endpoint == HOME {
            "POST"
        } else {
            "PUT"
        }
    } else {
        "GET"
    };
    test_browser_request("localhost:61180", "null")
        .method(method)
        .uri(endpoint)
        .header("x-elastos-home-token", token)
        .header(CONTENT_TYPE, "application/json")
        .body(
            body.map(|value| Body::from(serde_json::to_vec(&value).unwrap()))
                .unwrap_or_else(Body::empty),
        )
        .unwrap()
}

async fn json_body(response: Response) -> Value {
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

fn adopt(get: &Value, document: Value) -> Value {
    json!({"schema":"elastos.assistant.workspace/v2", "if_revision":get["revision"], "migration_revision":get["migration_revision"], "document":document})
}

#[cfg(unix)]
mod component {
    use super::*;
    use crate::resource_bridge::{handle_component_resource_request, BridgeContext};
    use elastos_common::{AskAction, AuthorityBound};
    use elastos_runtime::capability::{Action, ResourceId, TokenConstraints};

    const URI: &str = "elastos://assistant/workspace-v2";

    fn bridge(dir: &std::path::Path, principal: &str) -> BridgeContext {
        let mut ctx = crate::resource_bridge::tests::plan_wait_bridge_for_test(
            dir,
            principal,
            "assistant",
            "assistant-session",
        );
        ctx.manifest_capabilities.push(AuthorityBound {
            resource: URI.into(),
            actions: Some(vec![AskAction::Read, AskAction::Write]),
        });
        ctx
    }

    async fn invoke(ctx: &BridgeContext, op: &str, body: Value) -> Value {
        let action = if op == "get" {
            Action::Read
        } else {
            Action::Write
        };
        call(ctx, URI, op, body, action).await
    }

    async fn call(ctx: &BridgeContext, uri: &str, op: &str, body: Value, action: Action) -> Value {
        let token = ctx.capability_manager.grant(
            &ctx.capsule_id,
            ResourceId::new(URI),
            action,
            TokenConstraints::default(),
            None,
        );
        let line = json!({"id": 1, "request": {
            "type": "resource_invoke", "uri": uri, "operation": op,
            "token": crate::app_grant_id::id_for_app(&token).unwrap(), "body": body,
        }});
        handle_component_resource_request(&line.to_string(), ctx.clone())
            .await
            .unwrap()["response"]
            .take()
    }

    #[cfg(all(
        not(elastos_unsupported_os_check),
        any(target_os = "macos", target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    ))]
    #[test]
    fn guest_slot_denies_assistant_read_and_write() -> anyhow::Result<()> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let fixture = Fixture::new();
        let mut ctx = bridge(fixture.dir.path(), &fixture.principal);
        let read = rt.block_on(invoke(&ctx, "get", json!({})));
        let body = adopt(&read["result"]["data"], json!({"draft":"guest"}));
        crate::enclave::bridge::tests::with_guest(|_| {
            ctx.stop = Some(Arc::new(crate::resource_bridge::ActivationStopFlag {
                guest: crate::enclave::bridge::current(),
                ..Default::default()
            }));
            let read = "Guests cannot read the saved Assistant workspace.";
            let save = "Guests cannot save the Assistant workspace.";
            for (op, request, message) in [("get", json!({}), read), ("put", body, save)] {
                let reply = rt.block_on(invoke(&ctx, op, request));
                assert_eq!(reply["code"], "denied");
                assert_eq!(reply["message"], message);
            }
            assert!(!fixture.location(NEW_OBJECT).1.exists());
            Ok(())
        })
    }

    // Give the component the actual grant and JSON. The host receives its
    // serialized request unchanged, including the token the bridge verifies.
    async fn guest_put(ctx: &BridgeContext, auth: &std::path::Path, body: Value) -> String {
        use elastos_compute::{providers::ComponentProvider, ComputeProvider, ResidentLifecycle};
        let token = crate::app_grant_id::id_for_app(&ctx.capability_manager.grant(
            &ctx.capsule_id,
            ResourceId::new(URI),
            Action::Write,
            TokenConstraints::default(),
            None,
        ))
        .unwrap();
        let json = body.to_string();
        let source =
            include_str!("../../../../../tests/fixtures/components/v2-provider-invoke.wat")
                .replace("elastos://object/stat", URI)
                .replace(
                    "i32.const 21 ;; resource length",
                    &format!("i32.const {}", URI.len()),
                )
                .replace(
                    r#"(data (i32.const 200) "write")"#,
                    r#"(data (i32.const 200) "put")"#,
                )
                .replace("i32.const 76 i32.const 5", "i32.const 76 i32.const 3")
                .replace("i32.const 84 i32.const 208", "i32.const 84 i32.const 4096")
                .replace(
                    "i32.const 88 i32.const 11",
                    &format!("i32.const 88 i32.const {}", token.len()),
                )
                .replace(
                    "i32.const 224 i32.const 7",
                    &format!("i32.const 65536 i32.const {}", json.len()),
                )
                .replace(
                    r#"(memory (export "memory") 1)"#,
                    &format!(
                        r#"(memory (export "memory") 40)
                   (data (i32.const 4096) "{token}")
                   (data (i32.const 65536) {json:?})"#
                    ),
                );
        let mut manifest: elastos_common::CapsuleManifest = serde_json::from_str(include_str!(
            "../../../../../tests/fixtures/components/bus-v1/capsule.json"
        ))
        .unwrap();
        elastos_common::name_app_interfaces(&mut manifest);
        let provider = ComponentProvider::new();
        let ctx = ctx.clone();
        let auth = auth.to_owned();
        provider.set_bus_hostcall_async(Arc::new(move |line, _, _| {
            let ctx = ctx.clone();
            let auth = auth.clone();
            Box::pin(async move {
                // The test's launch directory is thread-local to the guest worker.
                let _guard = set_test_home_launch_auth_data_dir(&auth);
                handle_component_resource_request(line, ctx)
                    .await
                    .map(|answer| answer.to_string())
                    .map_err(|e| e.to_string())
            })
        }));
        let guest = provider
            .load_admitted(wat::parse_str(source).unwrap(), manifest)
            .await
            .unwrap();
        provider
            .testing_hold_grant(&guest.id, &token, URI, "put")
            .await;
        let mut resident = provider.start_resident(&guest).await.unwrap();
        // The guest drains and calls the bridge in two successive 2 s waits.
        let result = tokio::time::timeout(Duration::from_secs(10), resident.ended()).await;
        provider.stop(&guest).await.unwrap();
        result.expect("workspace guest deadline").to_string()
    }

    #[tokio::test]
    async fn workspace_guest_saves_two_mib_and_rejects_stale_revision() {
        let fixture = Fixture::new();
        let dir = fixture.dir.path();
        let ctx = bridge(dir, &fixture.principal);
        let initial = invoke(&ctx, "get", json!({})).await;
        let data = &initial["result"]["data"];
        let doc = json!({"draft":"a".repeat(2 * 1024 * 1024), "Session: one 😀":{"opaque":[{"name":"A: B"}]}});
        assert_eq!(
            guest_put(&ctx, dir, adopt(data, doc.clone())).await,
            "returned"
        );
        assert_bounded_eq!(fixture.read(NEW_OBJECT)["document"], doc);
        let before = std::fs::read(fixture.location(NEW_OBJECT).1).unwrap();
        let stale = guest_put(&ctx, dir, adopt(data, json!({"draft":"overwrite"}))).await;
        assert!(
            stale.contains("the app ended: conflict: assistant_workspace_revision_conflict: "),
            "{stale}"
        );
        assert!(std::fs::read(fixture.location(NEW_OBJECT).1).unwrap() == before);
    }

    #[tokio::test]
    async fn workspace_guest_is_denied_when_protection_is_held_elsewhere() {
        use super::super::r8d_passkey_rows::{passkey_person, KEPT_ELSEWHERE, PERSON};
        let person = passkey_person("assistant");
        let ctx = bridge(person.child.path(), PERSON);
        let read = invoke(&ctx, "get", json!({})).await;
        let body = adopt(&read["result"]["data"], json!({}));
        let denied = guest_put(&ctx, person.parent.path(), body).await;
        assert!(
            denied.ends_with(&format!(
                "denied: protected_record_kept_elsewhere: {KEPT_ELSEWHERE}"
            )),
            "{denied}"
        );
        person.assert_child_holds_only(&[
            "ElastOS/System/Auth/auth-state.json",
            "ElastOS/System/Auth/auth-state.json.lock",
            "ElastOS/System/Auth/audit-chain-required.json",
        ]);
    }

    #[tokio::test]
    async fn managed_home_child_uses_the_gateway_workspace() {
        const CHILD: &str = "ELASTOS_TEST_WORKSPACE_CHILD_PRINCIPAL";
        if let Ok(principal) = std::env::var(CHILD) {
            let parent =
                PathBuf::from(std::env::var_os(HOME_LAUNCH_TRUSTED_AUTH_DATA_DIR_ENV).unwrap());
            // The gateway hands a managed child the Home key before the first
            // read (`home_lock_gateway::open_started_runtime`, called where
            // `runtime_control` starts the child). This process starts with an
            // empty vault, so open the parent with the fixture passphrase.
            crate::auth::archive_custody::unlock_fixture(&parent);
            let child = crate::runtime_control::managed_home_child_data_dir(&parent);
            let ctx = bridge(&child, &principal);
            let initial = invoke(&ctx, "get", json!({})).await;
            let data = &initial["result"]["data"];
            assert_eq!(
                data["legacy"]["assistant"]["draft"],
                "legacy assistant draft"
            );
            let saved = invoke(&ctx, "put", adopt(data, json!({"draft":"from child"}))).await;
            assert_eq!(saved["result"]["data"]["revision"], 1, "{}", saved["code"]);
            assert_eq!(
                invoke(&ctx, "get", json!({})).await["result"]["data"]["document"]["draft"],
                "from child"
            );
            let outside = tempfile::tempdir().unwrap();
            let foreign = bridge(outside.path(), &principal);
            let empty = invoke(&foreign, "get", json!({})).await;
            assert_eq!(empty["result"]["data"]["revision"], 0);
            let denied = invoke(&foreign, "put", adopt(&empty["result"]["data"], json!({}))).await;
            assert_eq!(denied["code"], "protected_record_kept_elsewhere");
            // A redirected child cannot select the parent by its path spelling.
            std::fs::rename(&child, child.with_extension("original")).unwrap();
            std::os::unix::fs::symlink(outside.path(), &child).unwrap();
            let denied = invoke(&ctx, "get", json!({})).await;
            assert_eq!(denied["code"], "principal_context_required");
            return;
        }

        let fixture = Fixture::new();
        let sources = fixture.seed();
        let parent = fixture.dir.path();
        let child = crate::runtime_control::managed_home_child_data_dir(parent);
        std::fs::create_dir_all(&child).unwrap();
        {
            let _auth = set_test_home_launch_auth_data_dir(parent);
            let ctx = bridge(&child, &fixture.principal);
            let read = invoke(&ctx, "get", json!({})).await;
            assert_eq!(read["result"]["data"]["legacy"]["assistant"], Value::Null);
            let denied = invoke(&ctx, "put", adopt(&read["result"]["data"], json!({}))).await;
            assert_eq!(denied["code"], "protected_record_kept_elsewhere");
        }
        // One isolated child, one attempt. Reap its whole group on a 30 s timeout.
        let test = concat!(
            module_path!(),
            "::managed_home_child_uses_the_gateway_workspace"
        );
        let mut process = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test.split_once("::").unwrap().1])
            .env(CHILD, &fixture.principal)
            .env(HOME_LAUNCH_TRUSTED_AUTH_DATA_DIR_ENV, parent)
            .env("ELASTOS_ALLOW_SUBORDINATE_RUNTIME_HOST", "1")
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let pid = process.id().unwrap();
        let Ok(status) = tokio::time::timeout(Duration::from_secs(30), process.wait()).await else {
            crate::update_controller::child::signal_group(pid, libc::SIGKILL).unwrap();
            process.wait().await.unwrap();
            panic!("managed Home did not finish in 30 seconds");
        };
        assert!(status.unwrap().success());
        assert_bounded_eq!(fixture.read(NEW_OBJECT)["legacy"], sources);
        let reply = fixture
            .app()
            .oneshot(request(V2, &fixture.assistant, None))
            .await
            .unwrap();
        assert_eq!(json_body(reply).await["document"]["draft"], "from child");
        assert!(!child.with_extension("original").join("Users").exists());
    }

    #[tokio::test]
    async fn workspace_put_accepts_large_documents_and_bounds_only_the_local_put() {
        let fixture = Fixture::new();
        let ctx = bridge(fixture.dir.path(), &fixture.principal);
        let initial = invoke(&ctx, "get", json!({})).await;
        let doc = json!({"draft": "a".repeat(2 * 1024 * 1024)});
        let saved = invoke(&ctx, "put", adopt(&initial["result"]["data"], doc.clone())).await;
        assert_eq!(saved["result"]["data"]["revision"], 1, "{}", saved["code"]);
        assert_bounded_eq!(
            invoke(&ctx, "get", json!({})).await["result"]["data"]["document"],
            doc
        );
        let limit = gateway_assistant_workspace_v2::MAX_BYTES;
        let mut body = json!({"draft":""});
        body["draft"] = "x".repeat(limit - body.to_string().len()).into();
        assert_eq!(
            invoke(&ctx, "put", body.clone()).await["code"],
            "invalid_workspace"
        );
        body["draft"] = format!("{}x", body["draft"].as_str().unwrap()).into();
        assert_eq!(invoke(&ctx, "put", body).await["code"], "request_too_large");
        let above_frame = "x".repeat(limit + 1024 * 1024 + 1);
        let reply = handle_component_resource_request(&above_frame, ctx.clone())
            .await
            .unwrap();
        assert_eq!(reply["response"]["code"], "request_too_large");
        let padding = "x".repeat(1024 * 1024);
        for (kind, uri, op) in [
            ("resource_invoke", URI, "get"),
            (
                "resource_invoke",
                "elastos://assistant/workspace-v2?",
                "put",
            ),
            ("request_capability", URI, "put"),
        ] {
            let line =
                json!({"request":{"type":kind,"uri":uri,"operation":op,"body":{URI:padding}}});
            let reply = handle_component_resource_request(&line.to_string(), ctx.clone())
                .await
                .unwrap();
            assert_eq!(reply["response"]["code"], "request_too_large");
        }
        let padded = json!({"request":{"type":"resource_invoke","uri":URI,"operation":"put","body":{},"extra":padding}});
        let reply = handle_component_resource_request(&padded.to_string(), ctx)
            .await
            .unwrap();
        assert_eq!(reply["response"]["code"], "request_too_large");
        assert_eq!(fixture.read(NEW_OBJECT)["revision"], 1);
    }

    #[tokio::test]
    async fn workspace_writers_wait_for_the_home_lock_before_reading_revision() {
        let fixture = Fixture::new();
        let ctx = bridge(fixture.dir.path(), &fixture.principal);
        let initial = invoke(&ctx, "get", json!({})).await;
        let body = adopt(&initial["result"]["data"], json!({"draft":"stale"}));
        let app = fixture.app();
        let assistant = json!({"schema":"elastos.assistant.workspace/v1","if_revision":0,"sessions":[],"draft":"old"});
        let agent =
            json!({"schema":"elastos.home-agent.workspace/v1","if_revision":0,"document":{}});
        let home = json!({"session":{"windows":[],"agent":{"changed":true}}});
        let requests = [
            request(V2, &fixture.assistant, Some(body.clone())),
            request(V1, &fixture.assistant, Some(assistant)),
            request(AGENT, &fixture.agent, Some(agent)),
            request(HOME, &fixture.shell, Some(home)),
            request(V2, &fixture.assistant, None),
        ];
        let lock = std::fs::File::open(fixture.dir.path()).unwrap();
        lock.lock().unwrap();
        let writers = requests.map(|request| {
            let app = app.clone();
            tokio::task::spawn_blocking(move || {
                tokio::runtime::Handle::current()
                    .block_on(app.oneshot(request))
                    .unwrap()
            })
        });
        let mut writer = tokio::task::spawn_blocking(move || {
            tokio::runtime::Handle::current().block_on(invoke(&ctx, "put", body))
        });
        let early = tokio::time::timeout(Duration::from_millis(500), &mut writer).await;
        assert!(
            early.is_err(),
            "save completed while another writer owned the Home lock"
        );
        assert!(writers.iter().all(|w| !w.is_finished()));
        assert!(!fixture.location(NEW_OBJECT).1.exists());
        let mut winner = initial["result"]["data"].clone();
        winner["revision"] = json!(1);
        winner["document"] = json!({"draft":"winner"});
        fixture.write(NEW_OBJECT, &winner);
        drop(lock);
        let refused = writer.await.unwrap();
        assert_eq!(refused["status"], 409);
        assert_eq!(refused["code"], "assistant_workspace_revision_conflict");
        for (i, response) in writers.into_iter().enumerate() {
            let response = response.await.unwrap();
            if i == 4 {
                assert_eq!(json_body(response).await["document"], winner["document"]);
                continue;
            }
            assert_eq!(response.status(), StatusCode::CONFLICT, "writer {i}");
            let code = if i == 0 {
                "assistant_workspace_revision_conflict"
            } else {
                "assistant_workspace_migrated"
            };
            assert_eq!(json_body(response).await["code"], code);
        }
        assert_bounded_eq!(fixture.read(NEW_OBJECT), winner);
    }

    #[tokio::test]
    async fn component_bridge_assistant_workspace_v2_requires_exact_uri_principal_and_write_authority(
    ) {
        let fixture = Fixture::new();
        let mut ctx = bridge(fixture.dir.path(), &fixture.principal);
        for uri in [
            "",
            "elastos://ASSISTANT/workspace-v2",
            "elastos://Assistant/workspace-v2",
            "elastos://assistants/workspace-v2",
            "elastos://[::1]/workspace-v2",
            "elastos://assistant/workspace",
            "elastos://assistant/workspaceV2",
            "elastos://assistant/",
            "elastos://assistant//workspace-v2",
            "elastos://assistant/./workspace-v2",
            "elastos://assistant/../workspace-v2",
            "elastos://assistant/workspace-v2?",
            "elastos://assistant/workspace-v2#",
        ] {
            let answer = call(&ctx, uri, "get", json!({}), Action::Read).await;
            assert_eq!(answer["code"], "invalid_resource_invoke", "{uri}");
        }
        for op in ["delete", "GET", "Put", "puts", "getWorkspace", ""] {
            assert_eq!(
                invoke(&ctx, op, json!({})).await["code"],
                "invalid_resource_invoke"
            );
        }
        let denied = call(&ctx, URI, "put", json!({}), Action::Read).await;
        assert_eq!(denied["code"], "capability_denied");
        ctx.manifest_capabilities[0].actions = Some(vec![AskAction::Read]);
        let denied = invoke(&ctx, "put", json!({})).await;
        assert_eq!(denied["code"], "manifest_capability_denied");
        ctx.data_dir = None;
        assert_eq!(
            invoke(&ctx, "get", json!({})).await["code"],
            "principal_context_required"
        );
        ctx.data_dir = Some(fixture.dir.path().into());
        ctx.principal_id = Some("unknown".into());
        assert_eq!(
            invoke(&ctx, "get", json!({})).await["code"],
            "principal_context_required"
        );
        ctx.principal_id = None;
        let denied = invoke(&ctx, "get", json!({"principal_id":fixture.principal})).await;
        assert_eq!(denied["code"], "principal_context_required");
        assert!(!fixture.location(NEW_OBJECT).1.exists());
    }

    #[tokio::test]
    async fn workspace_requires_the_local_bridge() {
        let fixture = Fixture::new();
        let ctx = bridge(fixture.dir.path(), &fixture.principal);
        for op in ["get", "put"] {
            // The session proxy stamps op before asking the generic mapper.
            let raw = crate::provider_resource::build_capability_resource(
                "assistant",
                op,
                &json!({"op":op}),
            );
            assert_eq!(raw.unwrap_err(), "Unsupported provider scheme: assistant");
            let line = json!({"id":2,"request":{"type":"resource_invoke","uri":URI,
                "operation":op,"token":"unused","body":{}}});
            let reply = crate::resource_bridge::handle_remote_request_with_audit_dir(
                &line.to_string(),
                "http://127.0.0.1:1",
                "unused",
                "assistant",
                &ctx.manifest_capabilities,
                ctx.principal_id.as_deref(),
                ctx.data_dir.as_deref(),
            )
            .await
            .unwrap();
            assert_eq!(reply["response"]["code"], "principal_context_required");
            assert_eq!(
                reply["response"]["message"],
                "Open Assistant on the Home that stores your workspace."
            );
        }
        assert!(!fixture.location(NEW_OBJECT).1.exists());
    }

    #[tokio::test]
    async fn workspace_rejects_invalid_saves_and_uses_only_the_launch_principal() {
        let fixture = Fixture::new();
        let ctx = bridge(fixture.dir.path(), &fixture.principal);
        let other = passkey_authority_with_name_role_credential(
            fixture.dir.path(),
            Some("other"),
            crate::auth::RuntimePrincipalRole::Admin,
            "other-key",
        );
        let other_ctx = bridge(fixture.dir.path(), &other.principal_id);
        let read = invoke(&ctx, "get", json!({})).await;
        let initial = &read["result"]["data"];
        let mut spoof = adopt(initial, json!({}));
        spoof["principal_id"] = json!(other.principal_id);
        for invalid in [spoof, adopt(initial, json!([])), json!({})] {
            let refusal = invoke(&ctx, "put", invalid).await;
            assert_eq!(refusal["code"], "invalid_workspace");
            assert_eq!(refusal["status"], 400);
            assert!(!fixture.location(NEW_OBJECT).1.exists());
        }
        let doc = json!({"draft":"A: B 📎","nested":[{"..":{"workspaceV2":"?#"}}]});
        let saved = invoke(&ctx, "put", adopt(initial, doc.clone())).await;
        assert_eq!(saved["result"]["data"]["document"], doc);
        let reply = invoke(&other_ctx, "get", json!({"principal_id":fixture.principal})).await;
        assert_eq!(reply["result"]["data"]["revision"], 0);
        assert_eq!(reply["result"]["data"]["document"], json!({}));
        let updated =
            json!({"schema":"elastos.assistant.workspace/v2","if_revision":1,"document":{"v":2}});
        assert_eq!(
            invoke(&ctx, "put", updated).await["result"]["data"]["revision"],
            2
        );
        let reply = fixture
            .app()
            .oneshot(request(V2, &fixture.assistant, None))
            .await
            .unwrap();
        assert_eq!(json_body(reply).await["document"], json!({"v":2}));
        fixture.write(NEW_OBJECT, &json!({"broken":true}));
        let broken = std::fs::read(fixture.location(NEW_OBJECT).1).unwrap();
        for op in ["get", "put"] {
            let refusal = invoke(&ctx, op, adopt(initial, json!({}))).await;
            assert_eq!(refusal["status"], 503);
            assert_eq!(refusal["code"], "workspace_unavailable");
            assert_eq!(
                std::fs::read(fixture.location(NEW_OBJECT).1).unwrap(),
                broken
            );
        }
    }

    #[tokio::test]
    async fn component_bridge_assistant_workspace_v2_preserves_revision_and_legacy_sources() {
        let fixture = Fixture::new();
        let sources = fixture.seed();
        let ctx = bridge(fixture.dir.path(), &fixture.principal);
        let originals = [
            ".AppData/ElastOS/Assistant/workspace.json",
            ".AppData/ElastOS/HomeAgent/workspace.json",
            ".AppData/ElastOS/Home/browser-state.json",
        ];
        let snapshot = || originals.map(|name| std::fs::read(fixture.location(name).1).unwrap());
        let before = snapshot();
        let read = invoke(&ctx, "get", json!({})).await;
        assert_eq!(read["type"], "resource_result", "{}", read["message"]);
        let initial = &read["result"]["data"];
        assert_eq!(initial["revision"], 0);
        assert_bounded_eq!(initial["legacy"], sources);
        let path = fixture.location(NEW_OBJECT).1;
        let document = json!({"draft": "keep this draft"});
        let mut changed = adopt(initial, document.clone());
        changed["migration_revision"] = json!("stale");
        let refused = invoke(&ctx, "put", changed).await;
        assert_eq!(refused["code"], "assistant_workspace_migration_conflict");
        assert_eq!(refused["status"], 409);
        assert!(refused["audit"].is_string());
        assert!(!path.exists());

        let saved = invoke(&ctx, "put", adopt(initial, document.clone())).await;
        assert_eq!(saved["result"]["data"]["revision"], 1);
        let ciphertext = std::fs::read(&path).unwrap();
        assert!(!String::from_utf8_lossy(&ciphertext).contains("keep this draft"));
        let stale = invoke(&ctx, "put", adopt(initial, json!({"draft":"overwrite"}))).await;
        assert_eq!(
            stale["code"], "assistant_workspace_revision_conflict",
            "{stale}"
        );
        assert_eq!(stale["status"], 409);
        assert!(std::fs::read(path).unwrap() == ciphertext);
        let latest = invoke(&ctx, "get", json!({})).await;
        assert_eq!(latest["result"]["data"]["document"], document);
        assert_bounded_eq!(fixture.read(NEW_OBJECT)["legacy"], sources);
        assert!(snapshot() == before);
        let state = crate::auth::load_auth_state(fixture.dir.path()).unwrap();
        assert!(state
            .audit
            .iter()
            .any(|row| row.event_type == "component.invoke.completed"
                && row.challenge_id.as_deref() == stale["audit"].as_str()
                && row.result == "conflict"));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn component_bridge_assistant_workspace_v2_respects_protection_on_another_runtime() {
        use super::super::r8d_passkey_rows::{passkey_person, KEPT_ELSEWHERE, PERSON};
        let person = passkey_person("assistant");
        let ctx = bridge(person.child.path(), PERSON);
        let read = invoke(&ctx, "get", json!({})).await;
        assert_eq!(read["result"]["data"]["revision"], 0);
        let body = adopt(&read["result"]["data"], json!({}));
        let refusal = invoke(&ctx, "put", body).await;
        assert_eq!(refusal["code"], "protected_record_kept_elsewhere");
        assert_eq!(refusal["status"], 403);
        assert_eq!(refusal["message"], KEPT_ELSEWHERE);
        // The child records the two invokes in its own audit log.
        person.assert_child_holds_only(&[
            "ElastOS/System/Auth/auth-state.json",
            "ElastOS/System/Auth/auth-state.json.lock",
            "ElastOS/System/Auth/audit-chain-required.json",
        ]);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn assistant_v2_read_is_side_effect_free_and_captures_all_three_sources_exactly() {
    let fixture = Fixture::new();
    let app = fixture.app();
    let absent = json_body(
        app.clone()
            .oneshot(request(V2, &fixture.assistant, None))
            .await
            .unwrap(),
    )
    .await;
    assert_bounded_eq!(absent["revision"], 0);
    assert_bounded_eq!(
        absent["legacy"],
        json!({"assistant":null,"homeAgent":null,"homeSessionAgent":null})
    );
    assert!(!fixture.location(NEW_OBJECT).1.exists());
    let sources = fixture.seed();
    let response = app
        .oneshot(request(V2, &fixture.assistant, None))
        .await
        .unwrap();
    assert_bounded_eq!(response.status(), StatusCode::OK);
    let loaded = json_body(response).await;
    assert_bounded_eq!(loaded["legacy"], sources);
    assert_ne!(loaded["migration_revision"], absent["migration_revision"]);
    assert!(!fixture.location(NEW_OBJECT).1.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn assistant_v2_adoption_retains_sources_ciphertext_and_exact_document_across_restart() {
    let fixture = Fixture::new();
    let app = fixture.app();
    let sources = fixture.seed();
    let originals = [
        ".AppData/ElastOS/Assistant/workspace.json",
        ".AppData/ElastOS/HomeAgent/workspace.json",
        ".AppData/ElastOS/Home/browser-state.json",
    ];
    let before: Vec<_> = originals
        .iter()
        .map(|p| std::fs::read(fixture.location(p).1).unwrap())
        .collect();
    let initial = json_body(
        app.clone()
            .oneshot(request(V2, &fixture.assistant, None))
            .await
            .unwrap(),
    )
    .await;
    let document =
        json!({"v":1,"sources":sources,"sessions":[{"id":"same-id","unknown":{"intact":true}}]});
    let response = app
        .clone()
        .oneshot(request(
            V2,
            &fixture.assistant,
            Some(adopt(&initial, document.clone())),
        ))
        .await
        .unwrap();
    assert_bounded_eq!(response.status(), StatusCode::OK);
    let adopted = json_body(response).await;
    assert_bounded_eq!(
        adopted,
        json!({"schema":"elastos.assistant.workspace/v2","revision":1,"document":document})
    );
    assert_bounded_eq!(fixture.read(NEW_OBJECT)["legacy"], sources);
    let restarted = fixture.app();
    assert_bounded_eq!(
        json_body(
            restarted
                .oneshot(request(V2, &fixture.assistant, None))
                .await
                .unwrap()
        )
        .await,
        adopted
    );
    for (index, path) in originals.iter().enumerate() {
        assert_bounded_eq!(
            std::fs::read(fixture.location(path).1).unwrap(),
            before[index]
        );
    }
    let raw = std::fs::read(fixture.location(NEW_OBJECT).1).unwrap();
    assert!(!String::from_utf8_lossy(&raw).contains("legacy assistant draft"));
    let saved = app.oneshot(request(V2, &fixture.assistant, Some(json!({"schema":"elastos.assistant.workspace/v2","if_revision":1,"document":{"v":1}})))).await.unwrap();
    assert_bounded_eq!(saved.status(), StatusCode::OK);
    assert_bounded_eq!(fixture.read(NEW_OBJECT)["legacy"], sources);
    assert_bounded_eq!(fixture.read(NEW_OBJECT)["revision"], 2);
}

/// Assistant has the document that it saves. It gets the new revision back, and
/// the document only when it asks as before.
#[cfg(unix)]
#[tokio::test]
async fn assistant_v2_a_save_answers_with_the_revision_alone_when_asked() {
    let fixture = Fixture::new();
    let send = async |endpoint: &str, body: Option<Value>| {
        let request = request(endpoint, &fixture.assistant, body);
        let response = fixture.app().oneshot(request).await.unwrap();
        (response.status(), json_body(response).await)
    };
    let short = format!("{V2}?answer=revision");
    let answer = |revision: u64, document: Value| {
        let schema = "elastos.assistant.workspace/v2";
        json!({"schema": schema, "revision": revision, "document": document})
    };
    let save = |revision: u64, document: &Value| {
        let schema = "elastos.assistant.workspace/v2";
        Some(json!({"schema": schema, "if_revision": revision, "document": document}))
    };
    let (_, first) = send(V2, None).await;
    let document = json!({"v":1,"sessions":[{"id":"long","messages":["x".repeat(5_000)]}]});
    let saved = send(&short, Some(adopt(&first, document.clone()))).await;
    assert_bounded_eq!(saved, (StatusCode::OK, answer(1, json!({}))));
    let kept = send(V2, None).await;
    assert_bounded_eq!(kept, (StatusCode::OK, answer(1, document.clone())));
    let (late, _) = send(&short, save(0, &document)).await;
    assert_bounded_eq!(late, StatusCode::CONFLICT);
    let saved = send(V2, save(1, &document)).await;
    assert_bounded_eq!(saved, (StatusCode::OK, answer(2, document)));
}

/// A save that names what stays keeps exactly the record of a whole save. One
/// that names something this Home does not have changes nothing.
#[cfg(unix)]
#[tokio::test]
async fn assistant_v2_a_save_that_names_what_stays_equals_a_whole_one() {
    let fixture = Fixture::new();
    let send = async |body: Option<Value>| {
        let request = request(V2, &fixture.assistant, body);
        let response = fixture.app().oneshot(request).await.unwrap();
        (response.status(), json_body(response).await)
    };
    let save = |revision: u64, kept: Option<Value>, document: Value| {
        let schema = "elastos.assistant.workspace/v2";
        let mut body = json!({"schema": schema, "if_revision": revision, "document": document});
        if let Some(kept) = kept {
            body["kept"] = kept;
        }
        Some(body)
    };
    let chat = |id: &str, text: &str| json!({"id": id, "messages": [{"content": text}]});
    let chats = |ids: &[&str]| ids.iter().map(|id| chat(id, "old")).collect::<Vec<_>>();
    let (_, first) = send(None).await;
    // Nothing is saved yet, so nothing can stay.
    let mut early = adopt(&first, json!({"v": 1}));
    early["kept"] = json!([]);
    assert_bounded_eq!(send(Some(early)).await.0, StatusCode::CONFLICT);
    let before = json!({"v": 1, "projects": ["p"], "sessions": chats(&["a", "b", "c", "d"])});
    assert_bounded_eq!(
        send(Some(adopt(&first, before.clone()))).await.0,
        StatusCode::OK
    );

    for (kept, document) in [
        (json!(["unknown"]), json!({"v": 1})),
        (json!(["v"]), json!({"v": 1})),
        (json!([]), json!({"v": 1, "sessions": [["a", "x"]]})),
        (json!([]), json!({"v": 1, "sessions": [["b", "a"]]})),
        (json!([]), json!({"v": 1, "sessions": [["a"]]})),
        (json!([]), json!({"v": 1, "sessions": [[0, 3]]})),
        (
            json!([]),
            json!({"v": 1, "sessions": [["a", "c"], ["b", "d"]]}),
        ),
        (
            json!([]),
            json!({"v": 1, "sessions": [chat("a", "new"), ["a", "d"]]}),
        ),
    ] {
        let (status, _) = send(save(1, Some(kept), document.clone())).await;
        assert_bounded_eq!(status, StatusCode::CONFLICT);
        assert_bounded_eq!(send(None).await.1["document"], before);
    }

    // One chat is new, one changed, one is gone, and two stay.
    let after = json!({"v": 2, "projects": ["p"], "sessions":
        [chat("n", "new"), chat("a", "old"), chat("b", "old"), chat("d", "changed")]});
    let short = json!({"v": 2, "sessions": [chat("n", "new"), ["a", "b"], chat("d", "changed")]});
    let kept = Some(json!(["projects"]));
    let (status, saved) = send(save(1, kept.clone(), short.clone())).await;
    assert_bounded_eq!((status, &saved["document"]), (StatusCode::OK, &after));
    assert_bounded_eq!(fixture.read(NEW_OBJECT)["document"], after);
    // The names belong to one revision only.
    assert_bounded_eq!(send(save(1, kept, short)).await.0, StatusCode::CONFLICT);
    let (status, saved) = send(save(2, None, after.clone())).await;
    assert_bounded_eq!((status, &saved["document"]), (StatusCode::OK, &after));
}

#[cfg(unix)]
#[tokio::test]
async fn assistant_v2_source_change_and_concurrent_adoption_conflict_without_overwrite() {
    let fixture = Fixture::new();
    let app = fixture.app();
    fixture.seed();
    let initial = json_body(
        app.clone()
            .oneshot(request(V2, &fixture.assistant, None))
            .await
            .unwrap(),
    )
    .await;
    let old_write = json!({"schema":"elastos.home-agent.workspace/v1","if_revision":9,"document":{"v":1,"composerDraft":{"text":"concurrent draft"}}});
    assert_bounded_eq!(
        app.clone()
            .oneshot(request(AGENT, &fixture.agent, Some(old_write)))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    let stale = app
        .clone()
        .oneshot(request(
            V2,
            &fixture.assistant,
            Some(adopt(&initial, json!({}))),
        ))
        .await
        .unwrap();
    assert_bounded_eq!(stale.status(), StatusCode::CONFLICT);
    assert_bounded_eq!(
        json_body(stale).await["code"],
        "assistant_workspace_migration_conflict"
    );
    assert!(!fixture.location(NEW_OBJECT).1.exists());
    let fresh = json_body(
        app.clone()
            .oneshot(request(V2, &fixture.assistant, None))
            .await
            .unwrap(),
    )
    .await;
    let (left, right) = tokio::join!(
        app.clone().oneshot(request(
            V2,
            &fixture.assistant,
            Some(adopt(&fresh, json!({"owner":"left"})))
        )),
        app.clone().oneshot(request(
            V2,
            &fixture.assistant,
            Some(adopt(&fresh, json!({"owner":"right"})))
        )),
    );
    let mut statuses = [
        left.unwrap().status().as_u16(),
        right.unwrap().status().as_u16(),
    ];
    statuses.sort();
    assert_bounded_eq!(statuses, [200, 409]);
    let before = std::fs::read(fixture.location(NEW_OBJECT).1).unwrap();
    for revision in [0, 2] {
        let result = app.clone().oneshot(request(V2, &fixture.assistant, Some(json!({"schema":"elastos.assistant.workspace/v2","if_revision":revision,"document":{}})))).await.unwrap();
        assert_bounded_eq!(result.status(), StatusCode::CONFLICT);
    }
    assert_bounded_eq!(
        std::fs::read(fixture.location(NEW_OBJECT).1).unwrap(),
        before
    );
}

#[cfg(unix)]
#[tokio::test]
async fn assistant_v2_fences_old_writers_and_preserves_legacy_agent_on_window_updates() {
    let fixture = Fixture::new();
    let app = fixture.app();
    let sources = fixture.seed();
    let before_windows = json_body(
        app.clone()
            .oneshot(request(V2, &fixture.assistant, None))
            .await
            .unwrap(),
    )
    .await;
    // A window-only update preserves the legacy Agent even before adoption.
    let window_update = json!({"session":{"windows":[],"desktops":["work"]}});
    assert_bounded_eq!(
        app.clone()
            .oneshot(request(HOME, &fixture.shell, Some(window_update.clone())))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_bounded_eq!(
        fixture.read(".AppData/ElastOS/Home/browser-state.json")["session"]["agent"],
        sources["homeSessionAgent"]
    );
    let initial = json_body(
        app.clone()
            .oneshot(request(V2, &fixture.assistant, None))
            .await
            .unwrap(),
    )
    .await;
    assert_bounded_eq!(
        initial["migration_revision"],
        before_windows["migration_revision"]
    );
    assert_bounded_eq!(
        app.clone()
            .oneshot(request(
                V2,
                &fixture.assistant,
                Some(adopt(&initial, json!({"v":1})))
            ))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    for (endpoint, token, body) in [
        (
            V1,
            &fixture.assistant,
            json!({"schema":"elastos.assistant.workspace/v1","if_revision":7,"sessions":[],"draft":"old client"}),
        ),
        (
            AGENT,
            &fixture.agent,
            json!({"schema":"elastos.home-agent.workspace/v1","if_revision":9,"document":{}}),
        ),
        (
            HOME,
            &fixture.shell,
            json!({"session":{"windows":[],"agent":{"v":1,"changed":true}}}),
        ),
    ] {
        let response = app
            .clone()
            .oneshot(request(endpoint, token, Some(body)))
            .await
            .unwrap();
        assert_bounded_eq!(response.status(), StatusCode::CONFLICT);
        assert_bounded_eq!(
            json_body(response).await["code"],
            "assistant_workspace_migrated"
        );
    }
    assert_bounded_eq!(
        app.clone()
            .oneshot(request(HOME, &fixture.shell, Some(window_update)))
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );
    assert_bounded_eq!(
        fixture.read(".AppData/ElastOS/Home/browser-state.json")["session"]["agent"],
        sources["homeSessionAgent"]
    );
    assert_bounded_eq!(
        fixture.read(".AppData/ElastOS/Assistant/workspace.json"),
        sources["assistant"]
    );
    assert_bounded_eq!(
        fixture.read(".AppData/ElastOS/HomeAgent/workspace.json"),
        sources["homeAgent"]
    );
}

#[cfg(unix)]
#[tokio::test]
async fn assistant_v2_rejects_wrong_capsules_other_principals_and_malformed_sources() {
    let fixture = Fixture::new();
    let app = fixture.app();
    fixture.seed();
    for token in [&fixture.agent, &fixture.shell, ""] {
        assert!(matches!(
            app.clone()
                .oneshot(request(V2, token, None))
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED
        ));
        assert!(matches!(app.clone().oneshot(request(V2, token, Some(json!({"schema":"elastos.assistant.workspace/v2","if_revision":0,"document":{}})))).await.unwrap().status(), StatusCode::FORBIDDEN | StatusCode::UNAUTHORIZED));
    }
    let mut wrong_origin = request(V2, &fixture.assistant, None);
    wrong_origin.headers_mut().insert(
        "origin",
        HeaderValue::from_static("https://unrelated.invalid"),
    );
    assert_bounded_eq!(
        app.clone().oneshot(wrong_origin).await.unwrap().status(),
        StatusCode::FORBIDDEN
    );
    let other = passkey_authority_with_name_role_credential(
        fixture.dir.path(),
        Some("another-owner"),
        crate::auth::RuntimePrincipalRole::Admin,
        "assistant-v2-isolation-other-passkey",
    );
    assert_ne!(
        fixture.principal, other.principal_id,
        "isolation fixture must use distinct principals"
    );
    let token = app_token_for_authority(fixture.dir.path(), "assistant", &other);
    let empty = json_body(
        app.clone()
            .oneshot(request(V2, &token, None))
            .await
            .unwrap(),
    )
    .await;
    assert_bounded_eq!(
        empty["legacy"],
        json!({"assistant":null,"homeAgent":null,"homeSessionAgent":null})
    );
    for (relative, bad) in [
        (
            ".AppData/ElastOS/Assistant/workspace.json",
            json!({"schema":"unknown"}),
        ),
        (
            ".AppData/ElastOS/HomeAgent/workspace.json",
            json!({"schema":"elastos.home-agent.workspace/v1","revision":1,"document":[]}),
        ),
        (
            ".AppData/ElastOS/Home/browser-state.json",
            json!({"schema":"elastos.home.browser-state/v1","principal_id":"wrong","localhost_root":"localhost://wrong"}),
        ),
    ] {
        fixture.seed();
        fixture.write(relative, &bad);
        let before = std::fs::read(fixture.location(relative).1).unwrap();
        assert!(!app
            .clone()
            .oneshot(request(V2, &fixture.assistant, None))
            .await
            .unwrap()
            .status()
            .is_success());
        assert_bounded_eq!(std::fs::read(fixture.location(relative).1).unwrap(), before);
        assert!(!fixture.location(NEW_OBJECT).1.exists());
    }
}

#[cfg(unix)]
#[tokio::test]
async fn assistant_v2_failed_source_reads_and_invalid_adoption_fail_without_mutation() {
    let fixture = Fixture::new();
    let app = fixture.app();
    fixture.seed();
    let initial = json_body(
        app.clone()
            .oneshot(request(V2, &fixture.assistant, None))
            .await
            .unwrap(),
    )
    .await;
    let source_path = fixture
        .location(".AppData/ElastOS/HomeAgent/workspace.json")
        .1;
    std::fs::remove_file(&source_path).unwrap();
    std::fs::create_dir(&source_path).unwrap();
    assert!(!app
        .clone()
        .oneshot(request(V2, &fixture.assistant, None))
        .await
        .unwrap()
        .status()
        .is_success());
    assert!(!app
        .clone()
        .oneshot(request(
            V2,
            &fixture.assistant,
            Some(adopt(&initial, json!({"v":1})))
        ))
        .await
        .unwrap()
        .status()
        .is_success());
    assert!(source_path.is_dir());
    assert!(!fixture.location(NEW_OBJECT).1.exists());
    std::fs::remove_dir(source_path).unwrap();
    fixture.seed();
    fixture.write(
        NEW_OBJECT,
        &json!({"schema":"unsupported","revision":1,"document":{}}),
    );
    let before = std::fs::read(fixture.location(NEW_OBJECT).1).unwrap();
    assert!(!app
        .clone()
        .oneshot(request(V2, &fixture.assistant, None))
        .await
        .unwrap()
        .status()
        .is_success());
    let response = app
        .oneshot(request(
            AGENT,
            &fixture.agent,
            Some(json!({"schema":"elastos.home-agent.workspace/v1","if_revision":9,"document":{}})),
        ))
        .await
        .unwrap();
    assert!(!response.status().is_success());
    assert_bounded_eq!(
        std::fs::read(fixture.location(NEW_OBJECT).1).unwrap(),
        before
    );
    assert_bounded_eq!(
        fixture.read(".AppData/ElastOS/HomeAgent/workspace.json")["revision"],
        9
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_full_assistant_workspace_answers_its_own_code_and_saves_again_when_smaller() {
    let fixture = Fixture::new();
    let app = fixture.app();
    let put = |body: Value| {
        let app = app.clone();
        let request = request(V2, &fixture.assistant, Some(body));
        async move { app.oneshot(request).await.unwrap() }
    };
    let initial = json_body(
        app.clone()
            .oneshot(request(V2, &fixture.assistant, None))
            .await
            .unwrap(),
    )
    .await;
    let kept = json!({"sessions":[{"id":"kept","messages":[]}]});
    let saved = put(adopt(&initial, kept.clone())).await;
    assert_eq!(saved.status(), StatusCode::OK);
    let next = |text: usize| {
        json!({"schema":"elastos.assistant.workspace/v2", "if_revision":1,
            "document":{"sessions":[{"id":"kept","messages":[{"text":"x".repeat(text)}]}]}})
    };
    // One body the route reads whole, and one that is larger than it reads.
    let limit = gateway_assistant_workspace_v2::MAX_BYTES;
    let refused = put(next(limit - 200)).await;
    assert_eq!(refused.status(), StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(json_body(refused).await["code"], "assistant_workspace_full");
    let refused = put(next(limit + 200)).await;
    assert_eq!(refused.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let held = fixture.read(NEW_OBJECT);
    assert_eq!((&held["revision"], &held["document"]), (&json!(1), &kept));
    assert_eq!(put(next(200)).await.status(), StatusCode::OK);
}

#[cfg(unix)]
#[tokio::test]
async fn assistant_v2_limits_full_retained_envelope_and_preserves_unknown_document_fields() {
    let fixture = Fixture::new();
    let app = fixture.app();
    fixture.seed();
    let initial = json_body(
        app.clone()
            .oneshot(request(V2, &fixture.assistant, None))
            .await
            .unwrap(),
    )
    .await;
    let too_large = json!({"text":"x".repeat(gateway_assistant_workspace_v2::MAX_BYTES - 1000)});
    let response = app
        .clone()
        .oneshot(request(
            V2,
            &fixture.assistant,
            Some(adopt(&initial, too_large)),
        ))
        .await
        .unwrap();
    assert!(!response.status().is_success());
    assert!(!fixture.location(NEW_OBJECT).1.exists());
    for document in [
        json!([]),
        (0..50).fold(json!(0), |value, _| json!({"next":value})),
    ] {
        let response = app
            .clone()
            .oneshot(request(
                V2,
                &fixture.assistant,
                Some(adopt(&initial, document)),
            ))
            .await
            .unwrap();
        assert_bounded_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
    // Valid >1MiB demonstrates the route and storage both use the new bound.
    let document = json!({"unrecognizedField":"x".repeat(1024*1024+100),"sessions":(0..50).map(|n|json!({"id":n})).collect::<Vec<_>>()});
    let response = app
        .oneshot(request(
            V2,
            &fixture.assistant,
            Some(adopt(&initial, document.clone())),
        ))
        .await
        .unwrap();
    assert_bounded_eq!(response.status(), StatusCode::OK);
    assert_bounded_eq!(json_body(response).await["document"], document);
}

/// All chats are one saved document. When one more message does not fit, the
/// answer names the size and what frees room, and a deleted chat frees it.
#[cfg(unix)]
#[tokio::test]
async fn assistant_v2_says_when_all_chats_are_full_and_saves_after_one_is_deleted() {
    let fixture = Fixture::new();
    let app = fixture.app();
    let put = |body: Value| {
        let app = app.clone();
        let request = request(V2, &fixture.assistant, Some(body));
        async move { app.oneshot(request).await.unwrap() }
    };
    let get = request(V2, &fixture.assistant, None);
    let initial = json_body(app.clone().oneshot(get).await.unwrap()).await;
    let half = "x".repeat(gateway_assistant_workspace_v2::MAX_BYTES / 2 - 2000);
    let chat = |id: &str, text: &str| json!({"id":id,"messages":[{"role":"user","text":text}]});
    let mut document = json!({"sessions":[chat("a", &half), chat("b", &half)]});
    let saved = put(adopt(&initial, document.clone())).await;
    assert_eq!(saved.status(), StatusCode::OK);
    let saved = json_body(saved).await;
    let next = |document: &Value| json!({"schema":"elastos.assistant.workspace/v2","if_revision":saved["revision"],"document":document});

    // The request fits. What Home keeps is larger, because it is indented.
    let messages = document["sessions"][1]["messages"].as_array_mut();
    messages
        .unwrap()
        .extend(vec![json!({"role":"user","text":"y"}); 60]);
    let full = put(next(&document)).await;
    assert_eq!(full.status(), StatusCode::PAYLOAD_TOO_LARGE);
    let sentence = json_body(full).await["message"].clone();
    let sentence = sentence.as_str().unwrap();
    assert!(sentence.contains("Delete a chat"), "{sentence}");
    assert_eq!(fixture.read(NEW_OBJECT)["revision"], 1);

    // The same answer reaches an Assistant that saves through the Bus.
    let bus = GatewayState::bus_assistant_workspace(
        Some(fixture.dir.path()),
        Some(&fixture.principal),
        Some(next(&document)),
    );
    let (status, code, message) = bus.unwrap_err();
    assert_eq!(
        (status, code),
        (StatusCode::BAD_REQUEST, "invalid_workspace")
    );
    assert_eq!(message, sentence);

    // A page tells a request that is itself too large by the same status.
    let mut larger = document.clone();
    larger["draft"] = "z".repeat(8000).into();
    let larger = put(next(&larger)).await;
    assert_eq!(larger.status(), StatusCode::PAYLOAD_TOO_LARGE);

    document["sessions"].as_array_mut().unwrap().remove(0);
    assert_eq!(put(next(&document)).await.status(), StatusCode::OK);
    assert_bounded_eq!(fixture.read(NEW_OBJECT)["document"], document);
}
