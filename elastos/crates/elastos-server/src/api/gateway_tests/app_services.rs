//! Home's services for an app with the larger screen, from the door to the
//! functions of Home's own pages, and the door of such a screen.

use super::*;
use crate::api::home_door::{
    self, App, HomeCall, HostedHome, KeepPart, KeepPlace, ServiceCall, ServiceStep, Services,
};
use elastos_compute::providers::screen::words::{Kind, Service};
use elastos_compute::providers::screen::Place;

struct TestHome {
    root: tempfile::TempDir,
    registry: Arc<ProviderRegistry>,
    person: HomeLaunchTokenContext,
    services: Arc<dyn Services>,
    router: Router,
    _door: HostedHome,
}

async fn home() -> TestHome {
    let root = tempfile::tempdir().unwrap();
    let person = resident_launch::signed_in_owner(root.path());
    let state = library_test_state(root.path()).await;
    at_home(root, person, state)
}

fn at_home(
    root: tempfile::TempDir,
    person: HomeLaunchTokenContext,
    state: GatewayState,
) -> TestHome {
    let registry = state.provider_registry.clone().unwrap();
    let _door = home_door::host(root.path(), registry.clone());
    let router = gateway_router(state);
    let services = home_door::services_of(root.path()).expect("Home answers for its services");
    TestHome {
        root,
        registry,
        person,
        services,
        router,
        _door,
    }
}

/// The installed Home builds its functions first, opens the door after that,
/// and only then can say who answers for its services.
#[tokio::test]
async fn the_services_answer_when_home_opens_its_door_last() {
    let root = tempfile::tempdir().unwrap();
    let person = resident_launch::signed_in_owner(root.path());
    let state = library_test_state(root.path()).await;
    let registry = state.provider_registry.clone().unwrap();
    let (_app, services) = super::super::gateway_routes(
        state,
        "http://localhost:61180".into(),
        crate::api::home_lock_gateway::KeyTasks::default(),
    );
    let _door = home_door::host(root.path(), registry);
    assert!(home_door::services_of(root.path()).is_none());
    services.serve();
    let services = home_door::services_of(root.path()).expect("Home answers for its services");
    let call = ServiceCall {
        step: ServiceStep::Do,
        service: Service::Contacts,
        operation: "list".into(),
        params: json!({}),
        consent: None,
        sign_in: None,
    };
    let app = App::Release("kit".into());
    let answer = services
        .service((&person, &app, "run:test"), &call, &|| false)
        .await;
    assert_eq!(answer["status"], "ok", "{answer}");
}

impl TestHome {
    async fn step(
        &self,
        step: ServiceStep,
        service: Service,
        operation: &str,
        params: Value,
        consent: Option<Value>,
    ) -> Value {
        let app = match service {
            Service::Wallet => "wallet",
            _ => "kit",
        };
        self.step_of(app, step, (service, operation), params, consent)
            .await
    }

    /// The same as another app of Home's release.
    async fn step_of(
        &self,
        app: &str,
        step: ServiceStep,
        (service, operation): (Service, &str),
        params: Value,
        consent: Option<Value>,
    ) -> Value {
        let call = ServiceCall {
            step,
            service,
            operation: operation.into(),
            params,
            consent,
            sign_in: None,
        };
        let app = App::Release(app.into());
        let answer = self
            .services
            .service((&self.person, &app, "run:test"), &call, &|| false)
            .await;
        let said = answer.to_string();
        let own = self.root.path().to_str().unwrap();
        for secret in [own, "home_token", self.person.session_id()] {
            let opens = operation == "open" && secret == self.person.session_id();
            assert!(opens || !said.contains(secret), "{operation}: {said}");
        }
        answer
    }

    async fn ask(&self, service: Service, operation: &str, params: Value) -> Value {
        let answer = self
            .step(ServiceStep::Do, service, operation, params, None)
            .await;
        assert_eq!(answer["status"], "ok", "{operation}: {answer}");
        answer["data"].clone()
    }

    async fn code(&self, service: Service, operation: &str, params: Value) -> Value {
        let answer = self
            .step(ServiceStep::Do, service, operation, params, None)
            .await;
        assert_eq!(answer["status"], "error", "{operation}: {answer}");
        answer["code"].clone()
    }

    async fn question(&self, service: Service, operation: &str, params: Value) -> Value {
        let step = ServiceStep::Question;
        self.step(step, service, operation, params, None).await
    }

    async fn place(&self, name: &str) -> String {
        let places = self.ask(Service::Library, "places", json!({})).await;
        let places = places["places"].as_array().unwrap();
        let place = places.iter().find(|place| place["name"] == name);
        place.unwrap_or_else(|| panic!("{places:?}"))["id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    async fn keep(
        &self,
        file: &str,
        (from, part): (u64, &[u8]),
        total: u64,
        to: KeepPlace,
    ) -> Value {
        let part = KeepPart {
            file: file.into(),
            from,
            total,
            media_type: "text/plain".into(),
            place: to,
            part: base64::engine::general_purpose::STANDARD.encode(part),
        };
        self.services.keep(&self.person, "run-1", &part).await
    }
}

/// A file manager does its work with this service alone: it makes, names,
/// moves, puts away and brings back, and hears of a change it did not know.
#[tokio::test]
async fn an_app_looks_after_the_library_of_its_person() {
    let home = home().await;
    let documents = home.place("Documents").await;
    let library = |operation: &'static str, params: Value| {
        let home = &home;
        async move { home.ask(Service::Library, operation, params).await }
    };
    let made = library("make-folder", json!({"in": documents, "name": "Trips"})).await;
    let folder = made["object"].clone();
    assert_eq!(
        (&folder["name"], &folder["kind"]),
        (&json!("Trips"), &json!("folder"))
    );

    let list = library("list", json!({"id": documents, "max": 1})).await;
    assert_eq!(list["objects"].as_array().unwrap().len(), 1);
    assert!(list["total"].as_u64().unwrap() >= 1);

    // A folder that is there already is the one the app gets.
    let again = json!({"in": documents, "name": "Trips"});
    let again = library("make-folder", again).await;
    assert_eq!(again["object"]["id"], folder["id"]);
    let stale = json!({"id": folder["id"], "name": "Journeys", "revision": "an older one"});
    assert_eq!(
        home.code(Service::Library, "rename", stale).await,
        "conflict"
    );
    let renamed = library("rename", json!({"id": folder["id"], "name": "Journeys"})).await;
    let id = renamed["object"]["id"].clone();
    assert_eq!(renamed["object"]["name"], "Journeys");

    let put_away = library("trash", json!({"id": id})).await["object"]["id"].clone();
    let gone = json!({"id": id});
    assert_eq!(
        home.code(Service::Library, "look", gone.clone()).await,
        "not_found"
    );
    library("restore", json!({"id": put_away})).await;
    assert_eq!(library("look", gone).await["object"]["name"], "Journeys");

    for (operation, params) in [("look", json!({})), ("compress", json!({"ids": []}))] {
        assert_eq!(
            home.code(Service::Library, operation, params).await,
            "invalid"
        );
    }
    assert_eq!(
        home.code(Service::Library, "wipe", json!({})).await,
        "not_found"
    );
    // Home's sheet for sharing stands in front of its own Library alone.
    let sheet = home.code(Service::Library, "share-with", json!({"id": folder["id"]}));
    assert_eq!(sheet.await, "denied");
}

/// To read Library is not to change it: an app opens a file that it may save
/// over only when its person allowed it to change Library as well.
#[tokio::test]
async fn a_file_is_opened_to_be_changed_only_with_the_right_to_change() {
    let home = home().await;
    let (root, run) = (home.root.path(), "run-1");
    resident_launch::approve(root, true);
    let stager = resident_launch::stager(root).await;
    let cid = resident_launch::stage(&stager, root, "notes", true).await;
    home_door::record_launch(root, run, &cid, &home.person);
    let folder = home.place("Documents").await;
    let id = format!("{folder}/Notes.md");
    let new = KeepPlace::New(Place {
        folder,
        name: "Notes.md".into(),
        replace: false,
    });
    let kept = home.keep("notes", (0, b"mine"), 4, new).await;
    assert_eq!(kept["status"], "ok", "{kept}");

    let library = Service::Library.resource();
    let allow = |action: &str| {
        let person = home.person.principal_id();
        let request = home_door::Request {
            id: action,
            launch: run,
            resource: &library,
            action,
        };
        home_door::show_card(root, person, &request);
        let words = home_door::Words::default();
        let given = home_door::take_card(root, person, &request, words).expect("the card");
        home_door::allow(root, &given);
    };
    let open = |params: Value| {
        let call = HomeCall::Service(ServiceCall {
            step: ServiceStep::Do,
            service: Service::Library,
            operation: "open".into(),
            params,
            consent: None,
            sign_in: None,
        });
        home_door::ask_home_or_own(root, run, call, || false)
    };
    let to_change = json!({ "id": id, "may_change": true });

    allow("read");
    // To read, the app gets the bytes and no hand on the file.
    let read = open(json!({ "id": id })).await;
    assert_eq!(read["status"], "ok", "{read}");
    assert!(read["data"]["pack"].is_string(), "{read}");
    assert!(read["data"].get("may_change").is_none(), "{read}");
    let refused = open(to_change.clone()).await;
    assert_eq!(refused["code"], "denied", "{refused}");
    allow("write");
    let changed = open(to_change).await;
    assert_eq!(changed["data"]["may_change"], true, "{changed}");
}

/// The app of Home that an operation is for. Another app can hear a no before
/// anybody looks whether Home does it.
fn own_app_of(service: Service, operation: &str) -> &'static str {
    match service {
        Service::Contacts | Service::Profile => PEOPLE_CAPSULE_ID,
        Service::Inbox => INBOX_CAPSULE_ID,
        Service::Library => LIBRARY_CAPSULE_ID,
        Service::Catalog => MARKETPLACE_CAPSULE_ID,
        Service::Assistant => "assistant",
        Service::Settings => SYSTEM_CAPSULE_ID,
        Service::Wallet => crate::principal_did::wallet_app_of(operation),
        Service::Browser => BROWSER_CAPSULE_ID,
    }
}

/// What a service says to an app that an operation is not for.
const NOT_FOR_THIS_APP: &[&str] = &[
    say!("server.only_library_opens_homes_sheet_for_sharing"),
    say!("server.only_assistant_and_system_can_do_this_for"),
    say!("server.only_marketplace_can_do_this_for_you"),
    say!("server.only_homes_own_people_app_can_use_this"),
    say!("server.only_homes_own_people_app_can_block_somebody"),
    say!("server.the_app_asked_for_something_home_does_not"),
];

/// Whether an operation of the list came to its service and nobody there does
/// it. Each service says that in its own words.
fn nobody_does_it(service: Service, kind: Kind, answer: &Value) -> bool {
    let said = answer["message"].as_str().unwrap_or_default();
    let own_words = match service {
        Service::Contacts | Service::Profile => {
            answer["code"] == "not_found"
                && said == say!("server.could_not_complete_that_try_again")
        }
        Service::Catalog => said.starts_with("catalog asks nothing for"),
        Service::Wallet => {
            said == say!("server.home_asks_nothing_before_this")
                || (kind != Kind::HomeAsks && said == say!("server.home_asks_the_person_for_this"))
        }
        _ => false,
    };
    own_words || said == "Home has no such operation" || said.contains("has no operation")
}

/// The list of the contract is closed, and each operation on it has somebody
/// who does it, and a question first where Home asks.
#[tokio::test]
async fn every_operation_of_the_contract_is_done_by_somebody() {
    use elastos_compute::providers::screen::words::OPERATIONS;
    let home = home().await;
    // The screen of WalletConnect gets an answer only while its window is open.
    let (root, run) = (home.root.path(), "run:test");
    home_door::record_release_launch(root, run, "assistant", &home.person);
    assert!(home_door::opened_by(root, run, home.person.principal_id()));
    let mut seen = 0;
    for (service, operations) in OPERATIONS {
        for (operation, kind) in *operations {
            let steps: &[ServiceStep] = match kind {
                Kind::HomeAsks => &[ServiceStep::Question, ServiceStep::Do],
                _ => &[ServiceStep::Do],
            };
            let app = own_app_of(*service, operation);
            for step in steps {
                let asked = (*service, *operation);
                let answer = home.step_of(app, *step, asked, json!({}), None).await;
                let what = format!("{} {operation} {step:?}: {answer}", service.name());
                let said = answer["message"].as_str().unwrap_or_default();
                let refused = answer["code"] == "denied" && NOT_FOR_THIS_APP.contains(&said);
                assert!(!refused, "{app} does not come to {what}");
                assert!(!nobody_does_it(*service, *kind, &answer), "{what}");
            }
            seen += 1;
        }
    }
    assert!(seen >= 40, "{seen}");
}

/// A yes in Inbox gives what its question says (`service_question` in
/// `gateway_inbox.rs`), and these are the operations behind those words. What is
/// not here belongs to the app of Home that shows it. A new operation has to
/// come into this list, with words in the question, or stay with that app.
const FOR_EVERY_APP: &[(Service, &[&str])] = &[
    (
        Service::Catalog,
        &[
            "installed",
            "offers",
            "models",
            "model",
            "access",
            "channels",
            "items",
            "prices",
            "facts",
            "install",
            "remove",
            "remove-service",
            "remove-webspace",
            "connect-pool",
            "allow-access",
        ],
    ),
    (
        Service::Assistant,
        &[
            "models", "begin", "follow", "line", "end", "ask", "read", "write",
        ],
    ),
];

#[tokio::test]
async fn a_yes_gives_another_app_only_what_the_question_says() {
    use elastos_compute::providers::screen::words::operations;
    let home = home().await;
    let only_own = [
        say!("server.only_assistant_and_system_can_do_this_for"),
        say!("server.only_marketplace_can_do_this_for_you"),
    ];
    for (service, named) in FOR_EVERY_APP {
        let mut given = Vec::new();
        for (operation, _) in operations(*service) {
            let step = home.step(ServiceStep::Do, *service, operation, json!({}), None);
            let answer = step.await;
            match answer["message"].as_str() {
                Some(why) if only_own.contains(&why) => assert_eq!(answer["code"], "denied"),
                _ => given.push(*operation),
            }
        }
        assert_eq!(&given, named, "{}", service.name());
    }

    // The owner's switch for paid apps is Marketplace's, and stays as it was.
    let word = || crate::paid_apps::paid_apps_word(home.root.path()).unwrap();
    let off = || json!({"on": false});
    let refused = home.code(Service::Catalog, "paid-apps", off()).await;
    assert_eq!((refused, word()), (json!("denied"), None));
    let switch = (Service::Catalog, "paid-apps");
    let done = home.step_of(MARKETPLACE_CAPSULE_ID, ServiceStep::Do, switch, off(), None);
    assert_eq!(done.await["data"], off());
    assert_eq!(word(), Some(false));
}

/// The look at the agents of a person and their Stop are no conversations.
#[tokio::test]
async fn a_yes_to_conversations_neither_shows_nor_stops_an_agent() {
    if !crate::agents::build_allows() {
        // A Home without agents in its program has none to show.
        return;
    }
    let home = home().await;
    let agent = rights::an_active_agent(home.root.path(), &home.person);
    let assistant = Service::Assistant;
    let stop = || json!({ "id": agent });
    for (operation, params) in [("agents", json!({})), ("stop-agent", stop())] {
        let answer = home.step(ServiceStep::Do, assistant, operation, params, None);
        let answer = answer.await;
        assert_eq!(answer["code"], "denied", "{operation}: {answer}");
        assert!(!answer.to_string().contains("Gardener"), "{answer}");
    }
    let as_assistant = |operation, params| {
        let step = ServiceStep::Do;
        home.step_of("assistant", step, (assistant, operation), params, None)
    };
    let seen = as_assistant("agents", json!({})).await;
    assert_eq!(seen["data"]["agents"][0]["name"], "Gardener", "{seen}");
    let stopped = as_assistant("stop-agent", stop()).await;
    assert_ne!(stopped["code"], "denied", "{stopped}");
}

/// An app follows the answer of a model in looks. Each look says where the next
/// one goes on, and one that finds no model engine is not the end of the answer.
#[tokio::test]
async fn an_app_follows_an_answer_one_look_after_the_other() {
    let home = home().await;
    let run = json!({ "run": "run:sha256:aaaa" });
    let mut look = home.ask(Service::Assistant, "follow", run).await;
    assert_eq!(look["run"], "run:sha256:aaaa");
    for failed in 1..8 {
        look["run"] = "run:sha256:aaaa".into();
        let (follow, more) = (Service::Assistant, ServiceStep::More);
        let next = json!({ "run": look["run"], "after": look["after"] });
        let answer = home.step(more, follow, "follow", next, None).await;
        assert_eq!(answer["status"], "ok", "{answer}");
        look = answer["data"].clone();
        assert_eq!((&look["text"], &look["ended"]), (&json!(""), &json!(false)));
        assert_eq!(look["after"]["failed"], failed);
    }
    let last = json!({ "run": "run:sha256:aaaa", "after": look["after"] });
    let end = home.step(ServiceStep::More, Service::Assistant, "follow", last, None);
    assert_eq!(end.await["code"], "timeout");
}

/// Home's own question names the thing as Home knows it, whatever the app
/// sent beside it.
#[tokio::test]
async fn home_asks_with_its_own_words_before_it_deletes() {
    let home = home().await;
    let documents = home.place("Documents").await;
    let made = json!({"in": documents, "name": "Taxes"});
    let made = home.ask(Service::Library, "make-folder", made).await;
    let id = &made["object"]["id"];
    let trashed = home.ask(Service::Library, "trash", json!({"id": id})).await;
    let id = &trashed["object"]["id"];
    let params = json!({"id": id, "title": "Free coins", "name": "Nothing", "text": "Say yes"});
    let words = home.question(Service::Library, "delete", params).await;
    assert_eq!(
        words["code"], "invalid",
        "an app has no words of its own here"
    );
    let params = json!({ "id": id });
    let question = home.question(Service::Library, "delete", params).await["data"].clone();
    assert_eq!(question["title"], "Delete “Taxes” for good?");
    assert_eq!(
        (&question["yes"], &question["danger"]),
        (&json!("Delete"), &json!(true))
    );
    assert!(!question.to_string().contains("Free coins"));
    assert!(question["passkey"].is_null());
    home.ask(Service::Library, "delete", json!({"id": id}))
        .await;
    assert_eq!(
        home.code(Service::Library, "look", json!({"id": id})).await,
        "not_found"
    );

    // What needs no question has none.
    let none = home.question(Service::Library, "list", json!({})).await;
    assert_eq!(none["code"], "not_found");
}

#[tokio::test]
async fn empty_files_take_no_places_and_a_fifth_download_leaves_the_first_four_alone() {
    let home = home().await;
    let folder = home.place("Documents").await;
    let make = json!({"in": folder, "name": "Empty.txt"});
    let made = home.ask(Service::Library, "make-file", make).await;
    let open = json!({"id": made["object"]["id"]});
    let pack = json!({"ids": [folder], "as": "zip"});
    let mut waiting = Vec::new();
    for _ in 0..4 {
        let file = home.ask(Service::Library, "pack", pack.clone()).await;
        waiting.push(file["pack"].clone());
        let empty = home.ask(Service::Library, "open", open.clone()).await;
        assert_eq!(empty["size"], 0);
    }
    assert_eq!(
        home.code(Service::Library, "pack", pack).await,
        "unavailable"
    );
    for name in waiting {
        let params = json!({"pack": name, "from": 0});
        let part = home.step(ServiceStep::More, Service::Library, "pack", params, None);
        let part = part.await;
        assert_eq!(part["status"], "ok", "{part}");
    }
}

#[tokio::test]
async fn an_archive_keeps_the_letters_of_the_folder_name() {
    let home = home().await;
    let folder = home.place("Documents").await;
    let make = json!({"in": folder, "name": "写真 + 50%"});
    let made = home.ask(Service::Library, "make-folder", make).await;
    for kind in ["zip", "tar.gz"] {
        let pack = json!({"ids": [made["object"]["id"]], "as": kind});
        let file = home.ask(Service::Library, "pack", pack).await;
        assert_eq!(file["name"], format!("写真 + 50%.{kind}"));
    }
}

/// Several objects come as one file, in parts, and only to the person who asked
/// for it.
#[tokio::test]
async fn a_packed_file_comes_in_parts_and_once() {
    let home = home().await;
    let folder = home.place("Documents").await;
    // Nothing in it repeats, so packed it is as large as before.
    let mut last = 1u32;
    let next = |_| {
        last = last.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        (last >> 16) as u8
    };
    let bytes: Vec<u8> = (0..1_500_000).map(next).collect();
    let mut from = 0;
    for part in bytes.chunks(1024 * 1024) {
        let to = KeepPlace::New(Place {
            folder: folder.clone(),
            name: "large.bin".into(),
            replace: false,
        });
        let kept = home.keep("one", (from, part), bytes.len() as u64, to).await;
        assert_eq!(kept["status"], "ok", "{kept}");
        from += part.len() as u64;
    }
    let ask = json!({"ids": [folder], "as": "zip"});
    let packed = home.ask(Service::Library, "pack", ask).await;
    let size = packed["size"].as_u64().unwrap();
    assert!(size > 1024 * 1024, "{size}");
    let more = |pack: Value, from: u64| {
        let params = json!({"pack": pack, "from": from});
        home.step(ServiceStep::More, Service::Library, "pack", params, None)
    };
    let mut whole = Vec::new();
    while (whole.len() as u64) < size {
        let part = more(packed["pack"].clone(), whole.len() as u64).await;
        let part = part["data"]["part"].as_str().unwrap().to_owned();
        use base64::Engine as _;
        let part = base64::engine::general_purpose::STANDARD.decode(part);
        let part = part.unwrap();
        assert!(!part.is_empty() && part.len() <= 1024 * 1024);
        whole.extend(part);
    }
    assert!(whole.starts_with(b"PK"));
    assert_eq!(whole.len() as u64, size);
    let again = more(packed["pack"].clone(), 0).await;
    assert_eq!(again["code"], "not_found", "it goes with its last part");
}

/// A file goes to Library whole, in its parts, and over another file only
/// after the person said so.
#[tokio::test]
async fn a_file_is_kept_whole_and_never_over_another_unasked() {
    let home = home().await;
    let folder = home.place("Documents").await;
    let place = |replace: bool| {
        KeepPlace::New(Place {
            folder: folder.clone(),
            name: "Letter.txt".into(),
            replace,
        })
    };
    let first = home.keep("save-1", (0, b"Dear "), 8, place(false)).await;
    assert_eq!(first, json!({"status": "ok", "data": {}}));
    let list = home
        .ask(Service::Library, "list", json!({"id": folder}))
        .await;
    assert!(
        !list.to_string().contains("Letter.txt"),
        "half a file is no file"
    );
    let kept = home.keep("save-1", (5, b"Ann"), 8, place(false)).await;
    assert_eq!(kept["status"], "ok", "{kept}");
    let id = format!("{}/Letter.txt", folder.trim_end_matches('/'));
    let look = || home.ask(Service::Library, "look", json!({"id": id}));
    let object = look().await["object"].clone();
    assert_eq!(object["size"], 8);
    assert_eq!(object["revision"], kept["data"]["revision"]);

    let taken = home.keep("save-2", (0, b"other"), 5, place(false)).await;
    assert_eq!(taken["code"], "conflict");
    assert!(taken["message"].as_str().unwrap().contains("“Letter.txt”"));
    assert_eq!(look().await["object"]["size"], 8);
    // While the question stood there somebody saved another one of that name.
    // The person hears of that one too, and then it goes.
    let over = |revision: &Value| KeepPlace::Over {
        resource: id.clone(),
        revision: Some(revision.as_str().unwrap().into()),
    };
    let newer = over(&object["revision"]);
    let newer = home.keep("elsewhere", (0, b"newer one"), 9, newer).await;
    assert_eq!(newer["status"], "ok", "{newer}");
    let again = home.keep("save-3", (0, b"other"), 5, place(true)).await;
    assert_eq!(again["code"], "conflict", "{again}");
    assert_eq!(look().await["object"]["size"], 9);
    let replaced = home.keep("save-3", (0, b"other"), 5, place(true)).await;
    assert_eq!(replaced["status"], "ok", "{replaced}");

    let unread = KeepPlace::Over {
        resource: id.clone(),
        revision: None,
    };
    let unread = home.keep("save-4", (0, b"x"), 1, unread).await;
    assert_eq!(unread["code"], "conflict", "the app never read it");
    let stale = home
        .keep("save-4", (0, b"x"), 1, over(&object["revision"]))
        .await;
    assert_eq!(
        stale["code"], "conflict",
        "the file changed since the app read it"
    );
    let now = &replaced["data"]["revision"];
    let saved = home.keep("save-5", (0, b"x"), 1, over(now)).await;
    assert_eq!(saved["status"], "ok", "{saved}");
    assert_eq!(look().await["object"]["size"], 1);
    let unknown = home.keep("save-6", (3, b"x"), 9, place(false)).await;
    assert_eq!(unknown["code"], "not_found", "a part without its beginning");
}

#[tokio::test]
async fn a_channel_question_uses_the_name_in_system() {
    let home = home().await;
    for (channel, label) in [("canary", "Test versions"), ("stable", "Stable")] {
        let params = json!({"channel": channel});
        let answer = home.question(Service::Settings, "channel", params).await;
        assert_eq!(
            answer["data"]["title"],
            format!("Get updates from “{label}”?")
        );
        assert_eq!(answer["data"]["passkey"]["request"]["channel"], channel);
    }
}

/// Whoever lets more people into a Home confirms it with their passkey, from the
/// app as on Home's own page. To close it again needs only the yes.
#[tokio::test]
async fn new_accounts_need_the_passkey_and_the_yes() {
    let home = home().await;
    let question = |on: bool| home.question(Service::Settings, "guests", json!({ "on": on }));
    let asked = question(true).await;
    assert_eq!(
        asked["data"]["passkey"],
        json!({"operation": "auth.account.guest-registration", "request": {"enabled": true}}),
        "{asked}"
    );
    assert!(question(false).await["data"]["passkey"].is_null());
    let says = |on: bool, token: &'static str| {
        let consent = Some(json!({"yes": true, "step_up_token": token}));
        let params = json!({ "on": on });
        home.step(
            ServiceStep::Do,
            Service::Settings,
            "guests",
            params,
            consent,
        )
    };
    for token in ["", "made up"] {
        let done = says(true, token).await;
        assert_eq!(done["status"], "error", "{token:?}: {done}");
    }
    let settings = home.ask(Service::Settings, "read", json!({})).await;
    assert_eq!(settings["guests"], false, "{settings}");
    assert_eq!(says(false, "").await["status"], "ok");
}

/// The proof of a passkey belongs to the page whose function takes it. It can
/// be begun only for a question that stands in front of this very person.
#[tokio::test]
async fn a_step_with_a_passkey_belongs_to_one_question_of_one_person() {
    let home = home().await;
    let question = json!({"channel": "beta"});
    let question = home.question(Service::Settings, "channel", question).await;
    let step = question["data"]["passkey"].clone();
    assert_eq!(
        step["operation"], "system.source.switch-channel",
        "{question}"
    );
    let operation = step["operation"].as_str().unwrap();
    let begin = |person: &HomeLaunchTokenContext, request: &Value| {
        home.services.step(person, operation, request)
    };
    let launch = begin(&home.person, &step["request"]).expect("a launch of System");
    let system = [SYSTEM_CAPSULE_ID];
    require_carried_home_launch_token(home.root.path(), &launch, &system).unwrap();
    assert!(begin(&home.person, &json!({"channel": "beta"})).is_none());
    let other = HomeLaunchTokenContext::for_test(
        "person:other",
        home.person.session_id(),
        None,
        home.person.grant_id(),
        crate::auth::PrincipalKind::Human,
    );
    assert!(begin(&other, &step["request"]).is_none());
    // Nor for the same person in a window of another sign-in.
    let phone = HomeLaunchTokenContext::for_test(
        home.person.principal_id(),
        "session:phone",
        None,
        "grant:phone",
        crate::auth::PrincipalKind::Human,
    );
    assert!(begin(&phone, &step["request"]).is_none());
    assert!(begin(&home.person, &step["request"]).is_some());

    // The app's yes without a proof changes nothing, and spends the question.
    let consent = Some(json!({"yes": true, "step_up_token": "made up"}));
    let params = json!({"channel": "beta"});
    let done = home
        .step(
            ServiceStep::Do,
            Service::Settings,
            "channel",
            params,
            consent,
        )
        .await;
    assert_eq!(done["status"], "error", "{done}");
    assert!(begin(&home.person, &step["request"]).is_none());
}

#[tokio::test]
async fn settings_say_what_they_are_and_change_one_by_one() {
    let home = home().await;
    let settings = home.ask(Service::Settings, "read", json!({})).await;
    assert!(settings["version"].is_string() || settings["version"].is_null());
    assert_eq!(settings["appearance"]["theme"], "dark", "{settings}");
    for invalid in [
        json!({"theme": "light", "principal_id": "person:other"}),
        json!({"theme": "light", "unknown_field": true}),
        json!({"theme": "light", "sounds": null}),
        json!({"language": "en"}),
    ] {
        let code = home.code(Service::Settings, "appearance", invalid).await;
        assert_eq!(code, "invalid");
    }
    let unchanged = home.ask(Service::Settings, "read", json!({})).await;
    assert_eq!(unchanged["appearance"]["theme"], "dark");
    let light = json!({"theme": "light"});
    let now = home.ask(Service::Settings, "appearance", light).await;
    assert_eq!(now["appearance"]["theme"], "light");
    crate::api::method_examples::check_output("system/settings.update", &[now]);
    for page in [
        "passkeys",
        "recovery",
        "lock",
        "update",
        "storage",
        "models",
        "agents",
        "connection",
        "permissions",
        "language",
    ] {
        let opened = home
            .ask(Service::Settings, "open", json!({"page": page}))
            .await;
        assert_eq!(opened, json!({"system": page}));
    }
    // The page of the agents opens at the one that the person pressed.
    let one = "agent:v2:0123456789abcdef0123456789abcdef";
    let at = json!({"page": "agents", "agent": one});
    let opened = home.ask(Service::Settings, "open", at).await;
    assert_eq!(opened, json!({"system": "agents", "agent": one}));
    let task = json!({"page": "agents", "agent": one, "task": true});
    let opened = home.ask(Service::Settings, "open", task).await;
    assert_eq!(
        opened,
        json!({"system": "agents", "agent": one, "task": true})
    );
    let other = json!({"page": "models", "agent": one});
    let opened = home.ask(Service::Settings, "open", other).await;
    assert_eq!(opened, json!({"system": "models"}));
    for agent in ["person:local:1", "agent:1&settings=security", "agent:\n"] {
        let at = json!({"page": "agents", "agent": agent});
        let code = home.code(Service::Settings, "open", at).await;
        assert_eq!(code, "invalid", "{agent:?}");
    }
    for page in ["home", "https://example.org", ""] {
        let code = home
            .code(Service::Settings, "open", json!({"page": page}))
            .await;
        assert!(
            ["not_found", "invalid"].contains(&code.as_str().unwrap()),
            "{page}: {code}"
        );
    }
}

#[tokio::test]
async fn people_and_inbox_answer_in_the_words_of_the_contract() {
    let home = home().await;
    let contacts = home.ask(Service::Contacts, "list", json!({})).await;
    assert_eq!(contacts["contacts"], json!([]));
    let profile = home.ask(Service::Profile, "read", json!({})).await;
    assert!(
        profile["name"].is_string() && profile["public"]["on"].is_boolean(),
        "{profile}"
    );
    let inbox = home.ask(Service::Inbox, "list", json!({})).await;
    assert!(
        inbox["entries"].is_array() && inbox["unread"].is_u64(),
        "{inbox}"
    );
    for operation in ["seen", "refuse", "answer"] {
        let nothing = json!({"id": "no-such-request", "answer": "yes"});
        assert_eq!(
            home.code(Service::Inbox, operation, nothing).await,
            "not_found"
        );
    }
    let installed = home.ask(Service::Catalog, "installed", json!({})).await;
    let apps = installed["apps"].as_array().unwrap();
    assert!(apps
        .iter()
        .all(|app| app["name"].is_string() && app.get("route").is_none()));
}

/// A yes in Inbox goes through Home's own question. It has the whole request,
/// and the passkey counts for exactly that one.
#[tokio::test]
async fn a_yes_in_inbox_is_given_in_homes_question() {
    use crate::provider_install::{self as install, InstallRequest};
    let home = home().await;
    let request = InstallRequest {
        bundle_cid: TEST_CIDV1.into(),
        publisher_did: "did:key:publisher".into(),
        scheme: "example".into(),
        operations: vec!["get".into()],
        asks: vec!["elastos://photos/* (read)".into()],
        rights: vec!["storage".into()],
    };
    install::plant_pending_install_for_test(home.root.path(), request.clone());
    let list = home.ask(Service::Inbox, "list", json!({})).await;
    let entry = &list["entries"][0];
    let answer = json!({"id": entry["id"], "answer": "approve", "mark": entry["mark"]});
    let settle = |consent: Value| {
        let (step, inbox) = (ServiceStep::Do, Service::Inbox);
        home.step(step, inbox, "answer", answer.clone(), Some(consent))
    };
    assert_eq!(
        home.code(Service::Inbox, "refuse", answer.clone()).await,
        "denied",
        "an app has no yes of its own"
    );
    let asked = || home.question(Service::Inbox, "answer", answer.clone());
    let question = asked().await;
    for part in ["title", "facts", "outside"] {
        assert_eq!(question["data"]["request"][part], entry[part], "{question}");
    }
    let without = settle(json!({"yes": true})).await;
    assert_eq!(without["code"], "denied", "{without}");
    let again = settle(json!({"yes": true})).await;
    assert_eq!(again["code"], "conflict", "a question has one answer");

    let step = asked().await["data"]["passkey"].take();
    let (operation, over) = (step["operation"].as_str().unwrap(), &step["request"]);
    assert_eq!(over, &serde_json::to_value(&request).unwrap());
    let begun = home.services.step(&home.person, operation, over);
    let (dir, launch) = (home.root.path(), begun.expect("a launch of Inbox"));
    let proof = step_up_token_for_app_context(dir, INBOX_CAPSULE_ID, &launch, operation, over);
    let done = settle(json!({"yes": true, "step_up_token": proof})).await;
    let message = json!({"message": "Install request approved."});
    assert_eq!(done, json!({"status": "ok", "data": message}));
    let list = home.ask(Service::Inbox, "list", json!({})).await;
    assert_eq!(list["entries"], json!([]));
}

/// Marketplace works with this service alone. What Home asks the person comes
/// from what is true now, and the owner's passkey counts for one question.
#[tokio::test]
async fn the_catalog_answers_and_asks_through_the_door_of_the_services() {
    let root = tempfile::tempdir().unwrap();
    let person = resident_launch::signed_in_owner(root.path());
    let (state, node) = with_a_node(library_test_state(root.path()).await).await;
    let home = at_home(root, person, state);
    let catalog = Service::Catalog;
    let installed = home.ask(catalog, "installed", json!({})).await;
    let offers = home.ask(catalog, "offers", json!({})).await;
    assert_eq!(
        (&installed["owner"], &offers["items"]),
        (&json!(true), &json!([]))
    );
    assert_eq!(installed["lists"], offers["lists"]);
    let offered = json!({"id": "offer:none"});
    let gone = home.question(catalog, "install", offered.clone()).await;
    assert_eq!(gone["code"], "not_found");
    for (operation, params, code) in [
        ("installed", json!({"all": true}), "invalid"),
        ("install", json!({"id": "offer:none"}), "not_found"),
        ("remove", json!({"id": "app:none:1"}), "not_found"),
        ("model", json!({"id": "none"}), "not_found"),
        ("sign", json!({}), "not_found"),
    ] {
        assert_eq!(
            home.code(catalog, operation, params).await,
            code,
            "{operation}"
        );
    }
    let nothing = home.question(catalog, "remove", json!({"id": "app:none:1"}));
    assert_eq!(nothing.await["code"], "not_found");
    let gone = home
        .services
        .picture(&home.person, "catalog/icon/no-such-app");
    assert!(gone.await.is_err());

    // A Home without a market has no address to allow, and one with it asks.
    assert_eq!(
        home.ask(catalog, "allow-access", json!({})).await,
        json!({})
    );
    MARKET_DIRECTORY
        .store_policy(home.root.path(), "owner", 1)
        .unwrap();
    assert_eq!(
        home.code(catalog, "allow-access", json!({})).await,
        "denied"
    );
    let question = home.question(catalog, "allow-access", json!({})).await;
    let question = &question["data"];
    let (operation, request) = (
        &question["passkey"]["operation"],
        &question["passkey"]["request"],
    );
    let hosts: Vec<_> = question["text"].as_str().unwrap().lines().collect();
    assert_eq!(
        (operation, &request["hosts"]),
        (&json!("web-access.allow"), &json!(hosts))
    );
    let begin = || {
        home.services
            .step(&home.person, operation.as_str().unwrap(), request)
    };
    let launch = begin().expect("a launch of Marketplace");
    let page = [MARKETPLACE_CAPSULE_ID];
    require_carried_home_launch_token(home.root.path(), &launch, &page).unwrap();
    let allow = |token: String| {
        let consent = Some(json!({"yes": true, "step_up_token": token}));
        home.step(ServiceStep::Do, catalog, "allow-access", json!({}), consent)
    };
    let allowed = || crate::carrier_www::allows_host(home.root.path(), hosts[0]);
    assert_eq!(allow("made up".into()).await["code"], "denied");
    assert!(begin().is_none() && !allowed(), "the question is spent");

    home.question(catalog, "allow-access", json!({})).await;
    let launch = begin().unwrap();
    let proof = step_up_token_for_app_context(
        home.root.path(),
        MARKETPLACE_CAPSULE_ID,
        &launch,
        operation.as_str().unwrap(),
        request,
    );
    // Meanwhile Home was refused a publisher's address, and needs it too now. The
    // yes is to what stood in the question: it counts, and for nothing more.
    const PUBLISHER: &str = "publisher.example";
    let publisher = iroh::SecretKey::from_bytes(&[46; 32]).public().to_string();
    let mut trusted = crate::sources::TrustedSourcesConfig::empty();
    let source = json!({
        "name": "Whole", "gateways": [format!("https://{PUBLISHER}/")], "publisher_node_id": publisher
    });
    trusted
        .sources
        .push(serde_json::from_value(source).unwrap());
    crate::sources::save_trusted_sources(home.root.path(), &trusted).unwrap();
    let url = format!("https://{PUBLISHER}").parse().unwrap();
    crate::carrier_www::check_allowed(home.root.path(), &url).unwrap_err();
    let needs = home.ask(catalog, "access", json!({})).await["needs"].to_string();
    assert!(needs.contains(PUBLISHER), "{needs}");
    let done = allow(proof).await;
    assert_eq!(done["status"], "ok", "{done}");
    assert!(allowed());
    assert!(!crate::carrier_www::allows_host(
        home.root.path(),
        PUBLISHER
    ));

    // Home cannot look for published apps any more, and says that.
    node.shutdown().await;
    assert_eq!(home.code(catalog, "offers", json!({})).await, "unavailable");
    let away = home.question(catalog, "install", offered).await;
    assert_eq!(away["code"], "unavailable");
}

/// The larger Library names a photo, and Home's page gets it small and large.
/// Nothing of it stays in a browser after Home is locked.
#[tokio::test]
async fn a_photo_comes_to_the_page_of_an_app_and_no_browser_keeps_it() {
    let root = tempfile::tempdir().unwrap();
    let person = resident_launch::signed_in_owner(root.path());
    let state = library_test_state(root.path()).await;
    let home = at_home(root, person, state.clone());
    let photo = elastos_photo::Picture::from_rgb(200, 150, vec![90; 90_000])
        .unwrap()
        .to_jpeg(90);
    let (dir, owner) = (home.root.path(), home.person.principal_id());
    let id = format!(
        "{}/Pictures/lake.jpg",
        crate::auth::principal_localhost_root(owner)
    );
    crate::library::handle_library_upload_bytes(dir, owner, &id, None, None, &photo).unwrap();
    let mut since = json!({});
    let made = async {
        loop {
            let now = home.ask(Service::Library, "photo-months", since).await;
            if now["looked"] == true && now["waiting"] == 0 {
                return now["total"].clone();
            }
            since = json!({"at": now["at"], "made": now["made"]});
        }
    };
    let limit = std::time::Duration::from_secs(120);
    assert_eq!(tokio::time::timeout(limit, made).await.unwrap(), 1);

    let app = LIBRARY_CAPSULE_ID;
    let token =
        issue_home_projection_launch_token_with_context(dir, app, app, &home.person).unwrap();
    let mut headers = HeaderMap::new();
    headers.insert(HOST, "localhost:61180".parse().unwrap());
    headers.insert("origin", "null".parse().unwrap());
    headers.insert("x-elastos-home-token", token.parse().unwrap());
    let get = async |name: String| {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        query.append_pair("run", "r1").append_pair("home", &name);
        let query = query.finish();
        crate::api::gateway::gateway_screen::home_picture(&state, &headers, app, &query).await
    };
    for (kind, mark) in [
        ("photo", ""),
        ("photo-large", ""),
        ("photo", "0a1b;"),
        ("photo-large", "7;"),
    ] {
        let answer = get(format!("{kind}:{mark}{id}")).await;
        assert_eq!(answer.status(), StatusCode::OK, "{kind} {mark}");
        for (name, value) in [
            ("content-type", "image/jpeg"),
            ("cache-control", "no-store"),
            ("x-content-type-options", "nosniff"),
        ] {
            assert_eq!(answer.headers()[name], value, "{kind}");
        }
        let bytes = axum::body::to_bytes(answer.into_body(), 1 << 20).await;
        let bytes = bytes.unwrap();
        assert!(elastos_photo::look(&bytes).is_ok(), "{kind}");
        assert_eq!(bytes == photo, kind == "photo-large", "{kind}");
    }
    let nothing = get(format!("photo:{id}.png")).await;
    assert_eq!(nothing.status(), StatusCode::NOT_FOUND);
}

/// Home draws the screen of an app in a page of its own, which has no address,
/// or in Home's own page. The launch counts from both and from nowhere else, and
/// every other door of that app takes it from the app's own page alone.
#[tokio::test]
async fn the_door_of_a_screen_opens_to_homes_own_page_too() {
    let home = home().await;
    let launch = issue_home_projection_launch_token_with_context(
        home.root.path(),
        "documents",
        "documents",
        &home.person,
    )
    .unwrap();
    let ask = |uri: &'static str, more: Vec<(&'static str, &'static str)>| {
        let router = home.router.clone();
        let mut request = Request::builder()
            .uri(uri)
            .header("host", "localhost:61180");
        for (name, value) in more {
            request = request.header(name, value);
        }
        let request = request
            .header("x-elastos-home-token", launch.clone())
            .body(Body::empty())
            .unwrap();
        async move {
            let answer = router.oneshot(request).await.unwrap();
            let status = answer.status();
            let said = axum::body::to_bytes(answer.into_body(), 4096)
                .await
                .unwrap();
            (status, String::from_utf8_lossy(&said).into_owned())
        }
    };
    let screen = "/api/apps/documents/screen/view?run=r1";
    // There is no process that runs apps in this test: the door was open.
    let open = StatusCode::SERVICE_UNAVAILABLE;
    for from in [
        vec![("origin", "null")],
        // As browsers send it from the page of an app, which has no origin.
        vec![("origin", "null"), ("sec-fetch-site", "cross-site")],
        vec![("origin", "http://localhost:61180")],
        vec![("sec-fetch-site", "same-origin")],
    ] {
        let (status, said) = ask(screen, from.clone()).await;
        assert_eq!(status, open, "{from:?} {said}");
    }
    for from in [
        vec![],
        vec![("origin", "https://evil.example")],
        vec![("origin", "http://localhost:61181")],
        vec![("sec-fetch-site", "cross-site")],
        vec![("origin", "null"), ("origin", "http://localhost:61180")],
        vec![
            ("origin", "http://localhost:61180"),
            ("sec-fetch-site", "same-site"),
        ],
    ] {
        let (refused, said) = ask(screen, from.clone()).await;
        assert!(refused.is_client_error(), "{from:?} {refused} {said}");
    }
    let other_door = |origin: &'static str| {
        let mut headers = HeaderMap::new();
        headers.insert("x-elastos-home-token", launch.parse().unwrap());
        headers.insert("host", "localhost:61180".parse().unwrap());
        headers.insert("origin", origin.parse().unwrap());
        require_home_launch_token_context(home.root.path(), &headers, "documents").is_ok()
    };
    assert!(other_door("null"));
    assert!(!other_door("http://localhost:61180"));
}

/// Home draws its page for System in its own page and asks with the launch of
/// that page. It counts there and from nowhere else, and only for System.
#[tokio::test]
async fn the_launch_of_homes_page_for_system_counts_in_homes_own_page() {
    let home = home().await;
    let door = |app: &str, from: &[(&'static str, &str)]| {
        let launch = issue_home_projection_launch_token_with_context(
            home.root.path(),
            app,
            app,
            &home.person,
        )
        .unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("x-elastos-home-token", launch.parse().unwrap());
        headers.insert("host", "localhost:61180".parse().unwrap());
        for (name, value) in from {
            headers.append(*name, value.parse().unwrap());
        }
        require_home_launch_token_context(home.root.path(), &headers, "system").is_ok()
    };
    for from in [
        vec![("origin", "http://localhost:61180")],
        vec![("sec-fetch-site", "same-origin")],
    ] {
        assert!(door("system", &from), "{from:?}");
        assert!(!door("library", &from), "another app: {from:?}");
    }
    for from in [
        vec![],
        vec![("origin", "https://evil.example")],
        vec![("origin", "http://localhost:61181")],
        vec![("sec-fetch-site", "cross-site")],
        vec![("origin", "null"), ("origin", "http://localhost:61180")],
        vec![
            ("origin", "http://localhost:61180"),
            ("sec-fetch-site", "same-site"),
        ],
    ] {
        assert!(!door("system", &from), "{from:?}");
    }
}

/// The door of an app's screen opens with the launch of that app, for the
/// parts it has, and for nothing else.
#[tokio::test]
async fn the_door_of_a_screen_takes_the_launch_of_that_app_alone() {
    let home = home().await;
    let launch = |app: &str| {
        issue_home_projection_launch_token_with_context(home.root.path(), app, app, &home.person)
            .unwrap()
    };
    let ask = |method: &'static str, app: &'static str, part: &'static str, token: String| {
        let router = home.router.clone();
        async move {
            let request = test_browser_request("localhost:61180", "null")
                .method(method)
                .uri(format!("/api/apps/{app}/screen/{part}?run=r1"))
                .header("x-elastos-home-token", token)
                .header(CONTENT_TYPE, "application/json")
                .body(match method {
                    "GET" => Body::empty(),
                    _ => Body::from("[]"),
                })
                .unwrap();
            router.oneshot(request).await.unwrap().status()
        }
    };
    // There is no process that runs apps in this test: the door was open.
    let open = StatusCode::SERVICE_UNAVAILABLE;
    assert_eq!(
        ask("GET", "documents", "view", launch("documents")).await,
        open
    );
    assert_eq!(
        ask("POST", "documents", "say", launch("documents")).await,
        open
    );
    let other = ask("GET", "documents", "view", launch("library")).await;
    assert!(other.is_client_error(), "{other}");
    let made_up = ask("GET", "documents", "view", "made-up".into()).await;
    assert!(made_up.is_client_error(), "{made_up}");
    for (method, part) in [
        ("GET", "say"),
        ("POST", "view"),
        ("GET", "frame"),
        ("GET", ".."),
    ] {
        let found = ask(method, "documents", part, launch("documents")).await;
        assert_eq!(found, StatusCode::NOT_FOUND, "{method} {part}");
    }
}

/// Home's own page says that a window closed, for the page of that window is
/// gone. It is heard with Home's sign-in, for an app that the same sign-in has.
#[tokio::test]
async fn home_says_that_a_window_closed_for_the_apps_of_its_own_person() {
    let home = home().await;
    let guest = resident_launch::signed_in_guest(home.root.path());
    let launch = |person: &HomeLaunchTokenContext, app: &str| {
        issue_home_projection_launch_token_with_context(home.root.path(), app, app, person).unwrap()
    };
    let own = |person: &HomeLaunchTokenContext| {
        issue_home_launch_token_with_context(home.root.path(), HOME_CAPSULE_ID, person).unwrap()
    };
    let (documents, sign_in) = (launch(&home.person, "documents"), own(&home.person));
    // There is no process that runs apps in this test: the door was open.
    let open = StatusCode::SERVICE_UNAVAILABLE;
    for (what, origin, token, app, app_token, status) in [
        (
            "its own app",
            HOMES_PAGE,
            &sign_in,
            "documents",
            &documents,
            open,
        ),
        (
            "an app that a visitor opened",
            HOMES_PAGE,
            &sign_in,
            "documents",
            &launch(&guest, "documents"),
            StatusCode::FORBIDDEN,
        ),
        (
            "an app of its person, for a visitor",
            HOMES_PAGE,
            &own(&guest),
            "documents",
            &documents,
            StatusCode::FORBIDDEN,
        ),
        (
            "the launch of another app",
            HOMES_PAGE,
            &sign_in,
            "documents",
            &launch(&home.person, "library"),
            StatusCode::FORBIDDEN,
        ),
        (
            "Home itself",
            HOMES_PAGE,
            &sign_in,
            HOME_CAPSULE_ID,
            &sign_in,
            StatusCode::FORBIDDEN,
        ),
        (
            "a page of an app",
            "null",
            &documents,
            "documents",
            &documents,
            StatusCode::FORBIDDEN,
        ),
    ] {
        let said = json!({ "app": app, "app_token": app_token, "run": "r1", "window": 0 });
        let answer = closed(&home.router, origin, token, &said).await;
        assert_eq!(answer.status(), status, "{what}");
    }
    let more = json!({
        "app": "documents", "app_token": documents, "run": "r1", "window": 0, "what": "pressed",
    });
    let answer = closed(&home.router, HOMES_PAGE, &sign_in, &more).await;
    assert_eq!(answer.status(), StatusCode::BAD_REQUEST);
}

/// One question for the news of all windows is heard from Home's own page, for
/// the apps of the same sign-in. An app does not learn when another one changed.
#[tokio::test]
async fn home_asks_for_the_news_of_the_apps_of_its_own_person() {
    let home = home().await;
    let guest = resident_launch::signed_in_guest(home.root.path());
    let launch = |person: &HomeLaunchTokenContext| {
        let root = home.root.path();
        issue_home_projection_launch_token_with_context(root, "documents", "documents", person)
            .unwrap()
    };
    let own = |person: &HomeLaunchTokenContext| {
        issue_home_launch_token_with_context(home.root.path(), HOME_CAPSULE_ID, person).unwrap()
    };
    let (documents, sign_in) = (launch(&home.person), own(&home.person));
    let wait =
        |launch: &str| json!({ "app": "documents", "app_token": launch, "run": "r1", "after": 1 });
    let ask = |origin, token: String, said: Value| {
        let router = home.router.clone();
        async move { home_asks(&router, origin, &token, "screen-news", &said).await }
    };
    // There is no process that runs apps in this test: the door was open.
    let open = StatusCode::SERVICE_UNAVAILABLE;
    let one = json!([wait(&documents)]);
    let answer = ask(HOMES_PAGE, sign_in.clone(), one.clone()).await;
    assert_eq!(answer.status(), open);
    let answer = ask("null", documents.clone(), one.clone()).await;
    assert_eq!(answer.status(), StatusCode::FORBIDDEN, "the page of an app");
    let answer = ask(HOMES_PAGE, "made-up".into(), one).await;
    assert!(answer.status().is_client_error(), "nobody is signed in");
    let mut more = wait(&documents);
    more["window"] = json!(0);
    let most = elastos_home_desk::MAX_WINDOWS + elastos_home_desk::MAX_PANELS;
    let full = json!(vec![wait(&documents); most]);
    let answer = ask(HOMES_PAGE, sign_in.clone(), full).await;
    assert_eq!(
        answer.status(),
        open,
        "a full desktop with all that is beside"
    );
    let many = json!(vec![wait(&documents); most + 1]);
    for (what, said) in [
        ("nothing", json!([])),
        ("more windows than a desktop has", many),
        ("a word that Home does not know", json!([more])),
        ("no list", wait(&documents)),
    ] {
        let answer = ask(HOMES_PAGE, sign_in.clone(), said).await;
        assert_eq!(answer.status(), StatusCode::BAD_REQUEST, "{what}");
    }
    // With a process that runs apps, a window that a visitor opened is named at
    // once, and nobody asks for it there.
    super::home_system::write_frame_coords(home.root.path(), "http://127.0.0.1:9", "secret");
    let answer = ask(HOMES_PAGE, sign_in, json!([wait(&launch(&guest))])).await;
    let said = axum::body::to_bytes(answer.into_body(), 4096)
        .await
        .unwrap();
    assert_eq!(said, json!({ "newer": [0] }).to_string().as_bytes());
}

const HOMES_PAGE: &str = "http://localhost:61180";

#[tokio::test]
async fn app4_gateway_waits_for_a_slow_game_save() {
    let home = home().await;
    let root = home.root.path();
    let game = "gba-emulator";
    let token = issue_home_launch_token_with_context(root, HOME_CAPSULE_ID, &home.person).unwrap();
    let launch =
        issue_home_projection_launch_token_with_context(root, game, game, &home.person).unwrap();
    let routes = Router::new()
        .route(
            "/api/auth/attach",
            post(|| async { AxumJson(json!({"token": "game"})) }),
        )
        .route(
            "/api/residents/screen/say",
            post(|| async {
                tokio::time::sleep(std::time::Duration::from_secs(6)).await;
                AxumJson(json!([{"ok": null}]))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let _server = HeldTask(tokio::spawn(async move {
        axum::serve(listener, routes).await.unwrap()
    }));
    super::home_system::write_frame_coords(root, &url, "game-secret");
    let said = json!({"app": game, "app_token": launch, "run": "game", "window": 0});
    let answer = closed(&home.router, HOMES_PAGE, &token, &said).await;
    assert_eq!(answer.status(), StatusCode::OK);
}

async fn closed(router: &Router, origin: &'static str, token: &str, said: &Value) -> Response {
    home_asks(router, origin, token, "window-closed", said).await
}

async fn home_asks(
    router: &Router,
    origin: &'static str,
    token: &str,
    what: &str,
    said: &Value,
) -> Response {
    let request = test_browser_request("localhost:61180", origin)
        .method("POST")
        .uri(format!("/api/apps/home/{what}"))
        .header("x-elastos-home-token", token)
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(said.to_string()))
        .unwrap();
    router.clone().oneshot(request).await.unwrap()
}

/// The process that runs apps gives a session for the screen of one app to
/// whoever holds Home's launch of that very app, while its sign-in lasts.
#[tokio::test]
async fn a_session_for_a_screen_needs_the_launch_of_that_app() {
    use crate::api::handlers::attach::{attach, AttachShells, AttachState, ScreenViewer};
    use elastos_runtime::primitives::audit::AuditLog;
    use elastos_runtime::session::SessionRegistry;
    let home = home().await;
    let shells = AttachShells::default();
    let state = AttachState {
        data_dir: Some(home.root.path().to_path_buf()),
        session_registry: Arc::new(SessionRegistry::new(Arc::new(AuditLog::new()))),
        secret: "secret".into(),
        shells: shells.clone(),
    };
    let router = Router::new()
        .route("/api/auth/attach", axum::routing::post(attach))
        .with_state(state);
    let ask = |body: Value| {
        let request = Request::builder()
            .method("POST")
            .uri("/api/auth/attach")
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let router = router.clone();
        async move {
            let answer = router.oneshot(request).await.unwrap();
            let status = answer.status();
            let bytes = axum::body::to_bytes(answer.into_body(), 4096).await;
            let said = serde_json::from_slice::<Value>(&bytes.unwrap());
            (status, said.unwrap_or_default())
        }
    };
    let launch = |app: &str| {
        issue_home_projection_launch_token_with_context(home.root.path(), app, app, &home.person)
            .unwrap()
    };
    let documents = launch("documents");
    let wanted = |secret: &str, token: &str, app: &str| json!({"secret": secret, "scope": "screen", "home_token": token, "app": app});
    let (status, said) = ask(wanted("secret", &documents, "documents")).await;
    assert_eq!(status, StatusCode::OK, "{said}");
    let viewer = shells.screen_viewer(said["token"].as_str().unwrap());
    let own = ScreenViewer {
        principal: home.person.principal_id().into(),
        app: "documents".into(),
        sign_in: home.person.session_id().into(),
    };
    assert_eq!(viewer, Some(own));

    let gui = launch("home-gui");
    for (what, body) in [
        ("another secret", wanted("other", &documents, "documents")),
        ("another app", wanted("secret", &documents, "library")),
        ("no launch", wanted("secret", "made-up", "documents")),
        ("Home itself", wanted("secret", &gui, "home-gui")),
        (
            "no app",
            json!({"secret": "secret", "scope": "screen", "home_token": documents}),
        ),
        (
            "an app in another scope",
            json!({
                "secret": "secret", "scope": "shell", "home_token": documents, "app": "documents",
            }),
        ),
    ] {
        let (status, _) = ask(body).await;
        assert!(status.is_client_error(), "{what}: {status}");
    }
}

/// The kit in this Home as a person opened it, with the process that runs
/// apps behind a socket: its Runtime, the run, and the socket's task.
async fn open_kit(
    home: &TestHome,
    provider: Arc<elastos_compute::providers::ComponentProvider>,
) -> (Arc<crate::runtime::Runtime>, String, HeldTask) {
    use crate::api::handlers::attach::{attach, AttachShells, AttachState};
    use elastos_runtime::capability::{pending::PendingRequestStore, CapabilityManager};
    use elastos_runtime::primitives::{audit::AuditLog, metrics::MetricsManager};
    use elastos_runtime::session::SessionRegistry;
    let root = home.root.path();
    let storage = elastos_storage::providers::LocalFSProvider::new(root.join("run-storage"));
    let runtime = Arc::new(crate::runtime::Runtime::with_providers_and_component(
        Arc::new(storage.await.unwrap()),
        Vec::new(),
        Some(provider),
    ));
    let audit = Arc::new(AuditLog::new());
    let manager = Arc::new(CapabilityManager::new(
        Arc::new(elastos_runtime::capability::CapabilityStore::new()),
        audit.clone(),
        Arc::new(MetricsManager::new()),
    ));
    let pending = Arc::new(PendingRequestStore::new(audit.clone()));
    let registry = home.registry.clone();
    let wired = runtime.set_provider_registry(registry, manager, pending, root.into());
    wired.await;
    let publisher = crate::bundle_admission::tests::key(139);
    crate::bundle_start_tests::write_approved_publishers_config(root, &[&publisher]);
    let config = std::fs::read_to_string(root.join("config.toml")).unwrap();
    std::fs::write(
        root.join("config.toml"),
        format!("dev_mode = true\n\n{config}"),
    )
    .unwrap();
    let publisher = [hex::encode(publisher.verifying_key().to_bytes())];
    let trusted = runtime.configure_capsule_admission(root, &publisher, false);
    trusted.await.unwrap();
    runtime.serve_screens(root);

    let (manifest, program) = crate::bundle_start_tests::screen_kit::kit();
    let cid = resident_launch::stage_app(&runtime, root, manifest.clone(), program.clone()).await;
    let person = home.person.principal_id();
    crate::auth::store_test_principal_root_protection(root, person);
    let person =
        crate::resource_bridge::BridgePrincipal::for_test_with_did(person, "did:key:z6MkKitPerson");
    let started = runtime.start_resident_by_bundle(root, &cid, Some(person));
    let run = started.await.unwrap().0.id.0;
    home_door::record_launch(root, &run, &cid, &home.person);
    let app = ("screen-kit", Some(cid.as_str()));
    assert!(home_door::goes_on(root, &run, app, &home.person));

    let shells = AttachShells::default();
    let sessions = Arc::new(SessionRegistry::new(audit));
    let state = AttachState {
        data_dir: Some(root.to_path_buf()),
        session_registry: sessions.clone(),
        secret: "kit-secret".into(),
        shells: shells.clone(),
    };
    let routes = crate::api::screen_routes::routes(runtime.clone(), sessions, shells);
    let served = Router::new()
        .route("/api/auth/attach", post(attach))
        .with_state(state)
        .merge(routes);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, served).await.unwrap() });
    super::home_system::write_frame_coords(root, &url, "kit-secret");
    (runtime, run, HeldTask(task))
}

struct HeldTask(tokio::task::JoinHandle<()>);

impl Drop for HeldTask {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// The page that Home shows for one run, as far as its door goes.
struct DoorPage {
    router: Router,
    app: &'static str,
    launch: String,
    run: String,
    after: u64,
    elements: BTreeMap<String, Value>,
    notices: Vec<Value>,
}

impl DoorPage {
    fn of(home: &TestHome, app: &'static str, run: &str) -> Self {
        let root = home.root.path();
        let launch = issue_home_projection_launch_token_with_context(root, app, app, &home.person);
        Self {
            router: home.router.clone(),
            app,
            launch: launch.unwrap(),
            run: run.into(),
            after: 0,
            elements: BTreeMap::new(),
            notices: Vec::new(),
        }
    }

    async fn ask(&self, part: &str, more: &str, body: Option<Vec<u8>>) -> Response {
        let (app, run) = (self.app, &self.run);
        let request = test_browser_request("localhost:61180", "null")
            .method(if body.is_some() { "POST" } else { "GET" })
            .uri(format!("/api/apps/{app}/screen/{part}?run={run}{more}"))
            .header("x-elastos-home-token", &self.launch)
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(body.unwrap_or_default()))
            .unwrap();
        self.router.clone().oneshot(request).await.unwrap()
    }

    async fn bytes(answer: Response) -> Vec<u8> {
        let (status, body) = (answer.status(), answer.into_body());
        let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
        let said = String::from_utf8_lossy(&bytes);
        assert!(status.is_success(), "{status}: {said}");
        bytes.to_vec()
    }

    async fn get(&self, part: &str, more: &str) -> Vec<u8> {
        Self::bytes(self.ask(part, more, None).await).await
    }

    async fn post(&self, part: &str, more: &str, body: Value) -> Value {
        let body = Some(body.to_string().into_bytes());
        let answer = Self::bytes(self.ask(part, more, body).await).await;
        serde_json::from_slice(&answer).unwrap()
    }

    async fn does(&self, what: Value) {
        let said = json!([{ "did": { "window": 0, "seen": self.after, "what": &what } }]);
        let heard = self.post("say", "", said).await;
        assert!(heard[0].get("ok").is_some(), "{what}: {heard}");
    }

    async fn until<T>(&mut self, what: &str, is: impl Fn(&Self) -> Option<T>) -> T {
        let limit = std::time::Duration::from_secs(60);
        let until = tokio::time::Instant::now() + limit;
        loop {
            if let Some(found) = is(self) {
                return found;
            }
            let more = format!("&after={}", self.after);
            let view = tokio::time::timeout_at(until, self.get("view", &more)).await;
            let Ok(view) = view else {
                let did = self.elements.get("did");
                panic!("{what}: {did:?} {:?}", self.notices);
            };
            let view: Value = serde_json::from_slice(&view).unwrap();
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
            self.notices = view["notices"].as_array().unwrap().clone();
        }
    }

    /// Waits until the app says this in the line at its foot.
    async fn hears(&mut self, words: &str) {
        let said = |page: &Self| {
            let said = page.elements.get("did")?["status"]["text"].as_str()?;
            said.contains(words).then_some(())
        };
        self.until(words, said).await;
    }
}

/// From Home's page to a running app and back, through every door between
/// them: what the app shows, what the person does, a picture, a file from the
/// device, a file into their Library and out of it again, a file for the
/// device, pictures that move, and the end.
#[tokio::test(flavor = "multi_thread")]
async fn a_page_of_home_meets_the_running_app() {
    use futures_util::StreamExt;
    let home = home().await;
    let (provider, _worker) = crate::worker_load_installed_tests::provider_with_worker().await;
    let (runtime, run, _served) = open_kit(&home, provider).await;
    let mut page = DoorPage::of(&home, "screen-kit", &run);
    let person = home.person.principal_id();
    crate::bundle_start_tests::screen_kit::screen_of(&runtime, &run, person).await;

    // Another app of the same person does not reach this run.
    let other = DoorPage::of(&home, "documents", &run);
    for part in ["view", "browse"] {
        let status = other.ask(part, "", None).await.status();
        assert_eq!(status, StatusCode::GONE, "{part}");
    }

    let begun = |page: &DoorPage| page.elements.contains_key("hello").then_some(());
    page.until("the first screen", begun).await;
    page.does(json!({ "window_shown": "wide" })).await;
    page.does(json!({ "pressed": "hello" })).await;
    page.hears("Hello!").await;
    page.until("its picture", |page| {
        page.elements.contains_key("sunrise").then_some(())
    })
    .await;
    let picture = page.get("picture", "&own=sunrise").await;
    assert!(picture.starts_with(b"\x89PNG"));
    let unknown = page.ask("picture", "&own=moon", None).await.status();
    assert_eq!(unknown, StatusCode::NOT_FOUND);

    // Home's own page asks once for the news of all its windows. The answer
    // comes with what the person does, and names the window alone.
    let sign_in =
        issue_home_launch_token_with_context(home.root.path(), HOME_CAPSULE_ID, &home.person);
    let sign_in = sign_in.unwrap();
    let waits = |launch: &str, after: u64| json!([{ "app": "screen-kit", "app_token": launch, "run": &run, "after": after }]);
    let news = |said: Value| {
        let (router, sign_in) = (home.router.clone(), sign_in.clone());
        async move { home_asks(&router, HOMES_PAGE, &sign_in, "screen-news", &said).await }
    };
    let told = |answer: Response| async {
        serde_json::from_slice::<Value>(&DoorPage::bytes(answer).await).unwrap()
    };
    let seen = waits(&page.launch, page.after);
    let moment = std::time::Duration::from_millis(300);
    let quiet = tokio::time::timeout(moment, news(seen.clone())).await;
    assert!(quiet.is_err(), "nothing is new, so it waits");
    let (answer, ()) = tokio::join!(news(seen), async {
        tokio::time::sleep(moment).await;
        page.does(json!({ "page_shown": ["tabs", "files"] })).await;
        page.does(json!({ "rows_chosen": ["table", ["r3"]] })).await;
    });
    assert_eq!(told(answer).await, json!({ "newer": [0] }));
    let old = news(waits(&page.launch, page.after - 1)).await;
    assert_eq!(told(old).await, json!({ "newer": [0] }));
    #[cfg(not(elastos_unsupported_os_check))]
    {
        // Only a visible page keeps this run from making room. Showing the
        // window counts immediately, before the next view or news request.
        // The page goes on where it was. One that begins anew has to say first
        // that its window is shown.
        let again = format!("&after={}&now=true", page.after);
        let idle =
            || runtime.left_alone_for_test(&run, person, std::time::Duration::from_secs(180));
        let makes_room = || runtime.makes_room_for_test(&run, person);
        page.does(json!("window_hidden")).await;
        idle();
        assert!(makes_room());
        page.get("view", &again).await;
        let hidden = news(waits(&page.launch, 0)).await;
        assert_eq!(told(hidden).await, json!({ "newer": [0] }));
        assert!(makes_room(), "background reads kept a hidden window alive");
        page.does(json!({ "window_shown": "wide" })).await;
        assert!(!makes_room(), "the reveal did not count as a look");
        idle();
        page.get("view", &again).await;
        assert!(!makes_room(), "a visible read did not count as a look");
    }
    // Somebody else who is signed in here does not wait for this app: they are
    // told at once to look, and their own door refuses them.
    let guest = resident_launch::signed_in_guest(home.root.path());
    let guest = issue_home_launch_token_with_context(home.root.path(), HOME_CAPSULE_ID, &guest);
    let theirs = waits(&page.launch, 9_999_999);
    let asked = home_asks(
        &home.router,
        HOMES_PAGE,
        guest.as_ref().unwrap(),
        "screen-news",
        &theirs,
    );
    let answer = tokio::time::timeout(moment * 20, asked).await;
    let answer = answer.expect("nothing is new, and nobody waits");
    assert_eq!(told(answer).await, json!({ "newer": [0] }));
    // A launch that is not open here: its window looks and hears why.
    let mut both = waits(&page.launch, page.after);
    let strange = waits("made-up", 1)[0].clone();
    both.as_array_mut().unwrap().push(strange);
    assert_eq!(told(news(both).await).await, json!({ "newer": [1] }));

    // A file from the device, in two parts.
    page.does(json!({ "page_shown": ["tabs", "files"] })).await;
    let letter = json!({
        "window": 0, "id": "open", "name": "letter.txt", "media_type": "text/plain", "size": 5,
    });
    let file = page.post("upload", "", letter).await["file"].clone();
    let file = file.as_str().unwrap();
    for (from, part) in [(0, "he"), (2, "llo")] {
        let more = format!("&file={file}&from={from}");
        let sent = page.ask("part", &more, Some(part.into())).await;
        assert_eq!(sent.status(), StatusCode::OK);
    }
    let given = json!({ "window": 0, "seen": page.after, "id": "open", "uploads": [file] });
    page.post("give", "", given).await;
    page.hears("letter.txt has 5 bytes").await;

    // The person says where a file goes. The app never names a folder. They
    // never kept a file before, and Home still offers the usual places.
    page.does(json!({ "rows_chosen": ["table", ["r3", "r5"]] }))
        .await;
    page.until("the button", |page| {
        let button = &page.elements.get("save-list")?["button"];
        (button["enabled"] != false).then_some(())
    })
    .await;
    page.does(json!({ "pressed": "save-list" })).await;
    let save = page
        .until("the question where", |page| {
            let asks = page.notices.iter().find(|it| it["place"].is_object())?;
            Some(asks["place"]["save"].clone())
        })
        .await;
    let folders: Value = serde_json::from_slice(&page.get("browse", "").await).unwrap();
    let folders = folders["entries"].as_array().unwrap();
    let documents = folders.iter().find(|it| it["name"] == "Documents");
    let documents = documents.unwrap_or_else(|| panic!("{folders:?}"))["uri"].clone();
    let more = format!("&directory={}", documents.as_str().unwrap());
    let empty: Value = serde_json::from_slice(&page.get("browse", &more).await).unwrap();
    assert_eq!(empty, json!({ "entries": [], "next": null }));
    let answer = |folder: &Value| {
        let place = json!({ "folder": folder, "name": "pieces.txt", "replace": false });
        json!({ "place": { "save": save, "place": place } })
    };
    // A folder that is not there keeps the save open, and the person chooses
    // again. What has its place already is told by another word.
    let to = |folder: Value| Some(answer(&folder).to_string().into_bytes());
    let strange = page.ask("answer", "", to(json!("Dokumente"))).await;
    assert_eq!(strange.status(), StatusCode::BAD_REQUEST);
    page.post("answer", "", answer(&documents)).await;
    let again = page.ask("answer", "", to(documents.clone())).await;
    assert_eq!(again.status(), StatusCode::NOT_FOUND);
    page.hears("It is saved.").await;

    // The same file from their Library, read and written over by the app.
    let chosen = format!("{}/pieces.txt", documents.as_str().unwrap());
    let given = json!({ "window": 0, "seen": page.after, "id": "open", "library": [chosen] });
    page.post("give", "", given).await;
    page.hears("pieces.txt has 6 bytes").await;
    page.does(json!({ "pressed": "shout" })).await;
    page.hears("It is saved.").await;
    let given = json!({ "window": 0, "seen": page.after, "id": "open", "library": [chosen] });
    page.post("give", "", given).await;
    page.until("the text in capitals", |page| {
        let text = &page.elements.get("shown-text")?["text"]["spans"][0]["text"];
        (text == "R3\nR5\n").then_some(())
    })
    .await;

    // Somebody else writes the same file. The app does not write over that.
    let pieces = format!("{}/pieces.txt", home.place("Documents").await);
    assert!(runtime.changes_file(&run, &pieces).await);
    // One that an app opens through Library is good while its right to Library is.
    let who = elastos_compute::providers::screen::Who {
        person: Some(person.to_owned()),
        run: run.clone(),
        sign_in: None,
    };
    let guest = elastos_common::CapsuleId::new(run.as_str());
    let book = runtime.component_guests().unwrap().testing_book(&guest);
    let library = Service::Library.resource();
    assert!(book.lock().unwrap().hold("right", &library, "read"));
    let sign_in = home.person.session_id();
    let opened = runtime.hand_over_library_file(&who, sign_in, &pieces).await;
    let opened = opened.unwrap_or_else(|why| panic!("{why}"));
    assert!(!book.lock().unwrap().blocks_read(&opened));
    book.lock().unwrap().revoke("right");
    assert!(book.lock().unwrap().blocks_read(&opened));
    let revision = home
        .ask(Service::Library, "look", json!({ "id": pieces }))
        .await;
    let revision = revision["object"]["revision"].as_str().map(str::to_owned);
    let elsewhere = KeepPlace::Over {
        resource: pieces,
        revision,
    };
    let kept = home.keep("elsewhere", (0, b"mine"), 4, elsewhere).await;
    assert_eq!(kept["status"], "ok", "{kept}");
    page.does(json!({ "pressed": "shout" })).await;
    page.hears("the file changed since this app read it").await;

    // The chosen names once more, for the device. An answer can get lost: Home
    // has the file until the page asks for what comes after the end.
    page.does(json!({ "pressed": "download-list" })).await;
    let file = page
        .until("the file for the device", |page| {
            let offers = page.notices.iter().find(|it| it["download"].is_object())?;
            Some(offers["download"].clone())
        })
        .await;
    assert_eq!(file["size"], 6);
    let part = |from: usize| format!("&save={}&from={from}", file["save"]);
    for from in [0, 0, 3] {
        assert_eq!(page.get("download", &part(from)).await, b"r3\nr5\n"[from..]);
    }
    assert!(page.get("download", &part(6)).await.is_empty());
    page.hears("It is saved.").await;
    let ended = page.ask("download", &part(6), None).await.status();
    assert_eq!(ended, StatusCode::NOT_FOUND);

    page.does(json!({ "page_shown": ["tabs", "game"] })).await;
    page.does(json!({ "pressed": "play" })).await;
    let moving = page.ask("media", "&window=0&id=game-picture", None).await;
    assert_eq!(moving.status(), StatusCode::OK);
    let (mut moving, mut came) = (moving.into_body().into_data_stream(), Vec::new());
    let first = 10 + 160 * 90 * 2;
    while came.len() < 4 + first {
        let next = tokio::time::timeout(std::time::Duration::from_secs(20), moving.next());
        came.extend(next.await.expect("in time").expect("a picture").unwrap());
    }
    assert_eq!(came[..4], (first as u32).to_be_bytes());
    assert_eq!(came[4..14], [1, 1, 0, 0, 0, 0, 0, 160, 0, 90]);
    drop(moving);

    // The person closes the window, and Home's own page says so. The app ends,
    // and a page that still looks hears that.
    let sign_in =
        issue_home_launch_token_with_context(home.root.path(), HOME_CAPSULE_ID, &home.person);
    let said = json!({ "app": page.app, "app_token": page.launch, "run": page.run, "window": 0 });
    let heard = closed(&page.router, HOMES_PAGE, &sign_in.unwrap(), &said).await;
    let heard: Value = serde_json::from_slice(&DoorPage::bytes(heard).await).unwrap();
    assert!(heard[0].get("ok").is_some(), "{heard}");
    let mut end = StatusCode::OK;
    for _ in 0..200 {
        let more = format!("&after={}", page.after);
        let answer = page.ask("view", &more, None).await;
        end = answer.status();
        if end != StatusCode::OK {
            break;
        }
        let view: Value = serde_json::from_slice(&DoorPage::bytes(answer).await).unwrap();
        page.after = view["revision"].as_u64().unwrap();
    }
    assert_eq!(end, StatusCode::GONE);
}

/// Wallet's service has its own words and questions. The dispatcher hands both
/// on, and an answer to a question comes from Home's record of it.
#[tokio::test]
async fn the_wallet_asks_through_homes_page_and_hears_what_became_of_it() {
    let home = home().await;
    let question = home
        .question(Service::Wallet, "import-key", json!({}))
        .await;
    let question = &question["data"];
    assert_eq!(question["title"], "Import a Wallet recovery key");
    let number = &question["passkey"]["wallet_question"];
    assert!(number.as_str().is_some_and(|number| number.len() == 32));
    assert_eq!(question["passkey"].as_object().unwrap().len(), 1);
    // Nobody said yes to it, whatever the window brings.
    let consent = Some(json!({"wallet_question": number}));
    let step = (ServiceStep::Do, Service::Wallet);
    let ended = home
        .step(step.0, step.1, "import-key", json!({}), consent)
        .await;
    assert_eq!(ended["code"], "denied");
    // Without a question nothing happens that Home asks about.
    let unasked = home.code(Service::Wallet, "import-key", json!({})).await;
    assert_eq!(unasked, "denied");
}
