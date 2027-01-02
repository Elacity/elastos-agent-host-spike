//! Browser's sealed app asks Home for the service `browser`. A stand-in for the
//! Engine holds tabs, downloads and the wishes of websites; everything between
//! the app and the Engine is Home's own.

use super::super::gateway_browser::gateway_browser_remote;
use super::super::gateway_browser_app::{answer, changes, display, ended, note_home_address};
use super::*;
use crate::api::gateway::gateway_home_token::HomeLaunchTokenContext;
use crate::api::home_door::{self, HomeCall, ServiceCall, ServiceStep};
use base64::Engine as _;
use elastos_compute::providers::screen::words::{operations, Refused, Service, Why};
use elastos_runtime::provider::{ProviderCarrierInvoker, ProviderCarrierRoute, ProviderInvocation};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;

/// The Engine as the app can meet it.
#[derive(Default)]
struct Engine {
    /// An Engine from before tabs.
    old: bool,
    page: Mutex<String>,
    tabs: Mutex<Vec<(String, String)>>,
    front: AtomicUsize,
    made: AtomicUsize,
    asked: Mutex<Vec<Value>>,
    launches: AtomicUsize,
    closes: AtomicUsize,
    broken: AtomicBool,
    refuses_addresses: AtomicBool,
    /// What each tab asks for, as the Engine keeps it.
    choosers: Mutex<std::collections::BTreeMap<String, Value>>,
    requests: AtomicUsize,
    question: Mutex<Value>,
    notice: Mutex<Value>,
    generation: AtomicUsize,
    /// The stored data that each launch got.
    profiles: Mutex<Vec<Value>>,
    /// A launch waits until the test lets it go on.
    slow: AtomicBool,
    /// What Home asks of the tabs waits for the test too.
    slow_tabs: AtomicBool,
    /// The Engine switches its tabs on, and its answer is lost.
    loses_tabs: AtomicBool,
    /// An address is taken, and its page has not come yet.
    slow_pages: AtomicBool,
    /// A look at the page has its answer, which waits for the test.
    slow_looks: AtomicBool,
    /// The Engine's answer about a file waits for the test too.
    slow_files: AtomicBool,
    /// How many of these have waited.
    waited: AtomicUsize,
    /// The next launch ends with this error.
    fails_start: Mutex<Option<&'static str>>,
    fail_first_close: AtomicBool,
    hold_close: AtomicBool,
    go_on: tokio::sync::Notify,
}

const GENERATIONS: [&str; 3] = [
    "display:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    "display:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
    "display:cccccccccccccccccccccccccccccccc",
];

impl Engine {
    /// The Engine names each request once and keeps the address that asked.
    fn asks_for_a_file(&self, tab: &str) -> String {
        let tabs = self.tabs.lock().unwrap();
        let (_, address) = tabs.iter().find(|(id, _)| id == tab).unwrap();
        let count = self.requests.fetch_add(1, Ordering::SeqCst) + 1;
        let request = format!("file-chooser:{count}");
        let asks = json!({
            "pending": true, "request_id": request, "multiple": false, "address": address,
        });
        self.choosers.lock().unwrap().insert(tab.into(), asks);
        request
    }

    /// Only the request of the tab in front has an answer.
    fn answers_a_file(&self, request: &Value) -> bool {
        let front = self.front.load(Ordering::SeqCst);
        let tab = self.tabs.lock().unwrap()[front].0.clone();
        let mut choosers = self.choosers.lock().unwrap();
        let asked = choosers
            .get(&tab)
            .is_some_and(|it| it["request_id"] == *request);
        if asked {
            choosers.remove(&tab);
        }
        asked
    }

    fn page(&self, id: &str) -> Value {
        let tabs = self.tabs.lock().unwrap();
        let front = self.front.load(Ordering::SeqCst);
        let mut page = json!({
            "schema": "elastos.browser.input-result/v1", "page_id": id, "accepted": true, "direct_network": false,
            "actual_url": tabs.get(front).map(|(_, url)| url.clone()), "title": "A page",
            "can_go_back": false, "can_go_forward": false,
            "file_chooser": tabs.get(front).and_then(|(id, _)| self.choosers.lock().unwrap().get(id).cloned())
                .unwrap_or_else(|| json!({ "pending": false, "request_id": null })),
            "page_question": self.question.lock().unwrap().clone(),
            "wallet_notice": {
                "schema": "elastos.browser.wallet-notice/v1", "id": "w1", "about": "chain",
                "site": "ela.city", "chain": "eip155:1", "other": "private",
            },
        });
        if !self.old {
            let list: Vec<_> = tabs
                .iter()
                .map(|(id, url)| {
                    json!({
                        "id": id, "url": url, "title": url, "failed": false,
                        "loading": self.slow_pages.load(Ordering::SeqCst),
                    })
                })
                .collect();
            page["tabs"] = json!({
                "schema": "elastos.browser.tabs/v1", "front": tabs.get(front).map(|(id, _)| id.clone()), "tabs": list,
                "downloads": [{ "id": "download:1", "name": "Invoice.pdf", "size": 6, "got": 6, "state": "ready" }],
                "notice": self.notice.lock().unwrap().clone(),
            });
        }
        page
    }

    fn hands(&self, id: &str, event: &Value) -> Value {
        self.asked.lock().unwrap().push(event.clone());
        if event["type"] == "page_answer" {
            *self.question.lock().unwrap() = Value::Null;
        }
        let refused = |code: &str| {
            json!({
                "schema": "elastos.browser.input-result/v1", "page_id": id, "accepted": false, "direct_network": false,
                "code": code, "reason": "This tab is closed",
            })
        };
        if event["command"] == "refuse_file" && !self.answers_a_file(&event["request_id"]) {
            return refused("file_request_gone");
        }
        if event["type"] == "file_part" {
            if self.old {
                return refused("");
            }
            let end = event["from"].as_u64().unwrap() + part_of(event).len() as u64;
            if event["size"] == end {
                assert!(self.answers_a_file(&event["request_id"]));
            }
        }
        if event["type"] == "tabs" {
            if self.old {
                return refused("");
            }
            let mut tabs = self.tabs.lock().unwrap();
            let at = tabs.iter().position(|(id, _)| event["tab"] == **id);
            match event["command"].as_str().unwrap() {
                "on" => {}
                "seen" => *self.notice.lock().unwrap() = Value::Null,
                "new" => {
                    let id = format!("tab:{}", self.made.fetch_add(1, Ordering::SeqCst) + 2);
                    tabs.push((id.clone(), event["url"].as_str().unwrap_or("").into()));
                    self.front.store(tabs.len() - 1, Ordering::SeqCst);
                    drop(tabs);
                    let mut page = self.page_with_tabs(&json!({ "tab": id }));
                    page["page_id"] = json!(id);
                    return page;
                }
                "show" | "close" if at.is_none() => return refused("tab_gone"),
                "show" => self.front.store(at.unwrap(), Ordering::SeqCst),
                "close" => {
                    tabs.remove(at.unwrap());
                    self.front.store(0, Ordering::SeqCst);
                }
                "navigate" if event["tab"].is_string() && at.is_none() => {
                    return refused("tab_gone")
                }
                "navigate" if self.slow_pages.load(Ordering::SeqCst) => {}
                "navigate" => {
                    let front = self.front.load(Ordering::SeqCst);
                    tabs[front].1 = event["url"].as_str().unwrap().into();
                }
                _ => {}
            }
        }
        if event["type"] == "browser_command" && event["command"] == "navigate" {
            self.tabs.lock().unwrap()[0].1 = event["url"].as_str().unwrap().into();
        }
        if event["type"] == "download" && event["command"] == "read" {
            return self.page_with_tabs(
                &json!({ "download": { "from": 0, "size": 6, "part": "aW52b2lj" } }),
            );
        }
        if event["type"] == "resize" {
            return self
                .page_with_tabs(&json!({ "width": event["width"], "height": event["height"] }));
        }
        self.page(id)
    }

    async fn waits(&self) {
        self.waited.fetch_add(1, Ordering::SeqCst);
        self.go_on.notified().await;
    }

    /// Until so many have waited here.
    async fn until_waited(&self, count: usize) {
        let there = async {
            while self.waited.load(Ordering::SeqCst) < count {
                tokio::time::sleep(Duration::from_millis(20)).await
            }
        };
        tokio::time::timeout(Duration::from_secs(30), there)
            .await
            .expect("Home asks the Engine")
    }

    fn page_with_tabs(&self, more: &Value) -> Value {
        let mut page = self.page("page");
        for (name, value) in more.as_object().unwrap() {
            page[name] = value.clone();
        }
        page
    }

    fn count(&self, kind: &str, command: &str) -> usize {
        let asked = self.asked.lock().unwrap();
        asked
            .iter()
            .filter(|event| {
                event["type"] == kind && (command.is_empty() || event["command"] == command)
            })
            .count()
    }
}

fn part_of(event: &Value) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD
        .decode(event["content_base64"].as_str().unwrap())
        .unwrap()
}

/// The same Engine at another Home, which takes messages of at most 256 KiB.
struct Elsewhere(Arc<Engine>);

#[async_trait::async_trait]
impl ProviderCarrierInvoker for Elsewhere {
    async fn invoke_carrier_provider(
        &self,
        _: &ProviderCarrierRoute,
        _: &ProviderInvocation,
        request: Value,
    ) -> Result<Value, ProviderError> {
        if request.to_string().len() > 256 * 1024 {
            return Err(ProviderError::Provider(
                "Engine execution envelope invalid".into(),
            ));
        }
        EngineProvider(self.0.clone()).send_raw(&request).await
    }
}

struct EngineProvider(Arc<Engine>);

#[async_trait::async_trait]
impl Provider for EngineProvider {
    async fn handle(&self, request: ResourceRequest) -> Result<ResourceResponse, ProviderError> {
        MockBrowserEngineProvider.handle(request).await
    }

    fn schemes(&self) -> Vec<&'static str> {
        MockBrowserEngineProvider.schemes()
    }

    fn name(&self) -> &'static str {
        MockBrowserEngineProvider.name()
    }

    async fn send_raw(&self, request: &Value) -> Result<Value, ProviderError> {
        let engine = &self.0;
        let id = request["page_id"].as_str().unwrap_or_default().to_string();
        let ok = |data: Value| Ok(json!({ "status": "ok", "data": data }));
        match request["op"].as_str().unwrap_or_default() {
            "launch" => {
                engine.launches.fetch_add(1, Ordering::SeqCst);
                let profile = request["profile"].clone();
                engine.profiles.lock().unwrap().push(profile);
                if engine.slow.load(Ordering::SeqCst) {
                    engine.go_on.notified().await;
                }
                if let Some(message) = engine.fails_start.lock().unwrap().take() {
                    return Ok(
                        json!({ "status": "error", "code": "provider_error", "message": message }),
                    );
                }
                *engine.tabs.lock().unwrap() =
                    vec![("tab:1".into(), request["url"].as_str().unwrap().into())];
                engine.front.store(0, Ordering::SeqCst);
                let mut answer = MockBrowserEngineProvider.send_raw(request).await?;
                *engine.page.lock().unwrap() = text_of(&answer["data"]["page_id"]);
                let display = &mut answer["data"]["display_session"];
                if display.is_object() {
                    display["display_generation"] = json!(GENERATIONS[0]);
                }
                Ok(answer)
            }
            "page_status" if engine.broken.load(Ordering::SeqCst) => Ok(json!({
                "status": "error", "code": "engine_process_unavailable", "message": "the machine is gone",
            })),
            "page_status" => {
                let mut page = engine.page(&id);
                page["schema"] = json!("elastos.browser.page-status/v1");
                if engine.slow_looks.load(Ordering::SeqCst) {
                    engine.waits().await;
                }
                ok(page)
            }
            "input" => {
                let event = &request["event"];
                if engine.slow_tabs.load(Ordering::SeqCst) && event["type"] == "tabs" {
                    engine.waits().await;
                }
                if engine.refuses_addresses.load(Ordering::SeqCst) && event["command"] == "navigate"
                {
                    return Ok(
                        json!({ "status": "error", "code": "x", "message": "navigation failed" }),
                    );
                }
                if event["type"] == "file_upload" && !engine.answers_a_file(&event["request_id"]) {
                    return Ok(json!({
                        "status": "error", "code": "x", "message": "no such file request",
                    }));
                }
                let answer = engine.hands(&id, event);
                if event["command"] == "on" && engine.loses_tabs.swap(false, Ordering::SeqCst) {
                    return Ok(json!({ "status": "error", "code": "x", "message": "too late" }));
                }
                let of_a_file = event["type"] == "file_upload" || event["command"] == "refuse_file";
                if of_a_file && engine.slow_files.load(Ordering::SeqCst) {
                    engine.waits().await;
                }
                ok(answer)
            }
            "webrtc_signal" if request["signal"]["type"] == "display_attach" => {
                let next = engine.generation.fetch_add(1, Ordering::SeqCst) + 1;
                let offer = json!({ "schema": "elastos.browser.webrtc-offer/v1", "type": "offer", "sdp": "v=0\r\n" });
                ok(json!({
                    "schema": "elastos.browser.display-attach-result/v1", "page_id": id,
                    "request_id": request["signal"]["request_id"],
                    "previous_display_generation": request["signal"]["display_generation"],
                    "display_generation": GENERATIONS[next], "initial_offer": offer, "audio_offer": offer,
                }))
            }
            "webrtc_signal" => {
                let mut answer = MockBrowserEngineProvider.send_raw(request).await?;
                answer["data"]["display_generation"] =
                    request["signal"]["display_generation"].clone();
                Ok(answer)
            }
            "close_page" => {
                if engine.fail_first_close.swap(false, Ordering::SeqCst) {
                    return Ok(
                        json!({ "status": "error", "code": "x", "message": "still saving" }),
                    );
                }
                engine.closes.fetch_add(1, Ordering::SeqCst);
                if engine.hold_close.load(Ordering::SeqCst) {
                    engine.go_on.notified().await;
                }
                MockBrowserEngineProvider.send_raw(request).await
            }
            _ => MockBrowserEngineProvider.send_raw(request).await,
        }
    }
}

struct Desk {
    _dir: tempfile::TempDir,
    state: GatewayState,
    context: HomeLaunchTokenContext,
    engine: Arc<Engine>,
    run: String,
}

impl Desk {
    async fn new(allowed: bool, engine: Engine) -> Self {
        let _dir = tempfile::tempdir().unwrap();
        let dir = _dir.path();
        let authority = passkey_authority(dir);
        let context = context_of(dir, &authority);
        let nobody_asked = gateway_browser_route_tests::internet_test_state(dir);
        let mut state = browser_engine_attached_test_state(dir).await;
        if !allowed {
            state.browser_internet = nobody_asked.browser_internet;
            for file in ["browser-internet.json", "browser-internet-token.json"] {
                std::fs::remove_file(dir.join(file)).unwrap();
            }
        }
        let engine = Arc::new(engine);
        let registry = Arc::new(ProviderRegistry::new());
        registry
            .register_sub_provider("net", Arc::new(MockNetProvider))
            .await
            .unwrap();
        let exit = MockAttachedExitProvider {
            relay_ipc_path: None,
            stream_id: mock_attached_stream_id(dir),
        };
        registry
            .register_sub_provider("exit", Arc::new(exit))
            .await
            .unwrap();
        registry
            .register_sub_provider("browser-engine", Arc::new(EngineProvider(engine.clone())))
            .await
            .unwrap();
        state.provider_registry = Some(registry);
        note_home_address(&state.data_dir, "http://127.0.0.1:61180");
        let run = format!("run:{}", uuid_like_token());
        Self {
            _dir,
            state,
            context,
            engine,
            run,
        }
    }

    /// The sign-in of this desk's person, for the pages beside the app.
    fn authority(&self) -> TestPasskeyAuthority {
        TestPasskeyAuthority {
            home_token: String::new(),
            people_token: String::new(),
            system_token: String::new(),
            principal_id: self.context.principal_id().into(),
            proof_binding_id: self.context.proof_binding_id().unwrap().into(),
            session_id: self.context.session_id().into(),
            grant_id: self.context.grant_id().into(),
        }
    }

    fn path(&self) -> &std::path::Path {
        &self.state.data_dir
    }

    async fn ask(&self, operation: &str, params: Value) -> Result<Value, Refused> {
        answer(&self.state, &self.context, &self.run, operation, params).await
    }

    async fn picture(&self, message: Value) -> Result<Value, Refused> {
        let facts = self.ask("state", json!({})).await.unwrap();
        let picture = facts["picture"].as_str().unwrap_or("none").to_string();
        display(&self.state, &self.context, &self.run, &picture, message).await
    }

    /// Waits for Home to say that something changed until `state` is as wanted.
    async fn until(&self, label: &str, wanted: impl Fn(&Value) -> bool) -> Value {
        let mut news = changes();
        let wait = async {
            loop {
                let facts = self.ask("state", json!({})).await.unwrap();
                if wanted(&facts) {
                    return facts;
                }
                while news
                    .recv()
                    .await
                    .is_ok_and(|changed| changed.run != self.run)
                {}
            }
        };
        match tokio::time::timeout(Duration::from_secs(30), wait).await {
            Ok(facts) => facts,
            Err(_) => panic!("{label}: {}", self.ask("state", json!({})).await.unwrap()),
        }
    }

    async fn opened(&self, address: &str) -> Value {
        self.ask("open", json!({ "address": address }))
            .await
            .unwrap();
        self.until("the page", |facts| {
            facts["stage"] == "open"
                && facts["many_tabs"] == !self.engine.old
                && self.engine.count("tabs", "on") > 0
                && facts["tabs"][0]["address"] != ""
        })
        .await
    }

    /// From now on another computer shows the page. Gives the record that says so.
    async fn shown_elsewhere(&self) -> std::path::PathBuf {
        let peer = iroh::SecretKey::from_bytes(&[45; 32]).public();
        let page = self.engine.page.lock().unwrap().clone();
        let binding = gateway_browser_remote::consumer_binding_for_wallet_forward_test(
            self.context.principal_id(),
            &page,
            "sha256:elsewhere",
            &peer,
        );
        let mut record = serde_json::to_value(&binding).unwrap();
        record["grant"] = json!({
            "peer_did": peer.to_string(), "grant_id": "grant:elsewhere", "principal_id": "consumer",
            "operations": ["input", "page_status"],
        });
        let folder = self.path().join("Runtime/BrowserLifecycle/remote-engine");
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("elsewhere.json");
        std::fs::write(&path, record.to_string()).unwrap();
        let registry = self.state.provider_registry.as_ref().unwrap();
        registry
            .set_carrier_invoker(Arc::new(Elsewhere(self.engine.clone())))
            .await;
        path
    }

    async fn over(&self) {
        ended(&self.state.data_dir, &self.run);
        let closes = async {
            while self.engine.closes.load(Ordering::SeqCst) == 0 {
                tokio::time::sleep(Duration::from_millis(20)).await
            }
        };
        tokio::time::timeout(Duration::from_secs(30), closes)
            .await
            .expect("the Engine ends with the run");
    }
}

fn context_of(dir: &std::path::Path, authority: &TestPasskeyAuthority) -> HomeLaunchTokenContext {
    let token = &authority.home_token;
    gateway_home_token::require_carried_home_launch_token(dir, token, &[HOME_CAPSULE_ID])
        .unwrap()
        .context
}

fn text_of(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_string()
}

fn addresses(facts: &Value) -> Vec<&str> {
    facts["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tab| tab["address"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn reopening_waits_for_the_previous_engine_even_when_close_needs_a_retry() {
    let mut desk = Desk::new(true, Engine::default()).await;
    desk.opened("ela.city").await;
    desk.engine.fail_first_close.store(true, Ordering::SeqCst);
    desk.engine.hold_close.store(true, Ordering::SeqCst);
    desk.over().await;
    assert!(!desk.engine.fail_first_close.load(Ordering::SeqCst));
    desk.run = "run:again".into();

    for site in ["first.example", "next.example", "news.example"] {
        desk.ask("open", json!({ "address": site })).await.unwrap();
        // A queued address also says "opening". Only a start in progress counts seconds.
        let facts = desk
            .until("waiting for the previous engine", |facts| {
                assert_eq!(facts["said"], Value::Null, "{facts}");
                assert_eq!(desk.engine.launches.load(Ordering::SeqCst), 1);
                facts["stage"] == "opening"
                    && facts["address"] == format!("https://{site}/")
                    && facts["seconds"].as_u64().is_some_and(|s| s > 0)
            })
            .await;
        assert_eq!(facts["waits_for"], "before", "{facts}");
        if site == "first.example" {
            desk.ask("close", json!({})).await.unwrap();
            let stopped = desk
                .until("the cancelled start", |facts| facts["stage"] == "closed")
                .await;
            assert_eq!(stopped["said"], Value::Null, "{stopped}");
        }
    }
    desk.engine.slow.store(true, Ordering::SeqCst);
    desk.engine.hold_close.store(false, Ordering::SeqCst);
    desk.engine.go_on.notify_one();
    desk.until("the replacement start", |facts| {
        facts["waits_for"] == "browser" && desk.engine.launches.load(Ordering::SeqCst) == 2
    })
    .await;
    desk.engine.slow.store(false, Ordering::SeqCst);
    desk.engine.go_on.notify_one();
    let facts = desk
        .until("the replacement page", |facts| {
            assert_eq!(facts["said"], Value::Null, "{facts}");
            facts["stage"] == "open" && facts["many_tabs"] == true
        })
        .await;
    assert_eq!(addresses(&facts), ["https://news.example/"]);
    assert_eq!(facts["waits_for"], Value::Null, "{facts}");
    assert_eq!(desk.engine.launches.load(Ordering::SeqCst), 2);
    desk.engine.closes.store(0, Ordering::SeqCst);
    desk.over().await;
}

#[tokio::test]
async fn the_app_opens_a_website_in_tabs_and_the_engine_ends_with_the_app() {
    let desk = Desk::new(true, Engine::default()).await;
    let empty = desk.ask("state", json!({})).await.unwrap();
    assert_eq!(
        (&empty["stage"], &empty["permission"]),
        (&json!("closed"), &json!("on"))
    );
    assert_eq!(empty.get("picture"), None);

    let facts = desk.opened("ela.city").await;
    assert_eq!(addresses(&facts), ["https://ela.city/"]);
    assert_eq!(
        (&facts["many_tabs"], &facts["front"]),
        (&json!(true), &json!("tab:1"))
    );
    assert!(facts["picture"].as_str().unwrap().starts_with("browser:"));

    let made = desk
        .ask("new-tab", json!({ "address": "news.example" }))
        .await
        .unwrap();
    let facts = desk.ask("state", json!({})).await.unwrap();
    assert_eq!(
        addresses(&facts),
        ["https://ela.city/", "https://news.example/"]
    );
    assert_eq!(facts["front"], made["tab"]);
    // An open page takes the next address by itself.
    desk.ask("open", json!({ "address": "https://news.example/more" }))
        .await
        .unwrap();
    let facts = desk.ask("state", json!({})).await.unwrap();
    assert_eq!(
        addresses(&facts),
        ["https://ela.city/", "https://news.example/more"]
    );
    assert_eq!(desk.engine.launches.load(Ordering::SeqCst), 1);

    desk.ask("close-tab", json!({ "tab": made["tab"] }))
        .await
        .unwrap();
    assert_eq!(
        addresses(&desk.ask("state", json!({})).await.unwrap()),
        ["https://ela.city/"]
    );
    let gone = desk
        .ask("show-tab", json!({ "tab": made["tab"] }))
        .await
        .unwrap_err();
    assert_eq!(gone.why, Why::NotFound);
    for word in ["back", "forward", "reload", "stop"] {
        desk.ask(word, json!({})).await.unwrap();
        assert_eq!(desk.engine.count("tabs", word), 1, "{word}");
    }
    desk.over().await;
}

/// The Engine is told Home's address and the person, and the app nothing of it.
#[tokio::test]
async fn nothing_of_home_reaches_the_app() {
    let desk = Desk::new(true, Engine::default()).await;
    desk.opened("ela.city").await;
    let connected = desk.picture(json!({ "type": "connect" })).await.unwrap();
    let state = desk.ask("state", json!({})).await.unwrap();
    let choices = desk.ask("choices", json!({})).await.unwrap();
    for (what, answer) in [("state", state), ("choices", choices)] {
        let said = answer.to_string();
        for secret in [
            "page:mock",
            "cleanup",
            "launch:",
            desk.context.principal_id(),
            desk.context.session_id(),
            "/api/",
            "61180",
            "token",
            "principal",
            desk.path().to_str().unwrap(),
        ] {
            assert!(!said.contains(secret), "{what} says {secret}: {said}");
        }
    }
    assert!(connected["display"].get("signaling_url").is_none());
    desk.over().await;
}

#[tokio::test]
async fn an_address_waits_for_the_persons_yes_and_then_opens() {
    let desk = Desk::new(false, Engine::default()).await;
    assert_eq!(
        desk.ask("state", json!({})).await.unwrap()["permission"],
        "never"
    );
    desk.ask("open", json!({ "address": "ela.city" }))
        .await
        .unwrap();
    let asked = desk
        .until("the question", |facts| facts["permission"] == "asked")
        .await;
    assert_eq!(asked["stage"], "closed");
    assert_eq!(asked["address"], "https://ela.city/");
    let request = asked["request"].as_str().unwrap().to_string();
    assert_eq!(
        desk.engine.launches.load(Ordering::SeqCst),
        0,
        "nothing opens before the yes"
    );
    // The same request stands, also when the person types another address.
    desk.ask("open", json!({ "address": "news.example" }))
        .await
        .unwrap();
    let asked = desk
        .until("the question", |facts| facts["permission"] == "asked")
        .await;
    assert_eq!(asked["request"], request);
    assert_eq!(
        asked["address"], "https://news.example/",
        "the person reads what they asked for last"
    );

    let authority = desk.authority();
    let inbox = app_token_for_authority(desk.path(), INBOX_CAPSULE_ID, &authority);
    let browser = app_token_for_authority(desk.path(), BROWSER_CAPSULE_ID, &authority);
    let home = gateway_router(desk.state.clone());
    gateway_browser_route_tests::internet_allow(&home, desk.path(), &browser, &inbox).await;
    let facts = desk
        .until("the page", |facts| facts["stage"] == "open")
        .await;
    assert_eq!(addresses(&facts), ["https://news.example/"]);
    assert_eq!(facts["permission"], "on");

    // The person takes it back. The page ends, and Browser says why.
    gateway_browser_route_tests::internet_stop(&home, desk.path(), &inbox).await;
    let facts = desk
        .until("the end", |facts| facts["stage"] == "closed")
        .await;
    assert_eq!(facts["permission"], "off");
    assert_eq!(facts["said"], Value::Null, "the permission says it already");
    ended(&desk.state.data_dir, &desk.run);
}

#[tokio::test]
async fn an_engine_without_tabs_shows_its_one_page() {
    let desk = Desk::new(
        true,
        Engine {
            old: true,
            ..Engine::default()
        },
    )
    .await;
    let facts = desk.opened("ela.city").await;
    assert_eq!(
        (&facts["many_tabs"], &facts["front"]),
        (&json!(false), &json!("page"))
    );
    assert_eq!(addresses(&facts), ["https://ela.city/"]);
    assert_eq!(
        desk.ask("new-tab", json!({})).await.unwrap_err().why,
        Why::Unavailable
    );
    desk.ask("open", json!({ "address": "news.example" }))
        .await
        .unwrap();
    // The address waits until Home knows that this Engine has no tabs.
    desk.until("the address at the page", |facts| {
        facts["stage"] == "open" && desk.engine.count("browser_command", "navigate") > 0
    })
    .await;
    assert_eq!(desk.engine.count("browser_command", "navigate"), 1);
    desk.ask("reload", json!({})).await.unwrap();
    assert_eq!(desk.engine.count("browser_command", "reload"), 1);
    desk.ask("close-tab", json!({ "tab": "page" }))
        .await
        .unwrap();
    desk.until("the end", |facts| facts["stage"] == "closed")
        .await;
}

#[tokio::test]
async fn an_address_for_a_closed_tab_leaves_the_other_tabs_alone() {
    let desk = Desk::new(true, Engine::default()).await;
    let before = desk.opened("ela.city").await;
    let made = desk.ask("new-tab", json!({})).await.unwrap();
    desk.ask("close-tab", json!({ "tab": made["tab"] }))
        .await
        .unwrap();
    let gone = desk
        .ask(
            "open",
            json!({ "tab": made["tab"], "address": "news.example" }),
        )
        .await
        .unwrap_err();
    assert_eq!(gone.why, Why::NotFound);
    let after = desk.ask("state", json!({})).await.unwrap();
    assert_eq!(addresses(&after), addresses(&before));
    assert_eq!(after["picture"], before["picture"]);
    assert_eq!(desk.engine.closes.load(Ordering::SeqCst), 0);
    desk.over().await;
}

#[tokio::test]
async fn a_page_that_takes_no_address_gives_way_to_a_new_session() {
    let desk = Desk::new(true, Engine::default()).await;
    desk.opened("ela.city").await;
    desk.engine.refuses_addresses.store(true, Ordering::SeqCst);
    desk.ask("open", json!({ "address": "news.example" }))
        .await
        .unwrap();
    let facts = desk
        .until("the new session", |facts| {
            facts["stage"] == "open" && facts["tabs"][0]["address"] == "https://news.example/"
        })
        .await;
    assert_eq!(facts["said"], Value::Null);
    assert_eq!(desk.engine.launches.load(Ordering::SeqCst), 2);
    assert_eq!(
        desk.engine.closes.load(Ordering::SeqCst),
        1,
        "one Engine for a person"
    );
    desk.engine.closes.store(0, Ordering::SeqCst);
    desk.over().await;
}

#[tokio::test]
async fn a_lost_engine_is_said_and_the_next_address_opens() {
    let desk = Desk::new(true, Engine::default()).await;
    desk.opened("ela.city").await;
    desk.engine.broken.store(true, Ordering::SeqCst);
    let facts = desk
        .until("the loss", |facts| facts["stage"] == "closed")
        .await;
    assert_eq!(facts["said"]["tone"], "bad");
    assert!(facts["said"]["text"].as_str().unwrap().contains("stopped"));
    desk.engine.broken.store(false, Ordering::SeqCst);
    let facts = desk.opened("news.example").await;
    assert_eq!(facts["said"], Value::Null);
    desk.engine.closes.store(0, Ordering::SeqCst);
    desk.over().await;
}

#[tokio::test]
async fn a_refusal_of_the_engine_is_in_words_and_nothing_stays_open() {
    let desk = Desk::new(true, Engine::default()).await;
    desk.ask("open", json!({ "address": "capacity-unavailable.invalid" }))
        .await
        .unwrap();
    let facts = desk
        .until("the refusal", |facts| !facts["said"].is_null())
        .await;
    assert_eq!(facts["stage"], "closed");
    let said = facts["said"]["text"].as_str().unwrap();
    assert!(
        !said.to_lowercase().contains("engine") && !said.contains("limit (1)"),
        "{said}"
    );
    desk.ask("seen", json!({})).await.unwrap();
    assert_eq!(
        desk.ask("state", json!({})).await.unwrap()["said"],
        Value::Null
    );
    for typed in ["file:///etc/passwd", "javascript:alert(1)"] {
        assert_eq!(
            desk.ask("open", json!({ "address": typed }))
                .await
                .unwrap_err()
                .why,
            Why::Invalid
        );
    }
    assert_eq!(desk.engine.launches.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn home_shows_the_picture_again_after_a_reload_and_only_to_its_last_page() {
    let desk = Desk::new(true, Engine::default()).await;
    desk.opened("ela.city").await;
    let first = desk.picture(json!({ "type": "connect" })).await.unwrap();
    assert_eq!(first["display"]["display_generation"], GENERATIONS[0]);
    let answer = |generation: &str| {
        json!({
            "type": "signal", "signal": { "type": "answer", "sdp": "v=0\r\ns=x\r\n", "display_generation": generation },
        })
    };
    desk.picture(answer(GENERATIONS[0])).await.unwrap();
    let second = desk.picture(json!({ "type": "connect" })).await.unwrap();
    assert_eq!(second["display"]["display_generation"], GENERATIONS[1]);
    assert_eq!(
        desk.picture(answer(GENERATIONS[0])).await.unwrap_err().why,
        Why::Conflict,
        "the page before it is over"
    );
    let stale = json!({ "type": "connect", "display_generation": GENERATIONS[0] });
    assert_eq!(desk.picture(stale).await.unwrap_err().why, Why::Conflict);
    assert_eq!(desk.engine.generation.load(Ordering::SeqCst), 1);
    desk.picture(answer(GENERATIONS[1])).await.unwrap();
    let third = desk.picture(json!({ "type": "connect" })).await.unwrap();
    assert_eq!(third["display"]["display_generation"], GENERATIONS[2]);

    let wrong = display(
        &desk.state,
        &desk.context,
        &desk.run,
        "browser:0",
        json!({ "type": "connect" }),
    )
    .await;
    assert_eq!(wrong.unwrap_err().why, Why::NotFound);
    desk.over().await;
    let after = display(
        &desk.state,
        &desk.context,
        &desk.run,
        "browser:0",
        json!({ "type": "connect" }),
    )
    .await;
    assert_eq!(after.unwrap_err().why, Why::NotFound);
    // A call that was under way when the run ended starts nothing.
    let late = desk.ask("open", json!({ "address": "ela.city" })).await;
    assert_eq!(late.unwrap_err().why, Why::Denied);
    assert_eq!(desk.engine.launches.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn the_picture_carries_a_persons_hands_and_nothing_else() {
    let desk = Desk::new(true, Engine::default()).await;
    desk.opened("ela.city").await;
    let hand = |event: Value| json!({ "type": "input", "event": event });
    desk.picture(hand(json!({ "type": "click", "x": 1, "y": 2 })))
        .await
        .unwrap();
    let sized = desk
        .picture(hand(
            json!({ "type": "resize", "width": 640, "height": 480, "sequence": 1 }),
        ))
        .await
        .unwrap();
    assert_eq!(
        (&sized["width"], &sized["height"]),
        (&json!(640), &json!(480))
    );
    let connected = desk.picture(json!({ "type": "connect" })).await.unwrap();
    assert_eq!(connected["display"]["width"], 640);
    let before = desk.engine.asked.lock().unwrap().len();
    for event in [
        json!({ "type": "tabs", "command": "close", "tab": "tab:1" }),
        json!({ "type": "download", "command": "read" }),
        json!({ "type": "browser_command", "command": "navigate", "url": "https://x.example/" }),
        json!({ "type": "file_upload" }),
        json!({ "type": "operator_lease" }),
        json!({}),
        json!("click"),
    ] {
        assert_eq!(
            desk.picture(hand(event.clone())).await.unwrap_err().why,
            Why::Invalid,
            "{event}"
        );
    }
    assert_eq!(
        desk.picture(json!({ "type": "signal", "signal": { "type": "display_attach" } }))
            .await
            .unwrap_err()
            .why,
        Why::Invalid
    );
    assert_eq!(
        desk.picture(json!({ "type": "open" }))
            .await
            .unwrap_err()
            .why,
        Why::Invalid
    );
    assert_eq!(desk.engine.asked.lock().unwrap().len(), before);
    desk.over().await;
}

#[tokio::test]
async fn only_the_pending_page_question_can_be_answered() {
    let desk = Desk::new(true, Engine::default()).await;
    desk.opened("ela.city").await;
    let id = "page-question:0123456789abcdef";
    *desk.engine.question.lock().unwrap() = json!({
        "schema": "elastos.browser.page-question/v1", "id": id, "kind": "beforeunload",
        "site": "ela.city", "other": "private",
    });
    let facts = desk
        .until("question", |f| f["page_question"]["id"] == id)
        .await;
    assert_eq!(facts["page_question"]["kind"], "beforeunload");
    // What the site asked Wallet for in vain comes along, and nothing beside it.
    let lacks = json!({"id": "w1", "about": "chain", "site": "ela.city", "chain": "eip155:1"});
    assert_eq!(facts["wallet_notice"], lacks);
    assert!(facts["page_question"].get("other").is_none());
    let stay = |id: &str| json!({ "id": id, "accept": false, "text": "" });
    assert!(desk.ask("answer-page", stay("old")).await.is_err());
    desk.ask("answer-page", stay(id)).await.unwrap();
    desk.until("answered", |f| f["page_question"].is_null())
        .await;
    let answers: Vec<_> = desk
        .engine
        .asked
        .lock()
        .unwrap()
        .iter()
        .filter(|event| event["type"] == "page_answer")
        .cloned()
        .collect();
    assert_eq!(
        answers,
        [json!({
            "type": "page_answer", "question_id": id, "accept": false, "text": "",
        })]
    );
    desk.over().await;
}

/// Most photos are larger than one message to another Home may be.
#[tokio::test]
async fn a_photo_reaches_a_website_that_another_computer_shows() {
    let photo: Vec<u8> = (0..700 * 1024_usize).map(|at| (at % 251) as u8).collect();
    for old in [false, true] {
        let engine = Engine {
            old,
            ..Engine::default()
        };
        let desk = Desk::new(true, engine).await;
        desk.opened("ela.city").await;
        let elsewhere = desk.shown_elsewhere().await;
        let request = desk.engine.asks_for_a_file("tab:1");
        desk.until("the wish", |facts| {
            facts["asks_file"]["request"] == *request
        })
        .await;
        // As the app gives it: at most 512 KiB at a time.
        let give = async |file: &[u8], from: usize| {
            let end = file.len().min(from + 512 * 1024);
            let part = base64::engine::general_purpose::STANDARD.encode(&file[from..end]);
            desk.ask(
                "give-file",
                json!({
                    "request": request, "name": "Photo.jpg", "media_type": "image/jpeg",
                    "size": file.len(), "from": from, "part": part,
                }),
            )
            .await
        };
        let sent = |kind: &str| -> Vec<Value> {
            let asked = desk.engine.asked.lock().unwrap();
            let of_kind = asked.iter().filter(|event| event["type"] == kind);
            of_kind.cloned().collect()
        };
        if old {
            let no = give(&photo, 0).await.unwrap_err();
            assert_eq!(no.why, Why::Unavailable);
            assert!(no.said.contains("180 KB"), "{}", no.said);
            assert_eq!(sent("file_part").len(), 1, "the first part tells enough");
            // The website still asks, and a file that fits goes whole.
            let small = &photo[..180 * 1024];
            assert_eq!(give(small, 0).await.unwrap()["got"], small.len());
            assert_eq!(part_of(&sent("file_upload")[0]), small);
        } else {
            assert_eq!(give(&photo, 0).await.unwrap()["got"], 512 * 1024);
            assert_eq!(give(&photo, 512 * 1024).await.unwrap()["got"], photo.len());
            assert_eq!(sent("file_upload").len(), 0);
            let mut arrived = Vec::new();
            for part in sent("file_part") {
                assert_eq!(part["from"], arrived.len());
                assert_eq!(part["size"], photo.len());
                assert_eq!(
                    (&part["request_id"], &part["file_name"], &part["mime_type"]),
                    (&json!(request), &json!("Photo.jpg"), &json!("image/jpeg"))
                );
                arrived.extend(part_of(&part));
            }
            assert!(arrived == photo, "{} bytes arrived", arrived.len());
        }
        let facts = desk.ask("state", json!({})).await.unwrap();
        assert_eq!(facts["asks_file"], Value::Null, "{facts}");
        std::fs::remove_file(elsewhere).unwrap();
        desk.over().await;
    }
}

#[tokio::test]
async fn an_answer_that_is_lost_takes_no_tabs_from_the_person() {
    let engine = Engine {
        loses_tabs: AtomicBool::new(true),
        ..Engine::default()
    };
    let desk = Desk::new(true, engine).await;
    let facts = desk.opened("ela.city").await;
    assert_eq!(facts["many_tabs"], true);
    assert_eq!(desk.engine.count("tabs", "on"), 2);
    desk.over().await;

    // One that has none is asked once.
    let engine = Engine {
        old: true,
        ..Engine::default()
    };
    let desk = Desk::new(true, engine).await;
    assert_eq!(desk.opened("ela.city").await["many_tabs"], false);
    assert_eq!(desk.engine.count("tabs", "on"), 1);
    desk.over().await;
}

#[tokio::test]
async fn a_website_gets_the_file_it_asks_for_in_parts_and_no_other() {
    let desk = Desk::new(true, Engine::default()).await;
    desk.opened("ela.city").await;
    let part = |request: &str, from: usize, size: usize, bytes: &[u8]| {
        json!({
            "request": request, "name": "Photo.jpg", "media_type": "image/jpeg", "size": size, "from": from,
            "part": base64::engine::general_purpose::STANDARD.encode(bytes),
        })
    };
    let nobody_asks = desk
        .ask("give-file", part("file-chooser:1", 0, 4, b"abcd"))
        .await
        .unwrap_err();
    assert_eq!(nobody_asks.why, Why::NotFound);

    desk.engine.asks_for_a_file("tab:1");
    let facts = desk
        .until("the wish", |facts| {
            facts["asks_file"]["request"] == "file-chooser:1"
        })
        .await;
    assert_eq!(facts["asks_file"]["many"], false);
    let first = desk
        .ask("give-file", part("file-chooser:1", 0, 6, b"abcd"))
        .await
        .unwrap();
    assert_eq!(first["got"], 4);
    for wrong in [
        part("file-chooser:1", 5, 6, b"f"),
        part("file-chooser:1", 4, 6, b"efg"),
        part("file-chooser:1", 4, 7, b"efg"),
        part("file-chooser:1", 0, 0, b""),
        part("file-chooser:1", 0, 17 * 1024 * 1024, b"a"),
    ] {
        assert_eq!(
            desk.ask("give-file", wrong).await.unwrap_err().why,
            Why::Invalid
        );
        // What does not fit ends the file. It begins again.
        desk.ask("give-file", part("file-chooser:1", 0, 6, b"abcd"))
            .await
            .unwrap();
    }
    assert_eq!(desk.engine.count("file_upload", ""), 0);
    desk.ask("give-file", part("file-chooser:1", 4, 6, b"ef"))
        .await
        .unwrap();
    let given = desk
        .engine
        .asked
        .lock()
        .unwrap()
        .iter()
        .find(|event| event["type"] == "file_upload")
        .cloned()
        .unwrap();
    assert_eq!(
        (
            &given["file_name"],
            &given["content_base64"],
            &given["request_id"]
        ),
        (
            &json!("Photo.jpg"),
            &json!("YWJjZGVm"),
            &json!("file-chooser:1")
        )
    );

    desk.engine.asks_for_a_file("tab:1");
    desk.until("the next wish", |facts| {
        facts["asks_file"]["request"] == "file-chooser:2"
    })
    .await;
    desk.ask("refuse-file", json!({ "request": "file-chooser:2" }))
        .await
        .unwrap();
    assert_eq!(desk.engine.count("tabs", "refuse_file"), 1);
    assert_eq!(
        desk.ask("state", json!({})).await.unwrap()["asks_file"],
        Value::Null
    );
    desk.over().await;
}

#[tokio::test]
async fn seen_dismisses_only_the_visible_message_on_an_open_page() {
    for unread in [false, true] {
        let desk = Desk::new(true, Engine::default()).await;
        let file = gateway_browser::browser_choice_path(desk.path(), &desk.context).unwrap();
        if unread {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, b"{").unwrap();
        } else {
            *desk.engine.fails_start.lock().unwrap() = Some(SOUND_FAILED);
        }
        let address = json!({ "address": "ela.city" });
        desk.ask("ask-permission", address.clone()).await.unwrap();
        let refusal = desk
            .until("the refusal", |facts| facts["said"]["tone"] == "bad")
            .await;
        if unread {
            std::fs::write(&file, br#"{"display":"","way_out":""}"#).unwrap();
        }
        // A permission reply can open the page without an explicit Open,
        // which would clear the earlier message.
        *desk.engine.notice.lock().unwrap() = json!("too_many_downloads");
        desk.ask("ask-permission", address).await.unwrap();
        let facts = desk
            .until("the notice", |facts| {
                facts["notice"] == "too_many_downloads"
            })
            .await;
        if unread {
            assert_eq!(facts["said"], Value::Null);
        } else {
            assert_eq!(facts["said"], refusal["said"]);
            desk.ask("seen", json!({})).await.unwrap();
            assert_eq!(desk.engine.count("tabs", "seen"), 0);
            let facts = desk.ask("state", json!({})).await.unwrap();
            assert_eq!(facts["said"], Value::Null);
            assert_eq!(facts["notice"], "too_many_downloads");
        }
        desk.ask("seen", json!({})).await.unwrap();
        assert_eq!(desk.engine.count("tabs", "seen"), 1);
        assert_eq!(
            desk.ask("state", json!({})).await.unwrap()["notice"],
            Value::Null
        );
        desk.over().await;
    }
}

#[tokio::test]
async fn downloads_go_through_the_app_in_parts() {
    let desk = Desk::new(true, Engine::default()).await;
    let facts = desk.opened("ela.city").await;
    assert_eq!(facts["downloads"][0]["name"], "Invoice.pdf");
    let part = desk
        .ask(
            "download-read",
            json!({ "id": "download:1", "from": 0, "max": 65536 }),
        )
        .await
        .unwrap();
    assert_eq!(
        (&part["size"], &part["part"]),
        (&json!(6), &json!("aW52b2lj"))
    );
    desk.ask("download-drop", json!({ "stop": "download:1" }))
        .await
        .unwrap();
    assert_eq!(desk.engine.count("download", "stop"), 1);
    assert_eq!(desk.engine.count("download", "drop"), 0);
    desk.ask("download-drop", json!({ "id": "download:1" }))
        .await
        .unwrap();
    assert_eq!(desk.engine.count("download", "drop"), 1);
    desk.over().await;
}

/// A run stays on record while its app is open. Home ends only when nobody
/// keeps its providers, and somebody can stop Home with Browser open.
#[tokio::test]
async fn an_open_browser_does_not_keep_homes_providers() {
    let mut desk = Desk::new(true, Engine::default()).await;
    desk.opened("ela.city").await;
    let kept = Arc::downgrade(&desk.state.provider_registry.take().unwrap());
    // A look at the page that is under way ends with its answer.
    let free = async {
        while kept.strong_count() > 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let free = tokio::time::timeout(Duration::from_secs(30), free).await;
    assert!(free.is_ok(), "{} still keep them", kept.strong_count());
    // A step that comes later is refused, and the run is still there.
    let facts = desk.ask("state", json!({})).await.unwrap();
    assert_ne!(facts["stage"], "closed", "{facts}");
    ended(&desk.state.data_dir, &desk.run);
}

/// As the process of the apps asks Home. The person answers in Inbox what
/// Browser may do, so it needs no card, and no other app gets this service.
#[tokio::test]
async fn only_the_browser_of_this_release_comes_through_the_door() {
    let desk = Desk::new(true, Engine::default()).await;
    let data_dir = &desk.state.data_dir;
    assert!(super::super::release_app_title(data_dir, "assistant").is_some());

    let _door = home_door::host(data_dir, desk.state.provider_registry.clone().unwrap());
    let _home = gateway_router(desk.state.clone());
    for (run, app) in [("run:door", "browser"), ("run:other", "assistant")] {
        home_door::record_release_launch(data_dir, run, app, &desk.context);
    }
    let ask = async |run: &str, step: ServiceStep, operation: &str| {
        let call = HomeCall::Service(ServiceCall {
            step,
            service: Service::Browser,
            operation: operation.into(),
            params: json!({}),
            consent: None,
            sign_in: None,
        });
        home_door::ask_home_or_own(data_dir, run, call, || false).await
    };
    let answer = ask("run:door", ServiceStep::Do, "state").await;
    assert_eq!(answer["status"], "ok", "{answer}");
    assert_eq!(answer["data"]["stage"], "closed");
    for other in ["run:other", "run:nobody"] {
        for step in [ServiceStep::Do, ServiceStep::Question] {
            let answer = ask(other, step, "forget-everything").await;
            assert_eq!(answer["code"], "denied", "{other}: {answer}");
        }
    }
    let unknown = ask("run:door", ServiceStep::Do, "open-the-door").await;
    assert_eq!(unknown["code"], "not_found", "{unknown}");

    let question = ask("run:door", ServiceStep::Question, "forget-everything").await;
    assert_eq!(question["data"]["title"], "Reset Browser?", "{question}");
    assert_eq!(question["data"]["danger"], true);
    let none = ask("run:door", ServiceStep::Question, "state").await;
    assert_eq!(none["status"], "error", "{none}");
    ended(data_dir, "run:door");
    let over = ask("run:door", ServiceStep::Do, "state").await;
    assert_eq!(over["code"], "denied", "{over}");
}

/// Whoever signed in to websites with the Browser page finds it so in the app,
/// and only a reset that the person confirmed takes it away.
#[tokio::test]
async fn the_app_goes_on_with_the_stored_data_of_the_page() {
    let desk = Desk::new(true, Engine::default()).await;
    let home = gateway_router(desk.state.clone());
    let browser = app_token_for_authority(desk.path(), BROWSER_CAPSULE_ID, &desk.authority());
    let route = |path: String, body: Value| {
        let (home, browser) = (home.clone(), browser.clone());
        async move {
            gateway_browser_route_tests::internet_route(&home, &browser, &path, Some(body)).await
        }
    };
    let body = json!({
        "url": "https://ela.city/", "reason": "open browser page", "display_mode": "webrtc_remote_display",
        "guarantee_level": "mechanism_microvm",
    });
    let (status, page) = route("/api/apps/browser/open".into(), body).await;
    assert_eq!(status, StatusCode::OK, "{page}");
    let page_id = page["engine_page"]["page_id"].as_str().unwrap();
    let (status, closed) = route(
        format!("/api/apps/browser/pages/{page_id}/close"),
        json!({
            "schema": "elastos.browser.close-request/v2", "cleanup_id": page["runtime_cleanup"]["id"],
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{closed}");

    let profile = desk.engine.profiles.lock().unwrap()[0].clone();
    let disk = std::path::PathBuf::from(profile["disk_path"].as_str().unwrap());
    std::fs::create_dir_all(disk.parent().unwrap()).unwrap();
    std::fs::write(&disk, b"cookies of three years").unwrap();

    desk.opened("ela.city").await;
    assert_eq!(desk.engine.profiles.lock().unwrap()[1], profile);
    desk.ask("close", json!({})).await.unwrap();
    assert_eq!(std::fs::read(&disk).unwrap(), b"cookies of three years");
    desk.over().await;
    assert_eq!(std::fs::read(&disk).unwrap(), b"cookies of three years");
}

#[tokio::test]
async fn a_reset_closes_browser_first_and_forgets_everything() {
    let desk = Desk::new(true, Engine::default()).await;
    desk.opened("ela.city").await;
    let answer = desk.ask("forget-everything", json!({})).await;
    let facts = desk.ask("state", json!({})).await.unwrap();
    assert_eq!(facts["stage"], "closed", "{answer:?}");
    assert_eq!(desk.engine.closes.load(Ordering::SeqCst), 1);
    // The temporary Home has no profile yet, or a host without one refuses.
    match answer {
        Ok(answer) => assert_eq!(answer["removed"], false),
        Err(refusal) => assert!(!refusal.said.is_empty()),
    }
}

#[tokio::test]
async fn a_choice_that_is_not_there_is_refused_and_a_new_one_opens_the_page_again() {
    let desk = Desk::new(true, Engine::default()).await;
    let choices = desk.ask("choices", json!({})).await.unwrap();
    assert!(!choices["displays"].as_array().unwrap().is_empty());
    for wrong in [
        json!({ "display": "nobody" }),
        json!({ "way_out": "nobody" }),
    ] {
        assert_eq!(
            desk.ask("choose", wrong).await.unwrap_err().why,
            Why::NotFound
        );
    }
    assert_eq!(
        desk.ask("choose", json!({ "display": 7 }))
            .await
            .unwrap_err()
            .why,
        Why::Invalid
    );
    desk.opened("ela.city").await;
    let id = choices["displays"][0]["id"].clone();
    desk.ask("choose", json!({ "display": id })).await.unwrap();
    let facts = desk
        .until("the page on the chosen display", |facts| {
            facts["stage"] == "open" && desk.engine.launches.load(Ordering::SeqCst) == 2
        })
        .await;
    assert_eq!(facts["display"], id);
    assert_eq!(addresses(&facts), ["https://ela.city/"]);
    desk.engine.closes.store(0, Ordering::SeqCst);
    desk.over().await;

    // The choice is there the next time, and one that cannot be read is said.
    let later = async |run: &str| {
        let facts = answer(&desk.state, &desk.context, run, "state", json!({})).await;
        ended(&desk.state.data_dir, run);
        facts.unwrap()
    };
    assert_eq!(later("run:later").await["display"], id);
    let profile = desk.engine.profiles.lock().unwrap()[0].clone();
    let disk = std::path::PathBuf::from(profile["disk_path"].as_str().unwrap());
    std::fs::write(disk.with_file_name("choice.json"), b"{").unwrap();
    let facts = later("run:damaged").await;
    assert_eq!(facts["display"], Value::Null, "none is no empty one");
    let said = facts["said"]["text"].as_str().unwrap();
    assert!(said.contains("could not be read"), "{said}");
}

#[tokio::test]
async fn a_choice_on_a_blank_tab_closes_the_page_that_still_has_the_old_choice() {
    let desk = Desk::new(true, Engine::default()).await;
    let choices = desk.ask("choices", json!({})).await.unwrap();
    desk.opened("ela.city").await;
    let first = desk.ask("state", json!({})).await.unwrap()["front"].clone();
    desk.ask("new-tab", json!({})).await.unwrap();
    let blank = desk.ask("state", json!({})).await.unwrap();
    assert_eq!(
        blank["tabs"].as_array().unwrap().last().unwrap()["address"],
        ""
    );
    let id = choices["displays"][0]["id"].clone();
    desk.ask("choose", json!({ "display": id })).await.unwrap();
    desk.until("the old page ends", |facts| {
        facts["stage"] == "closed" || desk.engine.closes.load(Ordering::SeqCst) >= 1
    })
    .await;
    let switched = desk.ask("show-tab", json!({ "tab": first })).await;
    assert!(
        switched.is_err() || desk.engine.launches.load(Ordering::SeqCst) >= 2,
        "a tab switch after the choice must not keep the old connection: {switched:?}"
    );
    desk.over().await;
}

#[tokio::test]
async fn a_blank_choice_returns_while_the_old_page_closes_before_navigation() {
    let desk = Desk::new(true, Engine::default()).await;
    let choices = desk.ask("choices", json!({})).await.unwrap();
    desk.opened("ela.city").await;
    desk.ask("new-tab", json!({})).await.unwrap();
    let id = choices["displays"][0]["id"].clone();
    desk.engine.hold_close.store(true, Ordering::SeqCst);
    tokio::time::timeout(
        Duration::from_secs(5),
        desk.ask("choose", json!({ "display": id })),
    )
    .await
    .expect("choosing does not wait for the Engine to close")
    .unwrap();
    desk.until("closing the blank page", |facts| {
        facts["stage"] == "closing"
    })
    .await;
    desk.ask("open", json!({ "address": "example.org" }))
        .await
        .unwrap();
    desk.engine.hold_close.store(false, Ordering::SeqCst);
    desk.engine.go_on.notify_one();
    let facts = desk
        .until("the next page", |facts| {
            facts["stage"] == "open" && addresses(facts) == ["https://example.org/"]
        })
        .await;
    assert_eq!(facts["display"], id);
    assert_eq!(desk.engine.closes.load(Ordering::SeqCst), 1);
    assert_eq!(desk.engine.launches.load(Ordering::SeqCst), 2);
    desk.engine.closes.store(0, Ordering::SeqCst);
    desk.over().await;
}

/// A choice that Home cannot read opens no page, whatever way an address
/// comes, until it can be read or the person has chosen both halves again.
#[tokio::test]
async fn a_choice_that_cannot_be_read_opens_nothing_until_it_is_made_again() {
    let desk = Desk::new(true, Engine::default()).await;
    let choices = desk.ask("choices", json!({})).await.unwrap();
    let id = choices["displays"][0]["id"].clone();
    desk.ask("choose", json!({ "display": id })).await.unwrap();
    ended(&desk.state.data_dir, &desk.run);
    let file = gateway_browser::browser_choice_path(desk.path(), &desk.context).unwrap();
    let whole = std::fs::read(&file).unwrap();
    std::fs::write(&file, b"{").unwrap();

    let desk = Desk {
        run: "run:damaged".into(),
        ..desk
    };
    let nothing_opens = async |display: Value, way_out: Value| {
        for (operation, params) in [
            ("open", json!({ "address": "ela.city" })),
            ("new-tab", json!({ "address": "ela.city" })),
            ("new-tab", json!({})),
        ] {
            let refusal = desk.ask(operation, params).await;
            let refusal = refusal.expect_err("no page opens by a way that nobody chose");
            assert_eq!(refusal.why, Why::Conflict, "{operation}: {refusal:?}");
            assert!(refusal.said.contains("could not be read"), "{refusal:?}");
        }
        // The person has read it, and it stands there all the same.
        desk.ask("seen", json!({})).await.unwrap();
        let facts = desk.ask("state", json!({})).await.unwrap();
        let said = facts["said"]["text"].as_str().unwrap_or_default();
        assert!(said.contains("could not be read"), "{facts}");
        assert_eq!(facts["stage"], "closed");
        let choices = desk.ask("choices", json!({})).await.unwrap();
        assert_eq!(choices["show_displays"], display.is_null(), "{choices}");
        for answer in [&facts, &choices] {
            assert_eq!(answer["display"], display, "{answer}");
            assert_eq!(answer["way_out"], way_out, "{answer}");
        }
    };
    nothing_opens(Value::Null, Value::Null).await;

    // One half is not the whole, also not for the next start.
    desk.ask("choose", json!({ "way_out": "" })).await.unwrap();
    nothing_opens(Value::Null, json!("")).await;
    let kept: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(kept, json!({ "display": null, "way_out": "" }));

    // The same for an address that opens after a yes in Inbox.
    let asked = json!({ "address": "ela.city" });
    desk.ask("ask-permission", asked).await.unwrap();
    let facts = desk
        .until("the refusal", |facts| facts["said"]["tone"] == "bad")
        .await;
    let said = facts["said"]["text"].as_str().unwrap();
    assert!(said.contains("could not be read"), "{said}");
    assert_eq!(desk.engine.launches.load(Ordering::SeqCst), 0);

    // Now it is whole, and the words about it are gone.
    desk.ask("choose", json!({ "display": id })).await.unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), whole);
    let facts = desk.ask("state", json!({})).await.unwrap();
    assert_eq!(facts["said"], Value::Null, "{facts}");
    let facts = desk.opened("ela.city").await;
    assert_eq!(facts["display"], id);
    desk.over().await;

    // One that can be read again is the choice of before.
    std::fs::write(&file, b"{").unwrap();
    let desk = Desk {
        run: "run:again".into(),
        ..desk
    };
    let facts = desk.ask("state", json!({})).await.unwrap();
    assert_eq!(facts["display"], Value::Null);
    std::fs::write(&file, &whole).unwrap();
    let choices = desk.ask("choices", json!({})).await.unwrap();
    assert_eq!(choices["display"], id);
    let facts = desk.ask("state", json!({})).await.unwrap();
    assert_eq!(facts["said"], Value::Null, "{facts}");
    ended(&desk.state.data_dir, &desk.run);
}

/// Browser says that the choice could not be read as long as that is so.
#[tokio::test]
async fn a_choice_that_can_be_read_again_is_said_at_the_next_look_and_without_one() {
    let desk = Desk::new(true, Engine::default()).await;
    let choices = desk.ask("choices", json!({})).await.unwrap();
    let id = choices["displays"][0]["id"].clone();
    desk.ask("choose", json!({ "display": id })).await.unwrap();
    ended(&desk.state.data_dir, &desk.run);
    let file = gateway_browser::browser_choice_path(desk.path(), &desk.context).unwrap();
    let whole = std::fs::read(&file).unwrap();
    let unread = async |run: &str, desk: Desk| {
        std::fs::write(&file, b"{").unwrap();
        let desk = Desk {
            run: run.into(),
            ..desk
        };
        let facts = desk.ask("state", json!({})).await.unwrap();
        assert_eq!(facts["display"], Value::Null);
        let said = facts["said"]["text"].as_str().unwrap();
        assert!(said.contains("could not be read"), "{said}");
        desk
    };
    let chosen = |facts: Value| {
        assert_eq!(facts["said"], Value::Null, "{facts}");
        assert_eq!((&facts["display"], &facts["way_out"]), (&id, &json!("")));
    };

    // The very next look at `state` knows it, with nothing asked before.
    let desk = unread("run:next-look", desk).await;
    std::fs::write(&file, &whole).unwrap();
    chosen(desk.ask("state", json!({})).await.unwrap());
    ended(&desk.state.data_dir, &desk.run);

    // So it is for an address that was refused after a yes in Inbox.
    let desk = unread("run:refused", desk).await;
    let asked = json!({ "address": "ela.city" });
    desk.ask("ask-permission", asked).await.unwrap();
    desk.until("the refusal", |facts| facts["said"]["tone"] == "bad")
        .await;
    std::fs::write(&file, &whole).unwrap();
    chosen(desk.ask("state", json!({})).await.unwrap());
    ended(&desk.state.data_dir, &desk.run);

    // Browser stands there and asks nothing. Home tells it.
    let desk = unread("run:nobody-asks", desk).await;
    // The run has taken up the look before this line, and has nothing to do.
    for _ in 0..100 {
        tokio::task::yield_now().await;
    }
    let mut news = changes();
    std::fs::write(&file, &whole).unwrap();
    let told =
        async { while !matches!(news.recv().await, Ok(changed) if changed.run == desk.run) {} };
    let told = tokio::time::timeout(Duration::from_secs(30), told).await;
    told.expect("Home says that the choice can be read again");
    chosen(desk.ask("state", json!({})).await.unwrap());
    assert_eq!(desk.engine.launches.load(Ordering::SeqCst), 0);
    ended(&desk.state.data_dir, &desk.run);
}

const SOUND_FAILED: &str = "Browser VM guest control HTTP 503: Browser start step failed: sound";

#[tokio::test]
async fn after_a_failed_start_the_next_press_starts_afresh() {
    let desk = Desk::new(true, Engine::default()).await;
    *desk.engine.fails_start.lock().unwrap() = Some(SOUND_FAILED);
    desk.ask("open", json!({ "address": "ela.city" }))
        .await
        .unwrap();
    let facts = desk
        .until("the failed start", |facts| !facts["said"].is_null())
        .await;
    assert_eq!(facts["stage"], "closed");
    assert_eq!(
        facts["said"]["text"],
        "A part of Browser is not ready: the sound. Browser did not start. Try again."
    );
    *desk.engine.fails_start.lock().unwrap() =
        Some("Browser VM guest control HTTP 503: Browser VM page open timed out after 105000 ms");
    desk.ask("open", json!({ "address": "ela.city" }))
        .await
        .unwrap();
    desk.until("the late page", |facts| {
        facts["said"]["text"] == "Browser did not open the page. Try again."
    })
    .await;
    let facts = desk.opened("ela.city").await;
    assert_eq!(facts["said"], Value::Null, "{facts}");
    assert_eq!(desk.engine.launches.load(Ordering::SeqCst), 3);
    desk.over().await;
}

/// Browser opens its first page by itself, and the person types while that starts.
#[tokio::test]
async fn an_address_that_comes_while_another_page_opens_is_the_only_one_that_is_shown() {
    let desk = Desk::new(true, Engine::default()).await;
    desk.engine.slow.store(true, Ordering::SeqCst);
    desk.engine.slow_tabs.store(true, Ordering::SeqCst);
    desk.ask("open", json!({ "address": "ela.city" }))
        .await
        .unwrap();
    let facts = desk.ask("state", json!({})).await.unwrap();
    assert_eq!(facts["stage"], "opening", "at once: {facts}");
    assert_eq!(facts["address"], "https://ela.city/", "{facts}");
    desk.until("the start", |facts| {
        facts["stage"] == "opening" && desk.engine.launches.load(Ordering::SeqCst) == 1
    })
    .await;
    desk.ask("open", json!({ "address": "example.com" }))
        .await
        .unwrap();
    let only_the_last = |facts: &Value| {
        let shown = format!("{} {}", facts["address"], facts["tabs"]);
        assert!(!shown.contains("ela.city"), "{facts}");
        assert_eq!(facts["said"], Value::Null, "{facts}");
    };
    let still_opening = async || {
        let facts = desk.ask("state", json!({})).await.unwrap();
        only_the_last(&facts);
        assert_eq!(facts["stage"], "opening", "{facts}");
        assert_eq!(facts["address"], "https://example.com/", "{facts}");
        assert_eq!(facts.get("picture"), None, "{facts}");
    };
    still_opening().await;

    // The first page is there, and nobody sees it: not while Home asks for its
    // tabs, and not while it takes the address.
    desk.engine.slow.store(false, Ordering::SeqCst);
    desk.engine.go_on.notify_one();
    desk.engine.until_waited(1).await;
    still_opening().await;
    desk.engine.go_on.notify_one();
    desk.engine.until_waited(2).await;
    still_opening().await;

    desk.engine.slow_tabs.store(false, Ordering::SeqCst);
    desk.engine.go_on.notify_one();
    let facts = desk
        .until("the page", |facts| {
            only_the_last(facts);
            facts["stage"] == "open"
        })
        .await;
    assert_eq!(addresses(&facts), ["https://example.com/"]);
    assert_eq!(desk.engine.launches.load(Ordering::SeqCst), 1);
    desk.over().await;
}

/// The page is there a moment before its tabs are. An address that comes then
/// waits for them, and nobody waits for the page.
#[tokio::test]
async fn an_address_that_comes_before_the_tabs_waits_for_them() {
    let desk = Desk::new(true, Engine::default()).await;
    desk.engine.slow_tabs.store(true, Ordering::SeqCst);
    desk.ask("open", json!({ "address": "ela.city" }))
        .await
        .unwrap();
    desk.engine.until_waited(1).await;
    let facts = desk.ask("state", json!({})).await.unwrap();
    assert_eq!(addresses(&facts), ["https://ela.city/"]);

    let typed = desk.ask("open", json!({ "address": "example.com" }));
    tokio::time::timeout(Duration::from_secs(10), typed)
        .await
        .expect("the person waits for nothing")
        .unwrap();
    let facts = desk.ask("state", json!({})).await.unwrap();
    assert_eq!(
        (&facts["stage"], &facts["address"]),
        (&json!("opening"), &json!("https://example.com/")),
        "{facts}"
    );
    assert_eq!(facts.get("picture"), None, "{facts}");

    desk.engine.slow_tabs.store(false, Ordering::SeqCst);
    desk.engine.go_on.notify_one();
    let facts = desk
        .until("the page", |facts| facts["stage"] == "open")
        .await;
    assert_eq!(addresses(&facts), ["https://example.com/"]);
    assert_eq!(desk.engine.count("tabs", "navigate"), 1);
    assert_eq!(desk.engine.count("browser_command", ""), 0);
    assert_eq!(desk.engine.launches.load(Ordering::SeqCst), 1);
    desk.over().await;
}

/// Between the press and the start Home looks at the permission. The person
/// does not read in that moment that nothing opens.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_press_is_a_start_from_its_first_moment() {
    let desk = Desk::new(true, Engine::default()).await;
    desk.engine.slow.store(true, Ordering::SeqCst);
    for start in 1..=20 {
        desk.ask("open", json!({ "address": "ela.city" }))
            .await
            .unwrap();
        while desk.engine.launches.load(Ordering::SeqCst) < start {
            let facts = desk.ask("state", json!({})).await.unwrap();
            assert_eq!(facts["stage"], "opening", "start {start}: {facts}");
            assert_eq!(facts["address"], "https://ela.city/", "{facts}");
        }
        desk.ask("close", json!({})).await.unwrap();
        desk.engine.go_on.notify_one();
        desk.until("the end", |facts| facts["stage"] == "closed")
            .await;
    }
    ended(&desk.state.data_dir, &desk.run);
}

/// The Engine names the page before until the new one comes. The person does not.
#[tokio::test]
async fn the_address_that_a_person_typed_stays_while_its_page_is_on_the_way() {
    let desk = Desk::new(true, Engine::default()).await;
    desk.opened("ela.city").await;
    let shown = async || addresses(&desk.ask("state", json!({})).await.unwrap()).join(" ");
    desk.engine.slow_pages.store(true, Ordering::SeqCst);
    desk.ask("open", json!({ "address": "example.com" }))
        .await
        .unwrap();
    assert_eq!(shown().await, "https://example.com/");
    // Whoever stops it stands on the page before again.
    desk.ask("stop", json!({})).await.unwrap();
    assert_eq!(shown().await, "https://ela.city/");

    // An address that comes to nothing, as one that is a download does.
    desk.ask("open", json!({ "address": "example.org" }))
        .await
        .unwrap();
    assert_eq!(shown().await, "https://example.org/");
    desk.engine.slow_pages.store(false, Ordering::SeqCst);
    desk.until("the page before", |facts| {
        addresses(facts) == ["https://ela.city/"]
    })
    .await;

    // Another tab keeps its own address, and the new page its own.
    desk.engine.slow_pages.store(true, Ordering::SeqCst);
    desk.ask("open", json!({ "address": "example.net" }))
        .await
        .unwrap();
    desk.ask("new-tab", json!({ "address": "news.example" }))
        .await
        .unwrap();
    assert_eq!(shown().await, "https://example.net/ https://news.example/");
    desk.engine.tabs.lock().unwrap()[0].1 = "https://www.example.net/".into();
    desk.until("the new page", |facts| {
        addresses(facts) == ["https://www.example.net/", "https://news.example/"]
    })
    .await;
    desk.over().await;
}

#[tokio::test]
async fn a_file_request_belongs_to_the_page_still_on_screen() {
    let desk = Desk::new(true, Engine::default()).await;
    desk.opened("ela.city").await;
    desk.engine.slow_pages.store(true, Ordering::SeqCst);
    desk.ask("open", json!({ "address": "next.example" }))
        .await
        .unwrap();
    desk.engine.asks_for_a_file("tab:1");
    let facts = desk
        .until("file request", |facts| facts["asks_file"].is_object())
        .await;
    assert_eq!(addresses(&facts), ["https://next.example/"]);
    assert_eq!(facts["asks_file"]["address"], "https://ela.city/");
    // The page goes on. Its request keeps the address that it came with.
    desk.engine.tabs.lock().unwrap()[0].1 = "https://next.example/".into();
    desk.engine.slow_pages.store(false, Ordering::SeqCst);
    let facts = desk
        .until("the next page", |facts| {
            facts["tabs"][0]["loading"] == false
        })
        .await;
    assert_eq!(facts["asks_file"]["address"], "https://ela.city/");
    desk.over().await;
}

/// One part of a file of four bytes.
fn part_of_four(request: &str, from: usize, bytes: &[u8]) -> Value {
    json!({
        "request": request, "name": "a", "size": 4, "from": from,
        "part": base64::engine::general_purpose::STANDARD.encode(bytes),
    })
}

/// Two tabs ask, and the person goes from one to the other.
#[tokio::test]
async fn a_file_request_names_the_address_that_asked_whichever_way_a_person_goes() {
    let desk = Desk::new(true, Engine::default()).await;
    let first = desk.opened("ela.city").await["front"].clone();
    let asked = |facts: &Value| facts["asks_file"]["address"].clone();
    let state = async || desk.ask("state", json!({})).await.unwrap();
    let show = async |tab: &Value| {
        desk.ask("show-tab", json!({ "tab": tab })).await.unwrap();
        desk.ask("state", json!({})).await.unwrap()
    };
    // It asks after Home's last look, and the person opens a tab before the next.
    desk.engine.slow_looks.store(true, Ordering::SeqCst);
    desk.engine.until_waited(1).await;
    let one = desk.engine.asks_for_a_file("tab:1");
    let second = desk
        .ask("new-tab", json!({ "address": "other.example" }))
        .await
        .unwrap()["tab"]
        .clone();
    let facts = state().await;
    assert_eq!(facts["front"], second);
    assert_eq!(facts["asks_file"], Value::Null, "nothing asks here");
    assert_eq!(asked(&show(&first).await), "https://ela.city/");

    // The first page shows another address, and the second comes forward in between.
    desk.engine.tabs.lock().unwrap()[0].1 = "https://next.example/".into();
    let facts = show(&second).await;
    assert_eq!(facts["asks_file"], Value::Null);
    let facts = show(&first).await;
    assert_eq!(facts["tabs"][0]["address"], "https://next.example/");
    assert_eq!(asked(&facts), "https://ela.city/");
    assert_eq!(facts["asks_file"]["request"], one);

    // A website puts its own new tab in front. No deed of the person says so.
    desk.engine.front.store(1, Ordering::SeqCst);
    desk.engine.asks_for_a_file(second.as_str().unwrap());
    desk.engine.slow_looks.store(false, Ordering::SeqCst);
    desk.engine.go_on.notify_one();
    desk.until("the tab that came by itself", |facts| {
        asked(facts) == "https://other.example/"
    })
    .await;
    desk.over().await;
}

/// The person answers one website, and another one is in front when it comes.
#[tokio::test]
async fn a_file_and_a_no_go_only_to_the_request_that_they_answer() {
    let desk = Desk::new(true, Engine::default()).await;
    let first = desk.opened("ela.city").await["front"].clone();
    let state = async || desk.ask("state", json!({})).await.unwrap();
    let one = desk.engine.asks_for_a_file("tab:1");
    desk.until("the first wish", |facts| {
        facts["asks_file"]["request"] == *one
    })
    .await;
    // Home still reads the first tab, and the second stands in front already.
    desk.engine.slow_looks.store(true, Ordering::SeqCst);
    desk.engine.until_waited(1).await;
    let at_the_engine = desk.engine.tabs.lock().unwrap().len();
    desk.engine
        .tabs
        .lock()
        .unwrap()
        .push(("tab:2".into(), "https://other.example/".into()));
    desk.engine.front.store(at_the_engine, Ordering::SeqCst);
    let two = desk.engine.asks_for_a_file("tab:2");
    for (deed, params) in [
        ("give-file", part_of_four(&one, 0, b"abcd")),
        ("refuse-file", json!({ "request": one })),
    ] {
        assert_eq!(state().await["asks_file"]["request"], *one);
        assert!(desk.ask(deed, params).await.is_err(), "{deed}");
        let waiting = desk.engine.choosers.lock().unwrap();
        assert_eq!(waiting["tab:1"]["request_id"], *one, "{deed}");
        assert_eq!(waiting["tab:2"]["request_id"], *two, "{deed}");
    }

    // Home knows of the second tab now, and refuses by itself.
    let asked = desk.engine.asked.lock().unwrap().len();
    desk.ask("show-tab", json!({ "tab": "tab:2" }))
        .await
        .unwrap();
    assert_eq!(state().await["asks_file"]["request"], *two);
    desk.ask("give-file", part_of_four(&two, 0, b"ab"))
        .await
        .unwrap();
    for (deed, params) in [
        ("give-file", part_of_four(&one, 0, b"abcd")),
        ("refuse-file", json!({ "request": one })),
    ] {
        let no = desk.ask(deed, params).await.unwrap_err();
        assert_eq!(no.why, Why::NotFound, "{deed}");
    }
    // Neither took anything from the file that goes to the second.
    desk.ask("give-file", part_of_four(&two, 2, b"cd"))
        .await
        .unwrap();
    let events = desk.engine.asked.lock().unwrap()[asked..].to_vec();
    let events: Vec<_> = events
        .iter()
        .map(|event| (&event["type"], &event["request_id"]))
        .collect();
    assert_eq!(
        events,
        [
            (&json!("tabs"), &Value::Null),
            (&json!("file_upload"), &json!(two))
        ]
    );

    // The first still waits, and takes a no.
    desk.ask("show-tab", json!({ "tab": first })).await.unwrap();
    assert_eq!(state().await["asks_file"]["request"], *one);
    desk.ask("refuse-file", json!({ "request": one }))
        .await
        .unwrap();
    assert_eq!(state().await["asks_file"], Value::Null);
    assert!(desk.engine.choosers.lock().unwrap().is_empty());
    desk.engine.slow_looks.store(false, Ordering::SeqCst);
    desk.engine.go_on.notify_one();
    desk.over().await;
}

/// The Engine took the answer to one website. Before Home hears so, another tab
/// is in front, and it asks as well.
#[tokio::test]
async fn a_late_word_about_one_file_leaves_the_next_request_standing() {
    for deed in ["give-file", "refuse-file"] {
        let desk = Desk::new(true, Engine::default()).await;
        desk.opened("ela.city").await;
        let one = desk.engine.asks_for_a_file("tab:1");
        desk.until("the first wish", |facts| {
            facts["asks_file"]["request"] == *one
        })
        .await;
        desk.engine.slow_files.store(true, Ordering::SeqCst);
        let params = match deed {
            "give-file" => part_of_four(&one, 0, b"abcd"),
            _ => json!({ "request": one }),
        };
        let two = tokio::join!(desk.ask(deed, params), async {
            desk.engine.until_waited(1).await;
            desk.ask("new-tab", json!({ "address": "other.example" }))
                .await
                .unwrap();
            // From here on nobody looks: what stands there is of Home's own memory.
            let two = desk.engine.asks_for_a_file("tab:2");
            desk.until("the second wish", |facts| {
                facts["asks_file"]["request"] == *two
            })
            .await;
            desk.engine.slow_looks.store(true, Ordering::SeqCst);
            desk.engine.until_waited(2).await;
            desk.engine.go_on.notify_waiters();
            two
        });
        two.0.unwrap();
        let facts = desk.ask("state", json!({})).await.unwrap();
        assert_eq!(facts["asks_file"]["request"], *two.1, "{deed}");
        desk.engine.slow_looks.store(false, Ordering::SeqCst);
        desk.engine.go_on.notify_one();
        desk.over().await;
    }
}

/// The one rule: a request without a proper name, or without the address of a
/// website, is shown to nobody and gets nothing. The person reads why, once.
#[tokio::test]
async fn a_request_that_names_no_website_gets_no_file() {
    let desk = Desk::new(true, Engine::default()).await;
    desk.opened("ela.city").await;
    let long = json!(format!("file-chooser:{}", "1".repeat(33)));
    let (address, request_id) = ("address", "request_id");
    for (name, value, why) in [
        (address, None, "file_older_home"),
        (address, Some(Value::Null), "file_without_name"),
        (address, Some(json!("")), "file_without_name"),
        (address, Some(json!("https://")), "file_without_name"),
        (address, Some(json!("https:///")), "file_without_name"),
        (address, Some(json!("https:// ")), "file_without_name"),
        (address, Some(json!("https://?x")), "file_without_name"),
        (address, Some(json!("https://user@")), "file_without_name"),
        (
            address,
            Some(json!("https://\u{200b}")),
            "file_without_name",
        ),
        (address, Some(json!("ftp://ela.city/")), "file_without_name"),
        (address, Some(json!("about:blank")), "file_without_name"),
        (
            address,
            Some(json!("data:text/html,x")),
            "file_without_name",
        ),
        (request_id, Some(Value::Null), "file_without_name"),
        (
            request_id,
            Some(json!("file-chooser:")),
            "file_without_name",
        ),
        (
            request_id,
            Some(json!("file-chooser:A")),
            "file_without_name",
        ),
        (request_id, Some(json!("other:1")), "file_without_name"),
        (request_id, Some(long), "file_without_name"),
    ] {
        let case = format!("{name} {value:?}");
        let mut request = json!(desk.engine.asks_for_a_file("tab:1"));
        {
            let mut choosers = desk.engine.choosers.lock().unwrap();
            let wish = choosers.get_mut("tab:1").unwrap().as_object_mut().unwrap();
            wish.remove(name);
            if let Some(value) = value {
                if name == request_id {
                    request = value.clone();
                }
                wish.insert(name.into(), value);
            }
        }
        let facts = desk.until("the word", |facts| facts["notice"] == why).await;
        assert_eq!(facts["asks_file"], Value::Null, "{case}");
        let request = request.as_str().unwrap_or("null");
        for (deed, params) in [
            ("give-file", part_of_four(request, 0, b"abcd")),
            ("refuse-file", json!({ "request": request })),
        ] {
            let no = desk.ask(deed, params).await.unwrap_err();
            assert_eq!(no.why, Why::NotFound, "{deed} {case}");
        }
        desk.ask("seen", json!({})).await.unwrap();
        let facts = desk.ask("state", json!({})).await.unwrap();
        assert_eq!(facts["notice"], Value::Null, "{case}");
    }
    for (kind, command) in [
        ("file_upload", ""),
        ("tabs", "refuse_file"),
        ("tabs", "seen"),
    ] {
        assert_eq!(desk.engine.count(kind, command), 0, "{kind} {command}");
    }
    // The next one has a name, and stands there.
    let request = desk.engine.asks_for_a_file("tab:1");
    let facts = desk
        .until("the wish", |facts| {
            facts["asks_file"]["request"] == *request
        })
        .await;
    assert_eq!(facts["notice"], Value::Null);
    desk.over().await;
}

#[tokio::test]
async fn switching_and_stopping_one_slow_tab_keeps_the_other_destination() {
    let desk = Desk::new(true, Engine::default()).await;
    let first = desk.opened("ela.city").await["front"].clone();
    desk.engine.slow_pages.store(true, Ordering::SeqCst);
    desk.ask("open", json!({ "address": "first.example" }))
        .await
        .unwrap();
    let second = desk
        .ask("new-tab", json!({ "address": "news.example" }))
        .await
        .unwrap();
    desk.ask("open", json!({ "address": "second.example" }))
        .await
        .unwrap();
    desk.ask("show-tab", json!({ "tab": first })).await.unwrap();
    let facts = desk.ask("state", json!({})).await.unwrap();
    assert_eq!(facts["front"], first);
    assert_eq!(
        addresses(&facts),
        ["https://first.example/", "https://second.example/"]
    );
    desk.ask("stop", json!({ "tab": second["tab"] }))
        .await
        .unwrap();
    let facts = desk.ask("state", json!({})).await.unwrap();
    assert_eq!(
        addresses(&facts),
        ["https://first.example/", "https://news.example/"]
    );
    desk.over().await;
}

#[tokio::test]
async fn a_typed_address_belongs_to_the_named_tab_even_when_another_is_in_front() {
    let desk = Desk::new(true, Engine::default()).await;
    let first = desk.opened("ela.city").await["front"].clone();
    let second = desk
        .ask("new-tab", json!({ "address": "news.example" }))
        .await
        .unwrap();
    desk.engine.slow_pages.store(true, Ordering::SeqCst);
    desk.ask("open", json!({ "tab": first, "address": "example.com" }))
        .await
        .unwrap();
    let facts = desk.ask("state", json!({})).await.unwrap();
    assert_eq!(facts["front"], second["tab"]);
    assert_eq!(
        addresses(&facts),
        ["https://example.com/", "https://news.example/"]
    );
    desk.over().await;
}

#[tokio::test]
async fn a_navigation_reply_alone_supersedes_an_older_look() {
    let desk = Desk::new(true, Engine::default()).await;
    desk.opened("ela.city").await;
    desk.engine.slow_looks.store(true, Ordering::SeqCst);
    desk.engine.until_waited(1).await;
    desk.engine.slow_pages.store(true, Ordering::SeqCst);
    // Stop at the return from go. The caller has had no chance to process the reply.
    gateway_browser_app::navigate_for_test(&desk.state, &desk.context, &desk.run).await;
    desk.engine.go_on.notify_one();
    desk.engine.until_waited(2).await;
    let facts = desk.ask("state", json!({})).await.unwrap();
    assert_eq!(addresses(&facts), ["https://example.com/"]);
    assert_eq!(facts["tabs"][0]["loading"], true);
    desk.engine.slow_looks.store(false, Ordering::SeqCst);
    desk.engine.go_on.notify_one();
    desk.over().await;
}

#[tokio::test]
async fn what_the_engine_said_before_an_address_was_typed_changes_nothing() {
    let desk = Desk::new(true, Engine::default()).await;
    desk.opened("ela.city").await;
    desk.engine.slow_looks.store(true, Ordering::SeqCst);
    desk.engine.until_waited(1).await;
    desk.engine.slow_pages.store(true, Ordering::SeqCst);
    desk.ask("open", json!({ "address": "example.com" }))
        .await
        .unwrap();
    desk.engine.go_on.notify_one();
    // The next look has begun, so the answer of the one before is taken up.
    desk.engine.until_waited(2).await;
    let facts = desk.ask("state", json!({})).await.unwrap();
    assert_eq!(addresses(&facts), ["https://example.com/"]);
    desk.engine.slow_looks.store(false, Ordering::SeqCst);
    desk.engine.go_on.notify_one();
    desk.over().await;
}

#[tokio::test]
async fn a_late_failure_does_not_stand_over_a_newer_address() {
    let desk = Desk::new(true, Engine::default()).await;
    *desk.engine.fails_start.lock().unwrap() = Some(SOUND_FAILED);
    desk.engine.slow.store(true, Ordering::SeqCst);
    desk.ask("open", json!({ "address": "ela.city" }))
        .await
        .unwrap();
    let facts = desk
        .until("the start", |facts| {
            facts["stage"] == "opening" && desk.engine.launches.load(Ordering::SeqCst) == 1
        })
        .await;
    assert_eq!(facts["waits_for"], "browser", "{facts}");
    desk.ask("open", json!({ "address": "news.example" }))
        .await
        .unwrap();
    desk.engine.slow.store(false, Ordering::SeqCst);
    desk.engine.go_on.notify_one();
    let facts = desk
        .until("the page", |facts| {
            assert_eq!(facts["said"], Value::Null, "{facts}");
            facts["stage"] == "open" && facts["many_tabs"] == true
        })
        .await;
    assert_eq!(facts["said"], Value::Null, "{facts}");
    assert_eq!(addresses(&facts), ["https://news.example/"]);
    desk.over().await;
}

#[tokio::test]
async fn a_late_failure_of_a_closed_start_says_nothing() {
    let desk = Desk::new(true, Engine::default()).await;
    *desk.engine.fails_start.lock().unwrap() = Some(SOUND_FAILED);
    desk.engine.slow.store(true, Ordering::SeqCst);
    desk.ask("open", json!({ "address": "ela.city" }))
        .await
        .unwrap();
    let facts = desk
        .until("the start", |facts| {
            facts["stage"] == "opening" && desk.engine.launches.load(Ordering::SeqCst) == 1
        })
        .await;
    assert_eq!(facts["waits_for"], "browser", "{facts}");
    desk.ask("close", json!({})).await.unwrap();
    let facts = desk.ask("state", json!({})).await.unwrap();
    assert_eq!(facts["waits_for"], "end", "{facts}");
    desk.engine.slow.store(false, Ordering::SeqCst);
    desk.engine.go_on.notify_one();
    let facts = desk
        .until("the end of the start", |facts| facts["stage"] == "closed")
        .await;
    assert_eq!(facts["said"], Value::Null, "{facts}");
    ended(&desk.state.data_dir, &desk.run);
}

/// The person changes the display or the way out while a page is on its way.
#[tokio::test]
async fn a_choice_made_while_a_page_opens_counts_for_that_page() {
    let desk = Desk::new(true, Engine::default()).await;
    let choices = desk.ask("choices", json!({})).await.unwrap();
    let id = choices["displays"][0]["id"].clone();
    desk.engine.slow.store(true, Ordering::SeqCst);
    desk.ask("open", json!({ "address": "ela.city" }))
        .await
        .unwrap();
    desk.until("the start", |facts| {
        facts["stage"] == "opening" && desk.engine.launches.load(Ordering::SeqCst) == 1
    })
    .await;
    desk.ask("choose", json!({ "display": id })).await.unwrap();
    desk.engine.slow.store(false, Ordering::SeqCst);
    desk.engine.go_on.notify_one();
    let facts = desk
        .until("the page on the chosen display", |facts| {
            facts["stage"] == "open" && desk.engine.launches.load(Ordering::SeqCst) == 2
        })
        .await;
    assert_eq!(facts["display"], id);
    assert_eq!(addresses(&facts), ["https://ela.city/"]);
    assert_eq!(desk.engine.closes.load(Ordering::SeqCst), 1);
    desk.engine.closes.store(0, Ordering::SeqCst);
    desk.over().await;
}

#[tokio::test]
async fn an_app_that_is_gone_while_a_page_opens_leaves_no_engine_behind() {
    let desk = Desk::new(true, Engine::default()).await;
    desk.engine.slow.store(true, Ordering::SeqCst);
    desk.ask("open", json!({ "address": "ela.city" }))
        .await
        .unwrap();
    desk.until("the start", |facts| {
        facts["stage"] == "opening" && desk.engine.launches.load(Ordering::SeqCst) == 1
    })
    .await;
    ended(&desk.state.data_dir, &desk.run);
    desk.engine.go_on.notify_one();
    desk.over().await;
    assert_eq!(
        desk.engine.launches.load(Ordering::SeqCst),
        desk.engine.closes.load(Ordering::SeqCst)
    );
}

#[tokio::test]
async fn another_person_and_a_session_that_ended_get_nothing() {
    let desk = Desk::new(true, Engine::default()).await;
    desk.opened("ela.city").await;
    let guest = passkey_authority_with_name_role(
        desk.path(),
        Some("Guest"),
        crate::auth::RuntimePrincipalRole::Guest,
    );
    let guest = context_of(desk.path(), &guest);
    let other = answer(&desk.state, &guest, &desk.run, "state", json!({}))
        .await
        .unwrap_err();
    assert_eq!(other.why, Why::Denied);
    let mine = answer(
        &desk.state,
        &guest,
        "run:guest",
        "open",
        json!({ "address": "ela.city" }),
    )
    .await;
    mine.unwrap();
    let mut news = changes();
    let facts = loop {
        let facts = answer(&desk.state, &guest, "run:guest", "state", json!({}))
            .await
            .unwrap();
        if !facts["said"].is_null() || facts["stage"] == "open" {
            break facts;
        }
        let _ = tokio::time::timeout(Duration::from_secs(5), news.recv()).await;
    };
    assert_eq!(facts["stage"], "open", "{facts}");
    let profiles = desk.engine.profiles.lock().unwrap().clone();
    assert_eq!(profiles.len(), 2, "each person has their own Engine");
    assert_ne!(profiles[0]["disk_path"], profiles[1]["disk_path"]);
    assert_ne!(profiles[0]["profile_key"], profiles[1]["profile_key"]);
    ended(&desk.state.data_dir, "run:guest");

    let now = crate::auth::now_ts();
    crate::auth::revoke_session_grant(desk.path(), desk.context.session_id(), now).unwrap();
    let refusal = desk.ask("reload", json!({})).await.unwrap_err();
    assert_eq!(refusal.why, Why::Denied, "{refusal:?}");
    // The Engine ends all the same.
    desk.over().await;
}

#[tokio::test]
async fn every_operation_of_the_list_is_there_and_no_other() {
    let desk = Desk::new(true, Engine::default()).await;
    for (operation, _) in operations(Service::Browser) {
        if let Err(refusal) = desk.ask(operation, json!({})).await {
            assert!(
                !refusal.said.contains("no operation"),
                "{operation}: {refusal:?}"
            );
            assert!(!refusal.said.is_empty());
        }
    }
    for wrong in ["", "State", "reset", "page/input"] {
        assert_eq!(
            desk.ask(wrong, json!({})).await.unwrap_err().why,
            Why::NotFound,
            "{wrong}"
        );
    }
    ended(&desk.state.data_dir, &desk.run);
}

/// The app as people build it, in a Runtime, with Home's page on the other
/// side. Only the Engine is a stand-in.
#[tokio::test(flavor = "multi_thread")]
async fn the_built_app_opens_websites_in_tabs_and_the_engine_ends_with_its_window() {
    let desk = Desk::new(true, Engine::default()).await;
    let data = desk.path().to_path_buf();
    let runs = crate::bundle_start_tests::browser_app::Runs::new(&data).await;
    let _door = home_door::host(&data, desk.state.provider_registry.clone().unwrap());
    let _home = gateway_router(desk.state.clone());
    let person = desk.context.principal_id().to_owned();

    // As a launch from Home: the app may ask before Home has noted it.
    let opening = home_door::launching(&data);
    let run = runs.start(&person).await;
    home_door::record_release_launch(&data, &run, "browser", &desk.context);
    drop(opening);
    let mut page = runs.page(&run, &person).await;
    // Home tells the process of its apps what is new by the name of the app.
    // This one has another name, so the test passes it on.
    let (screen, mine, mut news) = (page.screen.clone(), run.clone(), changes());
    tokio::spawn(async move {
        loop {
            match news.recv().await {
                Ok(changed) if changed.run != mine => {}
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                _ => screen.service_changed(Service::Browser),
            }
        }
    });
    page.does(json!({ "window_shown": "wide" }));
    runs.until((&mut page, &run), "the bar", |page| {
        page.elements.contains_key("address")
    })
    .await;

    let go = |address: &str| {
        let value = json!({ "id": "address", "value": { "text": address } });
        json!({ "form_sent": ["address-form", [value]] })
    };
    let shown = |page: &crate::bundle_start_tests::screen_kit::Page| {
        let picture = page.elements.get("picture")?["surface"]["shows"].as_str()?;
        let address = page.elements["address"]["field"]["value"].as_str()?;
        Some((picture.to_owned(), address.to_owned()))
    };
    runs.until((&mut page, &run), "the first page from the icon", |page| {
        page.elements.contains_key("new-tab")
            && shown(page).is_some_and(|(_, address)| address == "https://ela.city/")
    })
    .await;
    page.does(go("news.example"));
    // The button for tabs comes when the Engine has said that it has them.
    runs.until((&mut page, &run), "the website and its tabs", |page| {
        page.elements.contains_key("new-tab")
            && shown(page).is_some_and(|(_, address)| address == "https://news.example/")
    })
    .await;
    page.does(json!({ "pressed": "new-tab" }));
    runs.until((&mut page, &run), "a second tab", |page| {
        page.elements.contains_key("tabs")
    })
    .await;
    page.does(go("shop.example"));
    runs.until((&mut page, &run), "the second website", |page| {
        shown(page).is_some_and(|(_, address)| address == "https://shop.example/")
    })
    .await;
    let addresses: Vec<String> = {
        let tabs = desk.engine.tabs.lock().unwrap();
        tabs.iter().map(|(_, address)| address.clone()).collect()
    };
    assert_eq!(
        addresses,
        ["https://news.example/", "https://shop.example/"]
    );
    assert_eq!(desk.engine.launches.load(Ordering::SeqCst), 1);

    // The name of the picture opens it for Home's page, and the app has no more.
    let (picture, _) = shown(&page).unwrap();
    let connect = json!({ "type": "connect" });
    let connected = display(&desk.state, &desk.context, &run, &picture, connect).await;
    assert_eq!(
        connected.unwrap()["display"]["display_generation"],
        GENERATIONS[0]
    );

    // Browser has nothing to save, so it ends with its window.
    page.does(json!("window_closed"));
    assert!(page.screen.is_left(Duration::from_secs(20)).await);
    runs.ends_well(&run).await;
    assert!(page.screen.is_closed());
    ended(&data, &run);
    let closes = async {
        while desk.engine.closes.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let closed = tokio::time::timeout(Duration::from_secs(30), closes).await;
    closed.expect("the Engine ends with the window");
}
