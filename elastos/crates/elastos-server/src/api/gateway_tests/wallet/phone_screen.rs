//! Home's service for the WalletConnect screen that Home draws.
use super::*;
use crate::api::home_door::{self, App, HomeCall, HostedHome, ServiceCall, ServiceStep, Services};
use elastos_compute::providers::screen::words::{Kind, Service};

const APP: &str = WALLET_WALLETCONNECT_CAPSULE_ID;

struct Screen {
    world: World,
    run: String,
    wallet: String,
    context: HomeLaunchTokenContext,
    services: Arc<dyn Services>,
    _door: HostedHome,
}

fn hash_of(payload: &Value) -> String {
    format!(
        "0x{:x}",
        Sha256::digest(serde_json::to_vec(payload).unwrap())
    )
}

impl Screen {
    async fn new() -> Self {
        let mut world = World::new().await;
        let dir = world.f.data.path().to_path_buf();
        write_test_capsule_manifest(&dir, APP);
        write_test_capsule_manifest(&dir, WALLET_CAPSULE_ID);
        let context = runtime_wallet_authority_for_app_token(&dir, APP, &world.f.connector)
            .home_launch_context();
        let registry = world.f.state.provider_registry.clone().unwrap();
        let _door = home_door::host(&dir, registry);
        world.f.app =
            gateway_router_with_api_url(world.f.state.clone(), format!("http://{}", world.f.addr));
        let services = home_door::services_of(&dir).unwrap();
        let run = gateway_home_token::uuid_like_token();
        let wallet = gateway_home_token::uuid_like_token();
        home_door::record_release_launch(&dir, &run, APP, &context);
        home_door::record_release_launch(&dir, &wallet, WALLET_CAPSULE_ID, &context);
        assert!(home_door::opened_by(&dir, &run, &world.principal));
        assert!(home_door::opened_by(&dir, &wallet, &world.principal));
        // The window of the screen speaks to Home, and Home keeps its address.
        let view = format!("/api/apps/{APP}/screen/view?run={run}");
        let (status, said) = world.f.route(&world.f.connector, &view, None).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{said}");
        Self {
            world,
            run,
            wallet,
            context,
            services,
            _door,
        }
    }

    fn call(
        step: ServiceStep,
        operation: &str,
        params: Value,
        consent: Option<Value>,
    ) -> ServiceCall {
        ServiceCall {
            step,
            service: Service::Wallet,
            operation: operation.into(),
            params,
            consent,
            sign_in: None,
        }
    }

    async fn door(&self, run: &str, call: ServiceCall) -> Value {
        let dir = self.world.f.data.path();
        home_door::ask_home_or_own(dir, run, HomeCall::Service(call), || false).await
    }

    async fn direct(&self, app: &str, run: &str, call: ServiceCall) -> Value {
        let app = App::Release(app.into());
        self.services
            .service((&self.context, &app, run), &call, &|| false)
            .await
    }

    async fn ask(&self, operation: &str, params: Value) -> Value {
        let answer = self
            .door(
                &self.run,
                Self::call(ServiceStep::Do, operation, params, None),
            )
            .await;
        assert_eq!(answer["status"], "ok", "{operation}: {answer}");
        let said = answer.to_string();
        assert!(!said.contains("symKey") && !said.contains("wc:"), "{said}");
        answer["data"].clone()
    }

    async fn put_record(&self, record: Value) {
        let mut approvals = self.world.wallet.inner.provider.approvals.lock().await;
        let kept = approvals
            .iter_mut()
            .find(|one| one["request_id"] == record["request_id"])
            .unwrap();
        *kept = record;
    }

    async fn review(&self, id: &str) -> String {
        let call = Self::call(
            ServiceStep::Question,
            "phone-review",
            json!({"request_id": id}),
            None,
        );
        let answer = self.door(&self.run, call).await;
        assert_eq!(answer["status"], "ok", "{answer}");
        let said = answer.to_string();
        assert!(!said.contains(ADDRESS) && !said.contains("hash"), "{said}");
        answer["data"]["passkey"]["wallet_question"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    async fn end_of(&self, id: &str, number: &str) -> Value {
        let consent = Some(json!({"wallet_question": number}));
        let params = json!({"request_id": id});
        self.door(
            &self.run,
            Self::call(ServiceStep::Do, "phone-review", params, consent),
        )
        .await
    }

    async fn page(&self, path: &str, body: Value) -> (StatusCode, Value) {
        let addr = &self.world.f.addr;
        let request = Request::builder()
            .header(HOST, addr.as_str())
            .header("origin", format!("http://{addr}"))
            .header("sec-fetch-site", "same-origin")
            .header("referer", format!("http://{addr}/home/"))
            .method("POST")
            .uri(format!("/api/apps/home/wallet-question{path}"))
            .header("x-elastos-home-token", &self.world.f.home)
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = self.world.f.app.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let text = String::from_utf8_lossy(&bytes);
        let said = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({"text": text}));
        (status, said)
    }

    async fn yes(&self, number: &str) -> (StatusCode, Value) {
        self.page("/answer", json!({"number": number, "yes": true}))
            .await
    }

    async fn payment(&self, id: &str) {
        self.world
            .payment(id, |request| {
                request["payload"]["transaction_type"] = json!("eip155_legacy");
                request["payload_hash"] = json!(hash_of(&request["payload"]));
            })
            .await;
    }

    async fn picture(&self, app: &str, run: &str, name: &str) -> (StatusCode, Vec<u8>) {
        let dir = self.world.f.data.path();
        let token =
            issue_home_projection_launch_token_with_context(dir, app, app, &self.context).unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(HOST, "localhost:61180".parse().unwrap());
        headers.insert("origin", "null".parse().unwrap());
        headers.insert("x-elastos-home-token", token.parse().unwrap());
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        query.append_pair("run", run).append_pair("home", name);
        let query = query.finish();
        let state = &self.world.f.state;
        let answer =
            crate::api::gateway::gateway_screen::home_picture(state, &headers, app, &query).await;
        let status = answer.status();
        let bytes = axum::body::to_bytes(answer.into_body(), 1 << 20)
            .await
            .unwrap();
        (status, bytes.to_vec())
    }
}

#[tokio::test]
async fn the_screen_connects_with_a_picture_and_never_sees_the_code() {
    let screen = Screen::new().await;
    let off = screen.ask("phone-state", json!({})).await;
    assert_eq!(
        off,
        json!({"error": "walletconnect_internet_off", "permission": "ask"})
    );
    screen.world.f.allow().await;

    let nothing = screen.ask("phone-state", json!({})).await;
    assert_eq!(nothing["schema"], "elastos.wallet.phone/v1");
    assert_eq!(nothing["stage"], "none");
    assert!(nothing["code_id"].is_null());
    assert!(!screen.world.file().exists(), "a poll changes nothing");

    let first = screen.ask("phone-connect", json!({})).await;
    assert_eq!(first["stage"], "code");
    assert!(first.get("code").is_none());
    let id = first["code_id"].as_str().unwrap().to_owned();
    let name = first["picture"].as_str().unwrap().to_owned();
    assert!(name.starts_with("walletconnect/"));
    let again = screen.ask("phone-state", json!({})).await;
    assert_eq!(again["code_id"], id.as_str());
    assert!(again.get("picture").is_none());

    let (status, png) = screen.picture(APP, &screen.run, &name).await;
    assert_eq!(status, StatusCode::OK);
    assert!(png.starts_with(b"\x89PNG"));
    let dir = screen.world.f.data.path();
    home_door::record_release_launch(dir, "run:second", APP, &screen.context);
    assert_eq!(
        screen.picture(APP, "run:second", &name).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        screen
            .picture(WALLET_CAPSULE_ID, &screen.run, &name)
            .await
            .0,
        StatusCode::NOT_FOUND
    );

    let second = screen.ask("phone-connect", json!({})).await;
    assert_ne!(second["code_id"], id.as_str());
    assert_eq!(
        screen.picture(APP, &screen.run, &name).await.0,
        StatusCode::NOT_FOUND
    );
    let newer = second["picture"].as_str().unwrap().to_owned();
    assert_eq!(
        screen.picture(APP, &screen.run, &newer).await.0,
        StatusCode::OK
    );

    let ended = screen.ask("phone-disconnect", json!({})).await;
    assert_eq!(ended["stage"], "none");
    assert_eq!(
        screen.picture(APP, &screen.run, &newer).await.0,
        StatusCode::NOT_FOUND
    );

    screen.world.pair().await;
    let linked = screen
        .ask("phone-link", json!({"address": ADDRESS, "chain_id": 20}))
        .await;
    assert_eq!(linked["asked"][0]["kind"], "link", "{linked}");
    let refused = screen.ask("phone-connect", json!({})).await;
    assert_eq!(refused, json!({"code": "phone_connected_already"}));
}

#[tokio::test]
async fn every_phone_operation_has_its_one_way() {
    let screen = Screen::new().await;
    screen.world.f.allow().await;
    let operations = elastos_compute::providers::screen::words::operations(Service::Wallet);
    let phone: Vec<_> = operations
        .iter()
        .filter(|(name, _)| name.starts_with("phone-"))
        .collect();
    assert_eq!(phone.len(), 6);
    for (name, kind) in phone {
        let step = match kind {
            Kind::HomeAsks => ServiceStep::Question,
            _ => ServiceStep::Do,
        };
        let call = Screen::call(step, name, json!({"unknown": 1}), None);
        let answer = screen.door(&screen.run, call).await;
        assert_eq!(answer["code"], "invalid", "{name}: {answer}");
    }
    let unasked = Screen::call(
        ServiceStep::Do,
        "phone-review",
        json!({"request_id": "r"}),
        None,
    );
    assert_eq!(screen.door(&screen.run, unasked).await["code"], "denied");
}

#[tokio::test]
async fn another_app_is_refused_the_phone() {
    let screen = Screen::new().await;
    screen.world.f.allow().await;
    let state = || Screen::call(ServiceStep::Do, "phone-state", json!({}), None);
    assert_eq!(screen.door(&screen.wallet, state()).await["code"], "denied");
    let direct = screen
        .direct(WALLET_CAPSULE_ID, &screen.wallet, state())
        .await;
    assert_eq!(direct["code"], "denied", "{direct}");
    let other = screen.direct("kit", &screen.run, state()).await;
    assert_eq!(other["code"], "denied", "{other}");
    // Wallet's own operations stay with Wallet.
    let read = || Screen::call(ServiceStep::Do, "read", json!({}), None);
    assert_eq!(screen.door(&screen.run, read()).await["code"], "denied");
    let direct = screen.direct(APP, &screen.run, read()).await;
    assert_eq!(direct["code"], "denied", "{direct}");
    let key = Screen::call(ServiceStep::Question, "import-key", json!({}), None);
    assert_eq!(screen.direct(APP, &screen.run, key).await["code"], "denied");
}

#[tokio::test]
async fn an_old_launch_is_refused_the_phone() {
    let screen = Screen::new().await;
    screen.world.f.allow().await;
    screen.world.pair().await;
    screen.payment("r1").await;
    let number = screen.review("r1").await;
    home_door::launch_ended(&screen.run);
    let state = Screen::call(ServiceStep::Do, "phone-state", json!({}), None);
    let direct = screen.direct(APP, &screen.run, state).await;
    assert_eq!(direct["code"], "denied", "{direct}");
    let (status, _) = screen.yes(&number).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(screen.world.record("r1").await["status"], "pending");
}

#[tokio::test]
async fn a_request_is_answered_once() {
    let screen = Screen::new().await;
    screen.world.f.allow().await;
    let phone = screen.world.pair().await;
    screen.payment("r1").await;
    let number = screen.review("r1").await;
    let (status, shown) = screen.page("", json!({"number": number})).await;
    assert_eq!(status, StatusCode::OK, "{shown}");
    let parts = shown["parts"].to_string();
    assert!(parts.contains(ADDRESS), "{parts}");
    assert!(parts.contains(&"22".repeat(20)), "{parts}");
    assert_eq!(screen.world.record("r1").await["status"], "pending");

    let (status, done) = screen.yes(&number).await;
    assert_eq!(status, StatusCode::OK, "{done}");
    screen.world.posted(1108, 1).await;
    assert_eq!(
        screen.world.question(&phone)["params"]["request"]["method"],
        "eth_sendTransaction"
    );
    let (status, _) = screen.yes(&number).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _) = screen
        .page("/answer", json!({"number": number, "yes": false}))
        .await;
    assert_eq!(status, StatusCode::OK);
    // Another request does not get this end.
    assert_eq!(screen.end_of("r2", &number).await["code"], "denied");
    let end = screen.end_of("r1", &number).await;
    assert_eq!(end["data"]["asked"][0]["request_id"], "r1", "{end}");
    assert_eq!(screen.end_of("r1", &number).await["code"], "denied");
    assert_eq!(screen.world.count(1108), 1);
}

#[tokio::test]
async fn a_request_that_changed_is_not_sent() {
    let screen = Screen::new().await;
    screen.world.f.allow().await;
    screen.world.pair().await;
    screen.payment("r1").await;
    let shown = screen.world.record("r1").await;
    for change in 0..2 {
        let number = screen.review("r1").await;
        let mut changed = shown.clone();
        if change == 0 {
            changed["payload"]["value"] = json!("0x2");
            changed["payload_hash"] = json!(hash_of(&changed["payload"]));
        } else {
            // Who asks is part of what was shown.
            changed["requested_by_actor"] = json!("inbox");
        }
        screen.put_record(changed).await;
        let (status, _) = screen.yes(&number).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(screen.end_of("r1", &number).await["code"], "conflict");
        assert_eq!(screen.world.record("r1").await["status"], "pending");
        assert_eq!(screen.world.count(1108), 0);
        screen.put_record(shown.clone()).await;
    }
}

#[tokio::test]
async fn a_connection_that_ended_gets_no_request() {
    let screen = Screen::new().await;
    screen.world.f.allow().await;
    screen.world.pair().await;
    screen.payment("r1").await;
    let number = screen.review("r1").await;
    screen.ask("phone-disconnect", json!({})).await;
    screen.world.pair().await;
    let (status, _) = screen.yes(&number).await;
    assert_eq!(status, StatusCode::CONFLICT);
    let end = screen.end_of("r1", &number).await;
    assert_eq!(end["data"], json!({"code": "phone_not_connected"}), "{end}");
    assert_eq!(screen.world.record("r1").await["status"], "pending");
    assert_eq!(screen.world.count(1108), 0);
}

#[tokio::test]
async fn only_words_that_were_shown_reach_the_phone() {
    let screen = Screen::new().await;
    screen.world.f.allow().await;
    let phone = screen.world.pair().await;
    let words = |id: &'static str, message: String| {
        screen.world.payment(id, move |request| {
            request["intent"] = json!("browser_personal_sign");
            request["payload"] =
                json!({"method": "personal_sign", "address": ADDRESS, "message": message});
            request["payload_hash"] = json!(hash_of(&request["payload"]));
        })
    };
    // The stand-in Wallet hands over other words than these.
    words("r1", "Something else".into()).await;
    let number = screen.review("r1").await;
    screen.yes(&number).await;
    let end = screen.end_of("r1", &number).await;
    assert_eq!(end["data"], json!({"code": "phone_not_asked"}), "{end}");
    assert_eq!(screen.world.count(1108), 0);

    words("r2", "ElastOS Wallet Approval\n\nRequest: r2".into()).await;
    let number = screen.review("r2").await;
    screen.yes(&number).await;
    screen.world.posted(1108, 1).await;
    assert_eq!(
        screen.world.question(&phone)["params"]["request"]["method"],
        "personal_sign"
    );
}

fn draw_connector(dir: &FsPath) -> PathBuf {
    let capsule = dir.join("capsules").join(APP);
    let manifest = json!({"name": APP, "execution": "component",
        "entrypoint": "wallet-walletconnect.component.wasm",
        "wit_interfaces": {"elastos:ui@0.3": "pin"}});
    std::fs::write(capsule.join("capsule.json"), manifest.to_string()).unwrap();
    capsule.join("wallet-walletconnect.component.wasm")
}

#[test]
fn the_sealed_connector_needs_its_config_and_no_sdk() {
    let dir = tempfile::tempdir().unwrap();
    seed_walletconnect_connector_config(dir.path());
    std::fs::remove_file(dir.path().join(WALLETCONNECT_SDK_PATH)).unwrap();
    let ready = || ensure_wallet_connector_configured(dir.path(), APP).is_ok();
    assert!(!ready());
    let component = draw_connector(dir.path());
    assert!(!ready());
    std::fs::write(component, b"\0asm").unwrap();
    assert!(ready());
    std::fs::remove_file(dir.path().join(WALLETCONNECT_CONFIG_PATH)).unwrap();
    assert!(!ready());
}

#[tokio::test]
async fn the_sealed_connector_has_no_page_route() {
    let world = World::new().await;
    world.f.allow().await;
    world.payment("r1", |_| {}).await;
    assert_eq!(world.call("GET", "", None).await.0, StatusCode::OK);
    let f = &world.f;
    let listed = "/api/apps/wallet-walletconnect/wallet/approvals";
    assert_eq!(f.route(&f.connector, listed, None).await.0, StatusCode::OK);
    std::fs::write(draw_connector(world.f.data.path()), b"\0asm").unwrap();
    assert_ne!(f.route(&f.connector, listed, None).await.0, StatusCode::OK);
    let approve = format!("{listed}/r1/approve");
    let (status, said) = f.route(&f.connector, &approve, Some(json!({}))).await;
    assert_ne!(status, StatusCode::OK, "{said}");
    let (status, said) = world.call("POST", "", None).await;
    assert_ne!(status, StatusCode::OK, "{said}");
    assert!(said.get("code").is_none());
    assert_ne!(world.yes_to("r1").await.0, StatusCode::OK);
    assert_eq!(world.record("r1").await["status"], "pending");
}

impl Screen {
    async fn permission(&self) -> (String, Value) {
        let call = Screen::call(ServiceStep::Question, "phone-permission", json!({}), None);
        let answer = self.door(&self.run, call).await;
        assert_eq!(answer["status"], "ok", "{answer}");
        let said = answer.to_string();
        assert!(!said.contains("walletconnect.internet"), "{said}");
        let number = answer["data"]["passkey"]["wallet_question"]
            .as_str()
            .unwrap()
            .to_owned();
        let (status, shown) = self.page("", json!({"number": number})).await;
        assert_eq!(status, StatusCode::OK, "{shown}");
        let inbox = shown["app_token"].as_str().unwrap();
        assert!(!inbox.is_empty() && !said.contains(inbox), "{said}");
        (number, shown)
    }

    fn proof(&self, launch: &str, shown: &Value) -> String {
        gateway_passkey_step_up::issue_passkey_step_up_token_for_test(
            self.world.f.data.path(),
            launch,
            INBOX_CAPSULE_ID,
            shown["passkey"]["operation"].as_str().unwrap(),
            &shown["passkey"]["request"],
        )
        .unwrap()
    }

    async fn yes_with(&self, number: &str, proof: &str) -> (StatusCode, Value) {
        let body = json!({"number": number, "yes": true, "step_up_token": proof});
        self.page("/answer", body).await
    }

    async fn end_of_permission(&self, number: &str) -> Value {
        let consent = Some(json!({"wallet_question": number}));
        let call = Screen::call(ServiceStep::Do, "phone-permission", json!({}), consent);
        self.door(&self.run, call).await
    }

    fn allowed(&self) -> bool {
        gateway_walletconnect::is_allowed(self.world.f.data.path())
    }
}

#[tokio::test]
async fn home_asks_for_the_permission_of_the_screen() {
    let screen = Screen::new().await;
    let (number, shown) = screen.permission().await;
    assert_eq!(shown["title"], "Allow WalletConnect to connect wallets?");
    assert_eq!(shown["yes"], "Allow");
    assert_eq!(shown["passkey"]["operation"], gateway_walletconnect::GRANT);
    let parts = shown["parts"].to_string().to_lowercase();
    for word in ["internet", "network", "carrier", "did:"] {
        assert!(!parts.contains(word), "{parts}");
    }
    assert!(!screen.allowed(), "asking changes nothing");

    let inbox = shown["app_token"].as_str().unwrap();
    // Home's page can begin this passkey step with what it was given.
    let state = &screen.world.f.state;
    let launch =
        require_carried_home_launch_token(&state.data_dir, inbox, &[INBOX_CAPSULE_ID]).unwrap();
    gateway_passkey_step_up::require_hosted_step_up_launch(&screen.context, &launch).unwrap();
    let step = gateway_walletconnect::step_up_request(state, &launch, gateway_walletconnect::GRANT);
    assert_eq!(step.await.unwrap(), shown["passkey"]["request"]);
    let proof = screen.proof(inbox, &shown);
    let (status, done) = screen.yes_with(&number, &proof).await;
    assert_eq!(status, StatusCode::OK, "{done}");
    assert!(screen.allowed());
    assert_eq!(screen.end_of("r1", &number).await["code"], "denied");
    let end = screen.end_of_permission(&number).await;
    assert_eq!(end["data"]["stage"], "none", "{end}");
    assert_eq!(screen.end_of_permission(&number).await["code"], "denied");

    // What is allowed already is not asked for again.
    let again = Screen::call(ServiceStep::Question, "phone-permission", json!({}), None);
    assert_eq!(screen.door(&screen.run, again).await["code"], "conflict");
}

#[tokio::test]
async fn the_permission_needs_the_passkey_of_its_question() {
    let screen = Screen::new().await;
    let unasked = Screen::call(ServiceStep::Do, "phone-permission", json!({}), None);
    assert_eq!(screen.door(&screen.run, unasked).await["code"], "denied");

    let (number, _) = screen.permission().await;
    assert_eq!(screen.end_of_permission(&number).await["code"], "denied");
    let (status, _) = screen.yes(&number).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(screen.end_of_permission(&number).await["code"], "denied");

    let (number, mut shown) = screen.permission().await;
    let inbox = shown["app_token"].as_str().unwrap().to_owned();
    shown["passkey"]["operation"] = json!(gateway_walletconnect::REVOKE);
    let other = screen.proof(&inbox, &shown);
    let (status, _) = screen.yes_with(&number, &other).await;
    assert_ne!(status, StatusCode::OK);
    assert_eq!(screen.end_of_permission(&number).await["status"], "error");

    let (number, _) = screen.permission().await;
    let no = json!({"number": number, "yes": false});
    assert_eq!(screen.page("/answer", no).await.0, StatusCode::OK);
    assert_eq!(screen.end_of_permission(&number).await["code"], "denied");

    let (number, shown) = screen.permission().await;
    let proof = screen.proof(shown["app_token"].as_str().unwrap(), &shown);
    let path = screen
        .world
        .f
        .data
        .path()
        .join("ElastOS/SystemServices/WalletConnect/internet.json");
    let mut consent: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    consent["id"] = json!("another");
    std::fs::write(&path, consent.to_string()).unwrap();
    let (status, _) = screen.yes_with(&number, &proof).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(screen.end_of_permission(&number).await["code"], "conflict");
    assert!(!screen.allowed());
}

#[tokio::test]
async fn the_screen_says_who_can_allow_walletconnect() {
    let screen = Screen::new().await;
    let dir = screen.world.f.data.path();
    let guest = passkey_authority_with_name_role_credential(
        dir,
        Some("screen-guest"),
        crate::auth::RuntimePrincipalRole::Guest,
        "screen-guest-credential",
    );
    let token = projection_launch_token_for_authority_context(dir, APP, &guest);
    let context = runtime_wallet_authority_for_app_token(dir, APP, &token).home_launch_context();
    home_door::record_release_launch(dir, "run:guest", APP, &context);
    let app = App::Release(APP.into());
    let as_guest = |call: ServiceCall| {
        let (services, context, app) = (&screen.services, &context, &app);
        async move {
            services
                .service((context, app, "run:guest"), &call, &|| false)
                .await
        }
    };
    let state = Screen::call(ServiceStep::Do, "phone-state", json!({}), None);
    let off = as_guest(state).await;
    assert_eq!(off["data"]["permission"], "admin", "{off}");
    let ask = Screen::call(ServiceStep::Question, "phone-permission", json!({}), None);
    assert_eq!(as_guest(ask).await["code"], "denied");
    let path = dir.join("ElastOS/SystemServices/WalletConnect/internet.json");
    assert!(!path.exists());

    screen.world.f.allow().await;
    let mut consent: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    consent["status"] = json!("revoked");
    consent["cleanup_pending"] = json!(true);
    std::fs::write(&path, consent.to_string()).unwrap();
    let off = screen.ask("phone-state", json!({})).await;
    assert_eq!(off["permission"], "cleanup", "{off}");
    let ask = Screen::call(ServiceStep::Question, "phone-permission", json!({}), None);
    assert_eq!(screen.door(&screen.run, ask).await["code"], "conflict");
}

const VISITOR: &str = "Guests cannot save on this Home.";

impl Screen {
    /// The same Home with the screen of a guest, whose phone is connected.
    async fn of_a_guest() -> Self {
        let mut screen = Self::new().await;
        screen.world.f.allow().await;
        let dir = screen.world.f.data.path().to_path_buf();
        let guest = passkey_authority_with_name_role_credential(
            &dir,
            Some("screen-visitor"),
            crate::auth::RuntimePrincipalRole::Guest,
            "screen-visitor-credential",
        );
        crate::auth::store_test_principal_root_protection(&dir, &guest.principal_id);
        let token = projection_launch_token_for_authority_context(&dir, APP, &guest);
        screen.context =
            runtime_wallet_authority_for_app_token(&dir, APP, &token).home_launch_context();
        screen.run = gateway_home_token::uuid_like_token();
        home_door::record_release_launch(&dir, &screen.run, APP, &screen.context);
        screen.world.f.connector = token;
        screen.world.f.home = guest.home_token;
        screen.world.principal = guest.principal_id;
        let view = format!("/api/apps/{APP}/screen/view?run={}", screen.run);
        let (status, said) = screen
            .world
            .f
            .route(&screen.world.f.connector, &view, None)
            .await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{said}");
        screen.world.pair().await;
        screen
    }
}

/// What a visitor would leave behind is refused here as in Wallet.
#[tokio::test]
async fn a_visitor_reads_the_phone_and_changes_nothing() {
    let screen = Screen::of_a_guest().await;
    crate::host_trust::seed_for_test(screen.world.f.data.path(), true);
    let read = screen.ask("phone-state", json!({})).await;
    assert_eq!(read["stage"], "connected", "{read}");
    let operations = elastos_compute::providers::screen::words::operations(Service::Wallet);
    let mut tried = 0;
    for (name, kind) in operations {
        if !name.starts_with("phone-") || *kind == Kind::Read {
            continue;
        }
        let step = match kind {
            Kind::HomeAsks => ServiceStep::Question,
            _ => ServiceStep::Do,
        };
        let answer = screen
            .door(&screen.run, Screen::call(step, name, json!({}), None))
            .await;
        assert_eq!(answer["code"], "denied", "{name}: {answer}");
        assert_eq!(answer["message"], VISITOR, "{name}: {answer}");
        tried += 1;
    }
    assert_eq!(tried, 5);
}

#[tokio::test]
async fn the_yes_of_a_visitor_sends_nothing_to_the_phone() {
    use elastos_compute::providers::screen::words::Why;
    let screen = Screen::of_a_guest().await;
    screen.payment("r1").await;
    // A question that stood before this Home was run for visitors.
    let number = screen.review("r1").await;
    crate::host_trust::seed_for_test(screen.world.f.data.path(), true);
    let (status, said) = screen.yes(&number).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{said}");
    assert_eq!(said["error"], VISITOR);
    // Behind the route, the yes itself is refused too.
    let state = &screen.world.f.state;
    let settled = gateway_walletconnect::phone::service::yes(state, &screen.context, &number, "");
    let settled = settled.await.unwrap().unwrap_err();
    assert_eq!(settled.why, Why::Denied);
    assert_eq!(settled.said, VISITOR);
    assert_eq!(screen.world.record("r1").await["status"], "pending");
    assert_eq!(screen.world.count(1108), 0);
}

/// Nobody said no to a review that ran out of time, and the phone was not asked.
/// Falsifier: forget a question that ran out, and the screen hears of a no.
#[tokio::test]
async fn a_review_that_ran_out_of_time_is_not_a_no() {
    let screen = Screen::new().await;
    screen.world.f.allow().await;
    screen.world.pair().await;
    screen.payment("r1").await;
    let number = screen.review("r1").await;
    let past = std::time::Duration::from_secs(301);
    gateway_walletconnect::phone::service::age_for_test(&number, past);
    assert_eq!(screen.yes(&number).await.0, StatusCode::NOT_FOUND);
    let end = screen.end_of("r1", &number).await;
    assert_eq!(end["code"], "not_found", "{end}");
    assert_eq!(screen.world.record("r1").await["status"], "pending");
    assert_eq!(screen.world.count(1108), 0);
}

#[tokio::test]
async fn only_so_many_ends_wait_for_one_person() {
    let screen = Screen::new().await;
    screen.world.f.allow().await;
    screen.world.pair().await;
    screen.payment("r1").await;
    let mut numbers = Vec::new();
    for _ in 0..101 {
        let number = screen.review("r1").await;
        let no = json!({"number": number, "yes": false});
        assert_eq!(screen.page("/answer", no).await.0, StatusCode::OK);
        numbers.push(number);
    }
    let oldest = screen.end_of("r1", &numbers[0]).await;
    assert_eq!(oldest["code"], "timeout", "{oldest}");
    for number in &numbers[1..] {
        let end = screen.end_of("r1", number).await;
        assert_eq!(end["code"], "denied", "{end}");
    }
}
