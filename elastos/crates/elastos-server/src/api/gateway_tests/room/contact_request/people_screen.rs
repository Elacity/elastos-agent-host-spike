//! People as a person runs it: the built app, the door through which it asks,
//! and the contacts of a real Home behind that.

use super::*;
use crate::api::home_door::{self, HostedHome};
use crate::binaries::{run_isolated_with, Needs};
use crate::resource_bridge::BridgePrincipal;
use crate::runtime::{LaunchInput, LaunchSelector, Runtime};
use elastos_compute::providers::screen::{AppScreen, PageSays};
use elastos_runtime::capability::pending::PendingRequestStore;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

const SOON: Duration = Duration::from_secs(60);

fn source() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../capsules/_next/people")
}

/// The app as people install it, built once per test process.
fn app() -> &'static Path {
    static APP: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    let built = APP.get_or_init(|| {
        let source = source();
        let built = tempfile::tempdir().unwrap();
        crate::runtime::tests::build_guest_component(&source, built.path());
        let folder = built.path().join("people");
        std::fs::create_dir_all(folder.join("icons")).unwrap();
        for file in ["capsule.json", "icons/icon-128.png"] {
            std::fs::copy(source.join(file), folder.join(file)).unwrap();
        }
        let program = "people.component.wasm";
        std::fs::copy(built.path().join(program), folder.join(program)).unwrap();
        built
    });
    Box::leak(built.path().join("people").into_boxed_path())
}

/// Runs the test in a process of its own, as every test that starts workers.
fn alone(test: &str) -> bool {
    let here = module_path!().split_once("::").unwrap().1;
    let needs = [Needs::Worker, Needs::Guest(&source())];
    run_isolated_with(&format!("{here}::{test}"), &needs)
}

/// The screen, once the app has begun. A launch from Home answers only then; a
/// start inside a test answers before.
async fn screen_of(runtime: &Runtime, run: &str, person: &str) -> Arc<AppScreen> {
    for _ in 0..1000 {
        if let Some(screen) = runtime.app_screen(run, "people", person).await {
            return screen;
        }
        let app = runtime.get_capsule(run).await.expect("People");
        assert!(app.ended_at.is_none(), "People ended: {:?}", app.cause);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("People has no screen");
}

/// People, open for the person of `home`, with Home's page on the other side.
struct Open {
    screen: Arc<AppScreen>,
    run: String,
    runtime: Arc<Runtime>,
    asked: Arc<PendingRequestStore>,
    after: u64,
    elements: BTreeMap<String, Value>,
    /// The rows of each list, with the version they belong to.
    lists: BTreeMap<String, (u64, BTreeMap<u64, Value>)>,
    _door: HostedHome,
    _folders: [tempfile::TempDir; 2],
}

impl Open {
    async fn by(home: &ContactRequestHome, start: Option<Value>) -> Self {
        use elastos_runtime::capability::{CapabilityManager, CapabilityStore};
        let data = home.dir.path();
        let registry = Arc::new(elastos_runtime::provider::ProviderRegistry::new());
        let door = home_door::host(data, registry.clone());
        // Home's own functions, which answer for its services.
        let _pages = contact_request_router(data, &home.service, &home.chat);
        let (provider, release) = crate::worker_load_installed_tests::provider_with_worker().await;
        let storage = tempfile::tempdir().unwrap();
        let kept = elastos_storage::providers::LocalFSProvider::new(storage.path());
        let runtime = Arc::new(Runtime::with_providers_and_component(
            Arc::new(kept.await.unwrap()),
            Vec::new(),
            Some(provider),
        ));
        runtime
            .configure_capsule_admission(data, &[], true)
            .await
            .unwrap();
        let audit = Arc::new(elastos_runtime::primitives::audit::AuditLog::new());
        let rights = Arc::new(CapabilityManager::new(
            Arc::new(CapabilityStore::new()),
            audit.clone(),
            Arc::new(elastos_runtime::primitives::metrics::MetricsManager::new()),
        ));
        let asked = Arc::new(PendingRequestStore::new(audit));
        runtime
            .set_provider_registry(registry, rights, asked.clone(), data.to_path_buf())
            .await;
        runtime.serve_screens(data);

        let context =
            require_carried_home_launch_token(data, &home.authority.people_token, &["people"])
                .unwrap()
                .context;
        let person = context.principal_id();
        write_test_capsule_manifest(data, "people");
        // As Home opens an app of its release: the app runs, and Home then
        // writes down for whom.
        let opening = home_door::launching(data);
        let started = runtime.start_local_with_signer(
            app(),
            Vec::new(),
            Some(BridgePrincipal::for_test(person)),
            None,
            start.map(|start| LaunchInput::Selector(LaunchSelector::Start(start))),
        );
        let started = started.await.map_err(|error| format!("{error:?}"));
        let run = started.unwrap().0.id.0;
        home_door::record_release_launch(data, &run, "people", &context);
        drop(opening);
        let screen = screen_of(&runtime, &run, person).await;
        let mut open = Self {
            screen,
            run,
            runtime,
            asked,
            after: 0,
            elements: BTreeMap::new(),
            lists: BTreeMap::new(),
            _door: door,
            _folders: [release, storage],
        };
        // As Home's page does when it draws the window: an app that was opened by
        // its icon hears this first.
        open.until("a screen", |open| !open.elements.is_empty())
            .await;
        open.does(json!({ "window_shown": "wide" })).await;
        open.until("the three pages", |open| {
            open.elements.contains_key("where")
        })
        .await;
        open
    }

    async fn look(&mut self) {
        let view = self.screen.look(self.after, Duration::from_secs(2)).await;
        let Some(view) = view else {
            // It has ended, and the Runtime writes down why in a moment.
            screen_of(&self.runtime, &self.run, "nobody").await;
            unreachable!("nobody has no screen");
        };
        // As Home's page does: the marks round the words of others go.
        let view = view.to_string().replace(['\u{2068}', '\u{2069}'], "");
        let view: Value = serde_json::from_str(&view).unwrap();
        self.after = view["revision"].as_u64().unwrap();
        let window = &view["windows"][0];
        for element in window["elements"].as_array().unwrap() {
            let id = element["id"].as_str().unwrap().to_owned();
            self.elements.insert(id, element["body"].clone());
        }
        if let Some(order) = window["order"].as_array() {
            let there = |id: &String| order.iter().any(|it| it == id.as_str());
            self.elements.retain(|id, _| there(id));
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
            if since.elapsed() > SOON {
                let shown = self.elements.keys().map(|id| (id, self.line(id)));
                let shown: Vec<_> = shown.filter(|(_, line)| !line.is_empty()).collect();
                panic!("People never showed {what}: {shown:#?} {:?}", self.lists);
            }
            self.look().await;
        }
    }

    /// One thing the person does. A screen that changed meanwhile refuses it,
    /// and then they do it again on the newer one.
    async fn does(&mut self, what: Value) {
        let mut refused = String::new();
        for _ in 0..20 {
            let said = json!({ "did": { "window": 0, "seen": self.after, "what": what } });
            let said: PageSays = serde_json::from_value(said.clone()).unwrap();
            match self.screen.hear(vec![said]).remove(0) {
                Ok(_) => return,
                Err(why) if why.why == elastos_compute::providers::screen::words::Why::Conflict => {
                    refused = format!("{why:?}");
                    self.look().await;
                }
                Err(why) => panic!("{what}: {why:?}"),
            }
        }
        panic!("refused all the time before {what}: {refused}");
    }

    async fn told(&mut self, words: &str) {
        self.until(words, |open| open.line("told") == words).await;
    }

    /// The words of a text, a status or a field.
    fn line(&self, id: &str) -> String {
        let body = self.elements.get(id).unwrap_or(&Value::Null);
        if let Some(spans) = body["text"]["spans"].as_array() {
            return spans.iter().filter_map(|it| it["text"].as_str()).collect();
        }
        let said = [&body["status"]["text"], &body["field"]["value"]];
        let said = said.into_iter().find_map(Value::as_str);
        said.unwrap_or_default().to_owned()
    }

    fn whole(&self, list: &str) -> bool {
        let now = &self.elements[list]["rows"];
        self.lists
            .get(list)
            .is_some_and(|(version, rows)| now["version"] == *version && now["total"] == rows.len())
            || now["total"] == 0
    }

    /// The rows of a list, as Home's page asks for them: key, name and state.
    async fn rows(&mut self, list: &str) -> Vec<(String, String, String)> {
        for _ in 0..20 {
            if self.whole(list) {
                break;
            }
            let now = self.elements[list]["rows"].clone();
            let wanted = json!([list, now["version"], 0, now["total"]]);
            self.does(json!({ "rows_wanted": wanted })).await;
            let version = now["version"].clone();
            self.until("the rows", |open| {
                open.whole(list) || open.elements[list]["rows"]["version"] != version
            })
            .await;
        }
        if self.elements[list]["rows"]["total"] == 0 {
            return Vec::new();
        }
        let cell = |row: &Value, at: usize| row["cells"][at][0]["text"].as_str().unwrap().into();
        let rows = self.lists[list].1.values();
        rows.map(|row| {
            (
                row["key"].as_str().unwrap().into(),
                cell(row, 0),
                cell(row, 1),
            )
        })
        .collect()
    }

    async fn close(self) {
        let app = self.runtime.get_capsule(&self.run).await.unwrap();
        assert!(app.ended_at.is_none(), "{:?}", app.cause);
        self.runtime.stop(&app.handle.unwrap()).await.unwrap();
        assert!(self.screen.is_closed());
    }
}

/// What a person does in People happens in their Home, and what happens there
/// is what they see. Nobody is asked for a permission on the way.
#[tokio::test(flavor = "multi_thread")]
async fn people_shows_and_changes_the_contacts_of_its_person() {
    if !alone("people_shows_and_changes_the_contacts_of_its_person") {
        return;
    }
    let home = ContactRequestHome::new().await;
    home.show(vec![home.remote.advertisement.clone()]);
    let mut people = Open::by(&home, None).await;
    let own = home.local_profile.document().profile_did.clone();
    assert_eq!(people.line("people.title"), "Contacts (0)");
    assert_eq!(people.line("me.name"), "Local Profile");
    // The ID stands nowhere as text. Copy ID has it, and the picture.
    assert_eq!(people.elements["me.id.copy"]["button"]["copies"], own);
    assert!(people
        .elements
        .values()
        .all(|body| !body["text"].to_string().contains(&*own)));
    let picture = people.screen.picture("my-id").expect("the ID as a picture");
    assert!(picture.1.starts_with(b"\x89PNG"));
    assert!(people.asked.list_requests().await.is_empty());

    // Somebody who is public now is asked, and stands among the contacts.
    let near = people.rows("public.rows").await;
    assert_eq!((&*near[0].1, &*near[0].2), ("Remote", ""), "{near:?}");
    let ask = json!({ "row_pressed": ["public.rows", near[0].0, "add"] });
    people.does(ask).await;
    people.told("Request sent.").await;
    assert_eq!(home.outgoing_requests().len(), 1);
    let rows = people.rows("people.rows").await;
    assert_eq!(rows.len(), 1);
    assert_eq!((&*rows[0].1, &*rows[0].2), ("Remote", "Request sent"));

    // An ID that is typed is looked up, and nothing is sent for it.
    let remote = home.remote.did().to_owned();
    people.does(json!({ "typed": ["add.id", remote] })).await;
    people
        .until("who it is", |open| {
            open.line("add.who") == "You already sent Remote a request."
        })
        .await;
    let send = json!([{ "id": "add.id", "value": { "text": own } }]);
    people.does(json!({ "form_sent": ["add", send] })).await;
    people.told("That's your own ID.").await;
    assert_eq!(home.outgoing_requests().len(), 1);

    // Blocked after a question, seen under Blocked, and let in again.
    let key = rows[0].0.clone();
    people
        .does(json!({ "row_opened": ["people.rows", key] }))
        .await;
    people
        .until("the pane", |open| open.line("person.name") == "Remote")
        .await;
    people.does(json!({ "pressed": "person.block" })).await;
    let asks = |open: &Open| open.elements.contains_key("question");
    people.until("the question", asks).await;
    let blocked = || {
        let read = home.store.read_only_snapshot().unwrap();
        read.is_blocked(home.remote.did())
    };
    assert!(!blocked());
    people.does(json!({ "confirmed": "question" })).await;
    people.told("You blocked Remote.").await;
    assert!(blocked());
    assert_eq!(people.line("people.title"), "Contacts (0)");
    people
        .does(json!({ "chosen": ["people.show", ["blocked"]] }))
        .await;
    people
        .until("Blocked", |open| open.line("people.title") == "Blocked (1)")
        .await;
    let rows = people.rows("people.rows").await;
    assert_eq!((&*rows[0].1, &*rows[0].2), ("Remote", "Blocked"));
    let back = json!({ "row_pressed": ["people.rows", rows[0].0, "unblock"] });
    people.does(back).await;
    people.told("You unblocked Remote.").await;
    assert!(!blocked());

    // The own name is Home's name for this person at once.
    let name = json!([{ "id": "me.name", "value": { "text": "New Name" } }]);
    people.does(json!({ "form_sent": ["me", name] })).await;
    people.told("Profile saved.").await;
    let token = &home.authority.people_token;
    let path = "/api/apps/people/summary";
    let (_, summary) = home_test_get_json(&home.app, path, token, "null").await;
    assert_eq!(summary["identity"]["profile"]["display_name"], "New Name");

    // Something changed elsewhere in Home, and the page passes that on.
    let changed = || {
        let said = json!({ "changed": { "service": "contacts" } });
        serde_json::from_value::<PageSays>(said).unwrap()
    };
    let hash = home.incoming_request();
    people.screen.hear(vec![changed()]).remove(0).unwrap();
    people
        .until("who asks", |open| {
            open.line("asking.who") == "Requester wants to be your contact."
        })
        .await;
    let short = &hash[hash.len() - 48..];
    people
        .does(json!({ "pressed": format!("asking.{short}") }))
        .await;
    people.until("the question", asks).await;
    people.does(json!({ "confirmed": "question" })).await;
    people.told("You blocked Requester.").await;
    assert!(!people.elements.contains_key("asking"));

    // Signed out: the app keeps what it showed and gets nothing more.
    let now = crate::auth::now_ts();
    crate::auth::revoke_session_grant(home.dir.path(), &home.authority.session_id, now).unwrap();
    people.screen.hear(vec![changed()]).remove(0).unwrap();
    people
        .told("Home did not answer. What you see may be old.")
        .await;
    assert!(people.asked.list_requests().await.is_empty());
    people.close().await;
}

/// Chat opens People for somebody by their ID. It stands in the field, with
/// who that is, and nothing is sent before the person says so.
#[tokio::test(flavor = "multi_thread")]
async fn people_opens_with_the_id_it_was_opened_for() {
    if !alone("people_opens_with_the_id_it_was_opened_for") {
        return;
    }
    let home = ContactRequestHome::new().await;
    let unknown = RemotePerson::new("Unknown", home.now);
    let start = json!({ "did": unknown.did() });
    let mut people = Open::by(&home, Some(start)).await;
    let known = "Your Home does not know this person yet.";
    people
        .until("who it is", |open| open.line("add.who").starts_with(known))
        .await;
    assert_eq!(people.line("add.id"), unknown.did());
    assert!(home.outgoing_requests().is_empty());
    let send = json!([{ "id": "add.id", "value": { "text": unknown.did() } }]);
    people.does(json!({ "form_sent": ["add", send] })).await;
    people
        .until("the request", |open| {
            open.elements["people.rows"]["rows"]["total"] == 1
        })
        .await;
    assert_eq!(home.outgoing_requests().len(), 1);
    assert_eq!(people.line("add.id"), "");
    let title = people.line("people.title");
    assert_eq!(title, "Contacts (0)", "who was asked is no contact yet");
    people.close().await;
}
