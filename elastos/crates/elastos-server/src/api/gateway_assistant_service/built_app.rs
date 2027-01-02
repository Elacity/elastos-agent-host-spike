//! Assistant as a person runs it: the built program of
//! `capsules/assistant/sealed`, the door through which it asks, and Home's own
//! services behind that. Only the model is a stand-in.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use elastos_compute::providers::screen::{AppScreen, PageSays};
use elastos_runtime::capability::pending::PendingRequestStore;

use super::*;
use crate::api::home_door::{self, HostedHome};
use crate::binaries::{run_isolated_with, Needs};
use crate::resource_bridge::BridgePrincipal;
use crate::runtime::{LaunchInput, LaunchSelector, Runtime};

const SOON: Duration = Duration::from_secs(60);

fn source() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../capsules/assistant/sealed")
}

/// The app as a release has it, built once per test process.
fn app() -> &'static Path {
    static APP: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    let built = APP.get_or_init(|| {
        let source = source();
        let built = tempfile::tempdir().unwrap();
        crate::runtime::tests::build_guest_component(&source, built.path());
        let folder = built.path().join("assistant");
        std::fs::create_dir_all(folder.join("icons")).unwrap();
        for file in ["capsule.json", "icons/icon-128.png"] {
            std::fs::copy(source.join(file), folder.join(file)).unwrap();
        }
        let program = "assistant.component.wasm";
        std::fs::copy(built.path().join(program), folder.join(program)).unwrap();
        built
    });
    Box::leak(built.path().join("assistant").into_boxed_path())
}

/// A Home that opens the app for its owner.
struct Desk {
    state: GatewayState,
    context: HomeLaunchTokenContext,
    runtime: Arc<Runtime>,
    asked: Arc<PendingRequestStore>,
    _door: HostedHome,
    _folders: [tempfile::TempDir; 2],
}

impl Desk {
    async fn of(state: GatewayState, context: HomeLaunchTokenContext) -> Self {
        use elastos_runtime::capability::{CapabilityManager, CapabilityStore};
        let data = state.data_dir.clone();
        let registry = state.provider_registry.clone().unwrap();
        let door = home_door::host(&data, registry.clone());
        // Home's own functions, which answer for its services.
        let _pages = gateway_router(state.clone());
        let (provider, release) = crate::worker_load_installed_tests::provider_with_worker().await;
        let storage = tempfile::tempdir().unwrap();
        let kept = elastos_storage::providers::LocalFSProvider::new(storage.path());
        let runtime = Arc::new(Runtime::with_providers_and_component(
            Arc::new(kept.await.unwrap()),
            Vec::new(),
            Some(provider),
        ));
        let admission = runtime.configure_capsule_admission(&data, &[], true);
        admission.await.unwrap();
        let audit = Arc::new(elastos_runtime::primitives::audit::AuditLog::new());
        let rights = Arc::new(CapabilityManager::new(
            Arc::new(CapabilityStore::new()),
            audit.clone(),
            Arc::new(elastos_runtime::primitives::metrics::MetricsManager::new()),
        ));
        let asked = Arc::new(PendingRequestStore::new(audit));
        runtime
            .set_provider_registry(registry, rights, asked.clone(), data.clone())
            .await;
        runtime.serve_screens(&data);
        Self {
            state,
            context,
            runtime,
            asked,
            _door: door,
            _folders: [release, storage],
        }
    }

    /// Opens the app as Home does: it runs, and Home then writes down for whom.
    async fn open(&self, start: Option<Value>) -> Page {
        let (data, person) = (&self.state.data_dir, self.context.principal_id());
        let opening = home_door::launching(data);
        let started = self.runtime.start_local_with_signer(
            app(),
            Vec::new(),
            Some(BridgePrincipal::for_test(person)),
            None,
            start.map(|start| LaunchInput::Selector(LaunchSelector::Start(start))),
        );
        let started = started.await.map_err(|error| format!("{error:?}"));
        let run = started.unwrap().0.id.0;
        home_door::record_release_launch(data, &run, "assistant", &self.context);
        drop(opening);
        for _ in 0..1000 {
            if let Some(screen) = self.runtime.app_screen(&run, "assistant", person).await {
                let mut page = Page {
                    runtime: self.runtime.clone(),
                    screen,
                    run,
                    after: 0,
                    elements: BTreeMap::new(),
                    lists: BTreeMap::new(),
                };
                page.until("its first screen", |page| page.has("question"))
                    .await;
                page.does(json!({ "window_shown": "wide" })).await;
                return page;
            }
            let app = self.runtime.get_capsule(&run).await.expect("Assistant");
            assert!(app.ended_at.is_none(), "Assistant ended: {:?}", app.cause);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("Assistant has no screen");
    }

    async fn close(&self, page: Page) {
        page.does(json!("window_closed")).await;
        assert!(page.screen.is_left(Duration::from_secs(20)).await);
        let app = self.runtime.get_capsule(&page.run).await.unwrap();
        assert!(app.ended_at.is_none(), "{:?}", app.cause);
        self.runtime.stop(&app.handle.unwrap()).await.unwrap();
    }

    /// The conversations as Home keeps them, read as the page of before does.
    async fn kept(&self) -> Vec<Value> {
        let ask = Asker::new(&self.state, &self.context, "assistant").unwrap();
        let (state, headers) = ask.at();
        let answer = heard(gateway_assistant_workspace_v2::get(state, headers).await).await;
        assert!(answer.is_ok(), "{}", answer.body);
        let chats = answer.body["document"]["sessions"].as_array();
        chats.cloned().unwrap_or_default()
    }
}

/// Home's page, as far as it can see the app.
struct Page {
    runtime: Arc<Runtime>,
    screen: Arc<AppScreen>,
    run: String,
    after: u64,
    elements: BTreeMap<String, Value>,
    /// The rows of each list, with the version they belong to.
    lists: BTreeMap<String, (u64, BTreeMap<u64, Value>)>,
}

impl Page {
    fn has(&self, id: &str) -> bool {
        self.elements.contains_key(id)
    }

    /// Whether these words stand anywhere on the screen.
    fn shows(&self, words: &str) -> bool {
        let rows = self.lists.values().flat_map(|(_, rows)| rows.values());
        let mut all = self.elements.values().chain(rows);
        all.any(|it| it.to_string().contains(words))
    }

    async fn look(&mut self) {
        // As Home's page does for what is in view.
        for (id, body) in &self.elements {
            let list = &body["rows"];
            let (version, total) = (list["version"].as_u64(), list["total"].as_u64());
            let (Some(version), Some(total)) = (version, total) else {
                continue;
            };
            let held = self.lists.get(id).filter(|(of, _)| *of == version);
            if held.map_or(0, |(_, rows)| rows.len() as u64) < total {
                let wanted = json!({ "rows_wanted": [id, version, 0, total.min(200)] });
                self.does(wanted).await;
            }
        }
        let view = self.screen.look(self.after, Duration::from_secs(2)).await;
        let Some(view) = view else {
            // It has ended, and the Runtime writes down why in a moment.
            loop {
                let app = self.runtime.get_capsule(&self.run).await.unwrap();
                assert!(app.ended_at.is_none(), "Assistant ended: {:?}", app.cause);
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        self.after = view["revision"].as_u64().unwrap();
        let window = &view["windows"][0];
        for element in window["elements"].as_array().unwrap() {
            let id = element["id"].as_str().unwrap().to_owned();
            self.elements.insert(id, element["body"].clone());
        }
        if let Some(order) = window["order"].as_array() {
            let there = |id: &String| order.iter().any(|it| it == id.as_str());
            self.elements.retain(|id, _| there(id));
            self.lists.retain(|id, _| there(id));
        }
        for (list, part) in window["rows"].as_object().into_iter().flatten() {
            let version = part["version"].as_u64().unwrap();
            let held = self.lists.entry(list.clone()).or_default();
            if held.0 != version {
                *held = (version, BTreeMap::new());
            }
            for row in part["rows"].as_array().unwrap() {
                held.1.insert(row[0].as_u64().unwrap(), row[1].clone());
            }
        }
    }

    async fn until(&mut self, what: &str, is: impl Fn(&Self) -> bool) {
        let since = Instant::now();
        while !is(self) {
            let shown = (&self.elements, &self.lists);
            assert!(since.elapsed() < SOON, "never came: {what}: {shown:#?}");
            self.look().await;
        }
    }

    /// One thing the person does. A control that left meanwhile is no fault.
    async fn does(&self, what: Value) {
        let said = json!({ "did": { "window": 0, "seen": self.after, "what": what } });
        let said: PageSays = serde_json::from_value(said).unwrap();
        match self.screen.hear(vec![said]).remove(0) {
            Err(why) if why.why != Why::Conflict => panic!("{what}: {why:?}"),
            _ => {}
        }
    }

    async fn asks(&self, question: &str) {
        let field = json!([{ "id": "question", "value": { "text": question } }]);
        self.does(json!({ "form_sent": ["composer", field] })).await;
    }
}

/// A question goes from the program through the door to the model. Its answer
/// comes back while it is written, stands in the record that the page of before
/// reads, and is there again when the app is opened at this conversation.
/// Nobody is asked for a permission on the way.
#[tokio::test(flavor = "multi_thread")]
async fn the_built_app_asks_a_model_and_keeps_what_was_said() {
    let here = module_path!().split_once("::").unwrap().1;
    let test = "the_built_app_asks_a_model_and_keeps_what_was_said";
    let needs = [Needs::Worker, Needs::Guest(&source())];
    if !run_isolated_with(&format!("{here}::{test}"), &needs) {
        return;
    }
    let (dir, state, context, provides) = at_home().await;
    crate::auth::store_test_principal_root_protection(dir.path(), context.principal_id());
    provides.says("runs_create", vec![ok(json!({ "run_id": RUN }))]);
    let end = json!({ "schema": "elastos.model.output.text/v1", "text": "**RAL 9010** is warm." });
    provides.says(
        "runs_events",
        vec![
            page(1, false, vec![delta(1, "**RAL 9010**")]),
            page(2, false, vec![delta(2, " is warm.")]),
            page(3, false, vec![end_of(3, "output", end.clone())]),
            page(4, false, vec![end_of(4, "completed", end)]),
        ],
    );
    let desk = Desk::of(state, context).await;
    let mut page = desk.open(None).await;
    page.until("the model of this Home", |page| page.shows("Model: Qwen"))
        .await;
    // The dialog is there before its text goes in.
    page.does(json!({ "pressed": "write-long" })).await;
    page.until("a field for a long text", |page| page.has("long-text"))
        .await;
    page.does(json!({ "left": "asked" })).await;
    page.until("the conversation", |page| !page.has("long-text"))
        .await;
    // Nothing happens for a moment. A clock that counted the whole of a wait
    // that this question ends would be ahead from here on.
    page.look().await;
    let asked_at = now_ms();
    page.asks("Which white is warm?").await;
    page.until("the whole answer", |page| {
        page.shows("RAL 9010") && page.shows(" is warm.") && !page.has("stop")
    })
    .await;
    assert!(desk.asked.list_requests().await.is_empty());
    let asked = provides.heard("runs_create");
    assert_eq!(asked.len(), 1);
    let said = asked[0]["input"]["messages"].as_array().unwrap();
    assert_eq!(said.last().unwrap()["content"], "Which white is warm?");

    let since = Instant::now();
    let chat = loop {
        let kept = desk.kept().await;
        let whole = |chat: &&Value| {
            chat["messages"][1]["text"] == "**RAL 9010** is warm."
                && chat["lastTurn"]["state"] == "completed"
        };
        if let Some(chat) = kept.iter().find(whole) {
            break chat.clone();
        }
        assert!(since.elapsed() < SOON, "it was not kept: {kept:#?}");
        page.look().await;
    };
    assert_eq!(chat["messages"][0]["text"], "Which white is warm?");
    for message in 0..2 {
        let at = chat["messages"][message]["createdAt"].as_u64().unwrap();
        assert!(at.abs_diff(asked_at) < 30_000, "{at} is not {asked_at}");
    }
    page.does(json!({ "pressed": "new-chat" })).await;
    page.until("an empty conversation", |page| page.has("empty-title"))
        .await;
    desk.close(page).await;

    let start = json!({ "session_id": chat["id"] });
    let mut page = desk.open(Some(start)).await;
    page.until("the conversation again", |page| {
        page.shows("RAL 9010") && page.shows("Which white is warm?")
    })
    .await;
    assert_eq!(provides.heard("runs_create").len(), 1, "nothing asks twice");
    assert!(desk.asked.list_requests().await.is_empty());
    desk.close(page).await;
}
