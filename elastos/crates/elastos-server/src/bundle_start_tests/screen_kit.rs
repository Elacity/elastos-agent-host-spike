//! The example `examples/screen-kit`, started as people start an app, with
//! Home's page on the other side.
use super::*;
use elastos_compute::providers::screen::{AppScreen, PageSays, Upload};
use serde_json::{json, Value};
use std::collections::BTreeSet;

pub(crate) fn kit_source() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../examples/screen-kit")
}

/// The example as people build it, once per test process.
pub(crate) fn kit() -> &'static (String, Vec<u8>) {
    static KIT: std::sync::OnceLock<(String, Vec<u8>)> = std::sync::OnceLock::new();
    KIT.get_or_init(|| {
        let source = kit_source();
        let mut manifest: Value =
            serde_json::from_slice(&fs::read(source.join("capsule.json")).unwrap()).unwrap();
        manifest["entrypoint"] = json!(ENTRYPOINT);
        let built = tempfile::tempdir().unwrap();
        crate::runtime::tests::build_guest_component(&source, built.path());
        let program = fs::read(built.path().join("screen-kit.component.wasm")).unwrap();
        (manifest.to_string(), program)
    })
}

pub(crate) fn two_selector_guest() -> Vec<u8> {
    // Return the concatenated Message bodies on the second delivery.
    let source = include_str!("../../../../tests/fixtures/components/v2-resident.wat");
    let rewrite = |wat: &str, from: &str, to: &str| -> String {
        assert!(
            wat.contains(from),
            "fixture edit removed the selector instrumentation anchor: {from}"
        );
        let next = wat.replacen(from, to, 1);
        assert_ne!(next, wat, "selector instrumentation missed: {from}");
        next
    };
    let wat = rewrite(
        source,
        "    ;; A blocked async read",
        r#"
    (global $out (mut i32) (i32.const 4096))
    (func $observe (result i32)
      i32.const 128 i32.load8_u i32.const 2 i32.ne if unreachable end
      global.get $out i32.const 132 i32.load i32.const 136 i32.load memory.copy
      global.get $out i32.const 4096 i32.ne
      global.get $out i32.const 136 i32.load i32.add global.set $out
      if
        i32.const 1 i32.const 0 i32.const 4096
        global.get $out i32.const 4096 i32.sub call $done
        i32.const 1 return
      end
      i32.const 0)
    ;; A blocked async read"#,
    );
    let wat = rewrite(&wat, "br_if $again)", "if OBSERVE br $again end)");
    let wat = rewrite(&wat, "call $next return", "OBSERVE call $next return");
    assert_eq!(wat.matches("OBSERVE").count(), 2);
    let wat = wat.replace("OBSERVE", "call $observe if i32.const 0 return end");
    assert!(!wat.contains("OBSERVE"));
    assert_eq!(wat.matches("call $observe").count(), 2);
    wat::parse_str(wat).unwrap()
}

fn selection_manifest() -> String {
    let mut manifest = modular_manifest();
    let ui = "elastos:ui@0.3";
    manifest["wit_interfaces"][ui] = elastos_common::earlier_interfaces(&[ui])[ui].clone().into();
    manifest.to_string()
}

#[tokio::test]
async fn catalogue_start_and_reopen_deliver_both_selections_to_one_guest() -> anyhow::Result<()> {
    use crate::resource_bridge::BridgePrincipal;
    use crate::runtime::{tests::wait_v2_status, LaunchSelector};

    let publisher = key(67);
    let home = Home::trusting(&[&publisher]).await;
    let data = home.data();
    empty_installed_inventory(&data);
    let cid = home
        .staged(
            "selection",
            &selection_manifest(),
            &two_selector_guest(),
            &publisher,
        )
        .await;
    write_approved_publishers_config(&data, &[&publisher]);
    let runtime = &home.runtime;
    crate::app_install::install_or_update_staged_app(runtime, &data, &cid).await?;
    let open = |selector| {
        let person = Some(BridgePrincipal::for_test(PERSON));
        Box::pin(runtime.start_home_app(&data, &cid, person, Some(selector)))
    };
    let (first, _) = open(LaunchSelector::Start(json!({"item":1})))
        .await
        .unwrap();
    wait_capsule_running(runtime, &first.id.0).await;
    let (second, _) = open(LaunchSelector::OpenRun {
        run: first.id.0.clone(),
        start: json!({"item":2}),
    })
    .await
    .unwrap();
    assert_eq!(first.id, second.id);
    let ended = wait_v2_status(runtime, &first.id.0, false).await;
    let report = ended.cause.unwrap();
    assert!(
        report.ends_with(r#"denied: {"item":1}{"item":2}"#),
        "{report}"
    );
    Ok(())
}

#[tokio::test]
async fn catalogue_gateway_delivers_selections_and_reopens_an_exiting_guest() -> anyhow::Result<()>
{
    let publisher = key(67);
    let server = ServerHome::trusting(&publisher).await;
    let data = server.bridge.data();
    let runtime = &server.bridge.runtime;
    let _sign_ins = sign_ins_of(&data);
    empty_installed_inventory(&data);
    let cid = server
        .bridge
        .staged_bytes(
            "selection",
            &selection_manifest(),
            &two_selector_guest(),
            &publisher,
        )
        .await;
    write_approved_publishers_config(&data, &[&publisher]);
    let router = notes_gateway(&data, &cid).await?;
    let _host = crate::api::home_door::host(&data, Arc::new(ProviderRegistry::new()));
    let transport = (server.app, server.shell_token);
    let open = async |item: u32, run: Option<&str>| {
        let mut query = json!({"start": json!({"item": item}).to_string()});
        if let Some(run) = run {
            query["open_run"] = run.into();
        }
        let body = json!({"target":"modular-context", "query":query});
        let launch = notes_request(&router, &data, "home", "/api/apps/home/launch", body);
        let (status, body) = APP_RUNTIME
            .scope(transport.clone(), Box::pin(launch))
            .await
            .unwrap();
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["launch_status"], "launched", "{body}");
        body["capsule_id"].as_str().unwrap().to_owned()
    };
    for exiting in [false, true] {
        let first = if exiting {
            let old = open(0, None).await;
            wait_capsule_running(runtime, &old).await;
            let guests = runtime.component_guests().unwrap();
            guests
                .testing_close_selector_grants(&elastos_common::CapsuleId::new(&old))
                .await;
            assert!(runtime.get_capsule(&old).await.unwrap().ended_at.is_none());
            let fresh = open(1, Some(&old)).await;
            assert_ne!(fresh, old);
            assert!(runtime.get_capsule(&old).await.unwrap().ended_at.is_some());
            fresh
        } else {
            open(1, None).await
        };
        wait_capsule_running(runtime, &first).await;
        assert_eq!(open(2, Some(&first)).await, first);
        let ended = crate::runtime::tests::wait_v2_status(runtime, &first, false).await;
        let report = ended.cause.unwrap();
        assert!(
            report.ends_with(r#"denied: {"item":1}{"item":2}"#),
            "{report}"
        );
    }
    Ok(())
}

/// Who opens something in an app is there, and the app works in their window. An
/// app that Home opens with nothing in it, to have it ready, was not used.
#[tokio::test]
async fn an_app_is_used_where_somebody_opens_something_in_it() -> anyhow::Result<()> {
    let publisher = key(67);
    let server = ServerHome::trusting(&publisher).await;
    let data = server.bridge.data();
    let _sign_ins = sign_ins_of(&data);
    empty_installed_inventory(&data);
    let (manifest, guest) = (selection_manifest(), two_selector_guest());
    let cid = server
        .bridge
        .staged_bytes("selection", &manifest, &guest, &publisher)
        .await;
    write_approved_publishers_config(&data, &[&publisher]);
    let router = notes_gateway(&data, &cid).await?;
    let _host = crate::api::home_door::host(&data, Arc::new(ProviderRegistry::new()));
    let transport = (server.app, server.shell_token);
    let open = async |query: Value| {
        let body = json!({"target": "modular-context", "query": query});
        let launch = notes_request(&router, &data, "home", "/api/apps/home/launch", body);
        let launch = APP_RUNTIME.scope(transport.clone(), Box::pin(launch));
        let (status, body) = launch.await.unwrap();
        assert_eq!(status, StatusCode::OK, "{body}");
        let run = body["capsule_id"].as_str().unwrap();
        crate::api::home_door::used_for_test(&data, run)
    };
    let opened = open(json!({})).await;
    assert_eq!(opened, (None, 0), "nobody opened anything");
    let (used, starts) = open(json!({"start": r#"{"item":1}"#})).await;
    assert!(used.is_some(), "somebody opened an item");
    assert_eq!(starts, 1, "Home heard it before the app did");
    Ok(())
}

/// Home's page, as far as it can see the app.
pub(crate) struct Page {
    pub(crate) screen: Arc<AppScreen>,
    after: u64,
    pub(crate) elements: std::collections::BTreeMap<String, Value>,
    rows: std::collections::BTreeMap<u64, Value>,
    text: String,
}

impl Page {
    pub(crate) fn of(screen: Arc<AppScreen>) -> Self {
        Self {
            screen,
            after: 0,
            elements: Default::default(),
            rows: Default::default(),
            text: String::new(),
        }
    }

    async fn look(&mut self) {
        let wait = Duration::from_secs(20);
        let view = self.screen.look(self.after, wait).await;
        let view = view.expect("the app goes on");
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
        if let Some(rows) = window["rows"]["table"]["rows"].as_array() {
            for row in rows {
                self.rows.insert(row[0].as_u64().unwrap(), row[1].clone());
            }
        }
        for text in window["texts"].as_array().unwrap() {
            self.text = text["text"].as_str().unwrap().to_owned();
        }
    }

    pub(crate) async fn until(&mut self, what: &str, is: impl Fn(&Self) -> bool) {
        for _ in 0..200 {
            if is(self) {
                return;
            }
            self.look().await;
        }
        panic!("{what}: {:?}", self.elements.get("did"));
    }

    pub(crate) fn does(&self, what: Value) {
        let said = json!({ "did": { "window": 0, "seen": self.after, "what": what } });
        let said: PageSays = serde_json::from_value(said).unwrap();
        let answer = self.screen.hear(vec![said]).remove(0);
        answer.unwrap_or_else(|why| panic!("{what}: {why}"));
    }

    /// Whether these words stand anywhere on the screen.
    pub(crate) fn shows(&self, words: &str) -> bool {
        let elements = self.elements.values();
        elements
            .chain(self.rows.values())
            .any(|it| it.to_string().contains(words))
    }

    fn said(&self) -> &str {
        self.elements["did"]["status"]["text"].as_str().unwrap()
    }
}

/// Every kind of element comes from a real program to Home's page, and what
/// the person does goes back: a press, a long list, a file, a text of two, and
/// a picture that moves.
pub(crate) async fn meets_a_person(page: &mut Page) {
    page.until("the first screen", |page| page.elements.contains_key("did"))
        .await;
    page.does(json!({ "window_shown": "wide" }));
    page.does(json!({ "pressed": "ask-name" }));
    page.until("its own picture and a dialog", |page| {
        page.elements.contains_key("sunrise") && page.elements.contains_key("rename")
    })
    .await;
    let kinds: BTreeSet<String> = page
        .elements
        .values()
        .map(|body| match body {
            Value::String(kind) => kind.clone(),
            body => body.as_object().unwrap().keys().next().unwrap().clone(),
        })
        .collect();
    // `progress` stands there only while something is on its way.
    assert_eq!(kinds.len(), 21, "{kinds:?}");
    assert!(page.screen.picture("sunrise").is_some());

    page.does(json!({ "typed": ["new-name", "My kit"] }));
    page.does(json!({ "confirmed": "rename" }));
    page.until("the new name", |page| page.said().contains("My kit"))
        .await;
    assert!(!page.elements.contains_key("rename"));

    page.does(json!({ "page_shown": ["tabs", "files"] }));
    page.does(json!({ "rows_wanted": ["table", 1, 4_900, 100] }));
    page.until("the last rows", |page| page.rows.contains_key(&4_999))
        .await;
    assert_eq!(page.rows[&4_999]["cells"][0][0]["text"], "Piece 5000");

    let upload = Upload {
        window: 0,
        id: "open".into(),
        name: "letter.txt".into(),
        media_type: "text/plain".into(),
        size: 5,
    };
    let file = page.screen.begin_upload(upload).await.unwrap();
    page.screen.put_upload(&file, 0, b"hello").unwrap();
    page.screen
        .give_files((0, page.after), "open", None, &[file], Vec::new())
        .unwrap();
    page.until("the file", |page| {
        page.elements
            .get("shown-text")
            .is_some_and(|text| text["text"]["spans"][0]["text"] == "hello")
    })
    .await;

    page.does(json!({ "page_shown": ["tabs", "notes"] }));
    page.until("the text of the app", |page| page.text.contains("TODO"))
        .await;

    page.does(json!({ "page_shown": ["tabs", "game"] }));
    page.does(json!({ "pressed": "play" }));
    for first in [true, false, false] {
        let next = page.screen.next_media(0, "game-picture", first);
        let next = tokio::time::timeout(Duration::from_secs(20), next).await;
        let message = next.expect("a picture in time").expect("a picture");
        // Two-byte colours, the whole of 160 by 90 points.
        assert_eq!(message.len(), 10 + 160 * 90 * 2);
        assert_eq!(message[..10], [1, 1, 0, 0, 0, 0, 0, 160, 0, 90]);
    }
    // The button says "Pause" by now. Whoever still sees "Play" meant that.
    let what = json!({ "did": { "window": 0, "seen": page.after, "what": { "pressed": "play" } } });
    let late = page
        .screen
        .hear(vec![serde_json::from_value(what).unwrap()]);
    assert!(late[0].is_err(), "{late:?}");
    let label = |page: &Page| page.elements["play"]["button"]["label"] == "Pause";
    page.until("the button that stops it", label).await;
    page.does(json!({ "pressed": "play" }));
}

/// The screen, once the app has begun.
#[cfg(unix)]
pub(crate) async fn screen_of(runtime: &Runtime, id: &str, person: &str) -> Arc<AppScreen> {
    for _ in 0..1000 {
        if let Some(screen) = runtime.app_screen(id, "screen-kit", person).await {
            return screen;
        }
        let app = runtime.get_capsule(id).await.expect("the app");
        assert!(app.ended_at.is_none(), "{}: {:?}", app.name, app.cause);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the kit has no screen");
}

/// The kit, installed and started by its name as Home does it. It belongs to
/// one person, and it ends when they close it.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn the_kit_shows_every_element_and_hears_its_person() {
    let publisher = key(67);
    let (provider, _worker) = crate::worker_load_installed_tests::provider_with_worker().await;
    let home = Home::with_provider(&[&publisher], provider).await;
    empty_installed_inventory(&home.data());
    let (manifest, program) = kit();
    let cid = home
        .staged("screen-kit", manifest, program, &publisher)
        .await;
    let person = Some(crate::resource_bridge::BridgePrincipal::for_test(PERSON));
    let data = home.data();
    let started = home.runtime.start_resident_by_bundle(&data, &cid, person);
    let id = started.await.unwrap().0.id.0;
    let screen = screen_of(&home.runtime, &id, PERSON).await;
    for (app, who) in [("screen-kit", "person:other"), ("documents", PERSON)] {
        assert!(home.runtime.app_screen(&id, app, who).await.is_none());
    }
    let mut page = Page::of(screen);
    meets_a_person(&mut page).await;

    page.does(json!("window_closed"));
    assert!(page.screen.is_left(Duration::from_secs(20)).await);
    let app = home.runtime.get_capsule(&id).await.unwrap();
    assert!(app.ended_at.is_none(), "{:?}", app.cause);
    home.runtime.stop(&app.handle.unwrap()).await.unwrap();
    assert!(page.screen.is_closed());
    assert!(page.screen.look(page.after, Duration::ZERO).await.is_none());
}

/// The person closes the app and opens it again at once, before Home has ended
/// it. The new window shows the app, and never that it has stopped.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn an_app_that_is_opened_again_while_it_closes_is_there() {
    use crate::api::screen_routes::end_when_left;

    let publisher = key(69);
    let (provider, _worker) = crate::worker_load_installed_tests::provider_with_worker().await;
    let home = Home::with_provider(&[&publisher], provider).await;
    let (data, runtime) = (home.data(), &home.runtime);
    empty_installed_inventory(&data);
    let (manifest, program) = kit();
    let cid = home
        .staged("screen-kit", manifest, program, &publisher)
        .await;
    write_approved_publishers_config(&data, &[&publisher]);
    let installed = crate::app_install::install_or_update_staged_app(runtime, &data, &cid);
    installed.await.unwrap();
    let open = || async {
        let person = Some(crate::resource_bridge::BridgePrincipal::for_test(PERSON));
        let started = Box::pin(runtime.start_resident_by_bundle(&data, &cid, person)).await;
        started.unwrap().0.id.0
    };
    let goes_on = |id: String| async move {
        let app = runtime.get_capsule(&id).await.expect("the app");
        app.ended_at.is_none()
    };
    let shown = json!({ "window_shown": "wide" });
    let limit = Duration::from_secs(2);

    let id = open().await;
    let page = Page::of(screen_of(runtime, &id, PERSON).await);
    page.does(shown.clone());
    let joins = runtime.opening_joins(&id);
    page.does(json!("window_closed"));
    assert_eq!(open().await, id, "it has not ended, so the launch joins it");
    // The page of the new window takes a moment.
    let ends = end_when_left(runtime, &page.screen, false, joins, limit);
    let comes = async {
        tokio::time::sleep(limit / 4).await;
        assert!(goes_on(id.clone()).await, "the new window finds it stopped");
        page.does(shown);
    };
    assert!(!tokio::join!(ends, comes).0);
    assert!(goes_on(id.clone()).await);

    // The new window never comes: nothing keeps the app.
    let joins = runtime.opening_joins(&id);
    page.does(json!("window_closed"));
    assert_eq!(open().await, id);
    assert!(end_when_left(runtime, &page.screen, false, joins, limit).await);
    assert!(page.screen.is_closed());

    // Home has decided to end it, and has not begun: the launch starts anew.
    let id = open().await;
    let joins = runtime.opening_joins(&id);
    assert_eq!(runtime.close_opening(&id, joins), Ok(()));
    assert!(goes_on(id.clone()).await);
    assert_ne!(open().await, id);
}

/// The preview on an author's computer draws the small screen. For this app it
/// says so at once and does not show an empty page.
#[tokio::test(flavor = "multi_thread")]
async fn the_small_preview_says_that_it_does_not_draw_this_app() {
    let publisher = key(68);
    let home = Home::trusting(&[&publisher]).await;
    let (manifest, program) = kit();
    let folder = home.bundle("screen-kit", manifest, program);
    let signature = home.dir.path().join("kit.sig.json");
    let cid = bundle_cid(&folder).unwrap();
    fs::write(&signature, signed(&cid, &publisher)).unwrap();
    let preview = crate::dev_host::DevHost::start(crate::dev_host::DevHostConfig {
        home: home.data(),
        bundle_dir: folder,
        signature_path: signature,
        trusted_verifying_key_hex: Some(hex::encode(publisher.verifying_key().as_bytes())),
        port: 0,
    });
    let said = preview.await.err().expect("no preview").to_string();
    assert!(
        said.contains("elastos:ui@0.3: test it with cargo test"),
        "{said}"
    );
}
