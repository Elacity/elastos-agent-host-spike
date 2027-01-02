//! What Home's own Chat app gets from Home: the same conversations, changes
//! and refusals that the Chat page gets, and nothing that names a person's key.
#![cfg(unix)]

use super::*;
use crate::api::chat_app::{answer, ChatCall};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

pub(super) struct App {
    pub(super) state: GatewayState,
    pub(super) context: HomeLaunchTokenContext,
}

impl App {
    pub(super) fn of(state: GatewayState, context: &HomeLaunchTokenContext) -> Self {
        let context = context.clone();
        Self { state, context }
    }

    async fn ask_since(&self, since: Instant, op: &str, params: serde_json::Value) -> Value {
        let call = ChatCall::read(op, params).expect("a call on the list");
        let ends = crate::auth::now_ts() + 600;
        let answered = answer(&self.state, &self.context, ends, &call, since, || false).await;
        let words = answered.to_string();
        for never in ["home_token", "bearer", "/Users/", " DID", "Carrier"] {
            assert!(!words.contains(never), "{never} in {op}: {words}");
        }
        answered
    }

    pub(super) async fn ask(&self, op: &str, params: serde_json::Value) -> Value {
        // In a box: a test asks many times, and its own stack would hold each answer's whole way.
        Box::pin(self.ask_since(Instant::now(), op, params)).await
    }

    /// Everything one window sees that shows this conversation.
    pub(super) async fn news(&self, conversation: &str, looks: bool) -> Value {
        let open = json!([{ "id": conversation, "looks": looks }]);
        let news = self.ask("news", json!({ "open": open })).await;
        assert_eq!(news["status"], "ok", "{news}");
        news["data"].clone()
    }

    /// The rows of a list, block after block, each checked against its mark.
    pub(super) async fn rows(&self, news: &Value, list: &str) -> Vec<Value> {
        let parts = match list {
            "chats" | "people" => &news[list],
            conversation => &news["messages"][conversation],
        };
        let mut rows = Vec::new();
        let marks = parts["blocks"].as_array().unwrap();
        let mut next = 0;
        while next < marks.len() {
            let ask = json!({ "list": list, "block": next, "more": 3 });
            let part = self.ask("rows", ask).await;
            assert_eq!(part["data"]["total"], parts["total"]);
            for block in part["data"]["blocks"].as_array().unwrap() {
                assert_eq!(block["mark"], marks[next], "{list} {next}");
                rows.extend(block["rows"].as_array().unwrap().iter().cloned());
                next += 1;
            }
        }
        assert_eq!(rows.len() as u64, parts["total"].as_u64().unwrap());
        rows
    }
}

type Value = serde_json::Value;

/// The person as Home knows them when they open an app.
fn context_of(dir: &std::path::Path, authority: &TestPasskeyAuthority) -> HomeLaunchTokenContext {
    let token = &authority.people_token;
    let opened = require_carried_home_launch_token(dir, token, &["people"]);
    opened.unwrap().context
}

/// A Home without Community, whose owner has a Profile.
fn plain_home() -> (tempfile::TempDir, App) {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority_with_profile(dir.path(), "owner");
    let app = App::of(test_state(dir.path()), &context_of(dir.path(), &authority));
    (dir, app)
}

impl AttachFixture {
    fn chat_app(&self) -> App {
        let headers = {
            let mut headers = HeaderMap::new();
            headers.insert(HOST, HeaderValue::from_static("localhost:61180"));
            headers.insert("origin", HeaderValue::from_static("null"));
            headers.insert("x-elastos-home-token", self.token.parse().unwrap());
            headers
        };
        let context =
            require_home_launch_token_context(self.dir.path(), &headers, CHAT_ROOM_CAPSULE_ID);
        let mut state = test_state(self.dir.path());
        state.collaboration_chat_product_port = Some(self.port.clone());
        state.provider_registry = Some(self.registry.clone());
        App::of(state, &context.unwrap())
    }
}

fn encoded(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

/// Brings `bytes` in parts, as the app does with a file it may read.
async fn bring(app: &App, name: &str, media_type: &str, bytes: &[u8]) -> Value {
    let start = json!({ "name": name, "media_type": media_type, "size": bytes.len() });
    let started = app.ask("file_start", start).await;
    assert_eq!(started["status"], "ok", "{started}");
    let upload = started["data"]["upload"].clone();
    let part = started["data"]["part"].as_u64().unwrap() as usize;
    for (index, piece) in bytes.chunks(part).enumerate() {
        let from = index * part;
        let sent = json!({ "upload": upload, "from": from, "data": encoded(piece) });
        let taken = app.ask("file_part", sent).await;
        assert_eq!(taken["data"]["from"], from + piece.len(), "{taken}");
    }
    upload
}

/// The app draws in the language of its person and Home's own sentences come in
/// it, as Home's page asked for it when Chat was opened. Names stay.
#[tokio::test]
async fn home_speaks_to_the_chat_app_in_the_language_of_its_person() {
    let (dir, app) = plain_home();
    let opens = |list: &'static str| {
        let mut headers = HeaderMap::new();
        headers.insert("accept-language", HeaderValue::from_static(list));
        crate::api::chat_app::browser_speaks(&app.state, &app.context, &headers);
    };
    let gone = json!({ "conversation": "community", "text": "", "request": "r1" });
    let said = |answer: Value| answer["message"].as_str().unwrap().to_string();

    assert_eq!(app.news("community", true).await["language"], "en");
    assert_eq!(
        said(app.ask("send", gone.clone()).await),
        "Write something first."
    );

    let before = app.news("community", true).await;
    opens("de-AT,de;q=0.9,en;q=0.5");
    let german = app.news("community", true).await;
    assert_eq!(german["language"], "de");
    // An open Chat hears of it: this is another picture.
    assert_ne!(german["seen"], before["seen"]);
    assert_eq!(german["me"], before["me"]);
    let words = said(app.ask("send", gone.clone()).await);
    assert_eq!(
        words,
        crate::words::again_in("de", "Write something first.")
    );
    assert_ne!(words, "Write something first.");

    // What the person chose in System goes before what the browser asks for.
    let chosen = |language: &str| {
        let update = serde_json::from_value(json!({ "language": language })).unwrap();
        let save = crate::api::gateway::gateway_home_system::home_save_appearance_preferences;
        save(dir.path(), &app.context, update).unwrap();
    };
    chosen("en");
    assert_eq!(app.news("community", true).await["language"], "en");
    chosen("auto");
    assert_eq!(app.news("community", true).await["language"], "de");
    // A language that Home does not speak.
    opens("fr");
    assert_eq!(app.news("community", true).await["language"], "en");
}

/// The list of calls is closed: no other operation, no field that names a
/// person, a session or a place, and not Home's own question about the app.
#[test]
fn the_chat_app_cannot_say_more_than_the_list() {
    let read = |op: &str, params: Value| ChatCall::read(op, params).is_some();
    assert!(read("news", json!({ "open": [] })));
    assert!(read("rows", json!({ "list": "chats", "block": 0 })));
    assert!(read("access", json!({})));
    for (op, params) in [
        ("opened", json!({})),
        ("approve_guest", json!({ "request": "r" })),
        ("news", json!({})),
        ("news", json!({ "open": [], "principal_id": "person:b" })),
        ("rows", json!({ "list": "chats", "block": -1 })),
        ("send", json!({ "conversation": "community", "text": "a" })),
        (
            "send",
            json!({ "conversation": "community", "text": "a", "request": "r", "as": "person:b" }),
        ),
        (
            "file_post",
            json!({ "file": { "path": "/etc/passwd" }, "request": "r" }),
        ),
        (
            "file_look",
            json!({ "file": { "object": "a", "upload": "b" } }),
        ),
        ("access", json!({ "launch": "other" })),
    ] {
        assert!(!read(op, params.clone()), "{op} {params}");
    }
}

/// Every operation has a right that it needs, and `read` changes nothing that
/// another person sees.
#[test]
fn every_call_of_chat_has_the_right_it_needs() {
    use crate::provider_resource::{build_capability_resource, provider_operation_action};
    use elastos_runtime::capability::Action;
    let calls = [
        ("news", json!({ "open": [] })),
        ("rows", json!({ "list": "chats", "block": 0 })),
        ("person_id", json!({ "person": "p" })),
        ("file_look", json!({ "file": { "object": "a" } })),
        ("file_read", json!({ "file": "a", "from": 0 })),
        (
            "shared_look",
            json!({ "conversation": "c", "message": "m", "link": "l" }),
        ),
        ("access", json!({})),
        (
            "send",
            json!({ "conversation": "c", "text": "t", "request": "r" }),
        ),
        ("add_contact", json!({ "person": "p" })),
        ("show_me", json!({})),
        (
            "file_start",
            json!({ "name": "n", "media_type": "t", "size": 1 }),
        ),
        ("file_part", json!({ "upload": "u", "from": 0, "data": "" })),
        ("file_send", json!({ "upload": "u" })),
        (
            "file_post",
            json!({ "file": { "upload": "u" }, "request": "r" }),
        ),
        ("shared_get", json!({ "look": "l" })),
        (
            "access_change",
            json!({ "guests": true, "members": true, "hosts": true }),
        ),
        ("web_door", json!({ "open": true })),
        ("access_link", json!({})),
        ("refuse_guest", json!({ "request": "r" })),
        ("remove_guest", json!({ "session": "s" })),
        ("cancel_invite", json!({ "invite": "i" })),
        ("unsent", json!({})),
        ("keep_text", json!({ "conversation": "c", "text": "t" })),
        ("find", json!({ "text": "t" })),
        ("place", json!({ "conversation": "c", "message": "m" })),
        (
            "mark_unread",
            json!({ "conversation": "c", "message": "m" }),
        ),
        (
            "delete_message",
            json!({ "conversation": "c", "message": "m" }),
        ),
        ("quiet_hours", json!({})),
        (
            "friend_file",
            json!({ "conversation": "c", "file": { "upload": "u" } }),
        ),
        ("file_keep", json!({ "file": "a" })),
    ];
    for (op, params) in calls {
        let call = ChatCall::read(op, params).unwrap_or_else(|| panic!("{op}"));
        let action = provider_operation_action("chat", op).unwrap_or_else(|| panic!("{op}"));
        assert!(matches!(action, Action::Read | Action::Write), "{op}");
        if call.changes() {
            assert_eq!(action, Action::Write, "{op}");
        }
        let resource = build_capability_resource("chat", op, &json!({})).unwrap();
        assert_eq!(resource, format!("localhost://chat/app/{op}"));
    }
    assert!(build_capability_resource("chat", "opened", &json!({})).is_err());
}

/// The room of a Home without Community: text, a file in parts and back, and
/// a picture that does not fit.
#[tokio::test]
async fn chat_in_a_home_without_community_keeps_messages_and_files() {
    let (_dir, app) = plain_home();
    let empty = app.news("community", true).await;
    assert_eq!(empty["community"], false);
    assert_eq!(empty["state"], "here");
    assert_eq!(empty["me"], "owner");
    let start = app.rows(&empty, "community").await;
    assert_eq!(start.len(), 1);
    assert_eq!(start[0]["text"], "joined the room", "{start:?}");
    assert_eq!(empty["chats"]["total"], 1, "{empty}");
    assert_eq!(app.rows(&empty, "chats").await[0]["name"], "Chat");
    assert!(empty["access"]["mark"].is_string());

    let say = |text: &str| json!({ "conversation": "community", "text": text, "request": "r-1" });
    assert_eq!(
        app.ask("send", say(" hello ")).await["data"]["state"],
        "sent"
    );
    // The answer was lost, and the same message comes once more.
    assert_eq!(app.ask("send", say("hello")).await["data"]["state"], "sent");
    let other = app.ask("send", say("other words")).await;
    assert_eq!(other["status"], "error", "one name is one message: {other}");
    let nothing = app.ask("send", say(" \n ")).await;
    assert_eq!(nothing["message"], "Write something first.");
    let long = app.ask("send", say(&"x".repeat(2_001))).await;
    assert_eq!(long["code"], "refused", "{long}");

    // More than two parts, so an order and an end are proven.
    let bytes: Vec<u8> = (0..300_000_u32).map(|at| (at % 251) as u8).collect();
    let upload = bring(&app, "cat.png", "image/png", &bytes).await;
    let sent = app.ask("file_send", json!({ "upload": upload })).await;
    assert_eq!(sent["status"], "ok", "{sent}");
    let twice = app.ask("file_send", json!({ "upload": upload })).await;
    assert_eq!(twice["code"], "not_found", "{twice}");

    let full = app.news("community", true).await;
    assert_ne!(full["seen"], empty["seen"]);
    let rows = app.rows(&full, "community").await;
    let mine: Vec<&Value> = rows.iter().filter(|row| row["kind"] != "system").collect();
    assert_eq!(mine[0]["text"], "hello");
    assert_eq!(mine[0]["own"], true);
    let file = &mine[1]["attachment"];
    assert_eq!(file["file_name"], "cat.png");
    assert_eq!(file["is_image"], true);
    let mut back = Vec::new();
    loop {
        let ask = json!({ "file": file["attachment_id"], "from": back.len() });
        let part = app.ask("file_read", ask).await;
        assert_eq!(part["data"]["size"], bytes.len(), "{part}");
        let data = part["data"]["data"].as_str().unwrap();
        if data.is_empty() {
            break;
        }
        let engine = base64::engine::general_purpose::STANDARD;
        back.extend(engine.decode(data).unwrap());
    }
    assert_eq!(back, bytes);

    for (size, words) in [
        (0, "Empty files can't be sent."),
        (8 * 1024 * 1024 + 1, "exceeds"),
    ] {
        let start = json!({ "name": "a", "media_type": "", "size": size });
        let refused = app.ask("file_start", start).await;
        assert_eq!(refused["code"], "refused");
        assert!(
            refused["message"].as_str().unwrap().contains(words),
            "{refused}"
        );
    }
    let gone = app
        .ask("file_read", json!({ "file": "none", "from": 0 }))
        .await;
    assert_eq!(gone["message"], "This file is no longer there.");
    let shared = json!({ "file": { "upload": "u" }, "request": "r" });
    assert_eq!(
        app.ask("file_post", shared).await["message"],
        "Files can be posted only in Community."
    );
}

/// Who may come in is settled by the owner. A yes to a guest is given in
/// Inbox, with the passkey, so Chat has only the no.
#[tokio::test]
async fn the_owner_sees_and_settles_who_comes_into_the_room() {
    let (dir, app) = plain_home();
    app.news("community", true).await;
    let link = app.ask("access_link", json!({})).await;
    assert_eq!(link["status"], "ok", "{link}");
    assert!(link["data"]["link"].as_str().unwrap().len() > 20);
    let access = app.ask("access", json!({})).await["data"].clone();
    assert_eq!(
        (&access["open"], &access["why"]),
        (&json!(true), &Value::Null)
    );
    app.ask("web_door", json!({ "open": true })).await;
    let guest = |name: &str| {
        crate::room_service::request_browser_access(
            dir.path(),
            crate::room_service::BrowserAccessRequestInput {
                display_name: name.to_string(),
                device_label: "Phone".to_string(),
                host_member_did: crate::room_service::web_door_host(dir.path()),
                capabilities: crate::room_service::room_access_capabilities(),
            },
        )
        .unwrap()
    };
    let before = app.news("community", true).await;
    let (first, second) = (guest("Ann"), guest("Ben"));
    let after = app.news("community", true).await;
    assert_eq!(after["access"]["waiting"], 2);
    assert_ne!(after["access"]["mark"], before["access"]["mark"]);
    let access = app.ask("access", json!({})).await["data"].clone();
    assert_eq!(access["waiting"][0]["name"], "Ann", "{access}");
    assert_eq!(access["guests_ask"], true);

    let refuse = json!({ "request": first.request_id });
    assert_eq!(
        app.ask("refuse_guest", refuse.clone()).await["status"],
        "ok"
    );
    let again = app.ask("refuse_guest", refuse).await;
    assert_eq!(again["status"], "error", "{again}");
    crate::room_service::approve_request(dir.path(), &second.request_id).unwrap();
    let access = app.ask("access", json!({})).await["data"].clone();
    assert_eq!(access["waiting"], json!([]));
    assert_eq!(access["guests"][0]["name"], "Ben", "{access}");
    let ben = json!({ "session": access["guests"][0]["id"] });
    assert_eq!(app.ask("remove_guest", ben).await["status"], "ok");

    let policy = json!({ "guests": false, "members": true, "hosts": false });
    assert_eq!(app.ask("access_change", policy).await["status"], "ok");
    let access = app.ask("access", json!({})).await["data"].clone();
    assert_eq!(access["open"], false);
    assert!(access["why"].is_string(), "{access}");
    assert_eq!(access["guests"], json!([]));
    assert_eq!(
        (
            &access["guests_ask"],
            &access["members_invite"],
            &access["members_host"]
        ),
        (&json!(false), &json!(true), &json!(false))
    );
    crate::api::chat_app::closed(&app.state, &app.context).await;
    // Whoever closed Chat comes back to the same room.
    assert_eq!(app.news("community", true).await["me"], "owner");
}

/// A person joins their room once. A window that closes and opens again is no
/// news in the conversation, and while none is open nobody is there.
#[tokio::test]
async fn closing_chat_writes_nothing_into_the_conversation() {
    let (dir, app) = plain_home();
    app.news("community", true).await;
    let say = json!({ "conversation": "community", "text": "hello", "request": "r-1" });
    assert_eq!(app.ask("send", say).await["status"], "ok");
    let here = || {
        let summary = crate::room_service::load_summary(dir.path()).unwrap();
        (
            summary.active_session_count,
            summary.active_participants.len(),
        )
    };
    for _ in 0..3 {
        assert_eq!(here(), (1, 1));
        crate::api::chat_app::closed(&app.state, &app.context).await;
        assert_eq!(here(), (0, 0), "nobody is there without a window");
        app.news("community", true).await;
    }
    let news = app.news("community", true).await;
    let rows = app.rows(&news, "community").await;
    let words: Vec<_> = rows
        .iter()
        .map(|row| row["text"].as_str().unwrap())
        .collect();
    assert_eq!(words, ["joined the room", "hello"], "{rows:?}");
}

/// Closing Chat that never opened the room writes nothing into the conversation.
#[tokio::test]
async fn closing_chat_that_never_joined_writes_nothing() {
    let (dir, app) = plain_home();
    crate::api::chat_app::closed(&app.state, &app.context).await;
    if let Ok(summary) = crate::room_service::load_summary(dir.path()) {
        assert_eq!(summary.active_session_count, 0);
    }
    let objects_path = elastos_common::localhost::rooted_localhost_fs_path(
        dir.path(),
        crate::room_service::room_root_uri(),
    )
    .unwrap()
    .join("room/objects.json");
    let objects = if objects_path.exists() {
        serde_json::from_slice::<Vec<serde_json::Value>>(&std::fs::read(&objects_path).unwrap())
            .unwrap()
    } else {
        Vec::new()
    };
    assert!(
        objects.is_empty(),
        "closing Chat wrote into the conversation: {objects:?}"
    );
}

/// Community has no owner who decides. Nothing of the room's settings is there.
#[tokio::test]
async fn community_has_no_room_settings() {
    let app = attach_fixture().await.chat_app();
    for (op, params) in [
        ("access", json!({})),
        ("web_door", json!({ "open": true })),
        ("access_link", json!({})),
        (
            "access_change",
            json!({ "guests": true, "members": true, "hosts": true }),
        ),
        ("refuse_guest", json!({ "request": "r" })),
        ("remove_guest", json!({ "session": "s" })),
        ("cancel_invite", json!({ "invite": "i" })),
        ("file_send", json!({ "upload": "u" })),
    ] {
        let refused = app.ask(op, params).await;
        assert_eq!(refused["code"], "refused", "{op}: {refused}");
    }
}

/// A Library file is shared from Library itself, and a file from the device in
/// the person's hand goes into their Library first. Each is posted once.
#[tokio::test]
async fn files_go_to_community_from_library_and_from_the_device() {
    let home = attach_fixture().await;
    let app = home.chat_app();
    app.news("community", true).await;
    let revision = home.write("Documents/notes.txt", b"abcd");
    let chosen = json!({ "object": home.uri("Documents/notes.txt") });
    let looked = app.ask_unseen("file_look", json!({ "file": chosen })).await;
    assert_eq!(looked["data"]["name"], "notes.txt", "{looked}");
    assert_eq!(looked["data"]["size"], 4);
    assert_eq!(looked["data"]["revision"], revision);
    assert!(!looked.to_string().contains("localhost://"), "{looked}");
    for other in [
        json!({ "object": home.uri("Documents/none.txt") }),
        json!({ "object": home.uri("Documents") }),
        json!({ "object": "localhost://Users/person:other/Documents/a.txt" }),
        json!({ "object": "localhost://Local/picker/abc" }),
        json!({ "upload": "ab" }),
    ] {
        let refused = app.ask_unseen("file_look", json!({ "file": other })).await;
        assert_eq!(refused["code"], "not_in_library", "{other}: {refused}");
    }
    let post = json!({ "file": chosen, "revision": revision, "request": "chat-attach:one" });
    for _twice in 0..2 {
        let posted = app.ask_unseen("file_post", post.clone()).await;
        assert_eq!(posted["status"], "ok", "{posted}");
        assert!(posted["data"]["link"]
            .as_str()
            .unwrap()
            .starts_with("elastos://"));
        assert_eq!(posted["data"]["folder"], home.uri("Documents"));
    }
    assert_eq!(home.publishes().len(), 1);
    let old = json!({ "file": chosen, "revision": "old", "request": "chat-attach:two" });
    let refused = app.ask_unseen("file_post", old).await;
    assert_eq!(refused["code"], "stale_revision", "{refused}");

    // The same name with other bytes is there: the new file gets its own.
    home.write("Pictures/cat.png", b"another cat");
    let upload = bring(&app, "cat.png", "image/png", b"a new cat").await;
    let post = json!({ "file": { "upload": upload }, "request": "chat-attach:three" });
    for _twice in 0..2 {
        let posted = app.ask_unseen("file_post", post.clone()).await;
        assert_eq!(posted["status"], "ok", "{posted}");
        assert_eq!(posted["data"]["folder"], home.uri("Pictures"));
    }
    let kept = home.library("stat", json!({ "uri": home.uri("Pictures/cat-2.png") }));
    assert_eq!(kept["data"]["object"]["published"], true, "{kept}");
    let old = home.library("stat", json!({ "uri": home.uri("Pictures/cat.png") }));
    assert_eq!(old["data"]["object"]["published"], false, "{old}");
    let news = app.news("community", true).await;
    assert_eq!(news["messages"]["community"]["total"], 2);
    let row = &app.rows(&news, "community").await[1];
    let text = row["text"].as_str().unwrap();
    assert!(text.starts_with("cat-2.png · 9 B · elastos://"), "{text}");
    assert_eq!(row["conversation"], "file-community");
    assert!(row["message"].is_string());
}

/// The room of a Home can have another owner than the person, as one that an
/// earlier version made for the device. Community does not ask that room: the
/// person posts a file from their device as they post a text.
#[tokio::test]
async fn a_file_from_the_device_goes_to_community_when_the_room_has_another_owner() {
    let home = attach_fixture().await;
    let app = home.chat_app();
    app.news("community", true).await;
    let control = elastos_common::localhost::rooted_localhost_fs_path(
        home.dir.path(),
        crate::room_service::room_root_uri(),
    )
    .unwrap()
    .join("room/control.json");
    let mut room: Value = serde_json::from_slice(&std::fs::read(&control).unwrap()).unwrap();
    assert_eq!(room["owner_did"], Value::Null);
    room["owner_did"] = json!("did:key:z6device");
    std::fs::write(&control, room.to_string()).unwrap();

    let said = json!({ "conversation": "community", "text": "hello", "request": "r-1" });
    assert_eq!(app.ask("send", said).await["status"], "ok");
    let upload = bring(&app, "cat.png", "image/png", b"a new cat").await;
    let post = json!({ "file": { "upload": upload }, "request": "chat-attach:one" });
    let posted = app.ask_unseen("file_post", post).await;
    assert_eq!(posted["status"], "ok", "{posted}");
    assert_eq!(home.publishes().len(), 1);
}

/// A lock drops the Library names of files that were kept for a Community post.
/// Those names are of this Home, and another Home keeps its own.
#[tokio::test]
async fn a_locked_home_forgets_the_files_kept_for_a_community_post() {
    let home = attach_fixture().await;
    let app = home.chat_app();
    app.news("community", true).await;
    let upload = bring(&app, "cat.png", "image/png", b"a new cat").await;
    let post = json!({ "file": { "upload": upload }, "request": "chat-attach:lock" });
    let posted = app.ask_unseen("file_post", post).await;
    assert_eq!(posted["status"], "ok", "{posted}");
    let remembers = crate::api::chat_app::remembers;
    assert_eq!(remembers(home.dir.path())[4], 1);

    let other = attach_fixture().await;
    let other_app = other.chat_app();
    other_app.news("community", true).await;
    let upload = bring(&other_app, "dog.png", "image/png", b"a dog").await;
    let post = json!({ "file": { "upload": upload }, "request": "chat-attach:other" });
    let posted = other_app.ask_unseen("file_post", post).await;
    assert_eq!(posted["status"], "ok", "{posted}");
    assert_eq!(remembers(other.dir.path())[4], 1);

    crate::HomeKeyVault::lock(home.dir.path());
    assert_eq!(remembers(home.dir.path())[4], 0);
    assert_eq!(remembers(other.dir.path())[4], 1, "another Home stays open");
}

#[tokio::test]
async fn a_lock_during_keep_in_library_stops_the_post_and_forgets_the_file() {
    let home = attach_fixture().await;
    let app = home.chat_app();
    app.news("community", true).await;
    let upload = bring(&app, "cat.png", "image/png", b"a new cat").await;
    let post = json!({ "file": { "upload": upload }, "request": "chat-attach:locking" });
    // Lock after the write succeeds, before Chat remembers the Library name.
    let posted = crate::api::chat_app::LOCK_AFTER_LIBRARY_SAVE
        .scope((), app.ask_unseen("file_post", post))
        .await;
    assert!(crate::home_key_custody::apps_locked(home.dir.path()));
    assert_eq!(crate::api::chat_app::remembers(home.dir.path())[4], 0);
    assert_eq!(posted["code"], "unavailable", "{posted}");
    assert!(home.publishes().is_empty());
}

impl App {
    /// For answers that name a place in the person's own Library.
    pub(super) async fn ask_unseen(&self, op: &str, params: serde_json::Value) -> Value {
        let call = ChatCall::read(op, params).expect("a call on the list");
        let ends = crate::auth::now_ts() + 600;
        let since = Instant::now();
        answer(&self.state, &self.context, ends, &call, since, || false).await
    }
}

/// Community has as many messages as Home keeps, each as long as it may be.
/// They come in blocks, and one new message changes the last block alone.
#[tokio::test]
async fn a_long_community_comes_in_blocks() {
    let home = attach_fixture().await;
    let app = home.chat_app();
    app.news("community", true).await;
    let start = crate::auth::now_ts() - 120 * 60;
    for index in 0..120 {
        let body = format!("message {index}");
        let binding = crate::collaboration_product::chat_message_request_binding(
            &format!("seed-{index}"),
            &home.principal_id,
            &body,
            &home.profile,
        );
        let at = start + index * 60;
        let prepared = home
            .port
            .prepare_message(binding.unwrap(), &body, &home.profile, at);
        home.port
            .project_prepared_message(home.dir.path(), &prepared.unwrap(), None)
            .unwrap();
    }
    let news = app.news("community", true).await;
    let parts = &news["messages"]["community"];
    assert_eq!(
        (&parts["total"], &parts["in_block"]),
        (&json!(120), &json!(8))
    );
    let rows = app.rows(&news, "community").await;
    assert_eq!(rows[0]["text"], "message 0");
    assert_eq!(rows[119]["text"], "message 119");
    let say = json!({ "conversation": "community", "text": "one more", "request": "r-more" });
    assert_eq!(app.ask("send", say).await["status"], "ok");
    let more = app.news("community", true).await;
    let blocks = |news: &Value| {
        news["messages"]["community"]["blocks"]
            .as_array()
            .unwrap()
            .clone()
    };
    let (before, after) = (blocks(&news), blocks(&more));
    let whole = before.len();
    assert_eq!(after.len(), whole + 1, "120 rows fill their last block");
    assert_eq!(before[..], after[..whole]);
    let beyond = app
        .ask(
            "rows",
            json!({ "list": "community", "block": 99, "more": 9 }),
        )
        .await;
    assert_eq!(beyond["data"]["blocks"], json!([]));
}

#[tokio::test]
async fn opening_community_after_the_chat_list_asks_about_presence() {
    let home = attach_fixture().await;
    let mut app = home.chat_app();
    app.state.collaboration_presence_product_port = Some(
        crate::collaboration_presence::CollaborationPresenceProductPort::new(
            home.port.test_core().clone(),
        )
        .unwrap()
        .with_presence_authority(crate::collaboration_presence_grant::test_authority()),
    );
    let question = || community_presence_request_notification(&app.state, &app.context);
    let list = app.ask("news", json!({ "open": [], "seen": null })).await;
    assert_eq!(list["status"], "ok", "{list}");
    let seen = list["data"]["seen"].as_str().unwrap();
    assert!(question().is_none());

    let ask = json!({ "open": [{ "id": "community", "looks": true }], "seen": seen });
    let room = app.ask("news", ask).await;
    assert_eq!(room["status"], "ok", "{room}");
    assert_eq!(room["data"]["presence"], "requested", "{room}");
    assert_eq!(question().unwrap().kind, "community_presence_request");
}

/// Nothing is new: Home waits and says so. An app that closes is let go.
#[tokio::test]
async fn home_waits_for_news_and_stops_when_the_app_does() {
    let (_dir, app) = plain_home();
    let news = app.news("community", true).await;
    let seen = news["seen"].clone();
    let ask = json!({ "open": [{ "id": "community", "looks": true }], "seen": seen });
    // In another second, which this look writes down for the person who looks.
    let first = crate::auth::now_ts();
    while crate::auth::now_ts() <= first {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let late = Instant::now() - Duration::from_secs(24);
    let same = app.ask_since(late, "news", ask.clone()).await;
    assert_eq!(same, json!({ "status": "ok", "data": { "seen": seen } }));
    let call = ChatCall::read("news", ask).unwrap();
    let ends = crate::auth::now_ts() + 600;
    let stopped = answer(
        &app.state,
        &app.context,
        ends,
        &call,
        Instant::now(),
        || true,
    )
    .await;
    assert_eq!(stopped["code"], "stopped");
    let many: Vec<Value> = (0..9)
        .map(|at| json!({ "id": format!("d{at}"), "looks": false }))
        .collect();
    assert_eq!(
        app.ask("news", json!({ "open": many })).await["code"],
        "invalid"
    );
    let session_over = answer(&app.state, &app.context, 1, &call, late, || false).await;
    assert_eq!(session_over["code"], "denied", "{session_over}");
}

/// Somebody without a Profile gets words, and still a list.
#[tokio::test]
async fn chat_without_a_profile_says_what_is_missing() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority(dir.path());
    let app = App::of(test_state(dir.path()), &context_of(dir.path(), &authority));
    let news = app.news("community", true).await;
    assert_eq!(news["me"], Value::Null);
    assert!(
        news["closed"]
            .as_str()
            .is_some_and(|words| !words.is_empty()),
        "{news}"
    );
    assert_eq!(news["chats"]["total"], 1);
}

/// On a Home that its operator runs for visitors nothing is kept of them, and
/// Chat would keep what they read.
#[tokio::test]
async fn a_visitor_of_a_home_hears_that_chat_is_closed() {
    let dir = tempfile::tempdir().unwrap();
    crate::host_trust::seed_for_test(dir.path(), true);
    let role = crate::auth::RuntimePrincipalRole::Guest;
    let visitor = passkey_authority_with_name_role(dir.path(), Some("guest"), role);
    let app = App::of(test_state(dir.path()), &context_of(dir.path(), &visitor));
    let say = json!({ "conversation": "community", "text": "a", "request": "r" });
    for (op, params) in [
        ("news", json!({ "open": [] })),
        ("rows", json!({ "list": "chats", "block": 0 })),
        ("send", say),
        ("access", json!({})),
    ] {
        let refused = app.ask(op, params).await;
        assert_eq!(refused["code"], "visitor", "{op}: {refused}");
        assert_eq!(refused["message"], "Visitors cannot use Chat on this Home.");
    }
}

/// One request as a browser sends it from this Home's own page, with cookies.
async fn from_the_page(
    router: &Router,
    method: &str,
    path: &str,
    cookies: &str,
    body: &str,
) -> (StatusCode, String, Option<String>) {
    let request = test_browser_request("localhost:61180", "http://localhost:61180")
        .method(method)
        .uri(path)
        .header(COOKIE, cookies)
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = router.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let cookie = response.headers().get(SET_COOKIE).map(|value| {
        let value = value.to_str().unwrap();
        value.split(';').next().unwrap().to_string()
    });
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await;
    let body = String::from_utf8_lossy(&bytes.unwrap()).into_owned();
    (status, body, cookie)
}

const ASK: &str = "/api/browser/session/request";
const WHO: &str = r#"{"display_name":"Ann","device_label":"","capabilities":["room.access"]}"#;

/// Somebody with the link and without a Home: refused until an admin opens the
/// door, then a question, a yes, and the room alone. Removed or with a closed
/// door they are strangers again.
#[tokio::test]
async fn a_web_guest_comes_in_by_the_owners_door_and_gets_the_room_alone() {
    let (dir, app) = plain_home();
    let router = gateway_router(app.state.clone());
    let poll = "/api/apps/chat-room/poll";
    let since = r#"{"since":0}"#;
    app.news("community", true).await;
    let (status, words, _) = from_the_page(&router, "POST", ASK, "", WHO).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "closed at first: {words}");
    assert_eq!(app.ask("access", json!({})).await["data"]["door"], false);
    let open = app.ask("web_door", json!({ "open": true })).await;
    assert_eq!(open["data"]["open"], true, "{open}");
    assert_eq!(app.ask("access", json!({})).await["data"]["door"], true);

    let (status, asked, secret) = from_the_page(&router, "POST", ASK, "", WHO).await;
    assert_eq!(status, StatusCode::OK, "{asked}");
    let asked: Value = serde_json::from_str(&asked).unwrap();
    let id = asked["request_id"].as_str().unwrap().to_string();
    let answer = format!("{ASK}/{id}");
    let secret = secret.unwrap();
    let (status, words, _) = from_the_page(&router, "GET", &answer, &secret, "").await;
    assert_eq!(status, StatusCode::OK, "{words}");
    assert!(words.contains("pending"), "{words}");
    // Nobody let them in yet.
    let strangers = ["", &secret, "browser-session=0000", "room-session=0000"];
    for cookies in strangers {
        let (status, ..) = from_the_page(&router, "POST", poll, cookies, since).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{cookies}");
    }
    crate::room_service::approve_request(dir.path(), &id).unwrap();
    let (_, words, session) = from_the_page(&router, "GET", &answer, &secret, "").await;
    assert!(
        words.contains("approved") && !words.contains("token\":\""),
        "{words}"
    );
    let session = session.unwrap();
    let (status, room, _) = from_the_page(&router, "POST", poll, &session, since).await;
    assert_eq!(status, StatusCode::OK, "{room}");
    assert!(!room.contains("did:key"), "{room}");
    let say = r#"{"request_id":"guest:1","body":"hello from Ann"}"#;
    let send = "/api/apps/chat-room/objects/send";
    let mut answers = Vec::new();
    for _twice in 0..2 {
        let (status, words, _) = from_the_page(&router, "POST", send, &session, say).await;
        assert_eq!(status, StatusCode::OK, "{words}");
        answers.push(words);
    }
    assert_eq!(answers[0], answers[1], "the same request is one message");
    let news = app.news("community", true).await;
    let rows = app.rows(&news, "community").await;
    let ann = rows
        .iter()
        .find(|row| row["text"] == "hello from Ann")
        .unwrap();
    assert_eq!((&ann["who"], &ann["own"]), (&json!("Ann"), &json!(false)));

    // A file opens in the page only when it cannot be a page of its own.
    for (name, media_type, shown) in [
        ("cat.png", "image/png", "inline"),
        ("cat.svg", "image/svg+xml", "attachment"),
        ("page.html", "text/html", "attachment"),
    ] {
        let upload = bring(&app, name, media_type, b"<svg><script/></svg>").await;
        let sent = app.ask("file_send", json!({ "upload": upload })).await;
        assert_eq!(sent["status"], "ok", "{sent}");
        let news = app.news("community", true).await;
        let last = app.rows(&news, "community").await.pop().unwrap();
        let id = last["attachment"]["attachment_id"].as_str().unwrap();
        let path = format!("/api/apps/chat-room/attachments/{id}");
        let request = test_browser_request("localhost:61180", "http://localhost:61180")
            .uri(path)
            .header(COOKIE, &session)
            .body(Body::empty())
            .unwrap();
        let file = router.clone().oneshot(request).await.unwrap();
        assert_eq!(file.status(), StatusCode::OK, "{name}");
        let header = |header: &str| file.headers()[header].to_str().unwrap().to_string();
        let how = header("content-disposition");
        assert!(how.starts_with(shown), "{name}: {how}");
        assert_eq!(header("x-content-type-options"), "nosniff");
        assert!(header("content-security-policy").starts_with("sandbox;"));
    }

    // Nothing else of this Home, from another page, or with a Home token.
    for (method, path) in [
        ("GET", "/api/apps/chat-room/summary"),
        ("POST", "/api/apps/chat-room/access-policy"),
        ("POST", "/api/apps/chat-room/session/start"),
        ("GET", "/api/apps/chat-room/direct/conversations"),
        ("POST", "/api/apps/chat-room/attach-library"),
        ("GET", "/api/apps/home/summary"),
        ("POST", "/api/provider/object/list"),
    ] {
        let (status, words, _) = from_the_page(&router, method, path, &session, "{}").await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{path}: {words}");
    }
    for origin in ["null", "https://elsewhere.example"] {
        let request = test_browser_request("localhost:61180", origin)
            .method("POST")
            .uri(poll)
            .header(COOKIE, &session)
            .header(CONTENT_TYPE, "application/json")
            .body(Body::from(since))
            .unwrap();
        let status = router.clone().oneshot(request).await.unwrap().status();
        assert_eq!(status, StatusCode::FORBIDDEN, "{origin}");
    }

    app.ask("web_door", json!({ "open": false })).await;
    let (status, ..) = from_the_page(&router, "POST", poll, &session, since).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "a closed door");
    app.ask("web_door", json!({ "open": true })).await;
    let guests = app.ask("access", json!({})).await["data"]["guests"].clone();
    assert_eq!(guests, json!([]), "the door closed behind them");
    let (status, ..) = from_the_page(&router, "POST", poll, &session, since).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "a yes from before");

    // Ann asks again and gets a yes again.
    let (_, asked, secret) = from_the_page(&router, "POST", ASK, "", WHO).await;
    let asked: Value = serde_json::from_str(&asked).unwrap();
    let id = asked["request_id"].as_str().unwrap();
    crate::room_service::approve_request(dir.path(), id).unwrap();
    let (answer, secret) = (format!("{ASK}/{id}"), secret.unwrap());
    let (.., session) = from_the_page(&router, "GET", &answer, &secret, "").await;
    let session = session.unwrap();
    let (status, ..) = from_the_page(&router, "POST", poll, &session, since).await;
    assert_eq!(status, StatusCode::OK, "a new yes");
    let guests = app.ask("access", json!({})).await["data"]["guests"].clone();
    let ann = json!({ "session": guests[0]["id"] });
    assert_eq!(app.ask("remove_guest", ann).await["status"], "ok");
    let (status, ..) = from_the_page(&router, "POST", poll, &session, since).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "removed");
}

/// One browser with pages for guests. All of them share its cookies.
struct GuestBrowser<'a> {
    router: &'a Router,
    /// Name and folder of each cookie, and what it holds.
    cookies: std::cell::RefCell<std::collections::BTreeMap<(String, String), String>>,
}

impl<'a> GuestBrowser<'a> {
    fn of(router: &'a Router) -> Self {
        Self {
            router,
            cookies: Default::default(),
        }
    }

    /// What Home answers to a page that it let into `page`. The browser has not heard it
    /// yet ([`Self::hears`]).
    async fn call(&self, path: &str, page: Option<&str>, body: &str) -> Response {
        let method = if path.starts_with(&format!("{ASK}/")) {
            "GET"
        } else {
            "POST"
        };
        let cookies = self.cookies.borrow().clone().into_iter();
        let cookies = cookies
            .filter(|((_, folder), _)| path.starts_with(folder.as_str()))
            .map(|((name, _), value)| format!("{name}={value}"))
            .collect::<Vec<_>>();
        let mut request = test_browser_request("localhost:61180", "http://localhost:61180")
            .method(method)
            .uri(path)
            .header(COOKIE, cookies.join("; "))
            .header(CONTENT_TYPE, "application/json");
        if let Some(page) = page {
            request = request.header("x-elastos-guest-session", page);
        }
        let request = request.body(Body::from(body.to_string())).unwrap();
        self.router.clone().oneshot(request).await.unwrap()
    }

    /// The cookies of an answer that has arrived.
    fn hears(&self, answer: &Response) {
        for cookie in answer.headers().get_all(SET_COOKIE) {
            let cookie = cookie.to_str().unwrap();
            let (name, value) = cookie.split(';').next().unwrap().split_once('=').unwrap();
            let folder = cookie.split("; Path=").nth(1).unwrap();
            let folder = folder.split(';').next().unwrap();
            let key = (name.to_string(), folder.to_string());
            match cookie.contains("; Max-Age=0;") {
                true => self.cookies.borrow_mut().remove(&key),
                false => self.cookies.borrow_mut().insert(key, value.to_string()),
            };
        }
    }

    async fn status(&self, path: &str, page: Option<&str>, body: &str) -> StatusCode {
        let answer = self.call(path, page, body).await;
        self.hears(&answer);
        answer.status()
    }

    /// Asks under this name, and somebody says yes: where the page hears that.
    async fn asks(&self, data: &std::path::Path, who: &str) -> String {
        let asked = self.call(ASK, None, &WHO.replace("Ann", who)).await;
        self.hears(&asked);
        let bytes = axum::body::to_bytes(asked.into_body(), usize::MAX).await;
        let asked: Value = serde_json::from_slice(&bytes.unwrap()).unwrap();
        let id = asked["request_id"].as_str().unwrap();
        crate::room_service::approve_request(data, id).unwrap();
        format!("{ASK}/{id}")
    }

    /// Everything in the room, as the page of `page` gets it.
    async fn room(&self, page: Option<&str>) -> (Option<String>, Value) {
        let answer = self.call(GUEST_POLL, page, r#"{"since":0}"#).await;
        assert_eq!(answer.status(), StatusCode::OK, "{page:?}");
        let name = answer.headers().get("x-elastos-guest-session");
        let name = name.map(|name| name.to_str().unwrap().to_string());
        let bytes = axum::body::to_bytes(answer.into_body(), usize::MAX).await;
        (name, serde_json::from_slice(&bytes.unwrap()).unwrap())
    }
}

const GUEST_POLL: &str = "/api/apps/chat-room/poll";
const GUEST_SEND: &str = "/api/apps/chat-room/objects/send";
const GUEST_LEAVE: &str = "/api/apps/chat-room/session/leave";

fn guest_session(yes: &Response) -> String {
    let name = &yes.headers()["x-elastos-guest-session"];
    name.to_str().unwrap().to_string()
}

/// Two pages of one browser are two guests. Neither speaks as the other, and neither a
/// yes nor the end of one, however late the browser hears of it, does anything to the
/// other.
#[tokio::test]
async fn a_guests_page_speaks_only_in_the_session_that_it_was_let_into() {
    let (dir, app) = plain_home();
    let router = gateway_router(app.state.clone());
    app.news("community", true).await;
    app.ask("web_door", json!({ "open": true })).await;
    let browser = GuestBrowser::of(&router);

    // Both ask. Bea hears her yes first, and the browser hears Ann's after it.
    let anns = browser.asks(dir.path(), "Ann").await;
    let beas = browser.asks(dir.path(), "Bea").await;
    let ann_yes = browser.call(&anns, None, "").await;
    let bea_yes = browser.call(&beas, None, "").await;
    let (ann, bea) = (guest_session(&ann_yes), guest_session(&bea_yes));
    assert_ne!(ann, bea);
    browser.hears(&bea_yes);
    browser.hears(&ann_yes);
    let jar = format!("{:?}", browser.cookies.borrow().values());
    assert!(!jar.contains(&ann), "the name is not the secret");

    for (page, id, words) in [(&ann, "guest:1", "from Ann"), (&bea, "guest:2", "from Bea")] {
        let say = json!({ "request_id": id, "body": words }).to_string();
        let sent = browser.status(GUEST_SEND, Some(page), &say).await;
        assert_eq!(sent, StatusCode::OK, "{words}");
    }
    let news = app.news("community", true).await;
    let rows = app.rows(&news, "community").await;
    for who in ["Ann", "Bea"] {
        let row = rows.iter().find(|row| row["text"] == format!("from {who}"));
        assert_eq!(row.unwrap()["who"], who);
    }
    // A page that is opened anew hears who it is.
    for anew in [None, Some("")] {
        let (name, _) = browser.room(anew).await;
        assert_eq!(name.as_ref(), Some(&ann), "the yes that was heard last");
    }

    // Ann leaves. Her answer comes late, and Bea is still there.
    let left = browser.call(GUEST_LEAVE, Some(&ann), "").await;
    assert_eq!(left.status(), StatusCode::OK);
    let (name, room) = browser.room(Some(&bea)).await;
    assert_eq!(name.as_ref(), Some(&bea));
    let here = room["participants"].to_string();
    assert!(here.contains("Bea") && !here.contains("Ann"), "{here}");
    // Until the browser hears it, it holds the cookies of Ann's session. They open
    // nothing any more, whatever a page says of itself, also after a new start of Home.
    let again = gateway_router(test_state(dir.path()));
    let mut anns_alone = browser.cookies.borrow().clone();
    anns_alone.retain(|(name, _), _| !name.ends_with(&bea));
    let say = r#"{"request_id":"guest:3","body":"nobody"}"#;
    let calls = [
        (GUEST_POLL, r#"{"since":0}"#),
        (GUEST_SEND, say),
        (GUEST_LEAVE, ""),
    ];
    for router in [&router, &again] {
        let other = GuestBrowser {
            router,
            cookies: anns_alone.clone().into(),
        };
        for page in [
            None,
            Some(""),
            Some(ann.as_str()),
            Some(bea.as_str()),
            Some("none"),
        ] {
            for (path, body) in calls {
                let status = other.status(path, page, body).await;
                assert_eq!(status, StatusCode::FORBIDDEN, "{path} {page:?}");
            }
        }
    }
    for cookie in left.headers().get_all(SET_COOKIE) {
        let cookie = cookie.to_str().unwrap();
        assert!(!cookie.starts_with("browser-session="), "{cookie}");
    }
    browser.hears(&left);
    let jar = format!("{:?}", browser.cookies.borrow().keys());
    assert!(!jar.contains(&ann) && jar.contains(&bea), "{jar}");
    browser.room(Some(&bea)).await;
    // A page that is out names no session, and no other cookie lets it in.
    let status = browser.status(GUEST_POLL, Some("none"), "{}").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

/// Somebody with a Home uses the same browser. Their sign-in lends a guest's page
/// nothing: it speaks as the guest that it names, or not at all.
#[tokio::test]
async fn a_guests_page_is_nobody_else_where_somebody_is_signed_in() {
    let dir = tempfile::tempdir().unwrap();
    let authority = passkey_authority_with_profile(dir.path(), "owner");
    let context = context_of(dir.path(), &authority);
    let app = App::of(test_state(dir.path()), &context);
    let router = gateway_router(app.state.clone());
    app.news("community", true).await;
    app.ask("web_door", json!({ "open": true })).await;
    let browser = GuestBrowser::of(&router);
    let signed_in = signed_home_cookie_for_room_test(&authority);
    let (name, value) = signed_in.split_once('=').unwrap();
    let key = (name.to_string(), "/".to_string());
    browser.cookies.borrow_mut().insert(key, value.to_string());
    // Their own Chat has a cookie too.
    let key = ("room-session".to_string(), "/".to_string());
    browser.cookies.borrow_mut().insert(key, "0000".to_string());

    let mut names = Vec::new();
    for who in ["Ann", "Bea"] {
        let yes = browser.asks(dir.path(), who).await;
        let yes = browser.call(&yes, None, "").await;
        browser.hears(&yes);
        names.push(guest_session(&yes));
    }
    let [ann, bea] = [&names[0], &names[1]];
    let own = browser.cookies.borrow().clone();
    // Ann's cookie is gone, as after a day, and her page is still open.
    let hers = |(name, _): &(String, String), _: &mut String| !name.ends_with(ann.as_str());
    browser.cookies.borrow_mut().retain(hers);
    assert!(browser.cookies.borrow().len() < own.len());
    let say = r#"{"request_id":"guest:1","body":"meant as Ann"}"#;
    // A page that is opened anew is the last guest, and stays that one with its name.
    let (name, _) = browser.room(Some("")).await;
    assert_eq!(name.as_ref(), Some(bea));
    browser.room(name.as_deref()).await;
    for page in [ann.as_str(), "none"] {
        for (path, body) in [
            (GUEST_POLL, r#"{"since":0}"#),
            (GUEST_SEND, say),
            (GUEST_LEAVE, ""),
        ] {
            let answer = browser.call(path, Some(page), body).await;
            let out = [StatusCode::UNAUTHORIZED, StatusCode::FORBIDDEN];
            assert!(out.contains(&answer.status()), "{path} {page}");
        }
    }
    let (_, room) = browser.room(Some(bea)).await;
    let here = room["participants"].to_string();
    assert!(here.contains("Bea"), "{here}");
    assert!(!room.to_string().contains("meant as Ann"), "{room}");
    let say = r#"{"request_id":"guest:2","body":"from Bea"}"#;
    let sent = browser.status(GUEST_SEND, Some(bea), say).await;
    assert_eq!(sent, StatusCode::OK);
    let (_, room) = browser.room(Some(bea)).await;
    let rows = room["objects"].as_array().unwrap();
    let row = rows.iter().find(|row| row["body"] == "from Bea").unwrap();
    assert_eq!(row["sender"], "Bea");
}

/// Many guests can come from one browser in a day. The cookies of those who are gone go
/// when a page is opened. All others stay, also those of another Home on this computer,
/// and none of them is shown to anything but the room.
#[tokio::test]
async fn the_cookies_of_guests_who_are_gone_go_and_no_others() {
    let (dir, app) = plain_home();
    let router = gateway_router(app.state.clone());
    app.news("community", true).await;
    app.ask("web_door", json!({ "open": true })).await;
    let browser = GuestBrowser::of(&router);
    let mut names = Vec::new();
    for who in ["Ann", "Bea", "Cid"] {
        let yes = browser.asks(dir.path(), who).await;
        let yes = browser.call(&yes, None, "").await;
        browser.hears(&yes);
        names.push(guest_session(&yes));
    }
    let cookies = || {
        let all = browser.cookies.borrow();
        let own = all
            .keys()
            .filter(|(name, _)| name.starts_with("browser-session-") && !name.contains("-request"));
        own.cloned().collect::<Vec<_>>()
    };
    assert_eq!(cookies().len(), 3);
    for (name, folder) in cookies() {
        assert_eq!(folder, "/api/apps/chat-room", "{name}");
    }
    let room = "/api/apps/chat-room".to_string();
    let other_home = (
        format!("browser-session-0123456789abcdef-{}", names[0]),
        room,
    );
    let theirs = "of another Home".to_string();
    browser
        .cookies
        .borrow_mut()
        .insert(other_home.clone(), theirs);

    // Ann's page is closed before it hears that she left. The owner removes Cid.
    let _ = browser.call(GUEST_LEAVE, Some(&names[0]), "").await;
    let guests = app.ask("access", json!({})).await["data"]["guests"].clone();
    let cid = guests.as_array().unwrap().iter();
    let cid = cid.clone().find(|guest| guest["id"] == names[2]).unwrap();
    let gone = app
        .ask("remove_guest", json!({ "session": cid["id"] }))
        .await;
    assert_eq!(gone["status"], "ok", "{gone}");
    assert_eq!(cookies().len(), 4);

    let news = browser.status(GUEST_POLL, Some(&names[1]), r#"{"since":2}"#);
    assert_eq!(news.await, StatusCode::OK);
    assert_eq!(cookies().len(), 4, "only when a page is opened");
    let opened = browser.status(GUEST_POLL, Some(&names[1]), r#"{"since":0}"#);
    assert_eq!(opened.await, StatusCode::OK);
    let left = cookies();
    assert_eq!(left.len(), 2, "{left:?}");
    assert!(left.contains(&other_home));
    assert!(left.iter().any(|(name, _)| name.ends_with(&names[1])));
    browser.room(Some(&names[1])).await;

    // A browser takes no notice of the port, so the name of the cookie has to.
    let name = |home: &'static str| {
        let headers = HeaderMap::from_iter([(HOST, HeaderValue::from_static(home))]);
        let cookie = crate::api::gateway::guest_cookie_header(&headers, "token", 60, false);
        let cookie = cookie.unwrap().to_str().unwrap().to_string();
        cookie.split('=').next().unwrap().to_string()
    };
    assert_ne!(name("localhost:8090"), name("localhost:8091"));
    assert_eq!(name("localhost:8090"), name("localhost:8090"));

    // A connection may bring the cookies in several headers.
    let mut headers = HeaderMap::new();
    for one in ["a=1; b=2", "c=3"] {
        headers.append(COOKIE, HeaderValue::from_static(one));
    }
    let value = |name| crate::api::gateway::cookie_value_from_headers(&headers, name);
    let all = [value("a"), value("b"), value("c"), value("d")];
    assert_eq!(all.map(Option::unwrap_or_default), ["1", "2", "3", ""]);
}

/// A page that never heard whether its message arrived keeps the message's name. Under
/// it the message arrives once, also when the guest left and came back as somebody new.
#[tokio::test]
async fn an_unconfirmed_message_of_a_guest_arrives_once_also_after_they_came_back() {
    let (dir, app) = plain_home();
    let router = gateway_router(app.state.clone());
    app.news("community", true).await;
    app.ask("web_door", json!({ "open": true })).await;
    let browser = GuestBrowser::of(&router);
    let say = r#"{"request_id":"guest:1","body":"hello"}"#;
    let mut seqs = Vec::new();
    for who in ["Ann", "Bea"] {
        let yes = browser.asks(dir.path(), who).await;
        let yes = browser.call(&yes, None, "").await;
        browser.hears(&yes);
        let page = guest_session(&yes);
        let sent = browser.call(GUEST_SEND, Some(&page), say).await;
        assert_eq!(sent.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(sent.into_body(), usize::MAX).await;
        let sent: Value = serde_json::from_slice(&bytes.unwrap()).unwrap();
        assert_eq!(sent["sender"], "Ann", "it is still the message of before");
        assert_eq!(sent["from_current_session"], who == "Ann", "{sent}");
        seqs.push(sent["seq"].clone());
        let other = r#"{"request_id":"guest:1","body":"something else"}"#;
        let status = browser.status(GUEST_SEND, Some(&page), other).await;
        assert!(!status.is_success(), "a name is for one message: {status}");
        let left = browser.status(GUEST_LEAVE, Some(&page), "").await;
        assert_eq!(left, StatusCode::OK);
    }
    assert_eq!(seqs[0], seqs[1]);
    // Somebody of this Home who uses the same name says something of their own.
    let say = json!({ "conversation": "community", "request": "guest:1", "text": "hello" });
    assert_eq!(app.ask("send", say).await["data"]["state"], "sent");
    let news = app.news("community", true).await;
    let rows = app.rows(&news, "community").await;
    let whose = rows.iter().filter(|row| row["text"] == "hello");
    let whose = whose.map(|row| row["own"].clone()).collect::<Vec<_>>();
    assert_eq!(whose, [false, true]);
}

/// Whoever waits at a door that closes has asked in vain, and Inbox does not
/// ask about them any more.
#[tokio::test]
async fn a_closing_door_ends_the_questions_too() {
    let (dir, app) = plain_home();
    let router = gateway_router(app.state.clone());
    app.news("community", true).await;
    app.ask("web_door", json!({ "open": true })).await;
    let (status, words, _) = from_the_page(&router, "POST", ASK, "", WHO).await;
    assert_eq!(status, StatusCode::OK, "{words}");
    let asked = || {
        let alerts = crate::notifications::load_summary(dir.path()).unwrap();
        alerts.entries.len()
    };
    assert_eq!(asked(), 1);
    app.ask("web_door", json!({ "open": false })).await;
    assert_eq!(asked(), 0, "Inbox");
    app.ask("web_door", json!({ "open": true })).await;
    let access = app.ask("access", json!({})).await["data"].clone();
    assert_eq!(access["waiting"], json!([]), "{access}");
}

const ADMIN: crate::auth::RuntimePrincipalRole = crate::auth::RuntimePrincipalRole::Admin;
const GUEST: crate::auth::RuntimePrincipalRole = crate::auth::RuntimePrincipalRole::Guest;

/// Somebody with an account on the Home in `dir`: their passkey, their Chat and
/// their Profile.
fn person(
    dir: &std::path::Path,
    name: &str,
    role: crate::auth::RuntimePrincipalRole,
) -> (TestPasskeyAuthority, App, String) {
    let passkey = format!("credential-{name}");
    let who = passkey_authority_with_profile_role_credential(dir, name, role, &passkey);
    let app = App::of(test_state(dir), &context_of(dir, &who));
    let profile = load_profile_for_authority(dir, &who);
    (who, app, profile.document().profile_did.clone())
}

fn say(request: &str) -> Value {
    json!({ "conversation": "community", "text": "hello", "request": request })
}

/// What the Home itself may do in its room.
fn access_of_the_home(dir: &std::path::Path) -> crate::room_service::LocalRuntimeAccess {
    let device = load_existing_gateway_runtime_did(dir).unwrap();
    let access = crate::room_service::local_runtime_access(dir, Some(&device)).unwrap();
    assert_eq!(access.runtime_did, Some(device));
    access
}

/// The first use of Access gives the room an owner. The Home still hosts it,
/// its other people stay in, and nobody of them is a contact from elsewhere.
/// Only whom the owner removes is out.
#[tokio::test]
async fn the_people_of_a_home_stay_in_its_room_when_it_gets_an_owner() {
    let dir = tempfile::tempdir().unwrap();
    let (_, app, owner_did) = person(dir.path(), "owner", ADMIN);
    let (_, other, second_did) = person(dir.path(), "second", ADMIN);
    app.news("community", true).await;
    other.news("community", true).await;
    assert_eq!(other.ask("send", say("r-1")).await["status"], "ok");

    app.ask("web_door", json!({ "open": true })).await;
    let control = crate::room_service::load_room_control(dir.path()).unwrap();
    assert_eq!(control.owner_did.as_ref(), Some(&owner_did));
    // Each hears what they may do, also before they come in again.
    for (person, role) in [(&app, "owner"), (&other, "member")] {
        let told = summary_of(person).await;
        assert_eq!(told["local_runtime_role"], role, "{told}");
        assert_eq!(told["browser_access_allowed"], true, "{told}");
    }
    assert_eq!(other.ask("send", say("r-2")).await["status"], "ok");

    // The computer's own identity is no member, and stands for its owner.
    let access = access_of_the_home(dir.path());
    assert_eq!(
        access.member_role,
        Some(crate::room_service::RoomRole::Owner)
    );
    assert!(access.browser_access_allowed, "{access:?}");
    let services = home_services_snapshot(dir.path());
    let hosting = services["local_offers"].as_array().unwrap().iter();
    let hosting = hosting
        .clone()
        .find(|offer| offer["service_kind"] == "conversation_host");
    assert_eq!(hosting.unwrap()["status"], "available", "{services}");
    assert_eq!(services["remote_offer_count"], 0, "{services}");

    // Guests come to who opened the door, and nobody takes an open door over.
    app.ask("web_door", json!({ "open": false })).await;
    for person in [&other, &app] {
        person.ask("web_door", json!({ "open": true })).await;
        let host = crate::room_service::web_door_host(dir.path());
        assert_eq!(host.as_ref(), Some(&second_did));
    }

    let removal = crate::room_service::RoomMemberRemoveInput {
        actor_did: owner_did,
        member_did: second_did,
    };
    let removed = crate::room_service::remove_room_member(dir.path(), removal).unwrap();
    assert!(removed.is_some());
    assert_ne!(other.ask("send", say("r-3")).await["status"], "ok");
    assert_eq!(app.ask("send", say("r-4")).await["status"], "ok");
}

/// What Chat's summary tells the person of `app`.
async fn summary_of(app: &App) -> Value {
    let context = app.context.clone();
    let told = super::super::super::gateway_room::chat_summary_for(app.state.clone(), context);
    let told = axum::body::to_bytes(told.await.into_body(), usize::MAX).await;
    serde_json::from_slice(&told.unwrap()).unwrap()
}

/// Who has an account here is not noted in the room. The people are in it all
/// the same, before the owner comes back.
#[tokio::test]
async fn the_people_of_a_home_need_no_mark_in_its_room() {
    let dir = tempfile::tempdir().unwrap();
    let owner = passkey_authority_with_profile(dir.path(), "owner");
    let (_, other, _) = person(dir.path(), "second", GUEST);
    let owner = load_profile_for_authority(dir.path(), &owner);
    let title = "Chat".to_string();
    let seed = crate::room_service::RoomOwnerSeedInput { title };
    crate::room_service::seed_room_owner(dir.path(), &owner, seed).unwrap();
    let root = crate::room_service::room_root_uri();
    let root = elastos_common::localhost::rooted_localhost_fs_path(dir.path(), root).unwrap();
    let members = root.join("room/members.json");
    let kept = || -> Value { serde_json::from_slice(&std::fs::read(&members).unwrap()).unwrap() };
    assert_eq!(kept()[0]["here"], Value::Null, "no mark");

    // The Home hosts the room, and none of its people is from elsewhere.
    let hosts = || {
        let services = home_services_snapshot(dir.path());
        assert_eq!(services["remote_offer_count"], 0, "{services}");
        let access = access_of_the_home(dir.path());
        assert!(access.browser_access_allowed, "{access:?}");
        let owner = Some(crate::room_service::RoomRole::Owner);
        assert_eq!(access.member_role, owner);
    };
    hosts();

    let told = summary_of(&other).await;
    assert_eq!(told["local_runtime_role"], "member", "{told}");
    let sent = other.ask("send", say("r-1")).await;
    assert_eq!(sent["status"], "ok", "{sent}");

    let mut all = kept();
    assert_eq!(all.as_array().unwrap().len(), 2, "{all}");
    hosts();

    // A member whose account is elsewhere stays one from elsewhere.
    let mut elsewhere = all[1].clone();
    elsewhere["member_did"] = json!("did:key:z6elsewhere");
    all.as_array_mut().unwrap().push(elsewhere);
    std::fs::write(&members, serde_json::to_vec(&all).unwrap()).unwrap();
    let services = home_services_snapshot(dir.path());
    assert_ne!(services["remote_offer_count"], 0, "{services}");
}

/// `admin` removes a passkey of `person`, or their whole account.
fn remove_passkey(
    dir: &std::path::Path,
    admin: &TestPasskeyAuthority,
    person: &TestPasskeyAuthority,
    remove_account: bool,
) {
    let target = crate::auth::PasskeyRemovalTarget {
        proof_binding_id: &person.proof_binding_id,
        account_id: &person.principal_id,
        remove_account,
    };
    let (who, passkey) = (&admin.principal_id, &admin.proof_binding_id);
    let now = crate::auth::now_ts();
    crate::auth::revoke_passkey_for_actor_approved(dir, who, passkey, target, now, || Ok(()))
        .unwrap();
}

/// Whose account was removed is not here any more: the Home does nothing in
/// their name, and nobody is their guest. One of two passkeys is not the
/// account. Whoever is in the room already stays in it.
#[tokio::test]
async fn a_removed_account_is_not_one_of_the_people_of_the_home() {
    let dir = tempfile::tempdir().unwrap();
    let (owner, app, owner_did) = person(dir.path(), "owner", ADMIN);
    let (admin, other, admin_did) = person(dir.path(), "admin", ADMIN);
    let (_, late, _) = person(dir.path(), "late", GUEST);
    let router = gateway_router(app.state.clone());
    let access = || access_of_the_home(dir.path());
    app.ask("web_door", json!({ "open": true })).await;
    assert_eq!(other.ask("send", say("r-1")).await["status"], "ok");

    add_second_active_passkey(dir.path(), &owner.principal_id, ADMIN);
    let remove = |account| remove_passkey(dir.path(), &admin, &owner, account);
    remove(false);
    let host = crate::room_service::web_door_host(dir.path());
    assert_eq!(host, Some(owner_did));
    assert!(access().browser_access_allowed);
    let services = home_services_snapshot(dir.path());
    assert_eq!(services["remote_offer_count"], 0, "{services}");

    remove(true);
    assert_eq!(access().member_role, None);
    assert!(!access().browser_access_allowed);
    let services = home_services_snapshot(dir.path());
    assert_ne!(services["remote_offer_count"], 0, "{services}");
    assert_ne!(late.ask("send", say("r-2")).await["status"], "ok");
    assert_eq!(other.ask("send", say("r-3")).await["status"], "ok");

    // The door that they opened brings them no guests. Who opens it now is the
    // host.
    let (status, words, _) = from_the_page(&router, "POST", ASK, "", WHO).await;
    assert_eq!(status, StatusCode::FORBIDDEN, "{words}");
    other.ask("web_door", json!({ "open": true })).await;
    let host = crate::room_service::web_door_host(dir.path());
    assert_eq!(host, Some(admin_did));
    let (status, words, _) = from_the_page(&router, "POST", ASK, "", WHO).await;
    assert_eq!(status, StatusCode::OK, "{words}");
}

/// Somebody asks at the open door. The answer is their question and its secret.
async fn ask_at_the_door(router: &Router) -> (String, String) {
    let (status, asked, secret) = from_the_page(router, "POST", ASK, "", WHO).await;
    assert_eq!(status, StatusCode::OK, "{asked}");
    let asked: Value = serde_json::from_str(&asked).unwrap();
    let id = asked["request_id"].as_str().unwrap();
    (id.to_string(), secret.unwrap())
}

/// Somebody asks at the open door and is let in. The answer is their session.
async fn let_in(dir: &std::path::Path, router: &Router) -> String {
    let (id, secret) = ask_at_the_door(router).await;
    let yes = crate::room_service::approve_request(dir, &id).unwrap();
    assert!(yes.is_some());
    let answer = format!("{ASK}/{id}");
    let (.., session) = from_the_page(router, "GET", &answer, &secret, "").await;
    session.unwrap()
}

/// When the host goes, from the Home or from the room, their door closes and
/// their guests are out, also while the owner is still here. Nobody takes the
/// guests over, and whoever wants some opens a door of their own.
#[tokio::test]
async fn a_door_closes_with_its_host_and_nobody_takes_their_guests() {
    use crate::room_service::*;
    for account in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let (owner, app, owner_did) = person(dir.path(), "owner", ADMIN);
        let (admin, other, admin_did) = person(dir.path(), "admin", ADMIN);
        let router = gateway_router(app.state.clone());
        app.ask("web_door", json!({ "open": true })).await;
        app.ask("web_door", json!({ "open": false })).await;
        other.ask("web_door", json!({ "open": true })).await;
        let ann = let_in(dir.path(), &router).await;
        let (bob, _) = ask_at_the_door(&router).await;
        let token = ann.strip_prefix("browser-session=").unwrap();
        let (name, kind) = ("a.txt", "text/plain");
        let sent = append_attachment_object(dir.path(), token, name, kind, b"a").unwrap();
        let file = sent.attachment.unwrap().attachment_id;
        let calls = || {
            [
                room_poll(dir.path(), token, 0).is_ok(),
                append_object(dir.path(), token, "hello").is_ok(),
                start_attachment_upload(dir.path(), token, name, kind, 4).is_ok(),
                read_attachment(dir.path(), token, &file).is_ok(),
                is_web_guest(dir.path(), token),
            ]
        };
        assert_eq!(calls(), [true; 5]);

        if account {
            remove_passkey(dir.path(), &owner, &admin, true);
        } else {
            let (actor_did, member_did) = (owner_did.clone(), admin_did);
            let removal = RoomMemberRemoveInput {
                actor_did,
                member_did,
            };
            assert!(remove_room_member(dir.path(), removal).unwrap().is_some());
        }
        assert_eq!(calls(), [false; 5], "account: {account}");
        let access = app.ask("access", json!({})).await["data"].clone();
        let seen = [&access["door"], &access["guests"], &access["waiting"]];
        assert_eq!(seen, [&json!(false), &json!([]), &json!([])], "{access}");
        let (status, ..) = from_the_page(&router, "POST", ASK, "", WHO).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "nobody asks");
        let yes = approve_request(dir.path(), &bob).unwrap();
        assert!(yes.is_none(), "a yes that comes too late");

        app.ask("web_door", json!({ "open": true })).await;
        assert_eq!(web_door_host(dir.path()), Some(owner_did));
        assert_eq!(calls(), [false; 5], "the guest of somebody else");
        let_in(dir.path(), &router).await;
    }
}

/// A door opens only when somebody can be its host. Whoever is not in the room
/// hears why not, and nothing says that the door is open.
#[tokio::test]
async fn a_door_without_a_host_does_not_open() {
    let dir = tempfile::tempdir().unwrap();
    let (owner, app, _) = person(dir.path(), "owner", ADMIN);
    let (admin, other, _) = person(dir.path(), "admin", ADMIN);
    for open in [true, false] {
        app.ask("web_door", json!({ "open": open })).await;
    }
    remove_passkey(dir.path(), &admin, &owner, true);

    let opened = other.ask("web_door", json!({ "open": true })).await;
    assert_eq!(opened["status"], "error", "{opened}");
    let access = other.ask("access", json!({})).await["data"].clone();
    assert_eq!(access["door"], false, "{access}");
    assert_eq!(opened["message"], access["why"], "{opened}");
    let root = crate::room_service::room_root_uri();
    let root = elastos_common::localhost::rooted_localhost_fs_path(dir.path(), root).unwrap();
    let door = std::fs::read(root.join("local/web-door.json")).unwrap();
    let door: Value = serde_json::from_slice(&door).unwrap();
    assert_eq!(door["open"], false, "{door}");
}

/// A look that fails is not a closed door: guests and yeses are refused for now,
/// and who is in and who asks stays. A Profile that cannot be read changes
/// nothing, because the account is there.
#[tokio::test]
async fn a_question_stays_while_nobody_can_say_whose_it_is() {
    let (dir, app) = plain_home();
    let router = gateway_router(app.state.clone());
    app.ask("web_door", json!({ "open": true })).await;
    let ann = let_in(dir.path(), &router).await;
    let (bob, _) = ask_at_the_door(&router).await;
    let poll = || {
        let token = ann.strip_prefix("browser-session=").unwrap();
        crate::room_service::room_poll(dir.path(), token, 0)
    };
    let approve = || crate::room_service::approve_request(dir.path(), &bob);
    use crate::api::gateway::gateway_home_system::home_profile_authority_path;
    let profile = home_profile_authority_path(dir.path(), &app.context).unwrap();
    std::fs::write(&profile, b"{damaged").unwrap();
    let root = crate::room_service::room_root_uri();
    let root = elastos_common::localhost::rooted_localhost_fs_path(dir.path(), root).unwrap();
    let door = root.join("local/web-door.json");
    let open = std::fs::read(&door).unwrap();
    std::fs::write(&door, b"{damaged").unwrap();
    assert!(poll().is_err());
    assert!(approve().is_err());
    std::fs::write(&door, open).unwrap();
    assert!(poll().is_ok());
    assert!(approve().unwrap().is_some());
}

/// Somebody without a Profile is nobody in the room. What the Home may do as
/// its owner is not told as theirs.
#[tokio::test]
async fn a_person_without_a_profile_does_not_get_the_owners_role() {
    let (dir, app) = plain_home();
    let role = crate::auth::RuntimePrincipalRole::Admin;
    let nobody = "credential-nobody";
    let nobody =
        passkey_authority_with_name_role_credential(dir.path(), Some("nobody"), role, nobody);
    let nobody = App::of(test_state(dir.path()), &context_of(dir.path(), &nobody));
    for owner in [false, true] {
        if owner {
            app.ask("web_door", json!({ "open": true })).await;
            assert_eq!(summary_of(&app).await["local_runtime_role"], "owner");
        }
        let told = summary_of(&nobody).await;
        assert_eq!(told["local_runtime_role"], Value::Null, "{told}");
        assert_eq!(told["browser_access_allowed"], false, "{told}");
        let access = nobody.ask("access", json!({})).await["data"].clone();
        assert_eq!(access["open"], false, "{access}");
        assert!(access["why"].is_string(), "{access}");
        let opened = nobody.ask("web_door", json!({ "open": true })).await;
        assert_ne!(opened["status"], "ok", "{opened}");
    }
}

/// Community has no door for guests, whatever a file of an earlier Home says.
#[tokio::test]
async fn community_lets_no_web_guest_in() {
    let home = attach_fixture().await;
    let app = home.chat_app();
    app.news("community", true).await;
    crate::room_service::set_web_door(home.dir.path(), Some(("did:key:x", "x"))).unwrap();
    assert!(crate::room_service::web_door_is_open(home.dir.path()));
    let (status, ..) = from_the_page(&home.app, "POST", ASK, "", WHO).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
}

/// Requests that wait are bounded, and one that ran out makes room.
#[tokio::test]
async fn only_so_many_guests_wait_at_once() {
    let (_dir, app) = plain_home();
    app.news("community", true).await;
    app.ask("web_door", json!({ "open": true })).await;
    let router = gateway_router(app.state.clone());
    for number in 0..32 {
        let (status, words, _) = from_the_page(&router, "POST", ASK, "", WHO).await;
        assert_eq!(status, StatusCode::OK, "{number}: {words}");
    }
    let (status, words, _) = from_the_page(&router, "POST", ASK, "", WHO).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{words}");
}

/// Chat itself, built from its source, in a process of its own: with a Home as
/// a release with the app has it, and Home's page on the other side.
struct Shipped {
    runtime: crate::runtime::Runtime,
    run: String,
    screen: Arc<elastos_compute::providers::screen::AppScreen>,
    /// What the person's page has drawn.
    seen: std::sync::atomic::AtomicU64,
    _home: crate::api::home_door::HostedHome,
    _worker: tempfile::TempDir,
}

impl Shipped {
    async fn started_by(
        app: &App,
        data: &std::path::Path,
        registry: Arc<elastos_runtime::provider::ProviderRegistry>,
    ) -> Self {
        use crate::api::home_door;
        use elastos_runtime::capability::{CapabilityManager, CapabilityStore};
        let hosted = home_door::host(data, registry.clone());
        home_door::answer_people(&app.state);
        let source = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let source = source.join("../../../capsules/chat-room/app");
        let folder = data.join("capsules/chat-room");
        crate::api::gateway::gateway_tests::resident_launch::release_app(data, "chat-room");
        std::fs::copy(source.join("capsule.json"), folder.join("capsule.json")).unwrap();
        let there = folder.clone();
        let built = tokio::task::spawn_blocking(move || {
            // Once per test process: every test runs the same program.
            static PROGRAM: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
            let program = PROGRAM.get_or_init(|| {
                let out = tempfile::tempdir().unwrap();
                crate::runtime::tests::build_guest_component(&source, out.path());
                std::fs::read(out.path().join("chat-room.component.wasm")).unwrap()
            });
            std::fs::write(there.join("chat-room.component.wasm"), program).unwrap();
        });
        built.await.unwrap();
        let (provider, worker) = crate::worker_load_installed_tests::provider_with_worker().await;
        let runtime = crate::runtime::tests::runtime_of(data, provider).await;
        let audit = Arc::new(elastos_runtime::primitives::audit::AuditLog::new());
        let manager = CapabilityManager::new(
            Arc::new(CapabilityStore::new()),
            audit.clone(),
            Arc::new(elastos_runtime::primitives::metrics::MetricsManager::new()),
        );
        let pending = elastos_runtime::capability::pending::PendingRequestStore::new(audit);
        let rights = (Arc::new(manager), Arc::new(pending));
        runtime
            .set_provider_registry(registry, rights.0, rights.1, data.into())
            .await;

        let person = app.context.principal_id();
        let run = {
            let _launching = home_door::launching(data);
            let who = crate::resource_bridge::BridgePrincipal::for_test(person);
            let start = runtime.start_local_with_signer(
                &folder,
                vec![],
                Some(who),
                Some("chat-room"),
                None,
            );
            let run = Box::pin(start).await.unwrap().0.id.0;
            home_door::record_release_launch(data, &run, "chat-room", &app.context);
            run
        };
        let mut screen = None;
        for _ in 0..1_000 {
            screen = runtime.app_screen(&run, "chat-room", person).await;
            if screen.is_some() {
                break;
            }
            let app = runtime.get_capsule(&run).await;
            let ended = app.is_none_or(|app| app.ended_at.is_some());
            assert!(!ended, "Chat ended before it had a screen");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let shipped = Self {
            runtime,
            run,
            screen: screen.expect("the screen of Chat"),
            seen: Default::default(),
            _home: hosted,
            _worker: worker,
        };
        shipped.does(json!({ "window_shown": "wide" }));
        shipped
    }

    async fn look(&self) -> Value {
        let look = self.screen.look(0, Duration::ZERO).await;
        let look = look.expect("Chat goes on");
        let revision = look["revision"].as_u64().unwrap();
        self.seen.store(revision, Ordering::Relaxed);
        look
    }

    fn seen(&self) -> u64 {
        self.seen.load(Ordering::Relaxed)
    }

    /// What Home's page has, once it has these words.
    async fn sees(&self, words: &str) -> Value {
        let mut shown = Value::Null;
        for _ in 0..600 {
            shown = self.look().await;
            if shown.to_string().contains(words) {
                return shown;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("Chat never showed {words}: {shown}");
    }

    fn does(&self, what: Value) {
        let done = self.tries(what.clone());
        done.unwrap_or_else(|why| panic!("{what}: {why}"));
    }

    fn tries(&self, what: Value) -> Result<(), String> {
        let said = json!([{ "did": { "window": 0, "seen": self.seen(), "what": what } }]);
        let mut answers = self.screen.hear(serde_json::from_value(said).unwrap());
        answers.remove(0).map(|_| ()).map_err(|why| why.to_string())
    }

    /// The element whose name begins so: the list of messages and the button
    /// for files have the number of their conversation behind it.
    async fn named(&self, start: &str) -> String {
        for _ in 0..600 {
            let shown = self.look().await;
            let all = shown["windows"][0]["elements"].as_array().unwrap();
            let mut names = all.iter().filter_map(|element| element["id"].as_str());
            if let Some(name) = names.find(|name| name.starts_with(start)) {
                return name.to_string();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("Chat never had {start}");
    }

    /// The person opens this conversation from the list.
    async fn opens(&self, conversation: &str) {
        self.wants_all_of("chats").await;
        self.sees(&format!("\"key\":\"{conversation}\"")).await;
        self.does(json!({ "row_opened": ["chats", conversation] }));
    }

    async fn open_room(&self) {
        // A Home without a way to others opens its one conversation by itself. A
        // slow machine may lose the way before the first look, so both are right here.
        self.wants_all_of("chats").await;
        self.sees("\"key\":\"community\"").await;
        self.does(json!({ "row_opened": ["chats", "community"] }));
        self.sees("No messages yet.").await;
        self.named("write-").await;
    }

    /// Home's page shows all messages, as a very high window would.
    async fn wants_all(&self) -> u64 {
        let list = self.named("messages-").await;
        self.wants_all_of(&list).await
    }

    /// Between a look and the question the list may have moved. The page then
    /// looks and asks again, and so does this one.
    async fn wants_all_of(&self, list: &str) -> u64 {
        let mut refusal = String::new();
        for _ in 0..600 {
            let shown = self.look().await;
            let mut all = shown["windows"][0]["elements"].as_array().unwrap().iter();
            if let Some(found) = all.find(|element| element["id"] == list) {
                let rows = &found["body"]["rows"];
                let total = rows["total"].as_u64().unwrap();
                let wanted = json!({ "rows_wanted": [list, rows["version"], 0, total] });
                match self.tries(wanted) {
                    Ok(()) => return total,
                    Err(why) => refusal = why,
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("Chat never gave the rows of {list}: {refusal}");
    }
}

/// The message with these words, once the conversation has it.
async fn sent(app: &App, words: &str) -> Value {
    for _ in 0..600 {
        // One question at a time: the app may write between two.
        let ask = json!({ "list": "community", "block": 0, "more": 3 });
        let part = app.ask_unseen("rows", ask).await;
        let blocks = part["data"]["blocks"].as_array().unwrap().iter();
        let mut rows = blocks.flat_map(|block| block["rows"].as_array().unwrap());
        if let Some(row) = rows.find(|row| row.to_string().contains(words)) {
            return row.clone();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{words} never reached the conversation");
}

/// It shows the room of this Home, sends what its person writes, hears of what
/// is new, and brings a file. It holds nothing of the Home but its one right.
#[tokio::test(flavor = "multi_thread")]
async fn the_shipped_chat_runs_apart_and_shows_the_room() {
    use elastos_compute::providers::screen::Upload;
    let (dir, app) = plain_home();
    app.news("community", true).await;
    let registry = Arc::new(elastos_runtime::provider::ProviderRegistry::new());
    let chat = Shipped::started_by(&app, dir.path(), registry).await;
    let other = chat
        .runtime
        .app_screen(&chat.run, "chat-room", "person:other");
    assert!(other.await.is_none());
    chat.open_room().await;
    chat.sees("On this Home").await;
    assert_eq!(chat.wants_all().await, 1, "somebody joined the room");
    chat.sees("joined the room").await;

    let words = json!([{ "id": "text", "value": { "text": "hello from the app" } }]);
    let form = chat.named("write-").await;
    chat.does(json!({ "form_sent": [form, words] }));
    assert_eq!(sent(&app, "hello from the app").await["own"], true);
    chat.sees("\"total\":2").await;
    chat.wants_all().await;
    chat.sees("hello from the app").await;

    // Something new from elsewhere arrives by itself.
    let say =
        json!({ "conversation": "community", "text": "from another window", "request": "r-2" });
    assert_eq!(app.ask("send", say).await["status"], "ok");
    chat.sees("\"total\":3").await;
    chat.wants_all().await;
    chat.sees("from another window").await;

    let bytes: Vec<u8> = (0..300_000_u32).map(|at| (at % 251) as u8).collect();
    let attach = chat.named("attach-").await;
    let upload = Upload {
        window: 0,
        id: attach.clone(),
        name: "letter.bin".into(),
        media_type: "application/octet-stream".into(),
        size: bytes.len() as u64,
    };
    let file = chat.screen.begin_upload(upload).await.unwrap();
    chat.screen.put_upload(&file, 0, &bytes).unwrap();
    let given = chat
        .screen
        .give_files((0, chat.seen()), &attach, None, &[file], vec![]);
    given.unwrap();
    let row = sent(&app, "letter.bin").await;
    assert_eq!(row["attachment"]["size_bytes"], bytes.len());

    let shown = chat.look().await.to_string();
    for never in [
        "localhost://",
        "did:key",
        "home_token",
        "principal",
        "Carrier",
    ] {
        assert!(!shown.contains(never), "{never}: {shown}");
    }
    let running = chat.runtime.get_capsule(&chat.run).await.unwrap();
    assert!(running.ended_at.is_none(), "{:?}", running.cause);
    chat.runtime.stop(&running.handle.unwrap()).await.unwrap();
    assert!(chat.screen.is_closed());
}

/// People and Inbox lead to a conversation while Chat is open. The window that
/// is there goes to it, and what the person had written elsewhere is kept.
/// Chat without a run that is named, as on another device, begins on its own.
#[tokio::test(flavor = "multi_thread")]
async fn the_shipped_chat_goes_on_where_people_leads_and_keeps_unsent_text() {
    use crate::runtime::{LaunchInput, LaunchSelector, Signer};
    let (dir, app) = plain_home();
    app.news("community", true).await;
    let registry = Arc::new(elastos_runtime::provider::ProviderRegistry::new());
    let chat = Shipped::started_by(&app, dir.path(), registry).await;
    chat.open_room().await;
    chat.sees("On this Home").await;
    // Only the app puts the sign behind the words, so it has them then.
    let written = "half a thought 👋";
    chat.does(json!({ "typed": ["text", "half a thought"] }));
    chat.does(json!({ "pressed": "emoji-wave" }));
    chat.sees(written).await;

    let folder = dir.path().join("capsules/chat-room");
    let open = async |person: &str, selector| {
        let who = crate::resource_bridge::BridgePrincipal::for_test(person);
        let (who, name) = (Some(who), Some("chat-room"));
        let input = Some(LaunchInput::Selector(selector));
        let start = chat
            .runtime
            .start_local_with_signer(&folder, vec![], who, name, input);
        let (handle, signer) = Box::pin(start).await.unwrap();
        (handle, matches!(signer, Signer::Reused(_)))
    };
    let start = || json!({ "conversation_id": "direct:nobody" });
    let run = chat.run.clone();
    let open_run = |run: &str| LaunchSelector::OpenRun {
        run: run.into(),
        start: start(),
    };
    let person = app.context.principal_id();
    let (handle, goes_on) = open(person, open_run(&run)).await;
    assert_eq!((handle.id.0.as_str(), goes_on), (run.as_str(), true));
    let there = chat.sees("\"chosen\":[\"direct:nobody\"]").await;
    assert!(!there.to_string().contains(written), "{there}");

    // Nobody else reaches this run, and a start that does not name it leaves it.
    for (who, selector) in [
        ("person:other", open_run(&run)),
        (person, open_run("another-run")),
        (person, LaunchSelector::Start(start())),
    ] {
        let (other, goes_on) = open(who, selector).await;
        assert!(other.id.0 != run && !goes_on, "{who}");
        chat.runtime.stop(&other).await.unwrap();
    }
    let still = chat.runtime.get_capsule(&run).await.unwrap();
    assert!(still.ended_at.is_none(), "{:?}", still.cause);

    chat.opens("community").await;
    chat.sees(written).await;

    // Its window was closed: the start value begins a new one. Home has kept
    // what was not sent for it, in the same sign-in.
    chat.runtime.stop(&still.handle.unwrap()).await.unwrap();
    let kept = app.ask("unsent", json!({})).await["data"]["texts"].clone();
    let text = json!({ "conversation": "community", "text": written, "request": null });
    assert_eq!(kept, json!([text]));
    let (anew, goes_on) = open(person, open_run(&run)).await;
    assert!(anew.id.0 != run && !goes_on);
    chat.runtime.stop(&anew).await.unwrap();
}

/// The person picks a file of their Library in Home's own list, and says yes
/// to the question. The app knows the file by a name of its own. Home knows
/// which one it is, shares it from Library and posts its link.
#[tokio::test(flavor = "multi_thread")]
async fn the_shipped_chat_posts_the_library_file_that_its_person_picked() {
    let home = attach_fixture().await;
    let app = home.chat_app();
    app.news("community", true).await;
    home.write("Documents/notes.txt", b"abcd");
    home.write("Documents/other.txt", b"not this one");
    let chat = Shipped::started_by(&app, home.dir.path(), home.registry.clone()).await;
    // The app may have been built just now, and a connection counts as one for
    // a short time only.
    home.port.set_community_connected(true);
    chat.open_room().await;
    chat.sees("Attach a file").await;
    let attach = chat.named("attach-").await;
    let sign_in = app.context.session_id();
    let picked = chat.runtime.hand_over_chosen_file(
        &chat.screen,
        sign_in,
        (0, &attach),
        "Documents/notes.txt",
    );
    let picked = picked.await.unwrap_or_else(|why| panic!("{why}"));
    assert_eq!(picked.1, home.uri("Documents/notes.txt"));
    let given = chat
        .screen
        .give_files((0, chat.seen()), &attach, None, &[], vec![picked]);
    given.unwrap();
    let asked = chat.sees("Post \\\"notes.txt\\\" in Community?").await;
    assert!(!asked.to_string().contains("localhost://"), "{asked}");
    assert!(home.publishes().is_empty(), "nothing before the yes");
    chat.does(json!({ "confirmed": "post" }));
    chat.sees("Posted in Community").await;
    assert_eq!(home.publishes().len(), 1);
    let row = sent(&app, "notes.txt").await;
    let text = row["text"].as_str().unwrap();
    assert!(text.starts_with("notes.txt · 4 B · elastos://"), "{text}");
    let kept = home.library("stat", json!({ "uri": home.uri("Documents/other.txt") }));
    assert_eq!(kept["data"]["object"]["published"], false, "{kept}");

    // A file from the device goes the same way. Home's list of files that were
    // picked in Library does not have it, and that is no reason to refuse it.
    let bytes = b"from the device".to_vec();
    let upload = elastos_compute::providers::screen::Upload {
        window: 0,
        id: attach.clone(),
        name: "device.txt".into(),
        media_type: "text/plain".into(),
        size: bytes.len() as u64,
    };
    let file = chat.screen.begin_upload(upload).await.unwrap();
    chat.screen.put_upload(&file, 0, &bytes).unwrap();
    let given = chat
        .screen
        .give_files((0, chat.seen()), &attach, None, &[file], vec![]);
    given.unwrap();
    chat.sees("Post \\\"device.txt\\\" in Community?").await;
    home.port.set_community_connected(true);
    chat.does(json!({ "confirmed": "post" }));
    let row = sent(&app, "device.txt").await;
    let text = row["text"].as_str().unwrap();
    assert!(text.starts_with("device.txt · 15 B · elastos://"), "{text}");
    assert_eq!(home.publishes().len(), 2);
}
