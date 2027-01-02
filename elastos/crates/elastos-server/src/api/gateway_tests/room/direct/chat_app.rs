//! Home's own Chat app in a chat with a friend: photos and files, answers,
//! what is unread, a search, quiet hours, and words that were not sent.

use super::*;

type Value = serde_json::Value;

impl DirectApiRouteFixture {
    fn talk(&self, more: Value) -> Value {
        let mut params = json!({ "conversation": self.peer.conversation_id });
        let params_of = params.as_object_mut().unwrap();
        params_of.extend(more.as_object().unwrap().clone());
        params
    }

    /// Brings a file for this chat in parts, as the app does.
    async fn beside(&self, app: &super::super::chat_app::App, name: &str, bytes: &[u8]) -> Value {
        let start = json!({ "name": name, "media_type": "", "size": bytes.len() });
        let started = app.ask("file_start", self.talk(start)).await;
        let upload = started["data"]["upload"].clone();
        let part = started["data"]["part"].as_u64().unwrap() as usize;
        for (index, piece) in bytes.chunks(part).enumerate() {
            let data = base64::engine::general_purpose::STANDARD.encode(piece);
            let sent = json!({ "upload": upload, "from": index * part, "data": data });
            // The answer to a part can be lost. The same part again is fine.
            for _twice in 0..2 {
                let taken = app.ask("file_part", sent.clone()).await;
                assert_eq!(taken["data"]["from"], index * part + piece.len(), "{taken}");
            }
        }
        let file = json!({ "file": { "upload": upload } });
        app.ask("friend_file", self.talk(file)).await
    }
}

async fn whole(app: &super::super::chat_app::App, named: &Value) -> Vec<u8> {
    let mut bytes = Vec::new();
    loop {
        let mut ask = named.clone();
        ask["from"] = json!(bytes.len());
        let part = app.ask("file_read", ask).await;
        let data = part["data"]["data"]
            .as_str()
            .unwrap_or_else(|| panic!("{part}"));
        if data.is_empty() {
            return bytes;
        }
        let engine = base64::engine::general_purpose::STANDARD;
        bytes.extend(engine.decode(data).unwrap());
    }
}

/// A photo from the device and a file of Library go with the words and with the
/// message that they answer. They can be read, and put into Library to open.
#[tokio::test]
async fn the_chat_app_sends_and_reads_photos_and_files_of_a_friend() {
    let fixture = direct_api_route_fixture().await;
    let app = fixture.chat_app();
    let conversation = fixture.peer.conversation_id.as_str();
    let first = json!({ "text": "look", "request": "first" });
    assert_eq!(app.ask("send", fixture.talk(first)).await["status"], "ok");
    let news = app.news(conversation, true).await;
    let key = app.rows(&news, conversation).await[0]["key"].clone();

    let mut photo = vec![0xff, 0xd8, 0xff, 0xe0];
    photo.extend((4..600_000_u32).map(|index| (index / 251) as u8));
    let kept = fixture.beside(&app, "beach day.jpg", &photo).await;
    let kept = &kept["data"];
    assert_eq!(
        (&kept["name"], &kept["size"], &kept["photo"]),
        (&json!("beach day.jpg"), &json!(600_000), &json!(true))
    );
    let message = json!({ "text": "", "request": "second", "answers": key, "files": [kept["id"]] });
    for _twice in 0..2 {
        let sent = app.ask("send", fixture.talk(message.clone())).await;
        assert_eq!(sent["status"], "ok", "{sent}");
    }
    let news = app.news(conversation, true).await;
    let rows = app.rows(&news, conversation).await;
    assert_eq!(rows.len(), 2, "one message, however often: {rows:?}");
    let answers = json!({ "own": true, "message": key, "text": "look" });
    assert_eq!(rows[1]["answers"], answers);
    let file = &rows[1]["files"][0];
    assert_eq!(
        (&file["mime_type"], &file["is_image"]),
        (&json!("image/jpeg"), &json!(true))
    );
    let named = json!({ "file": file["attachment_id"], "message": rows[1]["key"] });
    let named = fixture.talk(named);
    assert!(whole(&app, &named).await == photo);
    // Put into Library twice, it is one file there.
    let mut places = Vec::new();
    for _twice in 0..2 {
        let kept = app.ask_unseen("file_keep", named.clone()).await;
        places.push(kept["data"]["object"].as_str().unwrap().to_string());
    }
    assert!(places[0].ends_with("/Pictures/beach day.jpg"), "{places:?}");
    assert_eq!(places[0], places[1]);

    // The person picked one in Library. Home takes a copy into the chat.
    let object = places.pop().unwrap();
    let chosen = fixture.talk(json!({ "file": { "object": object } }));
    let kept = app.ask("friend_file", chosen).await;
    assert_eq!(kept["data"]["size"], 600_000, "{kept}");
    let elsewhere = fixture.talk(json!({ "file": { "object": "localhost://Local/picker/abc" } }));
    let device = app.ask("friend_file", elsewhere).await;
    assert_eq!(device["code"], "not_in_library", "{device}");

    // Nobody gets a file through another message, chat or sign-in.
    for (what, value) in [
        ("message", rows[0]["key"].clone()),
        ("conversation", json!("direct:not-theirs")),
        ("file", json!("0".repeat(32))),
    ] {
        let mut other = named.clone();
        other[what] = value;
        other["from"] = json!(0);
        let refused = app.ask("file_read", other).await;
        assert_eq!(refused["status"], "error", "{what}: {refused}");
    }
    for (size, words) in [
        (0, "Empty files can't be sent."),
        (100_000_001, "1 byte to 100 MB"),
    ] {
        let start = json!({ "name": "a", "media_type": "", "size": size });
        let refused = app.ask("file_start", fixture.talk(start)).await;
        assert!(
            refused["message"].as_str().unwrap().contains(words),
            "{refused}"
        );
    }
    // Half a file is none.
    let start = json!({ "name": "half", "media_type": "", "size": 10 });
    let started = app.ask("file_start", fixture.talk(start)).await;
    let upload = started["data"]["upload"].clone();
    let part = json!({ "upload": upload, "from": 0, "data": "AAAA" });
    assert_eq!(app.ask("file_part", part).await["data"]["from"], 3);
    let far = json!({ "upload": upload, "from": u64::MAX, "data": "AAAA" });
    assert_eq!(app.ask("file_part", far).await["code"], "invalid");
    let gap = json!({ "upload": upload, "from": 5, "data": "AAAA" });
    assert_eq!(app.ask("file_part", gap).await["code"], "not_found");
    let half = fixture.talk(json!({ "file": { "upload": upload } }));
    assert_eq!(app.ask("friend_file", half).await["status"], "error");
}

/// What the friend writes is unread until somebody looks. A mark of the person
/// stays until they open the chat again. Deleting takes it from this Home.
#[tokio::test]
async fn the_chat_app_keeps_what_is_unread_finds_words_and_deletes() {
    let fixture = direct_api_route_fixture().await;
    let app = fixture.chat_app();
    let conversation = fixture.peer.conversation_id.as_str();
    for (request, text) in [("a", "the Lake at noon"), ("b", "see you there")] {
        let message = json!({ "text": text, "request": request });
        let sent = app.ask("send", fixture.talk(message)).await;
        assert_eq!(sent["status"], "ok", "{sent}");
        assert!(sent["data"]["at"].as_u64().unwrap() > 1_700_000_000);
        // The list shows the newest line, and not the one from before.
        let news = app.news(conversation, false).await;
        let chats = app.rows(&news, "chats").await;
        let row = chats.iter().find(|row| row["id"] == conversation).unwrap();
        assert_eq!(row["last"]["text"], text, "{row}");
        assert_eq!(
            (&row["last"]["own"], &row["last_unknown"]),
            (&json!(true), &json!(false))
        );
    }
    let news = app.news(conversation, true).await;
    assert_eq!(news["alone"], false);
    assert_eq!(news["chats_failed"], false);
    let rows = app.rows(&news, conversation).await;

    // One chat, and all chats. Each names the message, and where it stands.
    for scope in [json!({}), json!({ "conversation": conversation })] {
        let mut ask = json!({ "text": " lake " });
        ask.as_object_mut()
            .unwrap()
            .extend(scope.as_object().unwrap().clone());
        let found = app.ask("find", ask).await["data"].clone();
        assert_eq!(found["found"], 1, "{found}");
        let hit = &found["messages"][0];
        assert_eq!(hit["key"], rows[0]["key"]);
        assert_eq!(hit["conversation"], conversation);
        assert_eq!(hit["mine"], true);
        assert!(hit["text"].as_str().unwrap().contains("Lake at noon"));
    }
    let all = app.ask("find", json!({ "text": "lake" })).await;
    assert_eq!(all["data"]["messages"][0]["chat"], "Remote Person");
    let place = |key: &Value| fixture.talk(json!({ "message": key }));
    let at = app.ask("place", place(&rows[1]["key"])).await;
    assert_eq!(at["data"]["at"], 1);
    let nowhere = app.ask("place", place(&json!("none"))).await;
    assert_eq!(nowhere["message"], "This message is not here any more.");

    // That it was opened is said once: Home answers, though nothing is new.
    let open = json!([{ "id": conversation, "looks": true, "opened": true }]);
    let again = json!({ "seen": news["seen"], "open": open });
    let since = std::time::Instant::now();
    let heard = app.ask("news", again).await["data"].clone();
    assert_eq!(heard, json!({ "seen": news["seen"] }));
    assert!(
        since.elapsed().as_secs() < 15,
        "Home waited for something new"
    );

    // Nothing of the friend comes after an own message.
    let own = app.ask("mark_unread", place(&rows[1]["key"])).await;
    assert_eq!(own["code"], "not_found", "{own}");

    let deleted = app.ask("delete_message", place(&rows[0]["key"])).await;
    assert_eq!(deleted["status"], "ok", "{deleted}");
    let news = app.news(conversation, true).await;
    let left = app.rows(&news, conversation).await;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0]["text"], "see you there");
    assert_eq!(
        app.ask("find", json!({ "text": "lake" })).await["data"]["found"],
        0
    );
    let gone = app.ask("delete_message", place(&rows[0]["key"])).await;
    assert_eq!(gone["code"], "not_found");
    let other = json!({ "conversation": "direct:not-theirs", "message": "m" });
    assert_eq!(app.ask("delete_message", other).await["code"], "gone");
}

/// A stop can leave a mark without its message. Whoever opens the chat has read
/// all that is there, so nothing stays at the chat or at the icon.
#[tokio::test]
async fn opening_a_chat_clears_the_mark_of_a_message_that_is_not_here() {
    let fixture = direct_api_route_fixture().await;
    let app = fixture.chat_app();
    let conversation = fixture.peer.conversation_id.as_str();
    let me = fixture.peer.store.local_profile_did().to_string();
    let direct = fixture.peer.service.direct_message_service();
    direct
        .mark_alone_for_test(&me, conversation, crate::auth::now_ts())
        .unwrap();
    let count = async || {
        let news = app.news("community", false).await;
        let chats = app.rows(&news, "chats").await;
        let row = chats.iter().find(|row| row["id"] == conversation).unwrap();
        row["count"].clone()
    };
    assert_eq!(count().await, 1);
    app.news(conversation, false).await;
    assert_eq!(count().await, 1, "nobody looked");
    app.news(conversation, true).await;
    assert_eq!(count().await, 0);
}

#[tokio::test]
async fn the_chat_app_sets_quiet_hours() {
    let fixture = direct_api_route_fixture().await;
    let app = fixture.chat_app();
    assert_eq!(app.news("community", false).await["quiet"], json!(null));
    let night = json!({ "from": 1320, "to": 420 });
    let kept = app.ask("quiet_hours", night.clone()).await;
    assert_eq!(kept["data"]["quiet"], night, "{kept}");
    assert_eq!(app.news("community", false).await["quiet"], night);
    for wrong in [
        json!({ "from": 60, "to": 60 }),
        json!({ "from": 1440, "to": 60 }),
    ] {
        assert_eq!(app.ask("quiet_hours", wrong).await["status"], "error");
    }
    let off = app.ask("quiet_hours", json!({})).await;
    assert_eq!(off["data"]["quiet"], json!(null));
    assert_eq!(app.news("community", false).await["quiet"], json!(null));
}

/// Unsent words are of one sign-in. A message that Home has taken takes its
/// words along, also when the app did not hear so. After sign-out nobody gets
/// them.
#[tokio::test]
async fn home_keeps_unsent_words_for_the_sign_in_that_wrote_them() {
    let fixture = direct_api_route_fixture().await;
    let app = fixture.chat_app();
    let conversation = fixture.peer.conversation_id.as_str();
    let texts = async || app.ask("unsent", json!({})).await["data"]["texts"].clone();
    let keep = async |conversation: &str, text: &str, request: Option<&str>| {
        let text = json!({ "conversation": conversation, "text": text, "request": request });
        app.ask("keep_text", text).await
    };
    assert_eq!(texts().await, json!([]));
    keep("community", "half", None).await;
    keep("community", "half a thought", None).await;
    keep(conversation, "see you", Some("r-1")).await;
    let kept = texts().await;
    assert_eq!(kept.as_array().unwrap().len(), 2, "{kept}");
    let half = json!({ "conversation": "community", "text": "half a thought", "request": null });
    assert!(kept.as_array().unwrap().contains(&half));

    let message = json!({ "text": "see you", "request": "r-1" });
    assert_eq!(app.ask("send", fixture.talk(message)).await["status"], "ok");
    assert_eq!(texts().await, json!([half]));
    keep("community", " \n", None).await;
    assert_eq!(texts().await, json!([]));
    // The person wrote on after a message that Home may have got. When Home has
    // it, only the rest is left.
    let mut both = json!({ "conversation": conversation, "text": "one\ntwo", "request": "r-2",
        "tried": { "text": "one", "rest": "two" } });
    app.ask("keep_text", both.clone()).await;
    assert_eq!(texts().await, json!([both]));
    let message = json!({ "text": "one", "request": "r-2" });
    assert_eq!(app.ask("send", fixture.talk(message)).await["status"], "ok");
    let rest = json!({ "conversation": conversation, "text": "two", "request": null });
    assert_eq!(texts().await, json!([rest]));
    // A press of Send left the rest there. That stays with it, also when Chat was
    // closed before Home had the first.
    let mut left = both.clone();
    left["request"] = json!("r-3");
    left["left"] = json!(true);
    app.ask("keep_text", left.clone()).await;
    assert_eq!(texts().await, json!([left]));
    let message = json!({ "text": "one", "request": "r-3" });
    assert_eq!(app.ask("send", fixture.talk(message)).await["status"], "ok");
    let mut left = rest.clone();
    left["left"] = json!(true);
    assert_eq!(texts().await, json!([left]));
    // The next one can have gone before it, as in Community.
    both["request"] = json!("r-4");
    both["tried"]["next"] = json!("r-5");
    both["left"] = json!(true);
    app.ask("keep_text", both.clone()).await;
    let message = json!({ "text": "two", "request": "r-5" });
    assert_eq!(app.ask("send", fixture.talk(message)).await["status"], "ok");
    let one = json!({ "conversation": conversation, "text": "one", "request": "r-4" });
    assert_eq!(texts().await, json!([one]));
    both["request"] = json!("r-6");
    both["tried"]["next"] = json!("r-7");
    app.ask("keep_text", both.clone()).await;
    // The same words under another name are another message.
    let message = json!({ "text": "two", "request": "r-8" });
    assert_eq!(app.ask("send", fixture.talk(message)).await["status"], "ok");
    assert_eq!(texts().await, json!([both]));
    let message = json!({ "text": "one", "request": "r-6" });
    assert_eq!(app.ask("send", fixture.talk(message)).await["status"], "ok");
    let two = json!({ "conversation": conversation, "text": "two", "request": "r-7",
        "left": true });
    assert_eq!(texts().await, json!([two]));
    let message = json!({ "text": "two", "request": "r-9" });
    assert_eq!(app.ask("send", fixture.talk(message)).await["status"], "ok");
    assert_eq!(texts().await, json!([two]));
    let message = json!({ "text": "two", "request": "r-7" });
    assert_eq!(app.ask("send", fixture.talk(message)).await["status"], "ok");
    assert_eq!(texts().await, json!([]));
    both["tried"]["rest"] = json!("x".repeat(256 * 1024 + 1));
    let long = app.ask("keep_text", both).await;
    assert_eq!(long["code"], "refused", "{long}");
    // Three went, and one more is written. Each that arrives goes out of it.
    keep(conversation, "", None).await;
    let three = json!({ "conversation": conversation, "text": "a\nb\nc", "request": "r-11",
        "tried": { "text": "a", "between": [{ "text": "b", "request": "r-12" }], "rest": "c" },
        "left": true });
    app.ask("keep_text", three.clone()).await;
    assert_eq!(texts().await, json!([three]));
    let message = json!({ "text": "b", "request": "r-12" });
    assert_eq!(app.ask("send", fixture.talk(message)).await["status"], "ok");
    let two = json!({ "conversation": conversation, "text": "a\nc", "request": "r-11",
        "tried": { "text": "a", "rest": "c" }, "left": true });
    assert_eq!(texts().await, json!([two]));
    app.ask("keep_text", three).await;
    let message = json!({ "text": "a", "request": "r-11" });
    assert_eq!(app.ask("send", fixture.talk(message)).await["status"], "ok");
    let two = json!({ "conversation": conversation, "text": "b\nc", "request": "r-12",
        "tried": { "text": "b", "rest": "c" }, "left": true });
    assert_eq!(texts().await, json!([two]));
    // Two windows with a full field each, and more than words under that name.
    let full = json!({ "conversation": conversation, "text": "x".repeat(128 * 1024),
        "request": "r-10", "beside": true });
    assert_eq!(app.ask("keep_text", full.clone()).await["status"], "ok");
    assert_eq!(texts().await, json!([full]));
    keep(conversation, "", None).await;
    let long = keep("community", &"x".repeat(256 * 1024 + 1), None).await;
    assert_eq!(long["code"], "refused", "{long}");
    for index in 0..201 {
        let kept = keep(&format!("direct:{index}"), "x", None).await;
        assert_eq!(kept["status"] == "ok", index < 200, "{index}");
    }

    // The same Home with another data folder, as another Home, has none.
    let other = direct_api_route_fixture().await;
    let nothing = other.chat_app().ask("unsent", json!({})).await;
    assert_eq!(nothing["data"]["texts"], json!([]));

    crate::auth::revoke_session_grant(
        fixture.dir.path(),
        &fixture.session_id,
        crate::auth::now_ts(),
    )
    .unwrap();
    crate::api::chat_app::closed(&app.state, &app.context).await;
    assert_eq!(texts().await, json!([]));
}

/// A lock leaves the sign-in, which opens Home again. What Chat had in memory
/// is plain, so it goes with the keys, and only of this Home.
#[tokio::test]
async fn a_locked_home_keeps_nothing_of_chat_in_memory() {
    let fixture = direct_api_route_fixture().await;
    let app = fixture.chat_app();
    let conversation = fixture.peer.conversation_id.as_str();
    let kept = fixture.beside(&app, "a.jpg", b"some bytes").await;
    let message = json!({ "text": "", "request": "r", "files": [kept["data"]["id"]] });
    let sent = app.ask("send", fixture.talk(message)).await;
    assert_eq!(sent["status"], "ok", "{sent}");
    let news = app.news(conversation, true).await;
    let row = app.rows(&news, conversation).await[0].clone();
    let file = &row["files"][0]["attachment_id"];
    let named = fixture.talk(json!({ "file": file, "message": row["key"] }));
    assert_eq!(whole(&app, &named).await, b"some bytes");
    let start = json!({ "name": "half", "media_type": "", "size": 10 });
    let started = app.ask("file_start", fixture.talk(start)).await;
    assert_eq!(started["status"], "ok", "{started}");
    let text = json!({ "conversation": conversation, "text": "half a thought" });
    app.ask("keep_text", text.clone()).await;
    let other = direct_api_route_fixture().await;
    other.chat_app().ask("keep_text", text).await;
    let remembers = crate::api::chat_app::remembers;
    assert_eq!(remembers(fixture.dir.path()), [1, 1, 1, 1, 0]);

    crate::HomeKeyVault::lock(fixture.dir.path());
    assert_eq!(remembers(fixture.dir.path()), [0, 0, 0, 0, 0]);
    assert_eq!(remembers(other.dir.path())[0], 1, "another Home stays open");
    let texts = app.ask("unsent", json!({})).await;
    assert_eq!(texts["data"]["texts"], json!([]));
}
